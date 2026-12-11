//! `pult triage` (spec §8): confirm or correct pending proposals, one rule's batch at a time.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use pult_core::api::{
    Api, Batch, BatchSnapshot, Origin, Outcome, ProposalFilter, ProposalRow, SnapshotRow,
};
use pult_core::config::{self, Config};
use pult_core::domain::{Action, Tier};
use pult_core::owners::OwnersFile;
use pult_core::rules::Triage;
use pult_core::store::Store;
use pult_core::sync;

use crate::Global;
use crate::forges::{self, Forges};
use crate::term;

#[derive(clap::Args)]
pub struct Args {
    /// Only proposals of this rule (repeatable)
    #[arg(long, value_name = "NAME")]
    pub rule: Vec<String>,
    /// Only proposals with this tier (repeatable)
    #[arg(long, value_name = "TIER")]
    pub tier: Vec<Tier>,
    /// Only threads whose repository matches owner/repo or owner/* (repeatable)
    #[arg(long, value_name = "PATTERN")]
    pub repo: Vec<String>,
    /// Only threads of this connection (repeatable)
    #[arg(long, value_name = "ID")]
    pub connection: Vec<String>,
    /// At most this many rows per batch
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub limit: Option<u64>,
    /// Print the pending proposals as JSON and exit
    #[arg(long)]
    pub json: bool,
}

const HELP: &str = "\
a              apply the batch as shown, then show the next batch
x <rows>       exclude rows, e.g. x 3,7 or x 2-5
s <rows>=<act> set the rows' action (keep, read, done); also un-excludes them
n              next batch; this batch stays pending
q              quit; nothing not yet applied is recorded
?              show the commands
";

pub fn run(global: &Global, args: &Args) -> Result<ExitCode> {
    if !args.json && !term::interactive() {
        eprintln!("pult triage needs a terminal; use --json to list proposals");
        return Ok(ExitCode::from(2));
    }
    let config_dir = config::config_dir(global.config_dir.as_deref())?;
    let state_dir = config::state_dir(global.state_dir.as_deref())?;
    let config = Config::load(&config_dir)?;
    let triage = Triage::load(&config_dir.join("triage.toml"))?;
    let owners = OwnersFile::load(&config_dir.join("owners.toml"))?;
    let filter = ProposalFilter {
        rules: args.rule.clone(),
        tiers: args.tier.clone(),
        repos: args.repo.clone(),
        connections: match args.connection.is_empty() {
            true => Vec::new(),
            false => forges::select(&config, &args.connection)?,
        },
        limit: args.limit.map(|n| n as usize),
    };
    let store = Store::open(&state_dir)?;
    sync::repropose(&store, &triage, &owners)?;
    let forges = Forges::new(&config);
    let names: Vec<String> = triage.rules.iter().map(|r| r.name.clone()).collect();
    let api = Api::new(&store, &names, &forges);
    if args.json {
        let mut out = std::io::stdout().lock();
        serde_json::to_writer_pretty(&mut out, &api.pending(&filter)?)?;
        writeln!(out)?;
        return Ok(ExitCode::SUCCESS);
    }
    prompt(
        &api,
        &triage,
        &api.batches(&filter)?,
        std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
        Timestamp::now(),
        term::width(),
    )?;
    Ok(ExitCode::SUCCESS)
}

