//! State and key handling of `pult tui` (spec §11), testable without a terminal. Every read
//! and write goes through the command/query API, as in `pult inbox` and `pult triage`.

use std::cmp::Ordering;

use anyhow::Result;
use jiff::Timestamp;
use pult_core::api::{
    Api, AttentionItem, Batch, BatchSnapshot, InboxFilter, Origin, Outcome, ProposalFilter,
    SnapshotRow, ThreadVersion,
};
use pult_core::domain::Action;
use pult_core::filter::{FilterRow, RowFilter};
use pult_core::rules::Triage;
use ratatui::crossterm::event::KeyCode;

use crate::cmd::triage::{Counts, header};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Inbox,
    Triage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Tier,
    Repository,
    Kind,
    Reason,
    State,
    Age,
    Title,
}

impl SortColumn {
    fn name(self) -> &'static str {
        match self {
            Self::Tier => "tier",
            Self::Repository => "repository",
            Self::Kind => "kind",
            Self::Reason => "reason",
            Self::State => "state",
            Self::Age => "age",
            Self::Title => "title",
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::Tier => Some(Self::Repository),
            Self::Repository => Some(Self::Kind),
            Self::Kind => Some(Self::Reason),
            Self::Reason => Some(Self::State),
            Self::State => Some(Self::Age),
            Self::Age => Some(Self::Title),
            Self::Title => None,
        }
    }

    fn compare(self, a: FilterRow<'_>, b: FilterRow<'_>) -> Ordering {
        let text = |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase());
        match self {
            Self::Tier => (a.tier.is_none(), a.tier).cmp(&(b.tier.is_none(), b.tier)),
            Self::Repository => text(a.repo, b.repo),
            Self::Kind => text(a.kind, b.kind),
            Self::Reason => text(a.reason, b.reason),
            Self::State => a
                .state
                .map(|s| s.as_str())
                .cmp(&b.state.map(|s| s.as_str())),
            Self::Age => b.updated_at.cmp(&a.updated_at),
            Self::Title => text(a.title, b.title),
        }
    }
}

pub struct App<'a> {
    api: Api<'a>,
    triage: &'a Triage,
    inbox_filter: InboxFilter,
    /// `None` when the filters keep no proposal (`--tier none` alone).
    proposal_filter: Option<ProposalFilter>,
    pub view: View,
    pub items: Vec<AttentionItem>,
    /// Indices into the complete inbox snapshot, in table order.
    pub visible_items: Vec<usize>,
    /// The selected visible inbox row.
    pub item: usize,
    staged: Vec<(ThreadVersion, Action)>,
    pub batches: Vec<Batch>,
    /// The batch shown.
    pub batch: usize,
    /// The shown batch's rows with the user's edits: the snapshot `a` applies (spec §8.4).
    pub edits: Vec<SnapshotRow>,
    /// Indices into the shown batch and its edits, in table order.
    pub visible_rows: Vec<usize>,
    /// The selected visible triage row.
    pub row: usize,
    filter: RowFilter,
    pub filter_text: String,
    pub filter_input: Option<String>,
    pub filter_error: Option<String>,
    sort: Option<SortColumn>,
    reverse: bool,
    /// `a` was pressed; `y` applies, any other key cancels.
    pub confirm: bool,
    /// A navigation key waiting for confirmation to discard staged inbox actions.
    discard: Option<KeyCode>,
    pub help: bool,
    pub status: String,
    pub quit: bool,
}

impl<'a> App<'a> {
    pub fn new(
        api: Api<'a>,
        triage: &'a Triage,
        inbox_filter: InboxFilter,
        proposal_filter: Option<ProposalFilter>,
    ) -> Result<Self> {
        let mut app = Self {
            api,
            triage,
            inbox_filter,
            proposal_filter,
            view: View::Inbox,
            items: Vec::new(),
            visible_items: Vec::new(),
            item: 0,
            staged: Vec::new(),
            batches: Vec::new(),
            batch: 0,
            edits: Vec::new(),
            visible_rows: Vec::new(),
            row: 0,
            filter: RowFilter::default(),
            filter_text: String::new(),
            filter_input: None,
            filter_error: None,
            sort: None,
            reverse: false,
            confirm: false,
            discard: None,
            help: false,
            status: String::new(),
            quit: false,
        };
        app.reload()?;
        Ok(app)
    }

