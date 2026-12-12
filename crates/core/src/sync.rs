//! `pult sync` (docs/spec.md §6): poll, enrich, classify everything, store in one transaction,
//! then the side effects. Also re-proposal after rule changes (§5.6), which `pult triage` runs
//! as well.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, TryLockError};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use jiff::{SignedDuration, Timestamp};

use crate::api::{Api, ForgeProvider, Origin, Outcome, ThreadKey, ThreadVersion};
use crate::domain::{
    Action, ConnectionId, PullFacts, RepoName, SubjectKind, Team, Thread, Tier, WorkflowRun,
};
use crate::forge::{Forge, ForgeError, Poll, PollCursor};
use crate::owners::{self, OwnersFile};
use crate::rules::{Fnv, Rule, Triage, Vars};
use crate::sink::{Notice, Sink};
use crate::store::{NewProposal, Ownership, PollState, ProposalStatus, Store};

/// A run this close before `next_poll_at` still polls: launchd's interval equals the poll
/// interval in practice, and without slack jitter would skip every other run (§6.1).
const GATE_SLACK: SignedDuration = SignedDuration::from_secs(5);
const PARALLEL_PULLS: usize = 8;
/// Wait after a rate limit whose reset the forge did not give.
const RATE_LIMIT_WAIT: SignedDuration = SignedDuration::from_secs(60);

/// Take the exclusive `sync.lock` in `state_dir`, creating the directory; `None` when another
/// sync holds it (§6.1). The lock lasts while the returned file is open.
pub fn lock(state_dir: &Path) -> Result<Option<File>> {
    let path = state_dir.join("sync.lock");
    std::fs::create_dir_all(state_dir)
        .with_context(|| format!("creating state directory {}", state_dir.display()))?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", path.display()))
        }
    }
}

/// Send one notice through `sink` when sync starts failing, and arm it again once a run
/// succeeds (§6.10): under launchd a failing sync is otherwise silent. The marker
/// `sync.failed` in `state_dir` holds the error between runs. Problems are logged to `err`.
pub fn report_failure(
    state_dir: &Path,
    sink: Option<&dyn Sink>,
    result: &Result<()>,
    err: &mut dyn Write,
) {
    let marker = state_dir.join("sync.failed");
    let Err(e) = result else {
        match std::fs::remove_file(&marker) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                _ = writeln!(err, "removing {}: {e}", marker.display());
            }
            _ => {}
        }
        return;
    };
    if marker.exists() {
        return;
    }
    // Without the marker the notice would repeat every run, so no marker, no notice.
    if let Err(w) = std::fs::write(&marker, format!("{e:#}\n")) {
        _ = writeln!(err, "writing {}: {w}", marker.display());
        return;
    }
    let Some(sink) = sink else { return };
    let notice = Notice {
        title: crate::clean(&format!("pult sync is failing: {e:#}")),
        repo: "pult".into(),
        url: String::new(),
        rule: "sync-failed".into(),
        reason: "error".into(),
    };
    if let Err(e) = sink.notify(&notice) {
        _ = writeln!(
            err,
            "{}",
            crate::clean(&format!("notifying the failure: {e:#}"))
        );
    }
}

/// The fingerprint proposals record: the rules fingerprint (§4.6) combined with the verdicts of
/// `owners.toml`, since a regenerated file changes `owned` as much as an edited override does.
pub fn fingerprint(triage: &Triage, owners: &OwnersFile) -> String {
    let mut h = Fnv::default();
    h.field(&triage.fingerprint());
    for (connection, repos) in &owners.0 {
        h.field(&connection.0);
        for (repo, o) in repos {
            h.field(repo);
            h.field(if o.owned { "owned" } else { "not owned" });
        }
    }
    format!("{:016x}", h.0)
}

/// Re-evaluate pending proposals made under another fingerprint, from the mirror and without
/// forge calls (§5.6): a changed rule, tier or action supersedes the proposal with a new one, no
/// match supersedes it alone, otherwise only its fingerprint moves. Every proposal is evaluated
/// before anything is written, so a rule error changes nothing. Never notifies. Returns the
/// number of proposals superseded.
pub fn repropose(store: &Store, triage: &Triage, owners: &OwnersFile) -> Result<usize> {
    let fp = fingerprint(triage, owners);
    let mut verdicts = Vec::new();
    for p in store.pending_proposals()? {
        if p.proposal.fingerprint == fp {
            continue;
        }
        let key = &p.proposal.key;
        let thread = store
            .thread(key)?
            .with_context(|| format!("thread {} is not mirrored", key.thread.0))?;
        let pull = match pull_number(&thread) {
            Some(n) => store.pull_facts(&key.connection, &thread.repo, n)?,
            None => None,
        };
        let me = store
            .poll_state(&key.connection)?
            .and_then(|s| s.login)
            .unwrap_or_default();
        let owned = known_owned(store, triage, owners, &key.connection, &thread.repo, None)?
            .unwrap_or(false);
        let rule = classify(triage, &key.connection, &thread, pull.as_ref(), &me, owned)?;
        verdicts.push((p, rule));
    }
    store.write(|| {
        let mut superseded = 0;
        for (p, rule) in &verdicts {
            // A triage or sync running meanwhile may have closed it.
            if store
                .proposal(p.id)?
                .is_none_or(|q| q.status != ProposalStatus::Pending)
            {
                continue;
            }
            let old = &p.proposal;
            match rule {
                Some(r) if r.name == old.rule && r.tier == old.tier && r.action == old.action => {
                    store.set_fingerprint(p.id, &fp)?;
                }
                Some(r) => {
                    store.propose(&NewProposal {
                        rule: r.name.clone(),
                        tier: r.tier,
                        action: r.action,
                        auto: r.auto,
                        fingerprint: fp.clone(),
                        ..old.clone()
                    })?;
                    superseded += 1;
                }
                None => {
                    store.supersede(p.id)?;
                    superseded += 1;
                }
            }
        }
        Ok(superseded)
    })
}

