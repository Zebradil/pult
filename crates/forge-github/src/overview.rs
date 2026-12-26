//! Whole repositories in few requests for the dashboard (spec §13.1). GraphQL, because REST needs
//! several calls per repository: checks, pull requests, their checks, release, workflow files.

use anyhow::anyhow;
use jiff::Timestamp;
use pult_core::domain::RepoName;
use pult_core::forge::{Checks, ForgeError, Overview, PullOverview, RepoOverview, Result};
use serde::Deserialize;
use serde_json::json;

use crate::client::{Client, decode, rate_limit_reset};

/// GitHub ends a GraphQL query after 10 s; 20 repositories took 8 s.
const PAGE: usize = 10;

const FIELDS: &str = "
fragment repo on Repository {
  nameWithOwner url isPrivate isArchived
  latestRelease { tagName }
  defaultBranchRef { target { ... on Commit {
    statusCheckRollup { state }
    history(first: 30) { nodes { committedDate author { name } } }
  } } }
  pullRequests(states: OPEN, first: 50, orderBy: {field: UPDATED_AT, direction: DESC}) {
    totalCount
    nodes {
      number title url isDraft headRefName isCrossRepository
      commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
    }
  }
  object(expression: \"HEAD:.github/workflows\") { ... on Tree {
    entries { name object { ... on Blob { text } } }
  } }
}";

const OWNER: &str = "query($owner: String!, $first: Int!, $after: String) {
  repositoryOwner(login: $owner) {
    repositories(first: $first, after: $after, ownerAffiliations: [OWNER], isArchived: false,
                 isFork: false, orderBy: {field: NAME, direction: ASC}) {
      pageInfo { hasNextPage endCursor }
      nodes { ...repo }
    }
  }
}";

const ONE: &str = "query($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) { ...repo }
}";

#[derive(Deserialize)]
struct Answer {
    data: Option<Data>,
    #[serde(default)]
    errors: Vec<Error>,
}