    /// The shown batch's header (spec §8.2).
    pub fn header(&self) -> Option<String> {
        let batch = self.batches.get(self.batch)?;
        Some(header(self.triage, batch, batch.pending))
    }

    /// Read both views from the store; unapplied edits are dropped.
    fn reload(&mut self) -> Result<()> {
        self.reload_items()?;
        self.batches = match &self.proposal_filter {
            Some(filter) => self.api.batches(filter)?,
            None => Vec::new(),
        };
        self.batch = self.batch.min(self.batches.len().saturating_sub(1));
        self.show_batch();
        Ok(())
    }

    fn reload_items(&mut self) -> Result<()> {
        let mut filter = self.inbox_filter.clone();
        filter.limit = None;
        self.items = self.api.attention(&filter)?;
        self.refresh_visible();
        Ok(())
    }

    /// Take a fresh snapshot of the batch at `self.batch`.
    fn show_batch(&mut self) {
        self.edits = self
            .batches
            .get(self.batch)
            .map_or_else(Vec::new, |b| BatchSnapshot::from(b).rows);
        self.row = 0;
        self.refresh_visible();
    }

    pub fn set_filter(&mut self, text: &str) -> Result<()> {
        self.filter = text.parse()?;
        self.filter_text = text.to_owned();
        self.refresh_visible();
        Ok(())
    }

