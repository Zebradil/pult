//! `pult inbox` (spec §9): the attention items, and a line prompt to mark them done or read.

use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::str::FromStr;

use anyhow::{Result, anyhow};
use jiff::Timestamp;
use pult_core::api::{Api, AttentionItem, InboxFilter, Origin, Outcome};
use pult_core::config::{self, Config};
use pult_core::domain::{Action, ParseError, Tier};
use pult_core::filter::RowFilter;
use pult_core::store::Store;

use crate::forges::{self, Forges};
use crate::{Global, term};

#[derive(clap::Args)]
pub struct Args {
    /// Only items with this tier; `none` for threads no rule matched (repeatable)
    #[arg(long, value_name = "TIER")]
    pub tier: Vec<TierFilter>,
    /// Only threads whose repository matches owner/repo or owner/* (repeatable)
    #[arg(long, value_name = "PATTERN")]
    pub repo: Vec<String>,
    /// Only threads of this connection (repeatable)
    #[arg(long, value_name = "ID")]
    pub connection: Vec<String>,
    /// Filter expression, e.g. "tier:notify|digest repo:owner/* is:unread"
    #[arg(long, value_name = "EXPRESSION")]
    pub filter: Option<RowFilter>,
    /// At most this many items
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,
    /// Print the attention items as JSON and exit
    #[arg(long)]
    pub json: bool,
}

/// A `--tier` value: a tier, or `none` for threads without a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TierFilter(pub Option<Tier>);

impl FromStr for TierFilter {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(Self(None)),
            _ => s.parse().map(|t| Self(Some(t))),
        }
    }
}

const HELP: &str = "\
d <sel>  mark the threads done
r <sel>  mark the threads read
q        quit
?        show the commands
<sel> is row numbers and ranges: 3, 3,7, 2-5, 1,4-6
";