#[derive(Deserialize)]
struct Error {
    #[serde(rename = "type")]
    kind: Option<String>,
    message: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Data {
    repository_owner: Option<Owner>,
    repository: Option<Repo>,
}

#[derive(Deserialize)]
struct Owner {
    repositories: Page,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page_info: PageInfo,
    nodes: Vec<Option<Repo>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

/// GraphQL answers `null` for whatever it withholds, so nearly everything is optional.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repo {
    name_with_owner: String,
    url: String,
    is_private: bool,
    is_archived: bool,
    latest_release: Option<Release>,
    default_branch_ref: Option<Branch>,
    pull_requests: Option<Pulls>,
    object: Option<Tree>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    tag_name: String,
}

#[derive(Deserialize)]
struct Branch {
    target: Option<Commit>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Commit {
    status_check_rollup: Option<Rollup>,
    history: Nodes<Past>,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<Option<T>>,
}

impl<T> Default for Nodes<T> {
    fn default() -> Self {
        Self { nodes: Vec::new() }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Past {
    committed_date: Timestamp,
    author: Option<Author>,
}

#[derive(Deserialize)]
struct Author {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pulls {
    total_count: usize,
    nodes: Vec<Option<Pull>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pull {
    number: u64,
    title: String,
    url: String,
    is_draft: bool,
    head_ref_name: String,
    is_cross_repository: bool,
    commits: Nodes<Head>,
}

#[derive(Deserialize)]
struct Head {
    commit: Commit,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tree {
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    object: Option<Blob>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Blob {
    text: Option<String>,
}

pub(crate) fn overview(client: &Client, scope: &str) -> Result<Overview> {
    let (owner, name) = scope
        .split_once('/')
        .ok_or_else(|| anyhow!("{scope:?} is not `owner/repo` or `owner/*`"))?;
    let mut out = Overview::default();
    if name != "*" {
        let data = query(client, ONE, json!({"owner": owner, "name": name}), &mut out)?;
        let repo = data
            .repository
            .ok_or_else(|| anyhow!("no repository {scope}, or no access to it"))?;
        add(&mut out, repo);
        return Ok(out);
    }
    let mut after: Option<String> = None;
    loop {
        let variables = json!({"owner": owner, "first": PAGE, "after": after});
        let page = query(client, OWNER, variables, &mut out)?
            .repository_owner
            .ok_or_else(|| anyhow!("no user or organisation {owner}, or no access to it"))?
            .repositories;
        for repo in page.nodes.into_iter().flatten() {
            add(&mut out, repo);
        }
        if !page.page_info.has_next_page {
            return Ok(out);
        }
        after = page.page_info.end_cursor;
    }
}

/// Run a query. Errors next to data are partial answers and become warnings.
fn query(
    client: &Client,
    query: &str,
    variables: serde_json::Value,
    out: &mut Overview,
) -> Result<Data> {
    let body = json!({"query": format!("{query}{FIELDS}"), "variables": variables});
    let mut res = client.graphql(&body)?;
    let reset = rate_limit_reset(&res, Timestamp::now()).flatten();
    let answer: Answer = decode("POST graphql", &mut res)?;
    if answer
        .errors
        .iter()
        .any(|e| e.kind.as_deref() == Some("RATE_LIMITED"))
    {
        return Err(ForgeError::RateLimited { reset_at: reset });
    }
    for e in &answer.errors {
        let warning = format!("GitHub: {}", e.message);
        if !out.warnings.contains(&warning) {
            out.warnings.push(warning);
        }
    }
    answer.data.ok_or_else(|| {
        let messages: Vec<&str> = answer.errors.iter().map(|e| e.message.as_str()).collect();
        anyhow!("GraphQL query failed: {}", messages.join("; ")).into()
    })
}

fn add(out: &mut Overview, repo: Repo) {
    if repo.is_archived {
        return;
    }
    let commit = repo
        .default_branch_ref
        .and_then(|b| b.target)
        .unwrap_or_default();
    let pulls = repo.pull_requests.unwrap_or(Pulls {
        total_count: 0,
        nodes: Vec::new(),
    });
    if pulls.total_count > pulls.nodes.len() {
        out.warnings.push(format!(
            "{}: showing {} of {} open pull requests",
            repo.name_with_owner,
            pulls.nodes.len(),
            pulls.total_count
        ));
    }
    out.repositories.push(RepoOverview {
        name: RepoName(repo.name_with_owner),
        url: repo.url,
        private: repo.is_private,
        checks: checks(commit.status_check_rollup),
        last_human_commit: commit
            .history
            .nodes
            .into_iter()
            .flatten()
            .find(|c| !by_bot(c))
            .map(|c| c.committed_date),
        latest_release: repo.latest_release.map(|r| r.tag_name),
        pulls: pulls.nodes.into_iter().flatten().map(pull).collect(),
        workflows: repo
            .object
            .unwrap_or_default()
            .entries
            .into_iter()
            .filter(|e| e.name.ends_with(".yml") || e.name.ends_with(".yaml"))
            .filter_map(|e| e.object?.text)
            .collect(),
    });
}

fn by_bot(commit: &Past) -> bool {
    commit
        .author
        .as_ref()
        .and_then(|a| a.name.as_deref())
        .is_some_and(|n| n.ends_with("[bot]"))
}

fn pull(p: Pull) -> PullOverview {
    let head = p.commits.nodes.into_iter().flatten().next();
    PullOverview {
        number: p.number,
        title: p.title,
        url: p.url,
        branch: p.head_ref_name,
        fork: p.is_cross_repository,
        draft: p.is_draft,
        checks: head.and_then(|h| checks(h.commit.status_check_rollup)),
    }
}

/// GitHub's `StatusState`: `SUCCESS`, `FAILURE`, `ERROR`, `PENDING`, `EXPECTED`.
fn checks(rollup: Option<Rollup>) -> Option<Checks> {
    rollup.map(|r| match r.state.as_str() {
        "SUCCESS" => Checks::Passing,
        "FAILURE" | "ERROR" => Checks::Failing,
        _ => Checks::Pending,
    })
}
