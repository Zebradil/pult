//! Notifications polling (spec §6.2) and the mapping to domain threads.

use std::collections::HashMap;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use pult_core::domain::{RepoName, SubjectKind, Thread, ThreadId};
use pult_core::forge::{Poll, PollCursor, Result};
use serde::Deserialize;

use crate::client::{Client, JSON, check, header, required};

/// GitHub files some notifications late, so each poll asks again this far back.
const LOOKBACK: SignedDuration = SignedDuration::from_mins(10);

#[derive(Deserialize)]
struct Notification {
    id: String,
    unread: bool,
    reason: String,
    updated_at: Timestamp,
    subject: Subject,
    repository: Repository,
}

#[derive(Deserialize)]
struct Subject {
    title: String,
    /// API URL of the PR, issue or release; absent for check suites.
    url: Option<String>,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
    html_url: String,
}

pub(crate) fn poll(client: &Client, cursor: &PollCursor) -> Result<Poll> {
    let started = Timestamp::now();
    let path = "/notifications";
    let what = "GET /notifications";
    let mut req = client
        .get(path, JSON)?
        .query("all", "true")
        .query("per_page", "50");
    if let Some(since) = cursor.since {
        // Whole seconds, as GitHub documents the parameter.
        req = req.query("since", since.strftime("%Y-%m-%dT%H:%M:%SZ").to_string());
    }
    if let Some(last_modified) = &cursor.last_modified {
        req = req.header("If-Modified-Since", last_modified);
    }
    let res = required(what, check(what, req.call())?)?;
    let poll_interval = Duration::from_secs(
        header(&res, "x-poll-interval")
            .and_then(|v| v.parse().ok())
            .unwrap_or(60),
    );
    if res.status() == 304 {
        return Ok(Poll::NotModified { poll_interval });
    }
    let last_modified = header(&res, "last-modified");
    let threads = dedupe(client.pages::<Notification>(path, res)?)
        .into_iter()
        .map(thread)
        .collect();
    Ok(Poll::Modified {
        threads,
        cursor: PollCursor {
            last_modified,
            since: Some(started - LOOKBACK),
        },
        poll_interval,
    })
}

/// One entry per thread id, keeping the newest version; pages can overlap when threads move
/// while paging.
fn dedupe(items: Vec<Notification>) -> Vec<Notification> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Notification> = Vec::with_capacity(items.len());
    for n in items {
        match index.get(&n.id) {
            Some(&i) if out[i].updated_at < n.updated_at => out[i] = n,
            Some(_) => {}
            None => {
                index.insert(n.id.clone(), out.len());
                out.push(n);
            }
        }
    }
    out
}

fn thread(n: Notification) -> Thread {
    let kind = SubjectKind::from(n.subject.kind);
    let number = match kind {
        SubjectKind::PullRequest | SubjectKind::Issue => n
            .subject
            .url
            .as_deref()
            .and_then(|url| url.rsplit('/').next()?.parse().ok()),
        _ => None,
    };
    let repo_url = n.repository.html_url;
    let web_url = match (&kind, number) {
        (SubjectKind::PullRequest, Some(n)) => format!("{repo_url}/pull/{n}"),
        (SubjectKind::Issue, Some(n)) => format!("{repo_url}/issues/{n}"),
        (SubjectKind::CheckSuite, _) => format!("{repo_url}/actions"),
        _ => repo_url,
    };
    Thread {
        id: ThreadId(n.id),
        repo: RepoName(n.repository.full_name),
        kind,
        title: n.subject.title,
        number,
        reason: n.reason,
        unread: n.unread,
        updated_at: n.updated_at,
        web_url,
    }
}