/// One `pult sync` run (§6).
pub struct Syncer<'a> {
    /// The store, opened by the host.
    pub store: &'a Store,
    /// `triage.toml`.
    pub triage: &'a Triage,
    /// `owners.toml`, read fresh for this run.
    pub owners: &'a OwnersFile,
    /// Forges by connection; a gated connection never asks for its forge.
    pub forges: &'a dyn ForgeProvider,
    /// Where new `notify` proposals go; `None` without `notify_command`.
    pub sink: Option<&'a dyn Sink>,
}

/// A thread with a new version and the verdict this run gave it.
struct Changed<'t> {
    thread: Thread,
    rule: Option<&'t Rule>,
    /// The thread's link (§6.6).
    url: String,
}

impl<'a> Syncer<'a> {
    /// Re-propose, sync each connection in turn, then prune (§3.7). The thread log goes to
    /// `out`, summaries and notes to `err` (§6.9); failing to write them never fails the run.
    /// A rate limit stores `next_poll_at` and moves on. Any other error leaves its connection
    /// untouched, the remaining connections still sync, and the run fails at the end (§6.4).
    pub fn run(
        &self,
        connections: &[ConnectionId],
        full: bool,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> Result<()> {
        repropose(self.store, self.triage, self.owners)?;
        let mut failed: Option<anyhow::Error> = None;
        for conn in connections {
            let now = Timestamp::now();
            let Err(e) = self.connection(conn, full, now, out, err) else {
                continue;
            };
            let e = e.context(format!("syncing connection {}", conn.0));
            let Some(reset_at) = rate_limit(&e) else {
                // Only the first error is returned, so later ones are logged.
                match failed {
                    Some(_) => _ = writeln!(err, "error: {e:#}"),
                    None => failed = Some(e),
                }
                continue;
            };
            let until = reset_at.unwrap_or(now + RATE_LIMIT_WAIT);
            let state = self.store.poll_state(conn)?.unwrap_or_default();
            self.store.set_poll_state(
                conn,
                &PollState {
                    next_poll_at: Some(until),
                    ..state
                },
            )?;
            _ = writeln!(err, "{} {}: rate limited until {until}", secs(now), conn.0);
        }
        self.store.prune(Timestamp::now())?;
        failed.map_or(Ok(()), Err)
    }

    fn connection(
        &self,
        conn: &ConnectionId,
        full: bool,
        now: Timestamp,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> Result<()> {
        let state = self.store.poll_state(conn)?.unwrap_or_default();
        if !full && state.next_poll_at.is_some_and(|t| now < t - GATE_SLACK) {
            return Ok(());
        }
        let forge = self.forges.forge(conn)?;
        let cursor = if full {
            PollCursor::default()
        } else {
            state.cursor.clone()
        };
        let seed = state.seeded_at.is_none();
        let (threads, cursor, poll_interval) = match forge
            .poll_notifications(&cursor)
            .context("polling notifications")?
        {
            // Nothing new ends the connection's run (§6.2), auto writes included.
            Poll::NotModified { poll_interval } => {
                let next_poll_at = Some(after(now, poll_interval)?);
                return self.store.set_poll_state(
                    conn,
                    &PollState {
                        next_poll_at,
                        ..state
                    },
                );
            }
            Poll::Modified {
                threads,
                cursor,
                poll_interval,
            } => (threads, cursor, poll_interval),
        };
        let next = PollState {
            cursor,
            next_poll_at: Some(after(now, poll_interval)?),
            seeded_at: state.seeded_at.or(Some(now)),
            login: state.login,
        };
        let changed = self.store_changes(conn, forge, threads, next, full, now, err)?;
        // Straight after the commit: anything failing in between would lose the notification
        // for good, since the proposal is already stored.
        let notified = if seed { 0 } else { self.notify(&changed, err) };
        for c in &changed {
            _ = writeln!(out, "{}", line(c));
        }
        let auto = self.apply_auto(conn, err)?;
        if !changed.is_empty() || auto > 0 {
            _ = writeln!(
                err,
                "{} {}: {} threads ({}), {auto} auto, {notified} notified",
                secs(now),
                conn.0,
                changed.len(),
                tier_counts(&changed),
            );
        }
        Ok(())
    }

    /// Enrich and classify the threads with a new version, look up their failed runs, then
    /// store the mirror, the proposals and `next` in one transaction (§6.2–§6.4, §6.6). With
    /// `full`, unchanged threads are re-enriched too, but get no new proposal.
    #[allow(clippy::too_many_arguments)]
    fn store_changes(
        &self,
        conn: &ConnectionId,
        forge: &dyn Forge,
        threads: Vec<Thread>,
        mut next: PollState,
        full: bool,
        now: Timestamp,
        err: &mut dyn Write,
    ) -> Result<Vec<Changed<'a>>> {
        let mut new_version = Vec::with_capacity(threads.len());
        for t in &threads {
            let stored = self.store.thread(&key(conn, t))?;
            new_version.push(stored.is_none_or(|s| t.updated_at > s.updated_at));
        }
        let fresh: Vec<&Thread> = threads
            .iter()
            .zip(&new_version)
            .filter_map(|(t, &new)| new.then_some(t))
            .collect();
        let enrich: Vec<&Thread> = if full {
            threads.iter().collect()
        } else {
            fresh.clone()
        };
        if !enrich.is_empty() {
            next.login = Some(forge.current_user().context("reading the current user")?);
        }
        let me = next.login.clone().unwrap_or_default();

        let wanted: BTreeSet<(RepoName, u64)> = enrich
            .iter()
            .filter_map(|t| Some((t.repo.clone(), pull_number(t)?)))
            .collect();
        let pulls: HashMap<_, _> = fetch_pulls(forge, &wanted.into_iter().collect::<Vec<_>>())?
            .into_iter()
            .map(|(pr, facts)| {
                let facts = facts.unwrap_or_else(|e| {
                    _ = writeln!(
                        err,
                        "{} {}: {}#{}: {e}; classified without its facts",
                        secs(now),
                        conn.0,
                        pr.0.0,
                        pr.1
                    );
                    None
                });
                (pr, facts)
            })
            .collect();

        let mut owned = HashMap::new();
        let mut cache = Vec::new();
        let mut teams: Option<Vec<Team>> = None;
        let repos: BTreeSet<&RepoName> = fresh.iter().map(|t| &t.repo).collect();
        for repo in repos {
            let known = known_owned(self.store, self.triage, self.owners, conn, repo, Some(now))?;
            let verdict = match known {
                Some(o) => o,
                None => {
                    let teams = match &mut teams {
                        Some(t) => t,
                        None => teams.insert(
                            forge
                                .current_teams()
                                .context("reading the current user's teams")?,
                        ),
                    };
                    let v = match forge.codeowners(repo) {
                        Ok(codeowners) => owners::verdict(codeowners.as_deref(), teams, None),
                        Err(e @ ForgeError::Forbidden(_)) => {
                            _ = writeln!(
                                err,
                                "{} {}: {}: {e}; counted as not owned",
                                secs(now),
                                conn.0,
                                repo.0
                            );
                            owners::denied(&e)
                        }
                        Err(e) => {
                            return Err(e)
                                .with_context(|| format!("reading CODEOWNERS of {}", repo.0));
                        }
                    };
                    cache.push((
                        repo.clone(),
                        Ownership {
                            owned: v.owned,
                            why: v.why,
                            checked_at: now,
                        },
                    ));
                    v.owned
                }
            };
            owned.insert(repo.clone(), verdict);
        }

        let mut changed = Vec::with_capacity(fresh.len());
        for t in fresh {
            let pull = pull_number(t)
                .and_then(|n| pulls.get(&(t.repo.clone(), n)))
                .and_then(Option::as_ref);
            let rule = classify(self.triage, conn, t, pull, &me, owned[&t.repo])?;
            changed.push(Changed {
                thread: t.clone(),
                rule,
                url: pull.map_or_else(|| t.web_url.clone(), |p| p.web_url.clone()),
            });
        }

        let mut runs: Vec<(ThreadKey, Timestamp, Option<WorkflowRun>)> = Vec::new();
        for c in &mut changed {
            let keeps = c.rule.is_some_and(|r| r.action == Action::Keep);
            if c.thread.kind != SubjectKind::CheckSuite || !keeps {
                continue;
            }
            match forge.failed_workflow_run(&c.thread) {
                Ok(run) => {
                    if let Some(run) = &run {
                        c.url = run.web_url.clone();
                    }
                    runs.push((key(conn, &c.thread), c.thread.updated_at, run));
                }
                Err(e) => {
                    _ = writeln!(
                        err,
                        "{} {}: looking up the failed run of thread {}: {e:#}",
                        secs(now),
                        conn.0,
                        c.thread.id.0
                    );
                }
            }
        }

        let fp = fingerprint(self.triage, self.owners);
        self.store.write(|| {
            for t in &threads {
                self.store.upsert_thread(conn, t)?;
            }
            // Reads and dones made on the forge's website leave `updated_at` alone, so only a
            // listing of the whole inbox sees them (§6.2).
            if full {
                self.store.mark_unlisted_done(conn, &threads)?;
            }
            for ((repo, _), facts) in &pulls {
                if let Some(facts) = facts {
                    self.store.upsert_pull_facts(conn, repo, facts)?;
                }
            }
            for (repo, o) in &cache {
                self.store.cache_ownership(conn, repo, o)?;
            }
            for (key, updated_at, run) in &runs {
                self.store
                    .set_workflow_run(key, *updated_at, run.as_ref())?;
            }
            for c in &changed {
                let Some(r) = c.rule else { continue };
                self.store.propose(&NewProposal {
                    key: key(conn, &c.thread),
                    updated_at: c.thread.updated_at,
                    rule: r.name.clone(),
                    tier: r.tier,
                    action: r.action,
                    auto: r.auto,
                    fingerprint: fp.clone(),
                })?;
            }
            self.store.set_poll_state(conn, &next)
        })?;
        Ok(changed)
    }

    /// Apply every pending proposal of a rule that is `auto` now, not only this run's (§6.5).
    /// Returns the number applied; failures are logged and stay pending.
    fn apply_auto(&self, conn: &ConnectionId, err: &mut dyn Write) -> Result<usize> {
        let auto = |rule: &str| self.triage.rules.iter().any(|r| r.auto && r.name == rule);
        let pending: Vec<_> = self
            .store
            .pending_proposals()?
            .into_iter()
            .filter(|p| p.proposal.key.connection == *conn && auto(&p.proposal.rule))
            .collect();
        if pending.is_empty() {
            return Ok(0);
        }
        let names: Vec<String> = self.triage.rules.iter().map(|r| r.name.clone()).collect();
        let api = Api::new(self.store, &names, self.forges);
        let mut applied = 0;
        for p in pending {
            let version = ThreadVersion {
                key: p.proposal.key.clone(),
                updated_at: p.proposal.updated_at,
            };
            let report = api.act(&[version], p.proposal.action, Origin::Auto)?;
            for (key, outcome) in report.rows {
                match outcome {
                    Outcome::Applied => applied += 1,
                    Outcome::Failed(e) => {
                        _ = writeln!(
                            err,
                            "{}: auto rule {:?} could not {} thread {}: {e}",
                            conn.0,
                            p.proposal.rule,
                            p.proposal.action.as_str(),
                            key.thread.0
                        );
                    }
                    _ => {}
                }
            }
        }
        Ok(applied)
    }

    /// Run the sink for this run's `notify` proposals on unread threads (§6.7). Returns the
    /// number sent; failures are logged.
    fn notify(&self, changed: &[Changed], err: &mut dyn Write) -> usize {
        let Some(sink) = self.sink else {
            return 0;
        };
        let mut sent = 0;
        for c in changed {
            let Some(rule) = c.rule.filter(|r| r.tier == Tier::Notify) else {
                continue;
            };
            if !c.thread.unread {
                continue;
            }
            let notice = Notice {
                title: c.thread.title.clone(),
                repo: c.thread.repo.0.clone(),
                url: c.url.clone(),
                rule: rule.name.clone(),
                reason: c.thread.reason.clone(),
            };
            match sink.notify(&notice) {
                Ok(()) => sent += 1,
                Err(e) => {
                    _ = writeln!(
                        err,
                        "{}",
                        crate::clean(&format!("notifying thread {}: {e:#}", c.thread.id.0))
                    );
                    // A hung notifier would cost the full timeout again for every thread.
                    if e.is::<crate::sink::TimedOut>() {
                        _ = writeln!(err, "notifier timed out; no more notifications this run");
                        break;
                    }
                }
            }
        }
        sent
    }
}

fn key(conn: &ConnectionId, t: &Thread) -> ThreadKey {
    ThreadKey {
        connection: conn.clone(),
        thread: t.id.clone(),
    }
}

fn pull_number(t: &Thread) -> Option<u64> {
    (t.kind == SubjectKind::PullRequest)
        .then_some(t.number)
        .flatten()
}

/// Ownership from overrides, `owners.toml` or the cache (§7.1 steps 1–4); `None` when a live
/// lookup is needed. Cache entries count when fresh at `fresh_at`, or always without it.
fn known_owned(
    store: &Store,
    triage: &Triage,
    owners: &OwnersFile,
    conn: &ConnectionId,
    repo: &RepoName,
    fresh_at: Option<Timestamp>,
) -> Result<Option<bool>> {
    let cached = store
        .cached_ownership(conn, repo)?
        .filter(|o| fresh_at.is_none_or(|now| o.is_fresh(now)))
        .map(|o| o.owned);
    let generated = owners.get(conn, repo).map(|o| o.owned);
    Ok(owners::resolve(
        &repo.0,
        &triage.owned,
        &triage.not_owned,
        generated,
        cached,
    ))
}

/// The first matching rule; an error names the rule and the thread (§4.3).
fn classify<'t>(
    triage: &'t Triage,
    conn: &ConnectionId,
    t: &Thread,
    pull: Option<&PullFacts>,
    me: &str,
    owned: bool,
) -> Result<Option<&'t Rule>> {
    triage
        .classify(&Vars::new(t, pull, me, owned, &triage.bot_suffixes))
        .with_context(|| {
            format!(
                "classifying thread {} of {} ({}: {:?})",
                t.id.0, conn.0, t.repo.0, t.title
            )
        })
}

