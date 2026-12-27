//! Repositories, files, releases, tag commits and open PRs for the adoption view and the
//! dependency updates (spec §12, §14).

use anyhow::{Context as _, anyhow};
use jiff::Timestamp;
use pult_core::domain::RepoName;
use pult_core::forge::{OpenPull, RepoFile, Repository, Result, Snapshot};
use serde::Deserialize;

use crate::client::{Client, JSON, check, decode, required};
use crate::pulls::User;

#[derive(Deserialize)]
struct Repo {
    full_name: String,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    fork: bool,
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
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    /// `null` for a draft.
    published_at: Option<Timestamp>,
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<Node>,
    truncated: bool,
}

#[derive(Deserialize)]
struct Node {
    path: String,
    mode: String,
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
    /// `null` when the fork is deleted.
    repo: Option<Repo>,
}

/// `s` as one URL path segment: everything but RFC 3986 unreserved characters percent-encoded.
fn segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `a/b/c` with each segment encoded and the slashes kept.
pub(crate) fn path(s: &str) -> String {
    s.split('/').map(segment).collect::<Vec<_>>().join("/")
}

fn repository(r: Repo) -> Repository {
    Repository {
        name: RepoName(r.full_name),
        archived: r.archived,
        fork: r.fork,
    }
}

/// For an App, the owner's repositories it is installed on. For a user, those the identity is affiliated with (private ones included) and
/// the public ones. `/users/{owner}/repos` answers for organisations too.
// shortcut: `/user/repos` is listed again for each `owner/*` scope entry; cache it if scopes grow
// past a few owners.
pub(crate) fn repositories(client: &Client, owner: &str) -> Result<Vec<Repository>> {
    if let Some(installed) = client.installed::<Repo>(owner)? {
        return Ok(installed.into_iter().map(repository).collect());
    }
    let mut repos: Vec<Repo> = client.get_all("/user/repos?per_page=100")?;
    repos.retain(|r| {
        r.full_name
            .split_once('/')
            .is_some_and(|(o, _)| o.eq_ignore_ascii_case(owner))
    });
    let public: Vec<Repo> =
        client.get_all(&format!("/users/{}/repos?per_page=100", segment(owner)))?;
    for r in public {
        if !repos
            .iter()
            .any(|k| k.full_name.eq_ignore_ascii_case(&r.full_name))
        {
            repos.push(r);
        }
    }
    Ok(repos.into_iter().map(repository).collect())
}

pub(crate) fn repository_named(client: &Client, repo: &RepoName) -> Result<Option<Repository>> {
    let found: Option<Repo> = client.get_json(&format!("/repos/{}", path(&repo.0)))?;
    Ok(found.map(repository))
}

pub(crate) fn workflow_files(client: &Client, repo: &RepoName) -> Result<Vec<String>> {
    let base = format!("/repos/{}/contents/", path(&repo.0));
    let entries: Option<Vec<Entry>> = client.get_json(&format!("{base}.github/workflows"))?;
    let mut texts = Vec::new();
    for e in entries.unwrap_or_default() {
        if e.kind != "file" || !(e.name.ends_with(".yml") || e.name.ends_with(".yaml")) {
            continue;
        }
        let file = format!("{base}{}", path(&e.path));
        let what = format!("GET {file}");
        let req = client.get(&file, "application/vnd.github.raw+json")?;
        // A file deleted between the listing and this read is skipped.
        if let Some(mut res) = check(&what, req.call())? {
            texts.push(res.body_mut().read_to_string().with_context(|| what)?);
        }
    }
    Ok(texts)
}

pub(crate) fn latest_release(client: &Client, repo: &RepoName) -> Result<Option<String>> {
    let release: Option<Release> =
        client.get_json(&format!("/repos/{}/releases/latest", path(&repo.0)))?;
    Ok(release.map(|r| r.tag_name))
}

/// Modes of a file in a Git tree; symlinks, submodules and directories have others.
pub(crate) const REGULAR: &str = "100644";
pub(crate) const EXECUTABLE: &str = "100755";