pub fn run(global: &Global, args: &Args) -> Result<ExitCode> {
    let config_dir = config::config_dir(global.config_dir.as_deref())?;
    let state_dir = config::state_dir(global.state_dir.as_deref())?;
    let config = Config::load(&config_dir)?;
    let filter = InboxFilter {
        tiers: args.tier.iter().map(|t| t.0).collect(),
        repos: args.repo.clone(),
        connections: match args.connection.as_slice() {
            [] => Vec::new(),
            wanted => forges::select(&config, wanted)?,
        },
        limit: args.limit,
        query: args.filter.clone().unwrap_or_default(),
    };
    let store = Store::open(&state_dir)?;
    let forges = Forges::new(&config);
    let api = Api::new(&store, &[], &forges);
    let mut out = std::io::stdout().lock();
    if args.json {
        serde_json::to_writer_pretty(&mut out, &api.attention(&filter)?)?;
        writeln!(out)?;
    } else if term::interactive() {
        prompt(
            &api,
            &filter,
            Timestamp::now,
            term::width(),
            std::io::stdin().lock(),
            out,
        )?;
    } else {
        let items = api.attention(&filter)?;
        out.write_all(listing(&items, Timestamp::now(), None).as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

/// The prompt loop (spec §9.3): list, read one command per line, act, list again. Returns on
/// `q`, end of input, or when no item is left.
fn prompt(
    api: &Api,
    filter: &InboxFilter,
    now: impl Fn() -> Timestamp,
    width: usize,
    mut input: impl BufRead,
    mut out: impl Write,
) -> Result<()> {
    loop {
        let items = api.attention(filter)?;
        out.write_all(listing(&items, now(), Some(width)).as_bytes())?;
        if items.is_empty() {
            return Ok(());
        }
        let (action, rows) = loop {
            write!(out, "> ")?;
            out.flush()?;
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Ok(());
            }
            match command(line.trim(), items.len()) {
                Ok(Command::Quit) => return Ok(()),
                Ok(Command::Help) => out.write_all(HELP.as_bytes())?,
                Ok(Command::Act(action, rows)) => break (action, rows),
                Ok(Command::Nothing) => {}
                Err(e) => writeln!(out, "{}", term::clean(&format!("error: {e:#}")))?,
            }
        };
        let versions: Vec<_> = rows.iter().map(|&n| items[n - 1].version()).collect();
        let report = api.act(&versions, action, Origin::Inbox)?;
        for (&n, (_, outcome)) in rows.iter().zip(&report.rows) {
            let verb = match action {
                Action::Done => "marked done",
                Action::Read => "marked read",
                Action::Keep => "kept",
            };
            let what = match outcome {
                Outcome::Applied | Outcome::Overridden | Outcome::Excluded => verb.to_owned(),
                Outcome::Skipped => "skipped: updated since listed".to_owned(),
                Outcome::Stale => format!("{verb}, but updated meanwhile; no decision recorded"),
                Outcome::Failed(e) => format!("failed: {e}"),
            };
            let line = format!("{n}: {what}  {}", items[n - 1].title);
            writeln!(out, "{}", term::clean(&line))?;
        }
    }
}

enum Command {
    Act(Action, Vec<usize>),
    Quit,
    Help,
    /// An empty line.
    Nothing,
}

fn command(line: &str, rows: usize) -> Result<Command> {
    let (name, sel) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(n, s)| (n, s.trim()));
    let act = |action| match sel {
        "" => Err(anyhow!(
            "{name} needs rows, such as `{name} 3` or `{name} 1,4-6`"
        )),
        _ => Ok(Command::Act(action, term::selection(sel, rows)?)),
    };
    match (name, sel) {
        ("d", _) => act(Action::Done),
        ("r", _) => act(Action::Read),
        ("q", "") => Ok(Command::Quit),
        ("?", "") => Ok(Command::Help),
        ("", _) => Ok(Command::Nothing),
        _ => Err(anyhow!("unknown command {line:?}; `?` shows the commands")),
    }
}

/// The inbox row cells shared with the TUI.
pub(crate) fn cells(item: &AttentionItem) -> [String; 6] {
    [
        item.tier.map_or("-", Tier::as_str).to_owned(),
        item.repo.0.clone(),
        item.kind.as_str().to_owned(),
        item.reason.clone(),
        item.state.map_or("", |state| state.as_str()).to_owned(),
        if item.unread { "*" } else { "-" }.to_owned(),
    ]
}

/// The numbered table (spec §9.3). In a terminal (`width` given) titles are OSC 8 links cut to
/// the width; otherwise a URL column takes the links' place and nothing is cut.
fn listing(items: &[AttentionItem], now: Timestamp, width: Option<usize>) -> String {
    if items.is_empty() {
        return "Nothing needs you.\n".to_owned();
    }
    let rows: Vec<Vec<String>> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let mut row = vec![(i + 1).to_string()];
            row.extend(cells(item));
            row.push(term::age(now, item.updated_at));
            if width.is_none() {
                row.push(item.url.clone());
            }
            row.push(item.title.clone());
            row
        })
        .collect();
    let header = ["#", "tier", "repo", "kind", "reason", "state", "*", "age"];
    match width {
        Some(width) => {
            let urls: Vec<String> = items.iter().map(|i| i.url.clone()).collect();
            term::table(
                &[&header[..], &["title"]].concat(),
                &rows,
                Some(&urls),
                width,
            )
        }
        None => term::table(
            &[&header[..], &["url", "title"]].concat(),
            &rows,
            None,
            usize::MAX,
        ),
    }
}

#[cfg(test)]
mod tests {
    use pult_core::api::ThreadKey;
    use pult_core::domain::{ConnectionId, RepoName, Thread, ThreadId};
    use pult_core::store::NewProposal;
    use pult_core::testing::{Call, FakeForge, thread};

    use super::*;

    fn gh() -> ConnectionId {
        ConnectionId("github".into())
    }

    fn at(hour: u32) -> Timestamp {
        format!("2026-12-10T{hour:02}:00:00Z").parse().unwrap()
    }

    fn noon() -> Timestamp {
        at(12)
    }

