//! The command/query API (docs/architecture.md §4): the only way hosts read triage state or
//! change it. Queries read the store only; commands write through a [`Forge`], then record the
//! audit entry, the mirror change and the decision in one transaction per row.

use std::cmp::Reverse;

use anyhow::{Context, Result};
use jiff::Timestamp;

use crate::domain::{Action, ConnectionId, RepoName, Thread, Tier};
use crate::forge::Forge;
use crate::owners;
use crate::store::{AuditEntry, Override, Proposal, ProposalStatus, Store};

pub use crate::store::{AttentionItem, Origin, ProposalRow, ThreadKey};

/// A thread at the version a host showed or a proposal was made for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadVersion {
    /// The thread.
    pub key: ThreadKey,
    /// Its `updated_at` as shown.
    pub updated_at: Timestamp,
}

impl AttentionItem {
    /// The item's thread at the version listed, for [`Api::act`].
    pub fn version(&self) -> ThreadVersion {
        ThreadVersion {
            key: ThreadKey {
                connection: self.connection.clone(),
                thread: self.thread_id.clone(),
            },
            updated_at: self.updated_at,
        }
    }
}

/// Hands out the `Forge` of a connection. Implementations build a forge, resolving its secret,
/// on first use, so queries never resolve a secret (spec §2.3).
pub trait ForgeProvider {
    /// The forge of `connection`.
    fn forge(&self, connection: &ConnectionId) -> Result<&dyn Forge>;
}

/// Narrows the pending proposals (spec §8.1). Empty lists keep everything.
#[derive(Debug, Clone, Default)]
pub struct ProposalFilter {
    /// Rule names.
    pub rules: Vec<String>,
    /// Tiers.
    pub tiers: Vec<Tier>,
    /// `owner/repo` or `owner/*` patterns, case-insensitive.
    pub repos: Vec<String>,
    /// Connections.
    pub connections: Vec<ConnectionId>,
    /// At most this many rows per batch; the rule's remaining proposals form its next batch.
    pub limit: Option<usize>,
}

/// Narrows the attention items (spec §9.4). Empty lists keep everything.
#[derive(Debug, Clone, Default)]
pub struct InboxFilter {
    /// Tiers; `None` selects threads no rule matched.
    pub tiers: Vec<Option<Tier>>,
    /// `owner/repo` or `owner/*` patterns, case-insensitive.
    pub repos: Vec<String>,
    /// Connections.
    pub connections: Vec<ConnectionId>,
    /// At most this many items.
    pub limit: Option<usize>,
}

/// Pending proposals of one rule (spec §8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// The rule.
    pub rule: String,
    /// Pending proposals of the rule after filters, across all its batches.
    pub pending: usize,
    /// The rows, newest first.
    pub rows: Vec<ProposalRow>,
}

/// The rows of a batch exactly as shown, with the user's edits (spec §8.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSnapshot {
    /// Rows in table order.
    pub rows: Vec<SnapshotRow>,
}

/// One shown row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    /// The proposal shown.
    pub proposal_id: i64,
    /// The action to perform: the proposed one, or the user's change.
    pub action: Action,
    /// Excluded by the user: no write, recorded as an override.
    pub excluded: bool,
}

impl From<&Batch> for BatchSnapshot {
    /// The batch as proposed, without edits.
    fn from(batch: &Batch) -> Self {
        Self {
            rows: batch
                .rows
                .iter()
                .map(|r| SnapshotRow {
                    proposal_id: r.proposal_id,
                    action: r.action,
                    excluded: false,
                })
                .collect(),
        }
    }
}

/// What happened to one row of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Performed as proposed (or, without a proposal, as asked).
    Applied,
    /// Performed with an action other than the proposed one.
    Overridden,
    /// Excluded: decision recorded, no write.
    Excluded,
    /// Left alone: the proposal is no longer pending, or the thread is not mirrored at the given
    /// version.
    Skipped,
    /// Written to the forge, but meanwhile the thread got a newer version or its proposal was
    /// superseded: the write is in the audit log, no decision was recorded.
    Stale,
    /// The forge write, or recording it, failed; the proposal stays pending.
    Failed(String),
}

/// Result of [`Api::apply_batch`], one entry per snapshot row in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    /// Proposal id and outcome.
    pub rows: Vec<(i64, Outcome)>,
}

/// Result of [`Api::act`], one entry per thread in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActReport {
    /// Thread and outcome.
    pub rows: Vec<(ThreadKey, Outcome)>,
}

/// The API over one store.
pub struct Api<'a> {
    store: &'a Store,
    rules: &'a [String],
    forges: &'a dyn ForgeProvider,
}

impl<'a> Api<'a> {
    /// `rules` are the rule names in `triage.toml` order; they order the batches.
    pub fn new(store: &'a Store, rules: &'a [String], forges: &'a dyn ForgeProvider) -> Self {
        Self {
            store,
            rules,
            forges,
        }
    }