/// The prompt loop over `batches`, listed before it starts (spec §8.3). Each batch is applied
/// from the rows printed and their edits only, so nothing listed later slips in (§8.4).
pub(crate) fn prompt(
    api: &Api,
    triage: &Triage,
    batches: &[Batch],
    mut input: impl BufRead,
    out: &mut impl Write,
    now: Timestamp,
    width: usize,
) -> Result<()> {
    if batches.is_empty() {
        writeln!(out, "no pending proposals")?;
        return Ok(());
    }
    let mut line = Vec::new();
    // Rows per rule this run closed, so a later batch of the rule (`--limit`) counts the rest.
    let mut closed: HashMap<&str, usize> = HashMap::new();
    let mut applied = 0;
    let mut totals = Counts::default();
    'batches: for batch in batches {
        let mut rows = BatchSnapshot::from(batch).rows;
        let pending = batch.pending - closed.get(batch.rule.as_str()).unwrap_or(&0);
        writeln!(out, "\n{}", header(triage, batch, pending))?;
        write!(out, "{}", table(batch, &rows, now, width))?;
        loop {
            write!(out, "> ")?;
            out.flush()?;
            line.clear();
            // Bytes, not `lines()`: invalid UTF-8 is an unknown command, not the end of triage.
            if input
                .read_until(b'\n', &mut line)
                .context("reading stdin")?
                == 0
            {
                writeln!(out)?;
                break 'batches;
            }
            let command = match parse(&String::from_utf8_lossy(&line), rows.len()) {
                Ok(Some(c)) => c,
                Ok(None) => continue,
                Err(e) => {
                    writeln!(out, "error: {e:#}; ? shows the commands")?;
                    continue;
                }
            };
            match command {
                Command::Apply => {
                    let report = api.apply_batch(&BatchSnapshot { rows }, Origin::Triage)?;
                    let mut counts = Counts::default();
                    for ((_, outcome), n) in report.rows.iter().zip(1..) {
                        counts.add(outcome);
                        match outcome {
                            Outcome::Skipped => writeln!(out, "#{n} skipped: no longer pending")?,
                            Outcome::Stale => writeln!(
                                out,
                                "#{n} stale: written, but the thread changed meanwhile; \
                                 no decision recorded"
                            )?,
                            Outcome::Failed(e) => writeln!(out, "#{n} failed: {e}")?,
                            _ => {}
                        }
                    }
                    writeln!(out, "{counts}")?;
                    *closed.entry(batch.rule.as_str()).or_default() +=
                        report.rows.len() - counts.failed();
                    totals.merge(&counts);
                    applied += 1;
                    break;
                }
                Command::Exclude(sel) => {
                    for n in sel {
                        rows[n - 1].excluded = true;
                    }
                    write!(out, "{}", table(batch, &rows, now, width))?;
                }
                Command::Set(sel, action) => {
                    for n in sel {
                        rows[n - 1].action = action;
                        rows[n - 1].excluded = false;
                    }
                    write!(out, "{}", table(batch, &rows, now, width))?;
                }
                Command::Next => break,
                Command::Quit => break 'batches,
                Command::Help => write!(out, "{HELP}")?,
            }
        }
    }
    writeln!(
        out,
        "{applied} of {} batches applied: {totals}",
        batches.len()
    )?;
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Command {
    Apply,
    Exclude(Vec<usize>),
    Set(Vec<usize>, Action),
    Next,
    Quit,
    Help,
}

/// One command line in a table of `rows` rows; `None` for an empty line.
fn parse(line: &str, rows: usize) -> Result<Option<Command>> {
    let line = line.trim();
    let (verb, arg) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(v, a)| (v, a.trim()));
    Ok(Some(match (verb, arg) {
        ("", _) => return Ok(None),
        ("a", "") => Command::Apply,
        ("n", "") => Command::Next,
        ("q", "") => Command::Quit,
        ("?", "") => Command::Help,
        ("x", sel) => Command::Exclude(term::selection(sel, rows)?),
        ("s", arg) => {
            let (sel, action) = arg
                .split_once('=')
                .context("s needs <rows>=<action>, e.g. s 5=keep")?;
            Command::Set(term::selection(sel, rows)?, action.trim().parse()?)
        }
        _ => bail!("unknown command {line:?}"),
    }))
}

/// Rule, tier, action, condition, pending count and `auto` (spec §8.2). Tier and action come from
/// the proposals, so a rule gone from `triage.toml` still has them; `auto` from the rule, since
/// it is not in the fingerprint and re-proposal never refreshes it.
pub(crate) fn header(triage: &Triage, batch: &Batch, pending: usize) -> String {
    let first = &batch.rows[0];
    let (when, auto) = match triage.rules.iter().find(|r| r.name == batch.rule) {
        Some(r) => (format!("when {}", r.when), r.auto),
        None => ("no longer in triage.toml".to_owned(), first.auto),
    };
    let auto = if auto { ", auto" } else { "" };
    format!(
        "rule {} ({}, {}): {when}; {pending} pending{auto}",
        batch.rule,
        first.tier.as_str(),
        first.action.as_str(),
    )
}

