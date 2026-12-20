//! `pult tui` (spec §11): full-screen inbox and triage views over the command/query API. It
//! reads the store and never polls the forge.

mod app;
mod view;

use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result};
use jiff::Timestamp;
use pult_core::api::{Api, InboxFilter, ProposalFilter};
use pult_core::config::{self, Config};
use pult_core::domain::ConnectionId;
use pult_core::filter::RowFilter;
use pult_core::owners::OwnersFile;
use pult_core::rules::Triage;
use pult_core::store::Store;
use pult_core::sync;
use ratatui::crossterm::event::{self, KeyCode, KeyEvent, KeyModifiers};

use crate::cmd::inbox::TierFilter;
use crate::forges::{self, Forges};
use crate::{Global, UsageError, term};

#[derive(clap::Args)]
pub struct Args {
    /// Only proposals of this rule, in the triage view (repeatable)
    #[arg(long, value_name = "NAME")]
    pub rule: Vec<String>,
    /// Only this tier; `none` for inbox threads no rule matched (repeatable)
    #[arg(long, value_name = "TIER")]
    pub tier: Vec<TierFilter>,
    /// Only threads whose repository matches owner/repo or owner/* (repeatable)
    #[arg(long, value_name = "PATTERN")]
    pub repo: Vec<String>,
    /// Only threads of this connection (repeatable)
    #[arg(long, value_name = "ID")]
    pub connection: Vec<String>,
    /// Filter expression, e.g. "tier:notify|digest repo:owner/* is:unread"
    #[arg(long, default_value = "", value_name = "EXPRESSION")]
    pub filter: String,
    /// At most this many inbox items, and rows per triage batch
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub limit: Option<u64>,
}

pub fn run(global: &Global, args: &Args) -> Result<ExitCode> {
    args.filter
        .parse::<RowFilter>()
        .map_err(|error| UsageError(format!("invalid --filter: {error:#}")))?;
    if !term::interactive() {
        eprintln!("pult tui needs a terminal");
        return Ok(ExitCode::from(2));
    }
    let config_dir = config::config_dir(global.config_dir.as_deref())?;
    let state_dir = config::state_dir(global.state_dir.as_deref())?;
    let config = Config::load(&config_dir)?;
    let triage = Triage::load(&config_dir.join("triage.toml"))?;
    let owners = OwnersFile::load(&config_dir.join("owners.toml"))?;
    let connections = match args.connection.as_slice() {
        [] => Vec::new(),
        wanted => forges::select(&config, wanted)?,
    };
    let (inbox, proposals) = filters(args, connections);
    let store = Store::open(&state_dir)?;
    // As at the start of `pult triage` (spec §5.6), so batches follow the current rules.
    sync::repropose(&store, &triage, &owners)?;
    let forges = Forges::new(&config);
    let names: Vec<String> = triage.rules.iter().map(|r| r.name.clone()).collect();
    let api = Api::new(&store, &names, &forges);
    let mut app = app::App::new(api, &triage, inbox, proposals)?;
    app.set_filter(&args.filter)?;
    let mut terminal = ratatui::try_init().context("setting up the terminal")?;
    let result = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    result?;
    Ok(ExitCode::SUCCESS)
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut app::App) -> Result<()> {
    let color = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    while !app.quit {
        terminal.draw(|f| view::draw(f, app, Timestamp::now(), color))?;
        let Some(key) = event::read()?.as_key_press_event() else {
            continue;
        };
        // Raw mode swallows Ctrl-C; clear the filter editor or quit through the usual confirmation.
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            let code = if app.filter_input.is_some() {
                KeyCode::Esc
            } else {
                KeyCode::Char('q')
            };
            app.key(code, &open)?;
            continue;
        }
        // Ctrl-D and the like must not act as the bare letter: `d` marks a thread done.
        let Some(code) = plain(key) else {
            continue;
        };
        app.key(code, &open)?;
    }
    Ok(())
}

/// The key's code, unless Ctrl or Alt is held: such chords are not the bare key's command.
fn plain(key: KeyEvent) -> Option<KeyCode> {
    (!key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT))
    .then_some(key.code)
}

/// The inbox filter (spec §9.4) and the proposal filter (§8.1) from the flags; no proposal
/// filter when `--tier` names only `none`, since every proposal has a tier.
fn filters(args: &Args, connections: Vec<ConnectionId>) -> (InboxFilter, Option<ProposalFilter>) {
    let limit = args.limit.map(|n| n as usize);
    let tiers: Vec<_> = args.tier.iter().filter_map(|t| t.0).collect();
    let proposals = (args.tier.is_empty() || !tiers.is_empty()).then(|| ProposalFilter {
        rules: args.rule.clone(),
        tiers,
        repos: args.repo.clone(),
        connections: connections.clone(),
        limit,
    });
    let inbox = InboxFilter {
        tiers: args.tier.iter().map(|t| t.0).collect(),
        repos: args.repo.clone(),
        connections,
        limit,
        query: RowFilter::default(),
    };
    (inbox, proposals)
}

/// Open `url` in the browser without waiting for it (spec §11).
fn open(url: &str) -> Result<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("running {program}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use pult_core::domain::Tier;

    use super::*;

    fn args(tier: &[&str]) -> Args {
        Args {
            rule: vec!["bots".into()],
            tier: tier.iter().map(|t| t.parse().unwrap()).collect(),
            repo: vec!["octo-org/*".into()],
            connection: Vec::new(),
            filter: String::new(),
            limit: Some(5),
        }
    }

    #[test]
    fn flags_become_both_filters() {
        let gh = vec![ConnectionId("github".into())];
        let (inbox, proposals) = filters(&args(&["notify", "none"]), gh.clone());
        assert_eq!(inbox.tiers, [Some(Tier::Notify), None]);
        assert_eq!(
            (inbox.repos, inbox.connections),
            (vec!["octo-org/*".to_owned()], gh)
        );
        assert_eq!(inbox.limit, Some(5));
        let proposals = proposals.unwrap();
        assert_eq!(proposals.tiers, [Tier::Notify]);
        assert_eq!(proposals.rules, ["bots"]);
        assert_eq!(proposals.limit, Some(5));
        assert!(filters(&args(&[]), Vec::new()).1.unwrap().tiers.is_empty());
        assert!(filters(&args(&["none"]), Vec::new()).1.is_none());
    }

    #[test]
    fn invalid_startup_filter_is_a_usage_error() {
        let mut args = args(&[]);
        args.filter = "age<bogus".into();
        let global = Global {
            config_dir: None,
            state_dir: None,
        };
        let error = run(&global, &args).unwrap_err();
        assert!(error.is::<UsageError>());
    }

    #[test]
    fn control_and_alt_chords_are_not_bare_keys() {
        let key = |m| KeyEvent::new(KeyCode::Char('d'), m);
        assert_eq!(plain(key(KeyModifiers::NONE)), Some(KeyCode::Char('d')));
        assert_eq!(plain(key(KeyModifiers::SHIFT)), Some(KeyCode::Char('d')));
        assert_eq!(plain(key(KeyModifiers::CONTROL)), None);
        assert_eq!(plain(key(KeyModifiers::ALT)), None);
    }
}