    /// Pending proposals after filters, in batch order (spec §8.1, §8.6).
    pub fn pending(&self, filter: &ProposalFilter) -> Result<Vec<ProposalRow>> {
        Ok(self
            .batches(filter)?
            .into_iter()
            .flat_map(|b| b.rows)
            .collect())
    }

    /// Pending proposals grouped into batches: rules in `triage.toml` order, then rules no
    /// longer configured by name; rows newest first; `limit` splits a rule's rows (spec §8.1).
    pub fn batches(&self, filter: &ProposalFilter) -> Result<Vec<Batch>> {
        let mut rows: Vec<ProposalRow> = self
            .store
            .pending_rows()?
            .into_iter()
            .filter(|r| {
                keeps(&filter.rules, &r.rule)
                    && keeps(&filter.tiers, &r.tier)
                    && keeps(&filter.connections, &r.connection)
                    && keeps_repo(&filter.repos, &r.repo)
            })
            .collect();
        let rank = |rule: &str| self.rules.iter().position(|r| r == rule);
        rows.sort_by_cached_key(|r| {
            (
                rank(&r.rule).unwrap_or(usize::MAX),
                r.rule.clone(),
                Reverse(r.updated_at),
                r.proposal_id,
            )
        });
        let mut batches = Vec::new();
        for group in rows.chunk_by(|a, b| a.rule == b.rule) {
            for chunk in group.chunks(filter.limit.unwrap_or(group.len()).max(1)) {
                batches.push(Batch {
                    rule: group[0].rule.clone(),
                    pending: group.len(),
                    rows: chunk.to_vec(),
                });
            }
        }
        Ok(batches)
    }

    /// Attention items after filters: by tier, threads without one last, then newest first
    /// (spec §9.1, §9.2).
    pub fn attention(&self, filter: &InboxFilter) -> Result<Vec<AttentionItem>> {
        let mut items: Vec<AttentionItem> = self
            .store
            .attention_items()?
            .into_iter()
            .filter(|i| {
                keeps(&filter.tiers, &i.tier)
                    && keeps(&filter.connections, &i.connection)
                    && keeps_repo(&filter.repos, &i.repo)
            })
            .collect();
        items.sort_by_key(|i| (i.tier.is_none(), i.tier, Reverse(i.updated_at)));
        if let Some(limit) = filter.limit {
            items.truncate(limit);
        }
        Ok(items)
    }

    /// Apply exactly the snapshot's rows, in order (spec §8.4). A proposal no longer pending is
    /// skipped; a failed write leaves its proposal pending and the other rows go on.
    pub fn apply_batch(&self, snapshot: &BatchSnapshot, origin: Origin) -> Result<ApplyReport> {
        let mut rows = Vec::new();
        for row in &snapshot.rows {
            let outcome = match self.store.proposal(row.proposal_id)? {
                Some(p) if p.status == ProposalStatus::Pending => {
                    let key = p.proposal.key.clone();
                    let thread = self
                        .store
                        .thread(&key)?
                        .with_context(|| format!("thread {} is not mirrored", key.thread.0))?;
                    // A sync may have mirrored a newer version since the proposal was read.
                    if thread.updated_at != p.proposal.updated_at {
                        rows.push((row.proposal_id, Outcome::Skipped));
                        continue;
                    }
                    self.perform(&key, &thread, Some(&p), row.action, row.excluded, origin)
                }
                _ => Outcome::Skipped,
            };
            rows.push((row.proposal_id, outcome));
        }
        Ok(ApplyReport { rows })
    }

    /// Perform `action` on thread versions (inbox `d`/`r`, spec §9.3; `auto` rules, §6.5). A
    /// thread whose mirror holds another version than the one given is skipped, so a write never
    /// lands on activity the user has not seen. A thread's pending proposal is decided too:
    /// confirmed when the action is the proposed one, an override otherwise.
    pub fn act(
        &self,
        threads: &[ThreadVersion],
        action: Action,
        origin: Origin,
    ) -> Result<ActReport> {
        let mut rows = Vec::new();
        for version in threads {
            let key = &version.key;
            let outcome = match self.store.thread(key)? {
                Some(thread) if thread.updated_at == version.updated_at => {
                    let proposal = self.store.pending_proposal(key)?;
                    let already = match action {
                        Action::Keep => false,
                        Action::Read => !thread.unread,
                        Action::Done => self.store.is_done(key)?,
                    };
                    // With a pending proposal there is still a decision to record (an `auto`
                    // `read` rule on a thread read elsewhere); without one, acting again would
                    // only repeat the forge write and its audit entry.
                    if already && proposal.is_none() {
                        Outcome::Skipped
                    } else {
                        self.perform(key, &thread, proposal.as_ref(), action, false, origin)
                    }
                }
                _ => Outcome::Skipped,
            };
            rows.push((key.clone(), outcome));
        }
        Ok(ActReport { rows })
    }