/// The action, repository, kind and reason cells of a proposal row (`x` when excluded),
/// shared with the TUI.
pub(crate) fn cells(r: &ProposalRow, e: &SnapshotRow) -> [String; 4] {
    let action = if e.excluded { "x" } else { e.action.as_str() };
    [
        action.to_owned(),
        r.repo.0.clone(),
        r.kind.to_string(),
        r.reason.clone(),
    ]
}

fn table(batch: &Batch, edits: &[SnapshotRow], now: Timestamp, width: usize) -> String {
    let rows: Vec<Vec<String>> = batch
        .rows
        .iter()
        .zip(edits)
        .zip(1..)
        .map(|((r, e), n)| {
            let mut row = vec![n.to_string()];
            row.extend(cells(r, e));
            row.push(term::age(now, r.updated_at));
            row.push(r.title.clone());
            row
        })
        .collect();
    let urls: Vec<String> = batch.rows.iter().map(|r| r.url.clone()).collect();
    term::table(
        &[
            "#",
            "action",
            "repository",
            "kind",
            "reason",
            "age",
            "title",
        ],
        &rows,
        Some(&urls),
        width,
    )
}

const OUTCOMES: [&str; 6] = [
    "applied",
    "overridden",
    "excluded",
    "skipped",
    "stale",
    "failed",
];

/// Rows per outcome, in [`OUTCOMES`] order.
#[derive(Debug, Default)]
pub(crate) struct Counts([usize; 6]);

impl Counts {
    pub(crate) fn add(&mut self, outcome: &Outcome) {
        self.0[match outcome {
            Outcome::Applied => 0,
            Outcome::Overridden => 1,
            Outcome::Excluded => 2,
            Outcome::Skipped => 3,
            Outcome::Stale => 4,
            Outcome::Failed(_) => 5,
        }] += 1;
    }

    /// Failed rows: the only outcome that leaves the proposal pending.
    fn failed(&self) -> usize {
        self.0[5]
    }

    fn merge(&mut self, other: &Counts) {
        for (a, b) in self.0.iter_mut().zip(other.0) {
            *a += b;
        }
    }
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let parts: Vec<String> = OUTCOMES
            .iter()
            .zip(self.0)
            .map(|(name, n)| format!("{name} {n}"))
            .collect();
        f.write_str(&parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use pult_core::api::ThreadKey;
    use pult_core::domain::{ConnectionId, Thread, ThreadId};
    use pult_core::forge::ForgeError;
    use pult_core::store::NewProposal;
    use pult_core::testing::{Call, FakeForge, thread};

    use super::*;

    const RULES: &str = r#"
[[rule]]
name = "mention"
when = 'reason == "mention"'
tier = "notify"

[[rule]]
name = "bots"
when = 'bot'
tier = "on-demand"
"#;

    struct Fixture {
        store: Store,
        forge: FakeForge,
        triage: Triage,
        names: Vec<String>,
    }

    fn gh() -> ConnectionId {
        ConnectionId("github".into())
    }

    fn at(hour: u32) -> Timestamp {
        format!("2026-12-10T{hour:02}:00:00Z").parse().unwrap()
    }

    impl Fixture {
        fn new() -> Self {
            let triage = Triage::parse(RULES).unwrap();
            let names = triage.rules.iter().map(|r| r.name.clone()).collect();
            Self {
                store: Store::open_in_memory().unwrap(),
                forge: FakeForge::default(),
                triage,
                names,
            }
        }

        /// Mirror thread `id`, updated at `hour`, and propose `rule`'s verdict for it.
        fn seed(&self, id: &str, hour: u32, rule: &str) -> Thread {
            let r = self.triage.rules.iter().find(|r| r.name == rule).unwrap();
            let t = Thread {
                updated_at: at(hour),
                web_url: format!("https://github.com/example/repo/pull/{id}"),
                ..thread(id)
            };
            self.store.upsert_thread(&gh(), &t).unwrap();
            self.store
                .propose(&NewProposal {
                    key: ThreadKey {
                        connection: gh(),
                        thread: t.id.clone(),
                    },
                    updated_at: t.updated_at,
                    rule: rule.into(),
                    tier: r.tier,
                    action: r.action,
                    auto: false,
                    fingerprint: "fp".into(),
                })
                .unwrap();
            t
        }

        fn api(&self) -> Api<'_> {
            Api::new(&self.store, &self.names, &self.forge)
        }

        fn batches(&self, limit: Option<usize>) -> Vec<Batch> {
            let filter = ProposalFilter {
                limit,
                ..Default::default()
            };
            self.api().batches(&filter).unwrap()
        }

        /// Run the prompt over `batches` with `input`; the output.
        fn run_on(&self, batches: &[Batch], input: &[u8]) -> String {
            let mut out = Vec::new();
            prompt(
                &self.api(),
                &self.triage,
                batches,
                input,
                &mut out,
                at(12),
                200,
            )
            .unwrap();
            String::from_utf8(out).unwrap()
        }

        fn run(&self, input: &str) -> String {
            self.run_on(&self.batches(None), input.as_bytes())
        }

        fn pending(&self) -> Vec<String> {
            let rows = self.api().pending(&ProposalFilter::default()).unwrap();
            rows.into_iter().map(|r| r.thread_id.0).collect()
        }
    }

