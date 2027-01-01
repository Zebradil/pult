//! Approving and merging a pull request (spec §13.5). GraphQL, because its errors say why GitHub
//! refuses, and one request reads everything the decision needs.

use std::time::Duration;

use anyhow::Context as _;
use pult_core::domain::RepoName;
use pult_core::forge::{ForgeError, MergeState, Result};
use serde::Deserialize;
use serde_json::json;

use crate::bot::{Found, RETRIES, ask};
use crate::client::Client;
use crate::overview::{Pull, pull, pull_fields};

const STATE: &str = concat!(
    "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) {
    state mergeable author { __typename }
    ",
    pull_fields!(),
    "
  } }
}"
);

const TARGET: &str = "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    squashMergeAllowed rebaseMergeAllowed
    pullRequest(number: $number) { id merged }
  }
}";

const APPROVE: &str = "mutation($id: ID!, $commit: GitObjectID!) {
  addPullRequestReview(input: {pullRequestId: $id, commitOID: $commit, event: APPROVE}) {
    clientMutationId
  }
}";

const MERGE: &str = "mutation($id: ID!, $commit: GitObjectID!, $method: PullRequestMergeMethod!) {
  mergePullRequest(input: {pullRequestId: $id, expectedHeadOid: $commit, mergeMethod: $method}) {
    clientMutationId
  }
}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WithPull<T> {
    pull_request: Option<T>,
}

#[derive(Deserialize)]
struct State {
    state: String,
    mergeable: String,
    /// `null` when the account is gone.
    author: Option<Author>,
    #[serde(flatten)]
    pull: Pull,
}

#[derive(Deserialize)]
struct Author {
    #[serde(rename = "__typename")]
    kind: String,
}

#[derive(Deserialize)]
struct Target {
    #[serde(rename = "squashMergeAllowed")]
    squash: bool,
    #[serde(rename = "rebaseMergeAllowed")]
    rebase: bool,
    /// GitHub answers with an error when there is none.
    #[serde(rename = "pullRequest")]
    pull: Id,
}

#[derive(Deserialize)]
struct Id {
    id: String,
    merged: bool,
}

pub(crate) fn merge_state(
    client: &Client,
    repo: &RepoName,
    number: u64,
) -> Result<Option<MergeState>> {
    let look = || -> Result<Option<MergeState>> {
        let found: Found<WithPull<State>> = ask(client, repo, STATE, json!({"number": number}))?;
        Ok(found
            .repository
            .and_then(|r| r.pull_request)
            .map(|p| MergeState {
                open: p.state == "OPEN",
                by_bot: p.author.is_some_and(|a| a.kind == "Bot"),
                conflict: match (p.mergeable.as_str(), p.pull.merge_state_status.as_str()) {
                    ("CONFLICTING", _) => Some(true),
                    // Two fields, so one may be known before the other.
                    (_, "UNKNOWN") => None,
                    ("MERGEABLE", _) => Some(false),
                    _ => None,
                },
                pull: pull(p.pull),
            }))
    };
    let mut state = look()?;
    // A merge a moment ago makes GitHub work it out again for the others of the repository. Until
    // then it does not say that a branch is behind, and the approval would be given for nothing.
    for seconds in RETRIES {
        if !state.as_ref().is_some_and(|s| s.conflict.is_none()) {
            break;
        }
        std::thread::sleep(Duration::from_secs(seconds));
        state = look()?;
    }
    Ok(state)
}

/// Before the second try: GitHub may not count the approval yet, or still be busy with the base a
/// merge moved a moment ago.
const RETRY: Duration = Duration::from_secs(3);

pub(crate) fn approve_and_merge(
    client: &Client,
    repo: &RepoName,
    number: u64,
    commit: &str,
) -> Result<()> {
    let target = target(client, repo, number)?;
    let id = target.pull.id;
    let method = match (target.squash, target.rebase) {
        (true, _) => "SQUASH",
        (false, true) => "REBASE",
        (false, false) => "MERGE",
    };
    let write = |mutation: &str, variables: serde_json::Value| {
        ask::<serde_json::Value>(client, repo, mutation, variables).map(drop)
    };
    let approval = json!({"id": id, "commit": commit});
    write(APPROVE, approval).map_err(|e| context(e, "not approved"))?;
    let merge = || {
        let variables = json!({"id": id, "commit": commit, "method": method});
        write(MERGE, variables)
    };
    let again = |e| match e {
        ForgeError::Other(_) => {
            std::thread::sleep(RETRY);
            // The answer of a merge that worked can get lost.
            match self::target(client, repo, number)?.pull.merged {
                true => Ok(()),
                false => merge(),
            }
        }
        e => Err(e),
    };
    merge()
        .or_else(again)
        .map_err(|e| context(e, "approved, but the merge is not confirmed"))
}

fn target(client: &Client, repo: &RepoName, number: u64) -> Result<Target> {
    let found: Found<Target> = ask(client, repo, TARGET, json!({"number": number}))?;
    let gone = || format!("{}#{number} is gone", repo.0);
    Ok(found.repository.with_context(gone)?)
}

/// Gives up the kind of the error: what already happened to the pull request matters more.
fn context(e: ForgeError, what: &'static str) -> ForgeError {
    anyhow::Error::from(e).context(what).into()
}