    /// Write through the forge when needed, then record audit entry, mirror change and decision
    /// in one transaction. Never fails: after a forge write, losing the rest of the batch to a
    /// store error would hide writes that happened, so store errors become `Failed` rows.
    fn perform(
        &self,
        key: &ThreadKey,
        thread: &Thread,
        proposal: Option<&Proposal>,
        action: Action,
        excluded: bool,
        origin: Origin,
    ) -> Outcome {
        let write = !excluded
            && match action {
                Action::Keep => false,
                Action::Read => thread.unread,
                Action::Done => true,
            };
        let audit = |result: &str| {
            self.store.audit(&AuditEntry {
                key,
                thread,
                action,
                origin,
                rule: proposal.map(|p| p.proposal.rule.as_str()),
                result,
            })
        };
        if write {
            let forge = match self.forges.forge(&key.connection) {
                Ok(forge) => forge,
                Err(e) => return Outcome::Failed(format!("{e:#}")),
            };
            let written = match action {
                Action::Read => forge.mark_read(&key.thread),
                _ => forge.mark_done(&key.thread),
            };
            if let Err(e) = written {
                let mut message = format!("{e:#}");
                if let Err(e) = audit(&message).or_else(|_| audit(&message)) {
                    message = format!("{message}; recording it in the audit log failed: {e:#}");
                }
                return Outcome::Failed(message);
            }
        }
        let override_ = if excluded {
            Some(Override::Excluded)
        } else if proposal.is_some_and(|p| p.proposal.action != action) {
            Some(Override::Changed)
        } else {
            None
        };
        let final_action = if excluded { Action::Keep } else { action };
        let unrecorded = if write {
            Outcome::Stale
        } else {
            Outcome::Skipped
        };
        let record = || {
            self.store.write(|| {
                if write {
                    audit("ok")?;
                }
                let current = self.store.thread(key)?.map(|t| t.updated_at);
                if current != Some(thread.updated_at) {
                    return Ok(unrecorded.clone());
                }
                if write {
                    self.store.record_write(key, thread.updated_at, action)?;
                }
                let Some(p) = proposal else {
                    return Ok(Outcome::Applied);
                };
                if !self
                    .store
                    .decide(p, thread, final_action, override_, origin)?
                {
                    return Ok(unrecorded.clone());
                }
                Ok(match override_ {
                    None => Outcome::Applied,
                    Some(Override::Changed) => Outcome::Overridden,
                    Some(Override::Excluded) => Outcome::Excluded,
                })
            })
        };
        record().or_else(|_| record()).unwrap_or_else(|e| {
            Outcome::Failed(if write {
                format!("the forge write succeeded, but recording it failed: {e:#}")
            } else {
                format!("recording the decision failed: {e:#}")
            })
        })
    }
}

fn keeps<T: PartialEq>(wanted: &[T], value: &T) -> bool {
    wanted.is_empty() || wanted.contains(value)
}