/// PR facts, up to [`PARALLEL_PULLS`] requests at a time (§6.3). A denied pull request comes back
/// as its [`ForgeError::Forbidden`] (§7.4); any other error fails the run.
#[allow(clippy::type_complexity)]
fn fetch_pulls(
    forge: &dyn Forge,
    wanted: &[(RepoName, u64)],
) -> Result<Vec<((RepoName, u64), Result<Option<PullFacts>, ForgeError>)>> {
    let mut out = Vec::with_capacity(wanted.len());
    for chunk in wanted.chunks(PARALLEL_PULLS) {
        let results: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|(repo, n)| s.spawn(move || forge.pull(repo, *n)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("pull request fetch panicked"))
                .collect()
        });
        for ((repo, n), result) in chunk.iter().zip(results) {
            let facts = match result {
                Err(e) if !matches!(e, ForgeError::Forbidden(_)) => {
                    return Err(e).with_context(|| format!("fetching pull request {}#{n}", repo.0));
                }
                facts => facts,
            };
            out.push(((repo.clone(), *n), facts));
        }
    }
    Ok(out)
}

/// The reset time of a rate limit anywhere in the error chain.
fn rate_limit(e: &anyhow::Error) -> Option<Option<Timestamp>> {
    e.chain()
        .find_map(|c| match c.downcast_ref::<ForgeError>() {
            Some(ForgeError::RateLimited { reset_at }) => Some(*reset_at),
            _ => None,
        })
}