    fn refresh_visible(&mut self) {
        let now = Timestamp::now();
        self.visible_items = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.filter.matches((*item).into(), now))
            .map(|(i, _)| i)
            .collect();
        let rows = self.batches.get(self.batch).map_or(&[][..], |b| &b.rows);
        self.visible_rows = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| self.filter.matches((*row).into(), now))
            .map(|(i, _)| i)
            .collect();
        if let Some(sort) = self.sort {
            self.visible_items
                .sort_by(|&a, &b| sort.compare((&self.items[a]).into(), (&self.items[b]).into()));
            self.visible_rows
                .sort_by(|&a, &b| sort.compare((&rows[a]).into(), (&rows[b]).into()));
        }
        if self.reverse {
            self.visible_items.reverse();
            self.visible_rows.reverse();
        }
        if let Some(limit) = self.inbox_filter.limit {
            self.visible_items.truncate(limit);
        }
        self.item = self.item.min(self.visible_items.len().saturating_sub(1));
        self.row = self.row.min(self.visible_rows.len().saturating_sub(1));
    }

    pub fn sort_header(&self, name: &str) -> String {
        let active = match self.sort {
            Some(sort) => sort.name() == name,
            None => name == "age" || (self.view == View::Inbox && name == "tier"),
        };
        if active {
            format!("{name}{}", if self.reverse { '↓' } else { '↑' })
        } else {
            name.to_owned()
        }
    }

    fn filter_key(&mut self, key: KeyCode, mut text: String) -> Result<()> {
        match key {
            KeyCode::Esc => {
                self.filter_error = None;
                return self.set_filter("");
            }
            KeyCode::Enter if self.filter_error.is_none() => return Ok(()),
            KeyCode::Char(c) if !c.is_control() => text.push(c),
            KeyCode::Backspace => {
                text.pop();
            }
            _ => {}
        }
        self.filter_error = self.set_filter(&text).err().map(|e| format!("{e:#}"));
        self.filter_input = Some(text);
        Ok(())
    }

    /// Handle one key press; `open` opens a link in the browser.
    pub fn key(&mut self, key: KeyCode, open: &dyn Fn(&str) -> Result<()>) -> Result<()> {
        if self.help {
            self.help = false;
            return Ok(());
        }
        let key = if let Some(discard) = self.discard.take() {
            if key != KeyCode::Char('y') {
                self.status = "kept staged actions".into();
                return Ok(());
            }
            self.staged.clear();
            discard
        } else {
            key
        };
        if self.confirm {
            self.confirm = false;
            if key == KeyCode::Char('y') {
                match self.view {
                    View::Inbox => self.apply_inbox()?,
                    View::Triage => self.apply()?,
                }
            } else {
                self.status = "not applied".into();
            }
            return Ok(());
        }
        self.status.clear();
        if let Some(text) = self.filter_input.take() {
            return self.filter_key(key, text);
        }
        if !self.staged.is_empty() && matches!(key, KeyCode::Tab | KeyCode::Char('q' | 'R')) {
            self.discard = Some(key);
            self.status = format!(
                "discard {} staged rows? y discards, any other key cancels",
                self.staged.len()
            );
            return Ok(());
        }
        match (self.view, key) {
            (_, KeyCode::Char('q')) => self.quit = true,
            (_, KeyCode::Char('?')) => self.help = true,
            (_, KeyCode::Char('/')) => self.filter_input = Some(self.filter_text.clone()),
            (_, KeyCode::Esc) => self.set_filter("")?,
            (_, KeyCode::Char('S')) => {
                self.sort = match self.sort {
                    None => Some(SortColumn::Tier),
                    Some(sort) => sort.next(),
                };
                self.refresh_visible();
            }
            (_, KeyCode::Char('I')) => {
                self.reverse = !self.reverse;
                self.refresh_visible();
            }
            (View::Inbox, KeyCode::Tab) => self.view = View::Triage,
            (View::Triage, KeyCode::Tab) => self.view = View::Inbox,
            (_, KeyCode::Char('R')) => {
                self.reload()?;
                self.status = "reloaded".into();
            }
            (_, KeyCode::Char('j') | KeyCode::Down) => self.step(1),
            (_, KeyCode::Char('k') | KeyCode::Up) => self.step(-1),
            (_, KeyCode::Char('o')) => self.open(open),
            (View::Inbox, KeyCode::Char('d')) => self.stage(Action::Done),
            (View::Inbox, KeyCode::Char('r')) => self.stage(Action::Read),
            (View::Inbox, KeyCode::Char('a')) if !self.staged.is_empty() => {
                let done = self
                    .staged
                    .iter()
                    .filter(|(_, a)| *a == Action::Done)
                    .count();
                let read = self.staged.len() - done;
                self.confirm = true;
                self.status =
                    format!("apply {done} done, {read} read? y applies, any other key cancels");
            }
            (View::Triage, KeyCode::Char('x')) => {
                if let Some(&i) = self.visible_rows.get(self.row) {
                    let e = &mut self.edits[i];
                    e.excluded = !e.excluded;
                }
            }
            (View::Triage, KeyCode::Char('s')) => {
                if let Some(&i) = self.visible_rows.get(self.row) {
                    let e = &mut self.edits[i];
                    e.action = match e.action {
                        Action::Keep => Action::Read,
                        Action::Read => Action::Done,
                        Action::Done => Action::Keep,
                    };
                    e.excluded = false;
                }
            }
            (View::Triage, KeyCode::Char('a')) if !self.visible_rows.is_empty() => {
                self.confirm = true;
                self.status = format!(
                    "apply {} of {} rows? y applies, any other key cancels",
                    self.visible_rows.len(),
                    self.edits.len()
                );
            }
            (View::Triage, KeyCode::Char('n')) => self.turn(1),
            (View::Triage, KeyCode::Char('p')) => self.turn(-1),
            _ => {}
        }
        Ok(())
    }

    fn step(&mut self, by: isize) {
        let (cursor, len) = match self.view {
            View::Inbox => (&mut self.item, self.visible_items.len()),
            View::Triage => (&mut self.row, self.visible_rows.len()),
        };
        *cursor = cursor.saturating_add_signed(by).min(len.saturating_sub(1));
    }

    /// Show the next (`1`) or previous (`-1`) batch, dropping this one's edits.
    fn turn(&mut self, by: isize) {
        match self.batch.checked_add_signed(by) {
            Some(b) if b < self.batches.len() => {
                self.batch = b;
                self.show_batch();
            }
            _ => self.status = "no more batches".into(),
        }
    }

    fn open(&mut self, open: &dyn Fn(&str) -> Result<()>) {
        let url = match self.view {
            View::Inbox => self
                .visible_items
                .get(self.item)
                .map(|&i| &self.items[i].url),
            View::Triage => self
                .visible_rows
                .get(self.row)
                .map(|&i| &self.batches[self.batch].rows[i].url),
        };
        let Some(url) = url else { return };
        // The URL comes from the forge: anything but a web link could be an option or a file.
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            self.status = format!("not a web link: {url}");
        } else if let Err(e) = open(url) {
            self.status = format!("opening {url} failed: {e:#}");
        }
    }

    pub fn staged_action(&self, item: &AttentionItem) -> Option<Action> {
        let version = item.version();
        self.staged
            .iter()
            .find(|(v, _)| *v == version)
            .map(|(_, a)| *a)
    }

    fn stage(&mut self, action: Action) {
        let Some(&i) = self.visible_items.get(self.item) else {
            return;
        };
        let version = self.items[i].version();
        match self.staged.iter().position(|(v, _)| *v == version) {
            Some(i) if self.staged[i].1 == action => {
                self.staged.remove(i);
            }
            Some(i) => self.staged[i].1 = action,
            None => self.staged.push((version, action)),
        }
    }

    fn apply_inbox(&mut self) -> Result<()> {
        let mut outcomes = Vec::new();
        for (version, action) in &self.staged {
            let report = self
                .api
                .act(std::slice::from_ref(version), *action, Origin::Tui)?;
            outcomes.extend(report.rows.into_iter().map(|(_, o)| o));
        }
        self.staged.clear();
        self.status = summary(&outcomes);
        // The triage snapshot stays: a row this decided is skipped when the batch is applied.
        self.reload_items()
    }

    fn apply(&mut self) -> Result<()> {
        let snapshot = BatchSnapshot {
            rows: self
                .visible_rows
                .iter()
                .map(|&i| self.edits[i].clone())
                .collect(),
        };
        let report = self.api.apply_batch(&snapshot, Origin::Tui)?;
        let outcomes: Vec<_> = report.rows.into_iter().map(|(_, o)| o).collect();
        self.status = summary(&outcomes);
        // Applied rows leave the store's batches, so the same index shows what comes next.
        self.reload()
    }
}