    /// Mirror an unread thread updated at `hour`, with a proposal of `tier` when given.
    fn seed(store: &Store, id: &str, hour: u32, tier: Option<Tier>) -> Thread {
        let t = Thread {
            updated_at: at(hour),
            title: format!("Title {id}"),
            web_url: format!("https://github.com/example/repo/pull/{id}"),
            ..thread(id)
        };
        store.upsert_thread(&gh(), &t).unwrap();
        if let Some(tier) = tier {
            store
                .propose(&NewProposal {
                    key: ThreadKey {
                        connection: gh(),
                        thread: t.id.clone(),
                    },
                    updated_at: t.updated_at,
                    rule: format!("rule-{}", tier.as_str()),
                    tier,
                    action: Action::Keep,
                    auto: false,
                    fingerprint: "fp".into(),
                })
                .unwrap();
        }
        t
    }

    /// Run the prompt over `input`; returns the output with OSC 8 links reduced to their text.
    fn run_prompt(store: &Store, fake: &FakeForge, input: &str) -> String {
        let api = Api::new(store, &[], fake);
        let mut out = Vec::new();
        prompt(
            &api,
            &InboxFilter::default(),
            noon,
            120,
            input.as_bytes(),
            &mut out,
        )
        .unwrap();
        strip_links(&String::from_utf8(out).unwrap())
    }

    fn strip_links(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(start) = rest.find("\x1b]8;;") {
            out.push_str(&rest[..start]);
            let end = rest[start..].find("\x1b\\").unwrap();
            rest = &rest[start + end + 2..];
        }
        out + rest
    }

    fn setup() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn lists_by_tier_then_newest() {
        let (_dir, store) = setup();
        seed(&store, "none-new", 11, None);
        seed(&store, "digest", 10, Some(Tier::Digest));
        seed(&store, "notify-old", 8, Some(Tier::Notify));
        seed(&store, "notify-new", 9, Some(Tier::Notify));
        let fake = FakeForge::default();
        let text = run_prompt(&store, &fake, "q\n");
        assert_eq!(
            text,
            "#  tier    repo          kind         reason            state  *  age  title\n\
             1  notify  example/repo  PullRequest  review_requested         *  3h   Title notify-new\n\
             2  notify  example/repo  PullRequest  review_requested         *  4h   Title notify-old\n\
             3  digest  example/repo  PullRequest  review_requested         *  2h   Title digest\n\
             4  -       example/repo  PullRequest  review_requested         *  1h   Title none-new\n\
             > "
        );
        assert!(fake.calls().is_empty());
        let items = Api::new(&store, &[], &fake)
            .attention(&InboxFilter::default())
            .unwrap();
        let url = "https://github.com/example/repo/pull/notify-new";
        assert!(listing(&items, noon(), Some(120)).contains(&term::link(url, "Title notify-new")));
    }

    #[test]
    fn marks_done_and_read_then_relists() {
        let (_dir, store) = setup();
        for (id, hour) in [("a", 11), ("b", 10), ("c", 9), ("d", 8)] {
            seed(&store, id, hour, Some(Tier::Notify));
        }
        let fake = FakeForge::default();
        let text = run_prompt(&store, &fake, "d 1,3\nr 2\n");
        assert_eq!(
            fake.writes(),
            [
                Call::MarkDone(ThreadId("a".into())),
                Call::MarkDone(ThreadId("c".into())),
                Call::MarkRead(ThreadId("d".into())),
            ]
        );
        assert!(
            text.contains("> 1: marked done  Title a\n3: marked done  Title c\n#  tier"),
            "{text}"
        );
        assert!(text.contains("> 2: marked read  Title d\n#"), "{text}");
        assert!(
            text.ends_with(
                "1  notify  example/repo  PullRequest  review_requested         *  2h   Title b\n> "
            ),
            "{text}"
        );
        let left: Vec<_> = Api::new(&store, &[], &fake)
            .attention(&InboxFilter::default())
            .unwrap()
            .into_iter()
            .map(|i| i.thread_id.0)
            .collect();
        assert_eq!(left, ["b"]);
    }

    #[test]
    fn rejects_bad_commands_and_changes_nothing() {
        let (_dir, store) = setup();
        seed(&store, "a", 11, None);
        seed(&store, "b", 10, None);
        let fake = FakeForge::default();
        let text = run_prompt(&store, &fake, "d 3\nd\nx 1\nq 1\n\n?\nd 1-2,7\n");
        assert!(fake.calls().is_empty());
        for error in [
            "error: row 3 is not in the table (1-2)",
            "error: d needs rows",
            "error: unknown command \"x 1\"",
            "error: unknown command \"q 1\"",
            "error: row 7 is not in the table (1-2)",
        ] {
            assert!(text.contains(error), "{error}: {text}");
        }
        assert!(text.contains(HELP), "{text}");
        assert_eq!(text.matches("#  tier").count(), 1, "relisted: {text}");
    }