fn keeps_repo(patterns: &[String], repo: &RepoName) -> bool {
    patterns.is_empty() || patterns.iter().any(|p| owners::matches(p, &repo.0))
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::*;
    use crate::domain::{RepoName, ThreadId};
    use crate::forge::ForgeError;
    use crate::store::NewProposal;
    use crate::testing::{Call, FakeForge, thread};

    fn gh() -> ConnectionId {
        ConnectionId("github".into())
    }

    fn key(id: &str) -> ThreadKey {
        ThreadKey {
            connection: gh(),
            thread: ThreadId(id.into()),
        }
    }

    /// A thread at the `thread()` fixture's version.
    fn ver(id: &str) -> ThreadVersion {
        ThreadVersion {
            key: key(id),
            updated_at: at(9),
        }
    }

    fn at(hour: u32) -> Timestamp {
        format!("2026-12-10T{hour:02}:00:00Z").parse().unwrap()
    }

    /// Mirror `t` and propose `rule`'s verdict for it.
    fn seed(store: &Store, t: &Thread, rule: &str, tier: Tier, action: Action) -> i64 {
        store.upsert_thread(&gh(), t).unwrap();
        store
            .propose(&NewProposal {
                key: ThreadKey {
                    connection: gh(),
                    thread: t.id.clone(),
                },
                updated_at: t.updated_at,
                rule: rule.into(),
                tier,
                action,
                auto: false,
                fingerprint: "fp1".into(),
            })
            .unwrap()
    }

    fn rows(store: &Store, sql: &str) -> Vec<String> {
        let mut stmt = store.conn().prepare(sql).unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn ids(rows: &[ProposalRow]) -> Vec<&str> {
        rows.iter().map(|r| r.thread_id.0.as_str()).collect()
    }

    #[test]
    fn batches_order_filter_and_split() {
        let store = Store::open_in_memory().unwrap();
        let t = |id: &str, hour, repo: &str| Thread {
            updated_at: at(hour),
            repo: RepoName(repo.into()),
            ..thread(id)
        };
        seed(
            &store,
            &t("m-old", 9, "alice/x"),
            "mention",
            Tier::Notify,
            Action::Keep,
        );
        seed(
            &store,
            &t("m-new", 10, "alice/y"),
            "mention",
            Tier::Notify,
            Action::Keep,
        );
        seed(
            &store,
            &t("b", 8, "octo-org/api"),
            "bots",
            Tier::OnDemand,
            Action::Done,
        );
        seed(
            &store,
            &t("z", 8, "alice/x"),
            "zz-removed",
            Tier::List,
            Action::Read,
        );
        seed(
            &store,
            &t("a", 8, "alice/x"),
            "aa-removed",
            Tier::List,
            Action::Read,
        );
        let rules = ["mention".to_owned(), "bots".to_owned()];
        let fake = FakeForge::default();
        let api = Api::new(&store, &rules, &fake);

        let batches = api.batches(&ProposalFilter::default()).unwrap();
        let shape: Vec<(&str, usize, Vec<&str>)> = batches
            .iter()
            .map(|b| (b.rule.as_str(), b.pending, ids(&b.rows)))
            .collect();
        assert_eq!(
            shape,
            [
                ("mention", 2, vec!["m-new", "m-old"]),
                ("bots", 1, vec!["b"]),
                ("aa-removed", 1, vec!["a"]),
                ("zz-removed", 1, vec!["z"]),
            ]
        );
        let all = api.pending(&ProposalFilter::default()).unwrap();
        assert_eq!(ids(&all), ["m-new", "m-old", "b", "a", "z"]);

        let limited = ProposalFilter {
            limit: Some(1),
            ..Default::default()
        };
        let split = api.batches(&limited).unwrap();
        assert_eq!(split.len(), 5);
        assert_eq!((split[0].pending, ids(&split[0].rows)), (2, vec!["m-new"]));
        assert_eq!((split[1].pending, ids(&split[1].rows)), (2, vec!["m-old"]));

        let only = |filter: ProposalFilter| ids(&api.pending(&filter).unwrap()).join(",");
        let repo = ProposalFilter {
            repos: vec!["OCTO-ORG/*".into()],
            ..Default::default()
        };
        assert_eq!(only(repo), "b");
        let exact = ProposalFilter {
            repos: vec!["alice/y".into(), "octo/*".into()],
            ..Default::default()
        };
        assert_eq!(only(exact), "m-new");
        let tiers = ProposalFilter {
            tiers: vec![Tier::List],
            ..Default::default()
        };
        assert_eq!(only(tiers), "a,z");
        let rule = ProposalFilter {
            rules: vec!["bots".into()],
            ..Default::default()
        };
        assert_eq!(only(rule), "b");
        let other = ProposalFilter {
            connections: vec![ConnectionId("forgejo".into())],
            ..Default::default()
        };
        assert_eq!(only(other), "");
    }

    #[test]
    fn attention_items_follow_the_effective_action() {
        let store = Store::open_in_memory().unwrap();
        let t = |id: &str, hour| Thread {
            updated_at: at(hour),
            ..thread(id)
        };
        store.upsert_thread(&gh(), &t("no-rule", 12)).unwrap();
        seed(
            &store,
            &t("notify", 9),
            "mention",
            Tier::Notify,
            Action::Keep,
        );
        seed(
            &store,
            &t("pending-done", 9),
            "bots",
            Tier::Clear,
            Action::Done,
        );
        let read = Thread {
            unread: false,
            ..t("read", 9)
        };
        seed(&store, &read, "mention", Tier::Notify, Action::Keep);
        let excluded = seed(
            &store,
            &t("excluded", 10),
            "bots",
            Tier::Clear,
            Action::Done,
        );
        let digest = seed(&store, &t("digest", 11), "ci", Tier::Digest, Action::Keep);
        seed(&store, &t("done", 9), "mention", Tier::Notify, Action::Keep);
        let fake = FakeForge::default();
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        let snapshot = BatchSnapshot {
            rows: vec![
                SnapshotRow {
                    proposal_id: excluded,
                    action: Action::Done,
                    excluded: true,
                },
                SnapshotRow {
                    proposal_id: digest,
                    action: Action::Keep,
                    excluded: false,
                },
            ],
        };
        api.apply_batch(&snapshot, Origin::Triage).unwrap();
        api.act(&[ver("done")], Action::Done, Origin::Inbox)
            .unwrap();

        let items = api.attention(&InboxFilter::default()).unwrap();
        let shape: Vec<(&str, Option<Tier>)> = items
            .iter()
            .map(|i| (i.thread_id.0.as_str(), i.tier))
            .collect();
        assert_eq!(
            shape,
            [
                ("notify", Some(Tier::Notify)),
                ("digest", Some(Tier::Digest)),
                ("excluded", Some(Tier::Clear)),
                ("no-rule", None),
            ]
        );
        assert_eq!(items[3].rule, None);
        assert_eq!(items[0].rule.as_deref(), Some("mention"));

        let none = InboxFilter {
            tiers: vec![None],
            ..Default::default()
        };
        assert_eq!(api.attention(&none).unwrap()[0].thread_id.0, "no-rule");
        let limited = InboxFilter {
            limit: Some(1),
            ..Default::default()
        };
        assert_eq!(api.attention(&limited).unwrap().len(), 1);
    }

    #[test]
    fn apply_batch_touches_only_the_snapshot() {
        let store = Store::open_in_memory().unwrap();
        let p1 = seed(&store, &thread("1"), "r", Tier::Clear, Action::Done);
        let p2 = seed(&store, &thread("2"), "r", Tier::Clear, Action::Read);
        let p3 = seed(&store, &thread("3"), "r", Tier::Clear, Action::Done);
        let p4 = seed(&store, &thread("4"), "r", Tier::Clear, Action::Keep);
        let p5 = seed(&store, &thread("5"), "r", Tier::Clear, Action::Done);
        let rules = ["r".to_owned()];
        let fake = FakeForge::default();
        let api = Api::new(&store, &rules, &fake);
        let batch = api.batches(&ProposalFilter::default()).unwrap().remove(0);
        let mut snapshot = BatchSnapshot::from(&batch);
        let edit = |s: &mut BatchSnapshot, id, action, excluded| {
            let row = s.rows.iter_mut().find(|r| r.proposal_id == id).unwrap();
            row.action = action;
            row.excluded = excluded;
        };
        edit(&mut snapshot, p3, Action::Done, true);
        edit(&mut snapshot, p4, Action::Done, false);

        // After the table was printed: a new thread arrives, and thread 5 gets new activity.
        seed(&store, &thread("6"), "r", Tier::Clear, Action::Done);
        let newer = Thread {
            updated_at: at(10),
            ..thread("5")
        };
        assert_eq!(
            store.upsert_thread(&gh(), &newer).unwrap(),
            crate::store::ThreadChange::Updated
        );

        let report = api.apply_batch(&snapshot, Origin::Triage).unwrap();
        let mut outcomes = report.rows.clone();
        outcomes.sort_by_key(|(id, _)| *id);
        assert_eq!(
            outcomes,
            [
                (p1, Outcome::Applied),
                (p2, Outcome::Applied),
                (p3, Outcome::Excluded),
                (p4, Outcome::Overridden),
                (p5, Outcome::Skipped),
            ]
        );
        let mut writes = fake.writes();
        writes.sort_by_key(|c| format!("{c:?}"));
        assert_eq!(
            writes,
            [
                Call::MarkDone(ThreadId("1".into())),
                Call::MarkDone(ThreadId("4".into())),
                Call::MarkRead(ThreadId("2".into())),
            ]
        );
        assert_eq!(
            ids(&api.pending(&ProposalFilter::default()).unwrap()),
            ["6"]
        );
        assert_eq!(
            rows(
                &store,
                "SELECT thread_id || ':' || final_action || ':' || coalesce(override, '-') || ':' || origin
                 FROM decisions ORDER BY thread_id"
            ),
            [
                "1:done:-:triage",
                "2:read:-:triage",
                "3:keep:excluded:triage",
                "4:done:changed:triage"
            ]
        );
        assert_eq!(
            rows(
                &store,
                "SELECT thread_id || ':' || action || ':' || result || ':' || rule FROM audit_log ORDER BY thread_id"
            ),
            ["1:done:ok:r", "2:read:ok:r", "4:done:ok:r"]
        );
        assert_eq!(
            rows(
                &store,
                "SELECT thread_id FROM threads WHERE done ORDER BY thread_id"
            ),
            ["1", "4"]
        );
        assert_eq!(
            rows(&store, "SELECT thread_id FROM threads WHERE NOT unread"),
            ["2"]
        );
    }

    #[test]
    fn failed_write_keeps_the_proposal_pending() {
        let store = Store::open_in_memory().unwrap();
        let p1 = seed(&store, &thread("1"), "r", Tier::Clear, Action::Done);
        let p2 = seed(&store, &thread("2"), "r", Tier::Clear, Action::Done);
        let fake = FakeForge::default();
        fake.fail(
            Call::MarkDone(ThreadId("1".into())),
            ForgeError::Unauthorized("bad credentials".into()),
        );
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        let snapshot = BatchSnapshot {
            rows: [p1, p2]
                .map(|proposal_id| SnapshotRow {
                    proposal_id,
                    action: Action::Done,
                    excluded: false,
                })
                .to_vec(),
        };
        let report = api.apply_batch(&snapshot, Origin::Tui).unwrap();
        assert!(matches!(&report.rows[0].1, Outcome::Failed(m) if m.contains("bad credentials")));
        assert_eq!(report.rows[1].1, Outcome::Applied);
        assert_eq!(
            ids(&api.pending(&ProposalFilter::default()).unwrap()),
            ["1"]
        );
        let audit = rows(&store, "SELECT result FROM audit_log ORDER BY id");
        assert!(audit[0].contains("bad credentials"), "{audit:?}");
        assert_eq!(audit[1], "ok");
    }

    #[test]
    fn read_of_a_read_thread_needs_no_write() {
        let store = Store::open_in_memory().unwrap();
        let read = Thread {
            unread: false,
            ..thread("1")
        };
        let p = seed(&store, &read, "r", Tier::List, Action::Read);
        let fake = FakeForge::default();
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        let report = api.act(&[ver("1")], Action::Read, Origin::Auto).unwrap();
        assert_eq!(report.rows[0].1, Outcome::Applied);
        assert!(fake.writes().is_empty());
        assert!(rows(&store, "SELECT result FROM audit_log").is_empty());
        assert_eq!(
            store.proposal(p).unwrap().unwrap().status,
            ProposalStatus::Decided
        );
    }

    #[test]
    fn act_decides_pending_proposals_and_updates_the_mirror() {
        let store = Store::open_in_memory().unwrap();
        seed(&store, &thread("1"), "mention", Tier::Notify, Action::Keep);
        store.upsert_thread(&gh(), &thread("2")).unwrap();
        let fake = FakeForge::default();
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        assert_eq!(api.attention(&InboxFilter::default()).unwrap().len(), 2);

        let done = api.act(&[ver("1")], Action::Done, Origin::Inbox).unwrap();
        assert_eq!(done.rows[0].1, Outcome::Overridden);
        let read = api
            .act(&[ver("2"), ver("missing")], Action::Read, Origin::Inbox)
            .unwrap();
        assert_eq!(read.rows[0].1, Outcome::Applied);
        assert_eq!(read.rows[1].1, Outcome::Skipped);

        assert!(api.attention(&InboxFilter::default()).unwrap().is_empty());
        assert_eq!(
            fake.writes(),
            [
                Call::MarkDone(ThreadId("1".into())),
                Call::MarkRead(ThreadId("2".into()))
            ]
        );
        assert_eq!(
            rows(
                &store,
                "SELECT thread_id || ':' || override || ':' || origin FROM decisions"
            ),
            ["1:changed:inbox"]
        );
        assert_eq!(
            rows(
                &store,
                "SELECT thread_id || ':' || coalesce(rule, '-') FROM audit_log ORDER BY id"
            ),
            ["1:mention", "2:-"]
        );
    }

    #[test]
    fn new_activity_resets_the_decision() {
        let store = Store::open_in_memory().unwrap();
        let p = seed(&store, &thread("1"), "bots", Tier::Clear, Action::Done);
        let fake = FakeForge::default();
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        let snapshot = BatchSnapshot {
            rows: vec![SnapshotRow {
                proposal_id: p,
                action: Action::Done,
                excluded: false,
            }],
        };
        api.apply_batch(&snapshot, Origin::Triage).unwrap();
        assert!(api.attention(&InboxFilter::default()).unwrap().is_empty());

        let newer = Thread {
            updated_at: at(10),
            ..thread("1")
        };
        assert_eq!(
            store.upsert_thread(&gh(), &newer).unwrap(),
            crate::store::ThreadChange::Updated
        );
        // The decision on the previous version no longer governs: done cleared, no proposal yet.
        let items = api.attention(&InboxFilter::default()).unwrap();
        assert_eq!((items.len(), items[0].tier), (1, None));
        assert_eq!(rows(&store, "SELECT final_action FROM decisions"), ["done"]);

        let again = seed(&store, &newer, "bots", Tier::Clear, Action::Done);
        assert_eq!(
            ids(&api.pending(&ProposalFilter::default()).unwrap()),
            ["1"]
        );
        // A further update supersedes the pending proposal.
        let newest = Thread {
            updated_at: at(11),
            ..thread("1")
        };
        store.upsert_thread(&gh(), &newest).unwrap();
        assert_eq!(
            store.proposal(again).unwrap().unwrap().status,
            ProposalStatus::Superseded
        );
        assert!(api.pending(&ProposalFilter::default()).unwrap().is_empty());
    }

    #[test]
    fn queries_never_ask_for_a_forge() {
        struct NoForge;
        impl ForgeProvider for NoForge {
            fn forge(&self, _: &ConnectionId) -> Result<&dyn Forge> {
                panic!("a query asked for a forge")
            }
        }
        let store = Store::open_in_memory().unwrap();
        seed(&store, &thread("1"), "mention", Tier::Notify, Action::Keep);
        let rules = [];
        let api = Api::new(&store, &rules, &NoForge);
        assert_eq!(api.pending(&ProposalFilter::default()).unwrap().len(), 1);
        assert_eq!(api.attention(&InboxFilter::default()).unwrap().len(), 1);
    }

    #[test]
    fn rows_serialize_as_spec_json() {
        let store = Store::open_in_memory().unwrap();
        seed(
            &store,
            &thread("1"),
            "mention",
            Tier::OnDemand,
            Action::Keep,
        );
        let fake = FakeForge::default();
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        let row = &api.pending(&ProposalFilter::default()).unwrap()[0];
        let json = serde_json::to_value(row).unwrap();
        assert_eq!(json["connection"], "github");
        assert_eq!(json["kind"], "PullRequest");
        assert_eq!(json["tier"], "on-demand");
        assert_eq!(json["updated_at"], "2026-12-10T09:00:00Z");
        assert_eq!(json["url"], "https://github.com/example/repo/pull/1");
        let item = &api.attention(&InboxFilter::default()).unwrap()[0];
        let json = serde_json::to_value(item).unwrap();
        assert_eq!(json["rule"], "mention");
        assert_eq!(json["unread"], true);
        assert!(json["state"].is_null());
    }

    /// A forge whose writes run a hook first; the API calls nothing else.
    struct HookForge<F>(F);

    impl<F: Fn(&ThreadId) + Send + Sync> Forge for HookForge<F> {
        fn poll_notifications(
            &self,
            _: &crate::forge::PollCursor,
        ) -> crate::forge::Result<crate::forge::Poll> {
            unimplemented!()
        }
        fn current_user(&self) -> crate::forge::Result<String> {
            unimplemented!()
        }
        fn current_teams(&self) -> crate::forge::Result<Vec<crate::domain::Team>> {
            unimplemented!()
        }
        fn pull(
            &self,
            _: &RepoName,
            _: u64,
        ) -> crate::forge::Result<Option<crate::domain::PullFacts>> {
            unimplemented!()
        }
        fn mark_read(&self, thread: &ThreadId) -> crate::forge::Result<()> {
            (self.0)(thread);
            Ok(())
        }
        fn mark_done(&self, thread: &ThreadId) -> crate::forge::Result<()> {
            (self.0)(thread);
            Ok(())
        }
        fn failed_workflow_run(
            &self,
            _: &Thread,
        ) -> crate::forge::Result<Option<crate::domain::WorkflowRun>> {
            unimplemented!()
        }
        fn codeowners(&self, _: &RepoName) -> crate::forge::Result<Option<String>> {
            unimplemented!()
        }
        fn permission(
            &self,
            _: &RepoName,
        ) -> crate::forge::Result<Option<crate::domain::Permission>> {
            unimplemented!()
        }
    }

    impl<F: Fn(&ThreadId) + Send + Sync> ForgeProvider for HookForge<F> {
        fn forge(&self, _: &ConnectionId) -> Result<&dyn Forge> {
            Ok(self)
        }
    }

    fn done_row(proposal_id: i64) -> SnapshotRow {
        SnapshotRow {
            proposal_id,
            action: Action::Done,
            excluded: false,
        }
    }

    #[test]
    fn a_write_racing_a_newer_version_is_audited_but_not_decided() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let p = seed(&store, &thread("1"), "r", Tier::Clear, Action::Done);
        let sync = std::sync::Mutex::new(Store::open(dir.path()).unwrap());
        let forge = HookForge(|_: &ThreadId| {
            let newer = Thread {
                updated_at: at(10),
                ..thread("1")
            };
            sync.lock().unwrap().upsert_thread(&gh(), &newer).unwrap();
        });
        let rules = [];
        let api = Api::new(&store, &rules, &forge);
        let snapshot = BatchSnapshot {
            rows: vec![done_row(p)],
        };
        let report = api.apply_batch(&snapshot, Origin::Triage).unwrap();
        assert_eq!(report.rows, [(p, Outcome::Stale)]);
        assert_eq!(
            rows(
                &store,
                "SELECT result || ':' || thread_updated_at FROM audit_log"
            ),
            [format!("ok:{}", at(9).as_nanosecond())]
        );
        assert!(rows(&store, "SELECT final_action FROM decisions").is_empty());
        assert_eq!(rows(&store, "SELECT done || '' FROM threads"), ["0"]);
        assert_eq!(api.attention(&InboxFilter::default()).unwrap().len(), 1);
    }

    #[test]
    fn a_store_failure_after_a_write_fails_only_that_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn()
            .pragma_update(None, "busy_timeout", 10)
            .unwrap();
        let p1 = seed(&store, &thread("1"), "r", Tier::Clear, Action::Done);
        let p2 = seed(&store, &thread("2"), "r", Tier::Clear, Action::Done);
        let path = dir.path().join("pult.db");
        // Another process holds the write lock while thread 1 is written, and lets go before 2.
        let lock = std::sync::Mutex::new(None);
        let forge = HookForge(|t: &ThreadId| {
            let mut lock = lock.lock().unwrap();
            *lock = (t.0 == "1").then(|| {
                let other = rusqlite::Connection::open(&path).unwrap();
                other.execute_batch("BEGIN IMMEDIATE").unwrap();
                other
            });
        });
        let rules = [];
        let api = Api::new(&store, &rules, &forge);
        let snapshot = BatchSnapshot {
            rows: vec![done_row(p1), done_row(p2)],
        };
        let report = api.apply_batch(&snapshot, Origin::Triage).unwrap();
        assert!(
            matches!(&report.rows[0].1, Outcome::Failed(m) if m.contains("recording it failed")),
            "{report:?}"
        );
        assert_eq!(report.rows[1], (p2, Outcome::Applied));
        assert_eq!(
            ids(&api.pending(&ProposalFilter::default()).unwrap()),
            ["1"]
        );
    }

    #[test]
    fn act_skips_a_version_not_shown() {
        let store = Store::open_in_memory().unwrap();
        seed(&store, &thread("1"), "mention", Tier::Notify, Action::Keep);
        let fake = FakeForge::default();
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        let item = api.attention(&InboxFilter::default()).unwrap().remove(0);
        assert_eq!(item.version(), ver("1"));
        let older = ThreadVersion {
            updated_at: at(8),
            ..ver("1")
        };
        let report = api.act(&[older], Action::Done, Origin::Inbox).unwrap();
        assert_eq!(report.rows[0].1, Outcome::Skipped);
        assert!(fake.writes().is_empty());
        assert_eq!(
            ids(&api.pending(&ProposalFilter::default()).unwrap()),
            ["1"]
        );
    }

    #[test]
    fn act_skips_a_thread_already_done_or_read() {
        let store = Store::open_in_memory().unwrap();
        store.upsert_thread(&gh(), &thread("1")).unwrap();
        let fake = FakeForge::default();
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        for action in [Action::Read, Action::Done] {
            let outcomes: Vec<Outcome> = (0..2)
                .map(|_| {
                    api.act(&[ver("1")], action, Origin::Inbox).unwrap().rows[0]
                        .1
                        .clone()
                })
                .collect();
            assert_eq!(outcomes, [Outcome::Applied, Outcome::Skipped], "{action:?}");
        }
        assert_eq!(
            fake.writes(),
            [
                Call::MarkRead(ThreadId("1".into())),
                Call::MarkDone(ThreadId("1".into()))
            ]
        );
        assert_eq!(
            rows(&store, "SELECT action FROM audit_log"),
            ["read", "done"]
        );

        // A pending proposal on a thread read elsewhere is still decided, without a write.
        let read = Thread {
            unread: false,
            ..thread("2")
        };
        seed(&store, &read, "bots", Tier::List, Action::Read);
        let report = api.act(&[ver("2")], Action::Read, Origin::Auto).unwrap();
        assert_eq!(report.rows[0].1, Outcome::Applied);
        assert_eq!(fake.writes().len(), 2);
        assert!(api.pending(&ProposalFilter::default()).unwrap().is_empty());
    }

    #[test]
    fn a_forge_that_cannot_be_built_fails_the_row() {
        struct NoToken;
        impl ForgeProvider for NoToken {
            fn forge(&self, _: &ConnectionId) -> Result<&dyn Forge> {
                anyhow::bail!("environment variable GH_TOKEN is unset or empty")
            }
        }
        let store = Store::open_in_memory().unwrap();
        let p = seed(&store, &thread("1"), "r", Tier::Clear, Action::Done);
        let rules = [];
        let api = Api::new(&store, &rules, &NoToken);
        let report = api
            .apply_batch(
                &BatchSnapshot {
                    rows: vec![done_row(p)],
                },
                Origin::Triage,
            )
            .unwrap();
        assert!(matches!(&report.rows[0].1, Outcome::Failed(m) if m.contains("GH_TOKEN")));
        assert!(rows(&store, "SELECT result FROM audit_log").is_empty());
        assert_eq!(
            ids(&api.pending(&ProposalFilter::default()).unwrap()),
            ["1"]
        );
    }

    #[test]
    fn apply_skips_a_proposal_whose_thread_moved_on() {
        let store = Store::open_in_memory().unwrap();
        let p = seed(&store, &thread("1"), "r", Tier::Clear, Action::Done);
        // The state between reading the proposal and reading the thread during a concurrent sync.
        store
            .conn()
            .execute(
                "UPDATE threads SET updated_at = ?1",
                [i64::try_from(at(10).as_nanosecond()).unwrap()],
            )
            .unwrap();
        let fake = FakeForge::default();
        let rules = [];
        let api = Api::new(&store, &rules, &fake);
        let snapshot = BatchSnapshot {
            rows: vec![done_row(p)],
        };
        let report = api.apply_batch(&snapshot, Origin::Triage).unwrap();
        assert_eq!(report.rows, [(p, Outcome::Skipped)]);
        assert!(fake.writes().is_empty());
    }
}
