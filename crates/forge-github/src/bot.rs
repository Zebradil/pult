//! Branches and pull requests of the dependency bot (spec §14.6). Every write needs a GitHub App:
//! only its commits can be told from a person's.

use std::time::Duration;

use anyhow::{Context as _, anyhow};
use pult_core::domain::RepoName;
use pult_core::forge::{BranchHead, BranchWrite, ForgeError, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::adoption::{EXECUTABLE, REGULAR, path};
use crate::client::Client;
use crate::overview::{Answer, PageInfo, answer, failed};
use crate::pulls::User;

#[derive(Deserialize)]
struct Sha {
    sha: String,
}

#[derive(Deserialize)]
struct Ref {
    object: Sha,
}

#[derive(Deserialize)]
struct GitCommit {
    tree: Sha,
}

#[derive(Deserialize)]
struct Commit {
    /// `null` when the address belongs to no account.
    author: Option<User>,
    committer: Option<User>,
    parents: Vec<Sha>,
}

/// Unmerged ones only: merged pull requests have a state of their own.
const DECLINED: &str = "query($owner: String!, $name: String!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: [CLOSED], first: 100, after: $after) {
      pageInfo { hasNextPage endCursor }
      nodes {
        headRefName isCrossRepository body
        timelineItems(itemTypes: [CLOSED_EVENT], last: 1) {
          nodes { ... on ClosedEvent { actor { __typename login } } }
        }
      }
    }
  }
}";

const REPOSITORY_ID: &str = "query($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) { id }
}";

/// Unlike the REST calls it changes a branch only while its head is `beforeOid`.
const UPDATE_REFS: &str = "mutation($id: ID!, $refs: [RefUpdate!]!) {
  updateRefs(input: {repositoryId: $id, refUpdates: $refs}) { clientMutationId }
}";

/// In [`UPDATE_REFS`]: the branch does not exist, before or after.
const NO_COMMIT: &str = "0000000000000000000000000000000000000000";

#[derive(Deserialize)]
pub(crate) struct Found<T> {
    pub(crate) repository: Option<T>,
}

#[derive(Deserialize)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedPulls {
    pull_requests: ClosedPage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedPage {
    page_info: PageInfo,
    nodes: Vec<ClosedPull>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedPull {
    head_ref_name: String,
    is_cross_repository: bool,
    body: String,
    timeline_items: Closings,
}

impl ClosedPull {
    fn closed_by(&self, bot: &str) -> bool {
        // GraphQL leaves the `[bot]` out of a login.
        let is = |a: &Actor| a.kind == "Bot" && bot.strip_suffix("[bot]") == Some(&a.login);
        let last = self.timeline_items.nodes.last();
        last.and_then(|c| c.actor.as_ref()).is_some_and(is)
    }
}

#[derive(Deserialize)]
struct Closings {
    nodes: Vec<Closing>,
}

#[derive(Deserialize)]
struct Closing {
    /// `null` when the account is gone.
    actor: Option<Actor>,
}

#[derive(Deserialize)]
struct Actor {
    #[serde(rename = "__typename")]
    kind: String,
    login: String,
}

#[derive(Deserialize)]
struct Pull {
    /// `null` while GitHub computes it.
    mergeable: Option<bool>,
    mergeable_state: String,
}

#[derive(Deserialize)]
struct Created {
    html_url: String,
}

#[derive(Deserialize)]
struct Repo {
    default_branch: String,
}

fn base(repo: &RepoName) -> String {
    format!("/repos/{}", path(&repo.0))
}

/// A GraphQL answer about `repo`, without any error.
pub(crate) fn ask<T: DeserializeOwned>(
    client: &Client,
    repo: &RepoName,
    query: &str,
    mut variables: serde_json::Value,
) -> Result<T> {
    let (owner, name) = repo.0.split_once('/').unwrap_or_default();
    if query.contains("$owner") {
        variables["owner"] = owner.into();
        variables["name"] = name.into();
    }
    let answer: Answer<T> = answer(client, owner, query, variables)?;
    match answer.data {
        Some(data) if answer.errors.is_empty() => Ok(data),
        _ => Err(failed(&answer.errors)),
    }
}

pub(crate) fn declined_pulls(
    client: &Client,
    repo: &RepoName,
    prefix: &str,
) -> Result<Vec<String>> {
    let me = client.bot_login()?;
    let mut bodies = Vec::new();
    let mut after = None;
    loop {
        let found: Found<ClosedPulls> = ask(client, repo, DECLINED, json!({"after": after}))?;
        let page = found
            .repository
            .with_context(|| format!("{} is gone", repo.0))?
            .pull_requests;
        bodies.extend(
            page.nodes
                .into_iter()
                .filter(|p| !p.is_cross_repository && p.head_ref_name.starts_with(prefix))
                .filter(|p| !p.closed_by(&me))
                .map(|p| p.body),
        );
        if !page.page_info.has_next_page {
            return Ok(bodies);
        }
        after = page.page_info.end_cursor;
    }
}

/// Move `branch` from one commit to another, [`NO_COMMIT`] standing for no branch.
fn move_branch(
    client: &Client,
    repo: &RepoName,
    branch: &str,
    before: &str,
    after: &str,
) -> Result<()> {
    let found: Found<Id> = ask(client, repo, REPOSITORY_ID, json!({}))?;
    let Id { id } = found
        .repository
        .with_context(|| format!("{} is gone", repo.0))?;
    let refs = json!([{
        "name": format!("refs/heads/{branch}"),
        "beforeOid": before,
        "afterOid": after,
        "force": true,
    }]);
    let variables = json!({"id": id, "refs": refs});
    match ask::<serde_json::Value>(client, repo, UPDATE_REFS, variables) {
        Ok(_) => Ok(()),
        // GitHub calls a moved branch "something went wrong".
        Err(ForgeError::Other(e)) => Err(e
            .context(format!("{branch} was not written, it may have moved"))
            .into()),
        Err(e) => Err(e),
    }
}

pub(crate) fn branch_commit(
    client: &Client,
    repo: &RepoName,
    branch: &str,
) -> Result<Option<String>> {
    let found: Option<Ref> =
        client.get_json(&format!("{}/git/ref/heads/{}", base(repo), path(branch)))?;
    Ok(found.map(|r| r.object.sha))
}

/// GitHub signs a commit an App makes through the API: the App's bot is the author, `web-flow` the
/// committer. A commit pushed with Git has another committer, also when it copies the author.
pub(crate) fn branch(client: &Client, repo: &RepoName, branch: &str) -> Result<Option<BranchHead>> {
    let me = client.bot_login()?;
    let Some(sha) = branch_commit(client, repo, branch)? else {
        return Ok(None);
    };
    let commit: Commit = client
        .get_json(&format!("{}/commits/{sha}", base(repo)))?
        .with_context(|| format!("{}: commit {sha} is gone", repo.0))?;
    let is = |user: Option<User>, login: &str| user.is_some_and(|u| u.login == login);
    let own =
        is(commit.author, &me) && is(commit.committer, "web-flow") && commit.parents.len() == 1;
    Ok(Some(BranchHead { commit: sha, own }))
}

/// Seconds between two looks at a state GitHub is still computing.
pub(crate) const RETRIES: [u64; 2] = [1, 2];

pub(crate) fn needs_rebuild(client: &Client, repo: &RepoName, number: u64) -> Result<Option<bool>> {
    let look = || -> Result<Option<bool>> {
        let pull: Pull = client
            .get_json(&format!("{}/pulls/{number}", base(repo)))?
            .with_context(|| format!("{}#{number} is gone", repo.0))?;
        Ok(match (pull.mergeable, pull.mergeable_state.as_str()) {
            (Some(false), _) => Some(true),
            // Two fields, so one may be known before the other.
            (None, _) | (_, "unknown") => None,
            // `behind` only where the branch rules require an up-to-date branch.
            (Some(true), state) => Some(state == "behind"),
        })
    };
    // The first look makes GitHub start.
    let mut needed = look()?;
    for seconds in RETRIES {
        if needed.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_secs(seconds));
        needed = look()?;
    }
    Ok(needed)
}