    fn done(id: &str) -> Call {
        Call::MarkDone(ThreadId(id.into()))
    }

    /// Three on-demand threads (`done`) in `bots`, one mention (`keep`).
    fn fixture() -> Fixture {
        let f = Fixture::new();
        f.seed("1", 9, "bots");
        f.seed("2", 11, "bots");
        f.seed("3", 10, "bots");
        f.seed("4", 8, "mention");
        f
    }

    #[test]
    fn prints_batches_in_rule_order_newest_first() {
        let out = fixture().run("n\n");
        let mention =
            out.find("rule mention (notify, keep): when reason == \"mention\"; 1 pending");
        let bots = out.find("rule bots (on-demand, done): when bot; 3 pending");
        assert!(mention.unwrap() < bots.unwrap(), "{out}");
        assert!(
            out.contains("#  action  repository    kind         reason            age  title\n")
        );
        let link = term::link("https://github.com/example/repo/pull/2", "Thread 2");
        assert!(
            out.contains(&format!(
                "1  done    example/repo  PullRequest  review_requested  1h   {link}\n"
            )),
            "{out}"
        );
        let order: Vec<_> = ["Thread 2", "Thread 3", "Thread 1"]
            .map(|t| out.find(t).unwrap())
            .into();
        assert!(order.is_sorted(), "{out}");
        assert!(out.ends_with("> \n0 of 2 batches applied: applied 0, overridden 0, excluded 0, skipped 0, stale 0, failed 0\n"), "{out}");
    }

    #[test]
    fn applies_the_batch_as_shown() {
        let f = fixture();
        let out = f.run("a\na\n");
        assert_eq!(f.forge.writes(), [done("2"), done("3"), done("1")]);
        assert!(out.contains("> applied 1, overridden 0"), "{out}");
        assert!(out.contains("> applied 3, overridden 0"), "{out}");
        assert!(out.ends_with("2 of 2 batches applied: applied 4, overridden 0, excluded 0, skipped 0, stale 0, failed 0\n"), "{out}");
        assert!(f.pending().is_empty());
    }

    #[test]
    fn excludes_and_changes_actions() {
        let f = fixture();
        let out = f.run("n\nx 1,3\ns 3=read\ns 2=keep\na\n");
        assert!(out.contains("1  x       example/repo"), "{out}");
        assert!(out.contains("3  read    example/repo"), "{out}");
        assert!(out.contains("2  keep    example/repo"), "{out}");
        // Row 1 (thread 2) excluded, row 2 (thread 3) kept, row 3 (thread 1) read.
        assert_eq!(f.forge.writes(), [Call::MarkRead(ThreadId("1".into()))]);
        assert!(out.contains("applied 0, overridden 2, excluded 1"), "{out}");
        assert_eq!(f.pending(), ["4"]);
    }

    #[test]
    fn next_and_quit_record_nothing() {
        for input in ["n\nn\n", "q\n", "", "x 1\nq\n"] {
            let f = fixture();
            f.run(input);
            assert!(f.forge.writes().is_empty(), "{input:?}");
            assert_eq!(f.pending().len(), 4, "{input:?}");
        }
        let out = fixture().run("q\n");
        assert!(out.contains("0 of 2 batches applied"), "{out}");
        assert!(!out.contains("rule bots"), "{out}");
    }