pub(crate) fn files(
    client: &Client,
    repo: &RepoName,
    wanted: &dyn Fn(&str) -> bool,
) -> Result<Snapshot> {
    let base = format!("/repos/{}", path(&repo.0));
    let newest = format!("{base}/commits?per_page=1");
    let what = format!("GET {newest}");
    let res = client.get(&newest, JSON)?.call();
    // GitHub's answer for a repository without a commit.
    if res.as_ref().is_ok_and(|r| r.status().as_u16() == 409) {
        return Ok(Snapshot::default());
    }
    let commits: Vec<Commit> = decode(&what, &mut required(&what, check(&what, res)?)?)?;
    let commit = commits
        .into_iter()
        .next()
        .with_context(|| format!("{what}: no commit"))?
        .sha;
    let list = format!("{base}/git/trees/{commit}?recursive=1");
    let tree: Tree = required(&list, client.get_json(&list)?)?;
    if tree.truncated {
        return Err(anyhow!("{}: too many files, GitHub cut the list", repo.0).into());
    }
    let mut files = Vec::new();
    for node in tree.tree {
        if ![REGULAR, EXECUTABLE].contains(&node.mode.as_str()) || !wanted(&node.path) {
            continue;
        }
        let file = format!("{base}/contents/{}?ref={commit}", path(&node.path));
        let what = format!("GET {file}");
        let res = client.get(&file, "application/vnd.github.raw+json")?.call();
        let mut res = required(&what, check(&what, res)?)?;
        files.push(RepoFile {
            executable: node.mode == EXECUTABLE,
            path: node.path,
            text: res.body_mut().read_to_string().with_context(|| what)?,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Snapshot { commit, files })
}

/// Items per page, GitHub's maximum, and the most releases [`releases`] returns.
const PAGE: usize = 100;

pub(crate) fn releases(
    client: &Client,
    repo: &RepoName,
) -> Result<Option<Vec<pult_core::forge::Release>>> {
    let published = |r: Release| {
        Some(pult_core::forge::Release {
            tag: r.tag_name,
            published_at: r.published_at.filter(|_| !r.draft && !r.prerelease)?,
        })
    };
    let mut found = Vec::new();
    for page in 1.. {
        let url = format!(
            "/repos/{}/releases?per_page={PAGE}&page={page}",
            path(&repo.0)
        );
        let Some(releases) = client.get_json::<Vec<Release>>(&url)? else {
            return Ok(None);
        };
        let last = releases.len() < PAGE;
        found.extend(releases.into_iter().filter_map(published));
        if last || found.len() >= PAGE {
            break;
        }
    }
    found.truncate(PAGE);
    Ok(Some(found))
}

/// Tag objects followed before giving up: a tag of a tag is rare, a longer chain is a loop or junk.
const TAG_DEPTH: usize = 5;

pub(crate) fn tag_commit(client: &Client, repo: &RepoName, tag: &str) -> Result<Option<String>> {
    let repo_path = path(&repo.0);
    // Slashes stay: a tag `release/v1` is the ref `tags/release/v1`.
    let mut url = format!("/repos/{repo_path}/git/ref/tags/{}", path(tag));
    // An annotated tag points at a tag object, which may point at another tag; peel to the commit.
    for _ in 0..TAG_DEPTH {
        let Some(Pointer { object }) = client.get_json(&url)? else {
            return Ok(None);
        };
        match object.kind.as_str() {
            "tag" => url = format!("/repos/{repo_path}/git/tags/{}", segment(&object.sha)),
            "commit" => return Ok(Some(object.sha)),
            other => return Err(anyhow!("{url}: tag {tag} points at a {other}").into()),
        }
    }
    Err(anyhow!("{}: tag {tag} nests too deep", repo.0).into())
}

pub(crate) fn open_pulls(client: &Client, repo: &RepoName) -> Result<Vec<OpenPull>> {
    let pulls: Vec<Pull> = client.get_all(&format!(
        "/repos/{}/pulls?state=open&per_page=100",
        path(&repo.0)
    ))?;
    Ok(pulls
        .into_iter()
        .map(|p| OpenPull {
            number: p.number,
            title: p.title,
            url: p.html_url,
            branch: p.head.branch,
            head_repo: p.head.repo.map(|r| RepoName(r.full_name)),
            author: p.user.login,
            body: p.body.unwrap_or_default(),
        })
        .collect())
}
