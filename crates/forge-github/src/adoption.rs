//! Repositories, workflow files, releases, tag commits and open PRs for the adoption view
//! (spec §12).

use anyhow::{Context as _, anyhow};
use pult_core::domain::RepoName;
use pult_core::forge::{OpenPull, Repository, Result};
use serde::Deserialize;

use crate::client::{Client, check};
use crate::pulls::User;

#[derive(Deserialize)]
struct Repo {
    full_name: String,
    #[serde(default)]
    archived: bool,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

/// `GET git/ref/tags/…` and `GET git/tags/…` both point at an object.
#[derive(Deserialize)]
struct Pointer {
    object: Object,
}

#[derive(Deserialize)]
struct Object {
    sha: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Pull {
    number: u64,
    title: String,
    html_url: String,
    body: Option<String>,
    user: User,
    head: Head,
}

#[derive(Deserialize)]
struct Head {
    #[serde(rename = "ref")]
    branch: String,
}

// shortcut: lists every repository the user is affiliated with and leaves the scope match to the
// core; page per owner (`/orgs/{owner}/repos`) if large fleets make this slow.
pub(crate) fn repositories(client: &Client) -> Result<Vec<Repository>> {
    let repos: Vec<Repo> = client.get_all("/user/repos?per_page=100")?;
    Ok(repos
        .into_iter()
        .map(|r| Repository {
            name: RepoName(r.full_name),
            archived: r.archived,
        })
        .collect())
}

pub(crate) fn workflow_files(client: &Client, repo: &RepoName) -> Result<Vec<String>> {
    let dir = format!("/repos/{}/contents/.github/workflows", repo.0);
    let entries: Option<Vec<Entry>> = client.get_json(&dir)?;
    let mut texts = Vec::new();
    for e in entries.unwrap_or_default() {
        if e.kind != "file" || !(e.name.ends_with(".yml") || e.name.ends_with(".yaml")) {
            continue;
        }
        let path = format!("/repos/{}/contents/{}", repo.0, e.path);
        let what = format!("GET {path}");
        let req = client.get(&path, "application/vnd.github.raw+json");
        // A file deleted between the listing and this read is skipped.
        if let Some(mut res) = check(&what, req.call())? {
            texts.push(res.body_mut().read_to_string().with_context(|| what)?);
        }
    }
    Ok(texts)
}

pub(crate) fn latest_release(client: &Client, repo: &RepoName) -> Result<Option<String>> {
    let release: Option<Release> =
        client.get_json(&format!("/repos/{}/releases/latest", repo.0))?;
    Ok(release.map(|r| r.tag_name))
}

pub(crate) fn tag_commit(client: &Client, repo: &RepoName, tag: &str) -> Result<Option<String>> {
    let mut path = format!("/repos/{}/git/ref/tags/{tag}", repo.0);
    // An annotated tag points at a tag object, which may point at another tag; peel to the commit.
    for _ in 0..5 {
        let Some(Pointer { object }) = client.get_json(&path)? else {
            return Ok(None);
        };
        match object.kind.as_str() {
            "tag" => path = format!("/repos/{}/git/tags/{}", repo.0, object.sha),
            "commit" => return Ok(Some(object.sha)),
            other => return Err(anyhow!("{path}: tag {tag} points at a {other}").into()),
        }
    }
    Err(anyhow!("{}: tag {tag} nests too deep", repo.0).into())
}

pub(crate) fn open_pulls(client: &Client, repo: &RepoName) -> Result<Vec<OpenPull>> {
    let pulls: Vec<Pull> =
        client.get_all(&format!("/repos/{}/pulls?state=open&per_page=100", repo.0))?;
    Ok(pulls
        .into_iter()
        .map(|p| OpenPull {
            number: p.number,
            title: p.title,
            url: p.html_url,
            branch: p.head.branch,
            author: p.user.login,
            body: p.body.unwrap_or_default(),
        })
        .collect())
}