/// Counts per outcome, then each failed row by its number (spec §11 status line).
fn summary(outcomes: &[Outcome]) -> String {
    let mut counts = Counts::default();
    let mut text = String::new();
    for (outcome, n) in outcomes.iter().zip(1..) {
        counts.add(outcome);
        if let Outcome::Failed(e) = outcome {
            text.push_str(&format!("; #{n} failed: {e}"));
        }
    }
    format!("{counts}{text}")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;

    use jiff::Timestamp;
    use pult_core::api::ThreadKey;
    use pult_core::domain::{ConnectionId, Thread, ThreadId};
    use pult_core::forge::ForgeError;
    use pult_core::store::{NewProposal, Store};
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

    pub struct Fixture {
        pub store: Store,
        pub forge: FakeForge,
        pub triage: Triage,
        pub names: Vec<String>,
    }

    pub fn at(hour: u32) -> Timestamp {
        format!("2026-12-10T{hour:02}:00:00Z").parse().unwrap()
    }

    impl Fixture {
        pub fn new() -> Self {
            let triage = Triage::parse(RULES).unwrap();
            let names = triage.rules.iter().map(|r| r.name.clone()).collect();
            Self {
                store: Store::open_in_memory().unwrap(),
                forge: FakeForge::default(),
                triage,
                names,
            }
        }

        /// Mirror unread thread `id` updated at `hour`, with `rule`'s proposal when given.
        pub fn seed(&self, id: &str, hour: u32, rule: Option<&str>) {
            let t = Thread {
                updated_at: at(hour),
                title: format!("Title {id}"),
                web_url: format!("https://github.com/example/repo/pull/{id}"),
                ..thread(id)
            };
            let gh = ConnectionId("github".into());
            self.store.upsert_thread(&gh, &t).unwrap();
            let Some(rule) = rule else { return };
            let r = self.triage.rules.iter().find(|r| r.name == rule).unwrap();
            self.store
                .propose(&NewProposal {
                    key: ThreadKey {
                        connection: gh,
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
        }

        pub fn app(&self, limit: Option<usize>) -> App<'_> {
            let api = Api::new(&self.store, &self.names, &self.forge);
            let filter = ProposalFilter {
                limit,
                ..Default::default()
            };
            App::new(api, &self.triage, InboxFilter::default(), Some(filter)).unwrap()
        }
    }

    /// Two inbox items (`a`, `b`), three `bots` proposals (`done`) and one `mention` (`keep`,
    /// so also an inbox item).
    pub fn fixture() -> Fixture {
        let f = Fixture::new();
        f.seed("a", 11, None);
        f.seed("b", 10, None);
        f.seed("1", 9, Some("bots"));
        f.seed("2", 11, Some("bots"));
        f.seed("3", 10, Some("bots"));
        f.seed("4", 8, Some("mention"));
        f
    }

    fn no_open(_: &str) -> Result<()> {
        panic!("nothing to open")
    }

    fn press(app: &mut App, keys: &str) {
        for c in keys.chars() {
            let key = match c {
                '\t' => KeyCode::Tab,
                c => KeyCode::Char(c),
            };
            app.key(key, &no_open).unwrap();
        }
    }

    fn done(id: &str) -> Call {
        Call::MarkDone(ThreadId(id.into()))
    }

    fn ids(app: &App) -> Vec<String> {
        app.items.iter().map(|i| i.thread_id.0.clone()).collect()
    }

    #[test]
    fn inbox_stages_and_applies_after_confirmation() {
        let f = fixture();
        let mut app = f.app(None);
        assert_eq!(ids(&app), ["4", "a", "b"]);
        press(&mut app, "jd");
        assert_eq!(app.staged_action(&app.items[1]), Some(Action::Done));
        press(&mut app, "d");
        assert_eq!(app.staged_action(&app.items[1]), None);
        press(&mut app, "rdrdjr");
        assert_eq!(app.staged_action(&app.items[1]), Some(Action::Done));
        assert_eq!(app.staged_action(&app.items[2]), Some(Action::Read));
        press(&mut app, "an");
        assert!(f.forge.writes().is_empty());
        assert_eq!(ids(&app), ["4", "a", "b"]);
        press(&mut app, "a");
        assert!(app.status.starts_with("apply 1 done, 1 read?"));
        assert!(f.forge.writes().is_empty());
        press(&mut app, "y");
        assert_eq!(
            f.forge.writes(),
            [done("a"), Call::MarkRead(ThreadId("b".into()))]
        );
        assert!(app.status.starts_with("applied 2, overridden 0"));
        assert_eq!(ids(&app), ["4"]);
        assert_eq!(app.item, 0, "the cursor follows the shrinking list");
        assert!(app.staged.is_empty());
    }

    #[test]
    fn leaving_inbox_with_staged_rows_requires_confirmation() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, "dq");
        assert!(!app.quit);
        assert!(app.status.starts_with("discard 1 staged rows?"));
        press(&mut app, "n");
        assert_eq!(app.staged_action(&app.items[0]), Some(Action::Done));
        press(&mut app, "R");
        assert!(app.status.starts_with("discard 1 staged rows?"));
        press(&mut app, "n	");
        assert_eq!(app.view, View::Inbox);
        press(&mut app, "y");
        assert_eq!(app.view, View::Triage);
        assert!(app.staged.is_empty());
        press(&mut app, "	rRy");
        assert!(app.staged.is_empty());
        assert_eq!(app.status, "reloaded");
        press(&mut app, "dqy");
        assert!(app.quit);
        assert!(f.forge.writes().is_empty());
    }

    #[test]
    fn staged_actions_skip_newer_thread_versions() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, "jd");
        f.seed("a", 12, None);
        press(&mut app, "ay");
        assert!(f.forge.writes().is_empty());
        assert!(app.status.contains("skipped 1"));
        assert_eq!(ids(&app), ["4", "a", "b"]);
        assert!(app.staged.is_empty());
    }

    #[test]
    fn filter_edits_live_and_invalid_term_keeps_last_valid_rows() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, "/tier:notify");
        assert_eq!(app.visible_items, [0]);
        press(&mut app, "|");
        assert!(app.filter_error.is_some());
        assert_eq!(app.visible_items, [0]);
        app.key(KeyCode::Enter, &no_open).unwrap();
        assert!(app.filter_input.is_some());
        app.key(KeyCode::Backspace, &no_open).unwrap();
        assert!(app.filter_error.is_none());
        app.key(KeyCode::Enter, &no_open).unwrap();
        assert_eq!(app.filter_text, "tier:notify");
        assert!(app.filter_input.is_none());
        app.key(KeyCode::Esc, &no_open).unwrap();
        assert_eq!(app.visible_items, [0, 1, 2]);
        assert!(app.filter_text.is_empty());
    }

    #[test]
    fn filtered_sorted_triage_applies_only_visible_edits() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, "\tnx"); // Exclude thread 2, then hide it.
        app.set_filter("!\"Title 2\"").unwrap();
        assert_eq!(app.visible_rows, [1, 2]);
        press(&mut app, "SSSSSSS"); // Sort by title: thread 1, then 3.
        assert_eq!(app.visible_rows, [2, 1]);
        assert_eq!(app.sort_header("title"), "title↑");
        press(&mut app, "I");
        assert_eq!(app.visible_rows, [1, 2]);
        assert_eq!(app.sort_header("title"), "title↓");
        press(&mut app, "Is"); // Thread 1 becomes keep.
        assert_eq!(app.edits[2].action, Action::Keep);
        press(&mut app, "a");
        assert!(app.confirm && app.status.starts_with("apply 2 of 3 rows?"));
        assert!(f.forge.writes().is_empty());
        press(&mut app, "y");
        assert_eq!(f.forge.writes(), [done("3")]);
        let pending: Vec<_> = app
            .batches
            .iter()
            .flat_map(|b| &b.rows)
            .map(|r| r.thread_id.0.as_str())
            .collect();
        assert!(
            pending.contains(&"2"),
            "the hidden exclusion was not applied"
        );
        app.set_filter("missing").unwrap();
        press(&mut app, "xsa");
        assert!(!app.confirm);
    }

    #[test]
    fn inbox_filter_precedes_limit_and_stage_uses_visible_thread_version() {
        let f = fixture();
        let api = Api::new(&f.store, &f.names, &f.forge);
        let inbox = InboxFilter {
            limit: Some(1),
            ..Default::default()
        };
        let mut app = App::new(api, &f.triage, inbox, None).unwrap();
        assert_eq!(app.visible_items, [0]);
        app.set_filter("\"Title b\"").unwrap();
        assert_eq!(app.visible_items, [2]);
        press(&mut app, "d");
        app.set_filter("\"Title a\"").unwrap();
        press(&mut app, "r");
        assert_eq!(app.staged_action(&app.items[2]), Some(Action::Done));
        assert_eq!(app.staged_action(&app.items[1]), Some(Action::Read));
        press(&mut app, "ay");
        assert_eq!(
            f.forge.writes(),
            [done("b"), Call::MarkRead(ThreadId("a".into()))]
        );
    }

    #[test]
    fn moves_within_bounds() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, "kkjjjjj");
        assert_eq!(app.item, 2);
        app.key(KeyCode::Up, &no_open).unwrap();
        assert_eq!(app.item, 1);
        press(&mut app, "\tjjjj");
        assert_eq!((app.view, app.row, app.item), (View::Triage, 0, 1));
        press(&mut app, "n");
        app.key(KeyCode::Down, &no_open).unwrap();
        press(&mut app, "jjj");
        assert_eq!(app.row, 2);
    }

    #[test]
    fn triage_edits_and_applies_after_confirmation() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, "\tn");
        assert_eq!(
            app.header().unwrap(),
            "rule bots (on-demand, done): when bot; 3 pending"
        );
        // Rows: 2, 3, 1. Exclude 2; set 3 to keep (done -> keep); set 1 to read.
        press(&mut app, "xjsjss");
        assert!(app.edits[0].excluded);
        assert_eq!(app.edits[1].action, Action::Keep);
        assert_eq!(app.edits[2].action, Action::Read);
        press(&mut app, "a");
        assert!(app.confirm && app.status.starts_with("apply 3 of 3 rows"));
        assert!(f.forge.writes().is_empty());
        press(&mut app, "y");
        assert_eq!(f.forge.writes(), [Call::MarkRead(ThreadId("1".into()))]);
        assert_eq!(
            app.status,
            "applied 0, overridden 2, excluded 1, skipped 0, stale 0, failed 0"
        );
        // Only `mention` is left; the cursor stays in range.
        assert_eq!(app.batches.len(), 1);
        assert_eq!(app.batch, 0);
        assert_eq!(app.edits.len(), 1);
    }

    #[test]
    fn any_key_but_y_cancels_apply() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, "\tan");
        assert!(f.forge.writes().is_empty());
        assert_eq!(app.status, "not applied");
        assert_eq!(app.batch, 0, "the cancelling key does nothing else");
    }

    #[test]
    fn leaving_a_batch_drops_its_edits() {
        let f = fixture();
        let mut app = f.app(None);
        press(&mut app, "\tnxn");
        assert_eq!(app.status, "no more batches");
        assert!(app.edits[0].excluded, "a failed turn keeps the batch");
        press(&mut app, "pp");
        assert_eq!(app.status, "no more batches");
        press(&mut app, "n");
        assert!(!app.edits[0].excluded);
        // Inbox actions and Tab keep the snapshot.
        press(&mut app, "x\tday\t");
        assert!(app.edits[0].excluded);
        press(&mut app, "R");
        assert!(!app.edits[0].excluded, "reload takes a fresh snapshot");
        assert_eq!(app.status, "reloaded");
    }

    #[test]
    fn applies_only_the_snapshot_shown() {
        let f = fixture();
        let mut app = f.app(None);
        f.seed("5", 12, Some("bots"));
        f.seed("3", 12, Some("bots"));
        press(&mut app, "\tnay");
        assert_eq!(f.forge.writes(), [done("2"), done("1")]);
        assert!(
            app.status
                .contains("applied 2, overridden 0, excluded 0, skipped 1")
        );
        // The reload shows the newer proposals.
        assert_eq!(app.batch, 1);
        assert_eq!(app.edits.len(), 2);
    }

    #[test]
    fn limit_batches_and_failed_rows_stay() {
        let f = fixture();
        f.forge
            .fail(done("3"), ForgeError::Other(anyhow::anyhow!("boom")));
        let mut app = f.app(Some(2));
        assert_eq!(app.batches.len(), 3);
        press(&mut app, "\tnay");
        assert_eq!(f.forge.writes(), [done("2"), done("3")]);
        assert!(
            app.status
                .ends_with("skipped 0, stale 0, failed 1; #2 failed: boom"),
            "{}",
            app.status
        );
        assert_eq!(
            app.header().unwrap(),
            "rule bots (on-demand, done): when bot; 2 pending"
        );
        let shown: Vec<_> = app.batches[1].rows.iter().map(|r| &r.thread_id.0).collect();
        assert_eq!(shown, ["3", "1"]);
    }

    #[test]
    fn opens_web_links_only() {
        let f = fixture();
        f.store
            .upsert_thread(
                &ConnectionId("github".into()),
                &Thread {
                    updated_at: at(12),
                    web_url: "--evil".into(),
                    ..thread("z")
                },
            )
            .unwrap();
        let mut app = f.app(None);
        press(&mut app, "j");
        assert_eq!(app.items[1].thread_id.0, "z");
        let opened = RefCell::new(Vec::new());
        let open = |url: &str| {
            opened.borrow_mut().push(url.to_owned());
            Ok(())
        };
        app.key(KeyCode::Char('o'), &open).unwrap();
        assert_eq!(app.status, "not a web link: --evil");
        press(&mut app, "\tn");
        app.key(KeyCode::Char('o'), &open).unwrap();
        assert_eq!(*opened.borrow(), ["https://github.com/example/repo/pull/2"]);
        let fail = |_: &str| Err(anyhow::anyhow!("no browser"));
        app.key(KeyCode::Char('o'), &fail).unwrap();
        assert!(app.status.ends_with("failed: no browser"), "{}", app.status);
    }

    #[test]
    fn help_and_quit() {
        let f = Fixture::new();
        let mut app = f.app(None);
        press(&mut app, "?");
        assert!(app.help);
        press(&mut app, "q");
        assert!(
            !app.help && !app.quit,
            "the key closing help does nothing else"
        );
        press(&mut app, "dxsanpq");
        assert!(app.quit);
        assert!(f.forge.calls().is_empty());
    }
}