    #[test]
    fn skips_threads_updated_after_listing() {
        let (_dir, store) = setup();
        seed(&store, "a", 11, None);
        seed(&store, "b", 10, None);
        let fake = FakeForge::default();
        let api = Api::new(&store, &[], &fake);
        let mut out = Vec::new();
        // The first read of the input happens after the listing: update `b` in between.
        let input = Updating {
            store: &store,
            lines: vec!["d 1,2\n", "q\n"],
        };
        prompt(&api, &InboxFilter::default(), noon, 120, input, &mut out).unwrap();
        let text = strip_links(&String::from_utf8(out).unwrap());
        assert_eq!(fake.writes(), [Call::MarkDone(ThreadId("a".into()))]);
        assert!(
            text.contains("1: marked done  Title a\n2: skipped: updated since listed  Title b\n"),
            "{text}"
        );
        // Relisted with b's new version.
        assert!(
            text.contains(
                "1  -     example/repo  PullRequest  review_requested         *  0s   Title b"
            ),
            "{text}"
        );
    }

    /// Input that mirrors a newer version of thread `b` before handing out its first line.
    struct Updating<'a> {
        store: &'a Store,
        lines: Vec<&'static str>,
    }

    impl std::io::Read for Updating<'_> {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            unreachable!("read through BufRead")
        }
    }

    impl BufRead for Updating<'_> {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            if self.lines.len() == 2 {
                let b = Thread {
                    updated_at: noon(),
                    title: "Title b".into(),
                    web_url: "https://github.com/example/repo/pull/b".into(),
                    ..thread("b")
                };
                self.store.upsert_thread(&gh(), &b).unwrap();
            }
            Ok(self.lines.first().map_or(&[][..], |l| l.as_bytes()))
        }

        fn consume(&mut self, n: usize) {
            assert_eq!(n, self.lines[0].len());
            self.lines.remove(0);
        }
    }

    #[test]
    fn ends_on_end_of_input_and_on_an_empty_inbox() {
        let (_dir, store) = setup();
        let fake = FakeForge::default();
        assert_eq!(run_prompt(&store, &fake, "d 1\n"), "Nothing needs you.\n");
        seed(&store, "a", 11, None);
        let text = run_prompt(&store, &fake, "d 1\n");
        assert!(
            text.ends_with("> 1: marked done  Title a\nNothing needs you.\n"),
            "{text}"
        );
    }

    #[test]
    fn outcome_lines_carry_no_control_characters() {
        let (_dir, store) = setup();
        let t = Thread {
            updated_at: at(11),
            title: "Evil\x1b[2Jtitle\x07".into(),
            ..thread("a")
        };
        store.upsert_thread(&gh(), &t).unwrap();
        let fake = FakeForge::default();
        let text = run_prompt(&store, &fake, "d 1\n");
        assert!(text.contains("1: marked done  Evil[2Jtitle\n"), "{text:?}");
    }

    #[test]
    fn plain_listing_has_a_url_column_and_no_links() {
        let title = "A title much longer than any terminal would show in one row ".repeat(3);
        let item = AttentionItem {
            connection: gh(),
            thread_id: ThreadId("a".into()),
            repo: RepoName("example/repo".into()),
            kind: thread("a").kind,
            state: Some(pult_core::domain::PullState::Merged),
            unread: true,
            reason: "mention".into(),
            title: title.clone(),
            url: "https://github.com/example/repo/pull/1".into(),
            updated_at: at(11),
            tier: Some(Tier::List),
            rule: Some("rule-list".into()),
            proposal_id: Some(1),
        };
        assert_eq!(
            listing(&[item], noon(), None),
            format!(
                "#  tier  repo          kind         reason   state   *  age  url                                     title\n\
                 1  list  example/repo  PullRequest  mention  merged  *  1h   https://github.com/example/repo/pull/1  {}\n",
                title.trim_end()
            )
        );
    }
}