pub(crate) fn write_branch(
    client: &Client,
    repo: &RepoName,
    write: &BranchWrite<'_>,
) -> Result<()> {
    let git = format!("{}/git", base(repo));
    let onto: GitCommit = client
        .get_json(&format!("{git}/commits/{}", write.base))?
        .with_context(|| format!("{}: commit {} is gone", repo.0, write.base))?;
    let entries: Vec<_> = write
        .files
        .iter()
        .map(|f| {
            let mode = if f.executable { EXECUTABLE } else { REGULAR };
            json!({"path": f.path, "mode": mode, "type": "blob", "content": f.text})
        })
        .collect();
    let tree: Sha = client.post(
        &format!("{git}/trees"),
        &json!({"base_tree": onto.tree.sha, "tree": entries}),
    )?;
    // Without an author GitHub signs the commit as the App's bot.
    let commit: Sha = client.post(
        &format!("{git}/commits"),
        &json!({"message": write.message, "tree": tree.sha, "parents": [write.base]}),
    )?;
    let before = write.expected.unwrap_or(NO_COMMIT);
    move_branch(client, repo, write.branch, before, &commit.sha)
}

/// GitHub closes the pull request too, in the name of who deleted the branch.
pub(crate) fn delete_branch(
    client: &Client,
    repo: &RepoName,
    branch: &str,
    expected: &str,
) -> Result<()> {
    move_branch(client, repo, branch, expected, NO_COMMIT)
}

pub(crate) fn create_pull(
    client: &Client,
    repo: &RepoName,
    branch: &str,
    title: &str,
    body: &str,
) -> Result<String> {
    let Repo { default_branch } = client
        .get_json(&base(repo))?
        .ok_or_else(|| anyhow!("{} is gone", repo.0))?;
    let created: Created = client.post(
        &format!("{}/pulls", base(repo)),
        &json!({"title": title, "body": body, "head": branch, "base": default_branch}),
    )?;
    Ok(created.html_url)
}

pub(crate) fn edit_pull(
    client: &Client,
    repo: &RepoName,
    number: u64,
    title: &str,
    body: &str,
) -> Result<()> {
    let edit = json!({"title": title, "body": body});
    client.patch_json(&format!("{}/pulls/{number}", base(repo)), &edit)
}