    #[test]
    fn invalid_input_reprompts_and_changes_nothing() {
        let f = fixture();
        let out = f.run("\nz\nx 4\ns 1=maybe\ns 1\nx 0-1\n?\na\n");
        for error in [
            "error: unknown command \"z\"",
            "error: row 4 is not in the table (1-1)",
            "error: s needs <rows>=<action>",
            "error: row 0 is not in the table (1-1)",
        ] {
            assert!(out.contains(error), "{error}: {out}");
        }
        assert!(out.contains("error: unknown action"), "{out}");
        assert!(out.contains(HELP), "{out}");
        assert!(out.contains("applied 1, overridden 0"), "{out}");
    }

    #[test]
    fn invalid_utf8_is_an_unknown_command() {
        let f = fixture();
        let out = f.run_on(&f.batches(None), b"\xff\xfe\na\n");
        assert!(
            out.contains("error: unknown command \"\u{fffd}\u{fffd}\""),
            "{out}"
        );
        assert!(out.contains("applied 1, overridden 0"), "{out}");
    }

    #[test]
    fn header_shows_auto_from_the_rule() {
        let mut f = fixture();
        f.triage = Triage::parse(
            &RULES.replace("tier = \"on-demand\"", "tier = \"on-demand\"\nauto = true"),
        )
        .unwrap();
        let out = f.run("n\n");
        assert!(out.contains("when bot; 3 pending, auto\n"), "{out}");
        assert!(out.contains("1 pending\n"), "{out}");
    }

    #[test]
    fn limit_splits_a_rule_into_batches() {
        let f = fixture();
        f.forge
            .fail(done("3"), ForgeError::Other(anyhow::anyhow!("boom")));
        let batches = f.batches(Some(2));
        let out = f.run_on(&batches, b"n\na\nn\n");
        assert_eq!(f.forge.writes(), [done("2"), done("3")]);
        let header = |n| format!("rule bots (on-demand, done): when bot; {n} pending\n");
        // Thread 3 failed, so it and thread 1 are still pending.
        assert!(out.contains(&header(3)), "{out}");
        assert!(out.contains(&header(2)), "{out}");
        assert!(out.ends_with("1 of 3 batches applied: applied 1, overridden 0, excluded 0, skipped 0, stale 0, failed 1\n"), "{out}");
    }

    #[test]
    fn applies_only_the_snapshot_shown() {
        let f = fixture();
        let batches = f.batches(None);
        // After listing: a new thread for `bots`, and a newer version of thread 3.
        f.seed("5", 11, "bots");
        f.seed("3", 11, "bots");
        let out = f.run_on(&batches, b"n\na\n");
        assert_eq!(f.forge.writes(), [done("2"), done("1")]);
        assert!(out.contains("#2 skipped: no longer pending"), "{out}");
        assert!(
            out.contains("applied 2, overridden 0, excluded 0, skipped 1"),
            "{out}"
        );
        let mut pending = f.pending();
        pending.sort();
        assert_eq!(pending, ["3", "4", "5"]);
    }

    #[test]
    fn reports_failed_writes_and_goes_on() {
        let f = fixture();
        f.forge
            .fail(done("3"), ForgeError::Other(anyhow::anyhow!("boom")));
        let out = f.run("n\na\n");
        assert_eq!(f.forge.writes(), [done("2"), done("3"), done("1")]);
        assert!(out.contains("#2 failed: boom"), "{out}");
        assert!(
            out.contains("applied 2, overridden 0, excluded 0, skipped 0, stale 0, failed 1"),
            "{out}"
        );
        assert_eq!(f.pending(), ["4", "3"]);
    }

    #[test]
    fn says_so_when_nothing_is_pending() {
        assert_eq!(Fixture::new().run(""), "no pending proposals\n");
    }

    #[test]
    fn parses_commands() {
        assert_eq!(parse("  a ", 3).unwrap(), Some(Command::Apply));
        assert_eq!(parse("", 3).unwrap(), None);
        assert_eq!(
            parse("x 3, 1", 3).unwrap(),
            Some(Command::Exclude(vec![1, 3]))
        );
        assert_eq!(
            parse("s 1-2 = done", 3).unwrap(),
            Some(Command::Set(vec![1, 2], Action::Done))
        );
        for bad in ["a 1", "x", "s 1", "s 4=keep", "apply"] {
            assert!(parse(bad, 3).is_err(), "{bad:?}");
        }
    }
}
