//! `pult deps` (spec §14): the pull requests that would update each repository's GitHub Actions.

use std::fmt::Write as _;
use std::process::ExitCode;

use anyhow::Result;
use jiff::Timestamp;
use pult_core::config::{self, Config};
use pult_core::deps::{self, Done, RepoPlan};
use pult_core::domain::RepoName;

use crate::Global;
use crate::forges::{Forges, select};
use crate::term;

#[derive(clap::Args)]
pub struct Args {
    /// Only this repository, `owner/name`; repeatable
    #[arg(value_name = "REPO")]
    pub repos: Vec<String>,
    /// Only this connection; repeatable
    #[arg(long, value_name = "ID")]
    pub connection: Vec<String>,
    /// Open, update and close the pull requests; needs a connection with a GitHub App
    #[arg(long)]
    pub apply: bool,
    /// Print the plan as JSON
    #[arg(long)]
    pub json: bool,
}

pub fn run(global: &Global, args: &Args) -> Result<ExitCode> {
    let config_dir = config::config_dir(global.config_dir.as_deref())?;
    let config = Config::load(&config_dir)?;
    let connections = select(&config, &args.connection)?;
    let only: Vec<RepoName> = args.repos.iter().cloned().map(RepoName).collect();
    let forges = Forges::new(&config);
    let plans = deps::run(
        &config,
        &config_dir,
        &connections,
        &only,
        &forges,
        Timestamp::now(),
        args.apply,
    )?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&plans)?);
    } else {
        print!("{}", render(&plans));
    }
    Ok(match plans.iter().any(|p| p.error.is_some()) {
        true => ExitCode::FAILURE,
        false => ExitCode::SUCCESS,
    })
}

/// Each repository with its pull requests, their updates, and the notes (spec §14.5).
fn render(plans: &[RepoPlan]) -> String {
    let mut out = String::new();
    let mut line = |indent: usize, text: String| {
        writeln!(out, "{:indent$}{}", "", term::clean(&text)).expect("writing to a String");
    };
    for plan in plans {
        line(0, plan.repo.0.clone());
        if let Some(e) = &plan.error {
            line(2, format!("error: {e}"));
        }
        if plan.error.is_none()
            && plan.pulls.is_empty()
            && plan.notes.is_empty()
            && plan.actions.is_empty()
        {
            line(2, "up to date".to_owned());
        }
        for pull in &plan.pulls {
            line(2, pull.branch.clone());
            for u in &pull.updates {
                let kind = format!("{:?}", u.kind).to_lowercase();
                let places = match u.places.len() {
                    1 => String::new(),
                    n => format!(", {n} places"),
                };
                let text = format!("{} {} → {} ({kind}{places})", u.package.0, u.from, u.to);
                line(4, text);
            }
        }
        for a in &plan.actions {
            let done = match a.done {
                Done::Opened => "opened",
                Done::Updated => "updated",
                Done::Unchanged => "already up to date",
                Done::Pending => "unchanged, GitHub is still checking whether it can be merged",
                Done::Closed => "closed, nothing left to update",
                Done::Foreign => "left alone, its branch is gone or someone else pushed to it",
                Done::Skipped => "skipped, closed earlier without a merge",
            };
            let url = a.url.as_deref().unwrap_or_default();
            let text = format!("{}: {done} {url}", a.branch);
            line(2, text.trim_end().to_owned());
        }
        for n in &plan.notes {
            line(2, format!("note: {}: {}", n.package.0, n.text));
        }
    }
    let pulls: usize = plans.iter().map(|p| p.pulls.len()).sum();
    let failed = plans.iter().filter(|p| p.error.is_some()).count();
    let repos = plans.len();
    line(0, String::new());
    line(
        0,
        format!("{repos} repositories, {pulls} pull requests, {failed} errors"),
    );
    out
}
