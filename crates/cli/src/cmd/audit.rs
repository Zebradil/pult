//! `pult audit` lists the recorded forge writes (spec §5.5).

use std::io::Write;
use std::process::ExitCode;

use anyhow::Result;
use jiff::Timestamp;
use pult_core::config;
use pult_core::store::Store;

use crate::{Global, term};

#[derive(clap::Args)]
pub struct Args {
    /// Only entries at or after this RFC 3339 timestamp
    #[arg(long, value_name = "TIMESTAMP")]
    since: Option<Timestamp>,
    /// List the merges from the dashboard instead of the writes to notification threads
    #[arg(long)]
    merges: bool,
    /// Print the audit entries as JSON
    #[arg(long)]
    json: bool,
}

pub fn run(global: &Global, args: &Args) -> Result<ExitCode> {
    let state_dir = config::state_dir(global.state_dir.as_deref())?;
    let store = Store::open(&state_dir)?;
    if args.merges {
        return merges(&store, args);
    }
    let rows = store.audit_log(args.since)?;
    let mut out = std::io::stdout().lock();
    if args.json {
        serde_json::to_writer_pretty(&mut out, &rows)?;
        writeln!(out)?;
    } else {
        let rows: Vec<_> = rows
            .into_iter()
            .map(|r| {
                vec![
                    r.at.to_string(),
                    r.connection.0,
                    r.thread_id.0,
                    r.repo.0,
                    r.action.as_str().into(),
                    r.origin,
                    r.rule.unwrap_or_else(|| "-".into()),
                    r.result,
                    r.title,
                ]
            })
            .collect();
        let headings = [
            "at",
            "connection",
            "thread",
            "repo",
            "action",
            "origin",
            "rule",
            "result",
            "title",
        ];
        out.write_all(table(&headings, &rows).as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn merges(store: &Store, args: &Args) -> Result<ExitCode> {
    let rows = store.merges(args.since)?;
    let mut out = std::io::stdout().lock();
    if args.json {
        serde_json::to_writer_pretty(&mut out, &rows)?;
        writeln!(out)?;
    } else {
        let rows: Vec<_> = rows
            .into_iter()
            .map(|r| {
                let pull = format!("{}#{}", r.repo.0, r.number);
                let at = r.at.to_string();
                vec![at, r.connection.0, pull, r.head, r.user, r.result, r.title]
            })
            .collect();
        let headings = [
            "at",
            "connection",
            "pull request",
            "commit",
            "user",
            "result",
            "title",
        ];
        out.write_all(table(&headings, &rows).as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

/// Cut to the terminal's width, but not when the output goes elsewhere.
fn table(headings: &[&str], rows: &[Vec<String>]) -> String {
    let width = match term::interactive() {
        true => term::width(),
        false => usize::MAX,
    };
    term::table(headings, rows, None, width)
}
