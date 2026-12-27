//! Branches and pull requests of the dependency bot (spec §14.6). Every write needs a GitHub App:
//! only its commits can be told from a person's.

use anyhow::{Context as _, anyhow};
use pult_core::domain::RepoName;
use pult_core::forge::{RepoFile, Result};
use serde::Deserialize;
use serde_json::json;

use crate::adoption::{path, segment};
use crate::client::Client;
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

#[derive(Deserialize)]
struct ClosedPull {
    merged_at: Option<String>,
    body: Option<String>,
}

#[derive(Deserialize)]
struct Pull {
    /// `null` while GitHub computes it.
    mergeable: Option<bool>,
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

pub(crate) fn declined_pulls(
    client: &Client,
    repo: &RepoName,
    branch: &str,
) -> Result<Vec<String>> {
    let owner = repo.0.split('/').next().unwrap_or_default();
    let pulls: Vec<ClosedPull> = client.get_all(&format!(
        "{}/pulls?state=closed&per_page=100&head={}",
        base(repo),
        segment(&format!("{owner}:{branch}"))
    ))?;
    Ok(pulls
        .into_iter()
        .filter(|p| p.merged_at.is_none())
        .filter_map(|p| p.body)
        .collect())
}

fn head(client: &Client, repo: &RepoName, branch: &str) -> Result<Option<String>> {
    let found: Option<Ref> =
        client.get_json(&format!("{}/git/ref/heads/{}", base(repo), path(branch)))?;
    Ok(found.map(|r| r.object.sha))
}

/// GitHub signs a commit an App makes through the API: the App's bot is the author, `web-flow` the
/// committer. A commit pushed with Git has another committer, also when it copies the author.
pub(crate) fn branch_is_own(
    client: &Client,
    repo: &RepoName,
    branch: &str,
) -> Result<Option<bool>> {
    let me = client.bot_login()?;
    let Some(sha) = head(client, repo, branch)? else {
        return Ok(None);
    };
    let commit: Commit = client
        .get_json(&format!("{}/commits/{sha}", base(repo)))?
        .with_context(|| format!("{}: commit {sha} is gone", repo.0))?;
    let is = |user: Option<User>, login: &str| user.is_some_and(|u| u.login == login);
    Ok(Some(
        is(commit.author, &me) && is(commit.committer, "web-flow") && commit.parents.len() == 1,
    ))
}

pub(crate) fn has_conflict(client: &Client, repo: &RepoName, number: u64) -> Result<bool> {
    let pull: Pull = client
        .get_json(&format!("{}/pulls/{number}", base(repo)))?
        .with_context(|| format!("{}#{number} is gone", repo.0))?;
    Ok(pull.mergeable == Some(false))
}

// shortcut: a written file loses its executable bit; keep the mode once pult edits scripts.
pub(crate) fn write_branch(
    client: &Client,
    repo: &RepoName,
    branch: &str,
    base_commit: &str,
    message: &str,
    files: &[RepoFile],
) -> Result<()> {
    let git = format!("{}/git", base(repo));
    let onto: GitCommit = client
        .get_json(&format!("{git}/commits/{base_commit}"))?
        .with_context(|| format!("{}: commit {base_commit} is gone", repo.0))?;
    let entries: Vec<_> = files
        .iter()
        .map(|f| json!({"path": f.path, "mode": "100644", "type": "blob", "content": f.text}))
        .collect();
    let tree: Sha = client.post(
        &format!("{git}/trees"),
        &json!({"base_tree": onto.tree.sha, "tree": entries}),
    )?;
    // Without an author GitHub signs the commit as the App's bot.
    let commit: Sha = client.post(
        &format!("{git}/commits"),
        &json!({"message": message, "tree": tree.sha, "parents": [base_commit]}),
    )?;
    let sha = commit.sha;
    if head(client, repo, branch)?.is_some() {
        client.patch_json(
            &format!("{git}/refs/heads/{}", path(branch)),
            &json!({"sha": sha, "force": true}),
        )
    } else {
        let create = json!({"ref": format!("refs/heads/{branch}"), "sha": sha});
        client
            .post::<serde_json::Value>(&format!("{git}/refs"), &create)
            .map(drop)
    }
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

pub(crate) fn close_pull(
    client: &Client,
    repo: &RepoName,
    number: u64,
    branch: &str,
) -> Result<()> {
    client.patch_json(
        &format!("{}/pulls/{number}", base(repo)),
        &json!({"state": "closed"}),
    )?;
    client.delete(&format!("{}/git/refs/heads/{}", base(repo), path(branch)))
}
