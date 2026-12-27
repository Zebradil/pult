//! Failed workflow run lookup for CI threads (spec §6.6).

use jiff::Timestamp;
use pult_core::domain::{Thread, WorkflowRun};
use pult_core::forge::Result;
use serde::Deserialize;

use crate::client::{Client, JSON, check, decode};

#[derive(Deserialize)]
struct Runs {
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    id: u64,
    name: Option<String>,
    head_branch: Option<String>,
    html_url: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

pub(crate) fn failed_run(client: &Client, thread: &Thread) -> Result<Option<WorkflowRun>> {
    let path = format!("/repos/{}/actions/runs", thread.repo.0);
    let what = format!("GET {path}");
    let (workflow, branch) = parse_title(&thread.title).unzip();
    let mut req = client
        .get(&path, JSON)?
        .query("status", "failure")
        .query("per_page", "100");
    if let Some(branch) = branch {
        req = req.query("branch", branch);
    }
    let Some(mut res) = check(&what, req.call())? else {
        return Ok(None);
    };
    let runs: Runs = decode(&what, &mut res)?;
    // A run is created before the failure that notifies about it; its updated_at can move later
    // (re-runs, log cleanup), so created_at is the safer "not newer than the thread" test.
    Ok(runs
        .workflow_runs
        .into_iter()
        .filter(|r| r.created_at <= thread.updated_at)
        .filter(|r| workflow.is_none_or(|w| r.name.as_deref() == Some(w)))
        .max_by_key(|r| r.created_at)
        .map(|r| WorkflowRun {
            id: r.id,
            name: r.name.unwrap_or_default(),
            branch: r.head_branch.unwrap_or_default(),
            web_url: r.html_url,
            updated_at: r.updated_at,
        }))
}

/// Workflow name and branch from a CheckSuite title, including re-run attempts.
fn parse_title(title: &str) -> Option<(&str, &str)> {
    // Branch names have no spaces, so the last " for " is the separator.
    let (head, rest) = title.rsplit_once(" for ")?;
    let branch = rest.strip_suffix(" branch")?;
    let (workflow, suffix) = head.rsplit_once(" workflow run")?;
    let verb = if let Some(attempt) = suffix.strip_prefix(", Attempt #") {
        let (number, verb) = attempt.split_once(' ')?;
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        verb
    } else {
        suffix.strip_prefix(' ')?
    };
    (!verb.trim().is_empty() && !branch.is_empty() && !branch.contains(' '))
        .then_some((workflow, branch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ci_titles() {
        assert_eq!(
            parse_title("Build and test workflow run failed for feature/x branch"),
            Some(("Build and test", "feature/x"))
        );
        assert_eq!(
            parse_title("CI workflow run cancelled for main branch"),
            Some(("CI", "main"))
        );
        assert_eq!(
            parse_title("CI workflow run failed at startup for main branch"),
            Some(("CI", "main"))
        );
        assert_eq!(
            parse_title("CI workflow run, Attempt #2 failed for main branch"),
            Some(("CI", "main"))
        );
        assert_eq!(
            parse_title("CI workflow run queued for main branch"),
            Some(("CI", "main"))
        );
        assert_eq!(parse_title("CI workflow run for main branch"), None);
        assert_eq!(
            parse_title("CI workflow run, Attempt #x failed for main branch"),
            None
        );
        assert_eq!(
            parse_title("CI workflow run, Attempt #2 for main branch"),
            None
        );
        assert_eq!(parse_title("CI workflow run failed for a b branch"), None);
        assert_eq!(parse_title("Something else"), None);
    }
}