fn after(now: Timestamp, wait: Duration) -> Result<Timestamp> {
    Ok(now + SignedDuration::try_from(wait)?)
}

fn secs(t: Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The log line of a changed thread (§6.9): tier, action, rule (`-` without a match),
/// repository, kind, reason, `*` when unread (`-` otherwise), title. Control characters in
/// forge text are dropped, so a title cannot send escape sequences to a terminal.
fn line(c: &Changed) -> String {
    let (tier, action, rule) = c.rule.map_or(("-", "-", "-"), |r| {
        (r.tier.as_str(), r.action.as_str(), r.name.as_str())
    });
    let t = &c.thread;
    let unread = if t.unread { "*" } else { "-" };
    crate::clean(&format!(
        "{tier} {action} {rule} {} {} {} {unread} {}",
        t.repo.0, t.kind, t.reason, t.title
    ))
}

/// `notify 1, list 2, none 1`: changed threads per tier, `none` for no match.
fn tier_counts(changed: &[Changed]) -> String {
    let mut counts: BTreeMap<(bool, Option<Tier>), usize> = BTreeMap::new();
    for c in changed {
        let tier = c.rule.map(|r| r.tier);
        *counts.entry((tier.is_none(), tier)).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|((_, tier), n)| format!("{} {n}", tier.map_or("none", Tier::as_str)))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::*;
    use crate::domain::{Actor, PullState, ThreadId};
    use crate::testing::{Call, FakeForge, thread};

    const RULES: &str = r#"
        [[rule]]
        name = "mention"
        when = 'reason == "mention"'
        tier = "notify"
        [[rule]]
        name = "ci"
        when = 'kind == "CheckSuite"'
        tier = "notify"
        [[rule]]
        name = "bots"
        when = 'bot'
        tier = "on-demand"
        auto = true
        [[rule]]
        name = "mine"
        when = 'owned'
        tier = "list"
    "#;

    #[derive(Default)]
    struct Recorder(RefCell<Vec<Notice>>, std::cell::Cell<bool>);

    impl Sink for Recorder {
        fn notify(&self, n: &Notice) -> Result<()> {
            self.0.borrow_mut().push(n.clone());
            if self.1.get() {
                return Err(crate::sink::TimedOut("notifier hung".into()).into());
            }
            Ok(())
        }
    }

    struct Env {
        store: Store,
        triage: Triage,
        owners: OwnersFile,
        forge: FakeForge,
        sink: Recorder,
    }

    impl Env {
        fn new(rules: &str) -> Self {
            Self {
                store: Store::open_in_memory().unwrap(),
                triage: Triage::parse(rules).unwrap(),
                owners: OwnersFile::default(),
                forge: {
                    let mut forge = FakeForge::default();
                    forge.user = "alice".into();
                    forge
                },
                sink: Recorder::default(),
            }
        }

        /// One run over `github`; returns stdout and stderr.
        fn sync(&self, full: bool) -> Result<(String, String)> {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            self.run(&[gh()], full, &mut out, &mut err)?;
            Ok((String::from_utf8(out)?, String::from_utf8(err)?))
        }

        fn run(
            &self,
            connections: &[ConnectionId],
            full: bool,
            out: &mut dyn Write,
            err: &mut dyn Write,
        ) -> Result<()> {
            Syncer {
                store: &self.store,
                triage: &self.triage,
                owners: &self.owners,
                forges: &self.forge,
                sink: Some(&self.sink),
            }
            .run(connections, full, out, err)
        }

        fn modified(&self, threads: Vec<Thread>) {
            self.forge.push_poll(Ok(Poll::Modified {
                threads,
                cursor: PollCursor {
                    last_modified: Some("lm".into()),
                    since: None,
                },
                poll_interval: Duration::ZERO,
            }));
        }

        /// `thread_id rule status`, one per proposal, in id order.
        fn proposals(&self) -> Vec<String> {
            rows(
                &self.store,
                "SELECT thread_id || ' ' || rule || ' ' || status FROM proposals ORDER BY id",
            )
        }

        fn notices(&self) -> Vec<String> {
            self.sink
                .0
                .borrow()
                .iter()
                .map(|n| format!("{} {} {}", n.rule, n.title, n.url))
                .collect()
        }
    }

    fn gh() -> ConnectionId {
        ConnectionId("github".into())
    }

    fn rows(store: &Store, sql: &str) -> Vec<String> {
        let mut stmt = store.conn().prepare(sql).unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn mention(id: &str, hour: u32) -> Thread {
        Thread {
            reason: "mention".into(),
            updated_at: format!("2026-12-10T{hour:02}:00:00Z").parse().unwrap(),
            ..thread(id)
        }
    }

    #[test]
    fn seed_run_is_silent_then_new_notify_fires_once() {
        let env = Env::new(RULES);
        env.modified(vec![mention("1", 9), thread("2")]);
        let (out, err) = env.sync(false).unwrap();
        assert_eq!(
            out,
            "notify keep mention example/repo PullRequest mention * Thread 1\n\
             - - - example/repo PullRequest review_requested * Thread 2\n"
        );
        assert!(
            err.contains("github: 2 threads (notify 1, none 1), 0 auto, 0 notified"),
            "{err}"
        );
        assert!(env.notices().is_empty(), "seed run notified");
        assert_eq!(env.proposals(), ["1 mention pending"]);
        let state = env.store.poll_state(&gh()).unwrap().unwrap();
        assert!(state.seeded_at.is_some());
        assert_eq!(state.login.as_deref(), Some("alice"));
        assert_eq!(state.cursor.last_modified.as_deref(), Some("lm"));

        // A new mention, the old one unchanged, and a read mention: one notice.
        env.modified(vec![
            mention("1", 9),
            mention("3", 10),
            Thread {
                unread: false,
                ..mention("4", 10)
            },
        ]);
        let (out, _) = env.sync(false).unwrap();
        assert_eq!(out.lines().count(), 2, "{out}");
        assert_eq!(
            env.notices(),
            ["mention Thread 3 https://github.com/example/repo/pull/1"]
        );
        // Unchanged next poll: no new notice.
        env.sync(false).unwrap();
        assert_eq!(env.notices().len(), 1);
    }

    #[test]
    fn update_supersedes_and_clears_done() {
        let env = Env::new(RULES);
        env.modified(vec![mention("1", 9)]);
        env.sync(false).unwrap();
        let names = ["mention".to_owned()];
        let api = Api::new(&env.store, &names, &env.forge);
        let version = ThreadVersion {
            key: key(&gh(), &mention("1", 9)),
            updated_at: mention("1", 9).updated_at,
        };
        api.act(&[version], Action::Done, Origin::Inbox).unwrap();
        assert_eq!(env.proposals(), ["1 mention decided"]);

        env.modified(vec![mention("1", 10)]);
        env.sync(false).unwrap();
        assert_eq!(env.proposals(), ["1 mention decided", "1 mention pending"]);
        assert_eq!(
            rows(
                &env.store,
                "SELECT done || ' ' || attention FROM thread_view"
            ),
            ["0 1"]
        );
        assert_eq!(env.notices().len(), 1, "the new version notifies");
    }

    #[test]
    fn rule_error_writes_and_notifies_nothing() {
        let rules = format!(
            "{RULES}\n[[rule]]\nname = \"broken\"\nwhen = 'reason == \"x\" || 1'\ntier = \"list\""
        );
        let env = Env::new(&rules);
        env.modified(vec![]);
        env.sync(false).unwrap();
        let before = env.store.poll_state(&gh()).unwrap();
        env.modified(vec![mention("1", 9), thread("2")]);
        let e = env.sync(false).unwrap_err();
        let msg = format!("{e:#}");
        assert!(
            msg.contains("thread 2") && msg.contains("rule \"broken\""),
            "{msg}"
        );
        assert!(env.proposals().is_empty());
        assert!(rows(&env.store, "SELECT thread_id FROM threads").is_empty());
        assert_eq!(env.store.poll_state(&gh()).unwrap(), before);
        assert!(env.notices().is_empty());
    }

    #[test]
    fn auto_rule_applies_and_audits() {
        let mut env = Env::new(RULES);
        let bot = PullFacts {
            number: 1,
            author: Actor {
                login: "renovate[bot]".into(),
                bot: true,
            },
            state: PullState::Open,
            draft: false,
            requested_reviewers: vec![],
            requested_teams: vec![],
            web_url: "https://github.com/example/repo/pull/1".into(),
        };
        env.forge
            .pulls
            .insert((RepoName("example/repo".into()), 1), bot);
        env.forge.fail(
            Call::MarkDone(ThreadId("2".into())),
            ForgeError::Other(anyhow::anyhow!("boom")),
        );
        env.modified(vec![thread("1"), thread("2")]);
        let (_, err) = env.sync(false).unwrap();
        assert!(err.contains("1 auto"), "{err}");
        assert!(err.contains("could not done thread 2: boom"), "{err}");
        assert_eq!(env.proposals(), ["1 bots decided", "2 bots pending"]);
        assert_eq!(
            rows(
                &env.store,
                "SELECT thread_id || ' ' || action || ' ' || origin || ' ' || result \
                 FROM audit_log ORDER BY id"
            ),
            ["1 done auto ok", "2 done auto boom"]
        );
        // A 304 ends the run without auto writes; the next modified poll (past the 304's gate)
        // retries the failed one.
        let writes = env.forge.writes().len();
        env.sync(false).unwrap();
        assert_eq!(env.forge.writes().len(), writes, "auto write after a 304");
        env.modified(vec![]);
        env.sync(true).unwrap();
        assert_eq!(env.proposals(), ["1 bots decided", "2 bots decided"]);
    }

    #[test]
    fn not_modified_costs_one_call_and_gate_skips() {
        let env = Env::new(RULES);
        env.forge.push_poll(Ok(Poll::NotModified {
            poll_interval: Duration::from_secs(3600),
        }));
        let (out, err) = env.sync(false).unwrap();
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
        assert_eq!(
            env.forge.calls(),
            [Call::PollNotifications(PollCursor::default())]
        );
        let next = env.store.poll_state(&gh()).unwrap().unwrap().next_poll_at;
        assert!(next.unwrap() > Timestamp::now() + SignedDuration::from_mins(59));
        // Gated: no forge call. `--full` ignores the gate and polls from an empty cursor.
        env.sync(false).unwrap();
        assert_eq!(env.forge.calls().len(), 1);
        env.sync(true).unwrap();
        assert_eq!(env.forge.calls().len(), 2);
    }

    #[test]
    fn rate_limit_stores_reset_and_succeeds() {
        let env = Env::new(RULES);
        let reset: Timestamp = "2030-01-01T00:00:00Z".parse().unwrap();
        env.forge.fail(
            Call::CurrentUser,
            ForgeError::RateLimited {
                reset_at: Some(reset),
            },
        );
        env.modified(vec![mention("1", 9)]);
        let (out, err) = env.sync(false).unwrap();
        assert_eq!(out, "");
        assert!(
            err.contains("rate limited until 2030-01-01T00:00:00Z"),
            "{err}"
        );
        let state = env.store.poll_state(&gh()).unwrap().unwrap();
        assert_eq!(state.next_poll_at, Some(reset));
        assert_eq!(state.cursor, PollCursor::default(), "cursor stays");
        assert!(env.proposals().is_empty());
    }

    #[test]
    fn a_notifier_timeout_stops_notifying_for_the_run() {
        let env = Env::new(RULES);
        env.modified(vec![mention("1", 9)]);
        env.sync(false).unwrap();
        env.sink.1.set(true);
        env.modified(vec![mention("1", 9), mention("2", 10), mention("3", 10)]);
        let (_, err) = env.sync(false).unwrap();
        assert_eq!(
            env.notices().len(),
            1,
            "second notifier call after a timeout"
        );
        assert!(err.contains("notifier hung"), "{err}");
        assert!(err.contains("no more notifications this run"), "{err}");
    }

    #[test]
    fn reproposal_follows_rules_and_owners_without_notifying() {
        let foreign = "\n[[rule]]\nname = \"foreign\"\nwhen = '!owned'\ntier = \"digest\"\n";
        let mut env = Env::new(&format!("{RULES}{foreign}"));
        env.modified(vec![]);
        env.sync(false).unwrap();
        env.modified(vec![thread("1"), mention("2", 9)]);
        env.sync(false).unwrap();
        assert_eq!(env.proposals(), ["1 foreign pending", "2 mention pending"]);
        assert_eq!(env.notices().len(), 1);
        let calls = env.forge.calls().len();

        // owners.toml now owns the repository: thread 1 moves to `mine`, thread 2 stays.
        let owned = owners::Ownership {
            owned: true,
            why: "test".into(),
        };
        let repos = BTreeMap::from([("example/repo".to_owned(), owned)]);
        env.owners.0.insert(gh(), repos);
        env.sync(false).unwrap();
        assert_eq!(
            env.proposals(),
            [
                "1 foreign superseded",
                "2 mention pending",
                "1 mine pending"
            ]
        );
        let fp = fingerprint(&env.triage, &env.owners);
        let pending_fp = "SELECT fingerprint FROM proposals WHERE status = 'pending'";
        assert_eq!(rows(&env.store, pending_fp), [fp.clone(), fp]);

        // A rule error aborts re-proposal before anything is written.
        let broken = "\n[[rule]]\nname = \"broken\"\nwhen = '1'\ntier = \"list\"\n";
        env.triage = Triage::parse(&format!("{broken}{RULES}")).unwrap();
        let e = env.sync(false).unwrap_err();
        assert!(format!("{e:#}").contains("rule \"broken\""), "{e:#}");
        assert_eq!(env.proposals().len(), 3);

        // Renaming `mention` re-proposes thread 2 only.
        env.triage = Triage::parse(&RULES.replace("\"mention\"\n", "\"talk\"\n")).unwrap();
        env.sync(false).unwrap();
        assert_eq!(
            env.proposals(),
            [
                "1 foreign superseded",
                "2 mention superseded",
                "1 mine pending",
                "2 talk pending"
            ]
        );
        assert_eq!(env.notices().len(), 1, "re-proposal never notifies");
        assert!(
            env.forge.calls()[calls..]
                .iter()
                .all(|c| matches!(c, Call::PollNotifications(_))),
            "re-proposal made forge calls"
        );
    }

    #[test]
    fn fingerprint_covers_owners_verdicts_only() {
        let triage = Triage::parse(RULES).unwrap();
        let mut owners = OwnersFile::default();
        let base = fingerprint(&triage, &owners);
        let entry = |owned, why: &str| {
            BTreeMap::from([(
                "example/repo".to_owned(),
                owners::Ownership {
                    owned,
                    why: why.into(),
                },
            )])
        };
        owners.0.insert(gh(), entry(true, "a"));
        let owned = fingerprint(&triage, &owners);
        assert_ne!(base, owned);
        owners.0.insert(gh(), entry(true, "b"));
        assert_eq!(fingerprint(&triage, &owners), owned, "why is not a verdict");
        owners.0.insert(gh(), entry(false, "b"));
        assert_ne!(fingerprint(&triage, &owners), owned);
    }

    #[test]
    fn ci_link_and_live_ownership_cached() {
        let mut env = Env::new(RULES);
        let run = WorkflowRun {
            id: 5,
            name: "CI".into(),
            branch: "main".into(),
            web_url: "https://github.com/example/repo/actions/runs/5".into(),
            updated_at: "2026-12-10T08:59:00Z".parse().unwrap(),
        };
        env.forge.runs.insert(ThreadId("1".into()), run);
        env.forge.codeowners.insert(
            RepoName("example/repo".into()),
            "* @octo-org/platform\n".into(),
        );
        env.forge.teams = vec![Team {
            org: "octo-org".into(),
            slug: "platform".into(),
        }];
        env.modified(vec![]);
        env.sync(false).unwrap();
        let ci = Thread {
            kind: SubjectKind::CheckSuite,
            number: None,
            title: "CI workflow run failed for main branch".into(),
            web_url: "https://github.com/example/repo/actions".into(),
            ..thread("1")
        };
        env.modified(vec![ci, thread("2")]);
        env.sync(false).unwrap();
        assert_eq!(
            env.notices(),
            ["ci CI workflow run failed for main branch \
                 https://github.com/example/repo/actions/runs/5"]
        );
        assert_eq!(env.proposals(), ["1 ci pending", "2 mine pending"]);
        let cached = env
            .store
            .cached_ownership(&gh(), &RepoName("example/repo".into()))
            .unwrap()
            .unwrap();
        assert!(cached.owned);
        // A fresh cache entry spares the next lookup.
        env.modified(vec![thread("3")]);
        env.sync(false).unwrap();
        let lookups = env
            .forge
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Codeowners(_) | Call::CurrentTeams))
            .count();
        assert_eq!(lookups, 2);
    }

    #[test]
    fn a_denied_repository_degrades_instead_of_failing_the_run() {
        let env = Env::new(RULES);
        env.modified(vec![]);
        env.sync(false).unwrap();
        let repo = RepoName("example/repo".into());
        let denied = || ForgeError::Forbidden("HTTP 403".into());
        env.forge.fail(Call::Codeowners(repo.clone()), denied());
        env.forge.fail(Call::Pull(repo.clone(), 1), denied());
        env.modified(vec![mention("1", 9)]);
        let (_, err) = env.sync(false).unwrap();
        assert!(err.contains("example/repo#1: forge denied access"), "{err}");
        assert!(err.contains("counted as not owned"), "{err}");
        assert_eq!(env.proposals(), ["1 mention pending"]);
        let cached = env.store.cached_ownership(&gh(), &repo).unwrap().unwrap();
        assert!(!cached.owned && cached.why.starts_with("unreadable: "));

        // Rejected credentials still fail the run and store nothing.
        let other = RepoName("example/other".into());
        env.forge.fail(
            Call::Codeowners(other.clone()),
            ForgeError::Unauthorized("HTTP 401".into()),
        );
        env.modified(vec![Thread {
            repo: other,
            ..mention("2", 9)
        }]);
        assert!(env.sync(false).is_err());
        assert_eq!(env.proposals(), ["1 mention pending"]);
    }

    /// A log destination that is gone, as stdout is under a closed pipe.
    struct BrokenPipe;

    impl Write for BrokenPipe {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn broken_log_loses_no_notification() {
        let env = Env::new(RULES);
        env.modified(vec![]);
        env.sync(false).unwrap();
        env.modified(vec![mention("1", 9)]);
        env.run(&[gh()], false, &mut BrokenPipe, &mut BrokenPipe)
            .unwrap();
        assert_eq!(env.notices().len(), 1);
        assert_eq!(env.proposals(), ["1 mention pending"]);
    }

    #[test]
    fn rule_error_on_one_connection_spares_the_others() {
        let broken = "[[rule]]\nname = \"broken\"\nwhen = 'title == \"boom\" ? 1 : false'\ntier = \"list\"\n";
        let env = Env::new(&format!("{broken}{RULES}"));
        let conns = ["a", "b", "c"].map(|c| ConnectionId(c.into()));
        let boom = Thread {
            title: "boom".into(),
            ..thread("2")
        };
        env.modified(vec![mention("1", 9)]);
        env.modified(vec![boom]);
        env.modified(vec![mention("3", 9)]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let e = env.run(&conns, false, &mut out, &mut err).unwrap_err();
        let msg = format!("{e:#}");
        assert!(
            msg.contains("connection b") && msg.contains("thread 2") && msg.contains("\"broken\""),
            "{msg}"
        );
        let seeded = "SELECT connection FROM poll_state WHERE seeded_at IS NOT NULL ORDER BY 1";
        assert_eq!(rows(&env.store, seeded), ["a", "c"]);
        assert_eq!(
            rows(&env.store, "SELECT thread_id FROM threads ORDER BY 1"),
            ["1", "3"]
        );
    }

    #[test]
    fn log_line_drops_control_characters() {
        let env = Env::new(RULES);
        env.modified(vec![Thread {
            title: "evil\x1b]8;;https://x\x07title\u{202E}\n".into(),
            ..mention("1", 9)
        }]);
        let (out, _) = env.sync(false).unwrap();
        assert_eq!(
            out,
            "notify keep mention example/repo PullRequest mention * evil]8;;https://xtitle\n"
        );
    }
    #[test]
    fn full_poll_marks_threads_gone_from_the_inbox_done() {
        let env = Env::new(RULES);
        env.modified(vec![mention("1", 9), mention("2", 9)]);
        env.sync(false).unwrap();
        // Thread 1 read on the website, thread 2 marked done there: same `updated_at`.
        env.modified(vec![Thread {
            unread: false,
            ..mention("1", 9)
        }]);
        env.sync(true).unwrap();
        assert_eq!(
            rows(
                &env.store,
                "SELECT thread_id || ' ' || unread || done || attention FROM thread_view ORDER BY thread_id"
            ),
            ["1 000", "2 110"]
        );
    }

    #[test]
    fn a_failing_sync_notifies_once_until_it_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Recorder::default();
        let mut err = Vec::new();
        let failed: Result<()> = Err(anyhow::anyhow!("rule broken"));
        for result in [&failed, &failed, &Ok(()), &failed] {
            report_failure(dir.path(), Some(&sink), result, &mut err);
        }
        let titles: Vec<String> = sink.0.borrow().iter().map(|n| n.title.clone()).collect();
        assert_eq!(titles, ["pult sync is failing: rule broken"; 2]);
        assert!(dir.path().join("sync.failed").exists());
        assert!(err.is_empty());
    }

    #[test]
    fn lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let held = lock(dir.path()).unwrap();
        assert!(held.is_some());
        assert!(lock(dir.path()).unwrap().is_none());
        drop(held);
        assert!(lock(dir.path()).unwrap().is_some());
    }
}
