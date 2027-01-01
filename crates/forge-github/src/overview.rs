//! Whole repositories in few requests for the dashboard (spec §13.1). GraphQL, because REST needs
//! several calls per repository: checks, pull requests, their checks, release, workflow files.

use std::collections::HashMap;

use anyhow::anyhow;
use jiff::Timestamp;
use pult_core::domain::RepoName;
use pult_core::forge::{Checks, ForgeError, Overview, PullOverview, RepoOverview, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::app::Coverage;
use crate::client::{Client, decode, rate_limit_reset};

/// GitHub ends a GraphQL query after 10 s; 20 repositories took 8 s.
const PAGE: usize = 10;

/// What [`Pull`] reads; [`crate::merge`] asks for the same.
macro_rules! pull_fields {
    () => {
        "number title url isDraft headRefName headRefOid isCrossRepository mergeStateStatus
      commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }"
    };
}
pub(crate) use pull_fields;

const FIELDS: &str = concat!(
    "
fragment repo on Repository {
  nameWithOwner url isPrivate
  latestRelease { tagName }
  defaultBranchRef { target { ... on Commit {
    statusCheckRollup { state }
    history(first: 30) { pageInfo { hasNextPage } nodes { committedDate author { name } } }
  } } }
  pullRequests(states: OPEN, first: 50, orderBy: {field: UPDATED_AT, direction: DESC}) {
    totalCount
    nodes {
      ",
    pull_fields!(),
    "
    }
  }
  object(expression: \"HEAD:.github/workflows\") { ... on Tree {
    entries { name type object { ... on Blob { text isTruncated } } }
  } }
}"
);

const OWNER: &str = "query($owner: String!, $first: Int!, $after: String) {
  repositoryOwner(login: $owner) {
    repositories(first: $first, after: $after, ownerAffiliations: [OWNER], isArchived: false,
                 isFork: false, orderBy: {field: NAME, direction: ASC}) {
      pageInfo { hasNextPage endCursor }
      nodes { ...repo }
    }
  }
}";

#[derive(Deserialize)]
pub(crate) struct Answer<T> {
    pub(crate) data: Option<T>,
    #[serde(default)]
    pub(crate) errors: Vec<Error>,
}

#[derive(Deserialize)]
pub(crate) struct Error {
    #[serde(rename = "type")]
    kind: Option<String>,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnerData {
    repository_owner: Option<Owner>,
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
pub(crate) struct PageInfo {
    pub(crate) has_next_page: bool,
    pub(crate) end_cursor: Option<String>,
}

/// GraphQL answers `null` for whatever it withholds, so nearly everything is optional.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repo {
    name_with_owner: String,
    url: String,
    is_private: bool,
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
    history: History,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct History {
    page_info: More,
    nodes: Vec<Option<Past>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct More {
    has_next_page: bool,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
}

#[derive(Deserialize)]
struct Commits {
    nodes: Vec<Option<Head>>,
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
pub(crate) struct Pull {
    number: u64,
    title: String,
    url: String,
    is_draft: bool,
    head_ref_name: String,
    head_ref_oid: String,
    is_cross_repository: bool,
    pub(crate) merge_state_status: String,
    commits: Commits,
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
    #[serde(rename = "type")]
    kind: String,
    object: Option<Blob>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Blob {
    text: Option<String>,
    is_truncated: bool,
}

pub(crate) fn overview(client: &Client, scope: &[String]) -> Result<Overview> {
    let mut out = Overview::default();
    let mut names = Vec::new();
    for entry in scope {
        let (owner, name) = entry
            .split_once('/')
            .ok_or_else(|| anyhow!("{entry:?} is not `owner/repo` or `owner/*`"))?;
        match name {
            "*" => whole_owner(client, owner, &mut out)?,
            _ => names.push((owner, name)),
        }
    }
    for batch in batches(&mut names) {
        by_name(client, batch, &mut out)?;
    }
    let mut owners: Vec<(String, bool)> = scope
        .iter()
        .filter_map(|s| s.split_once('/'))
        .map(|(owner, name)| (owner.to_ascii_lowercase(), name == "*"))
        .collect();
    // The wildcard entry of an owner sorts first and stays.
    owners.sort_by_key(|(owner, all)| (owner.clone(), !all));
    owners.dedup_by(|a, b| a.0 == b.0);
    for (owner, all) in owners {
        match client.coverage(&owner)? {
            // A repository named in the scope and not selected already has its own warning.
            Coverage::Selected if all => out.warnings.push(format!(
                "{owner}/*: the GitHub App is installed on selected repositories only, so other \
                 private ones are missing"
            )),
            Coverage::Public => out.warnings.push(format!(
                "{owner}: the GitHub App is not installed there, so private data is missing"
            )),
            Coverage::Full | Coverage::Selected => {}
        }
    }
    Ok(out)
}

/// `owner, name` pairs as requests: each about one owner, because an App has one token per owner,
/// and about [`PAGE`] repositories at most.
fn batches<'a, 'b>(names: &'a mut [(&'b str, &'b str)]) -> Vec<&'a [(&'b str, &'b str)]> {
    names.sort_by_key(|(owner, _)| owner.to_ascii_lowercase());
    names
        .chunk_by(|a, b| a.0.eq_ignore_ascii_case(b.0))
        .flat_map(|of_owner| of_owner.chunks(PAGE))
        .collect()
}

fn whole_owner(client: &Client, owner: &str, out: &mut Overview) -> Result<()> {
    let mut after: Option<String> = None;
    let mut withheld = 0;
    loop {
        let variables = json!({"owner": owner, "first": PAGE, "after": after});
        let page = query::<OwnerData>(client, owner, OWNER, variables, out)?
            .repository_owner
            .ok_or_else(|| anyhow!("no user or organisation {owner}, or no access to it"))?
            .repositories;
        for repo in page.nodes {
            match repo {
                Some(repo) => add(out, repo),
                None => withheld += 1,
            }
        }
        if !page.page_info.has_next_page {
            break;
        }
        after = page.page_info.end_cursor;
    }
    if withheld > 0 {
        out.warnings.push(format!(
            "{owner}/*: GitHub withheld {withheld} repositories"
        ));
    }
    Ok(())
}

/// Repositories of one owner by name in one request, each under its own alias.
fn by_name(client: &Client, names: &[(&str, &str)], out: &mut Overview) -> Result<()> {
    let mut parameters = Vec::new();
    let mut fields = String::new();
    let mut variables = serde_json::Map::new();
    for (i, (owner, name)) in names.iter().enumerate() {
        parameters.push(format!("$o{i}: String!, $n{i}: String!"));
        fields += &format!("  r{i}: repository(owner: $o{i}, name: $n{i}) {{ ...repo }}\n");
        variables.insert(format!("o{i}"), json!(owner));
        variables.insert(format!("n{i}"), json!(name));
    }
    let text = format!("query({}) {{\n{fields}}}", parameters.join(", "));
    let mut found: HashMap<String, Option<Repo>> =
        query(client, names[0].0, &text, variables.into(), out)?;
    for (i, (owner, name)) in names.iter().enumerate() {
        match found.remove(&format!("r{i}")).flatten() {
            Some(repo) => add(out, repo),
            None => {
                let name = format!("{owner}/{name}");
                // GitHub's own message usually names it already, in quotes.
                if !out
                    .warnings
                    .iter()
                    .any(|w| w.contains(&format!("'{name}'")))
                {
                    out.warnings.push(format!("{name}: withheld by GitHub"));
                }
            }
        }
    }
    Ok(())
}

/// Ask GraphQL about `owner`'s repositories. Of the errors only an exhausted limit is handled.
pub(crate) fn answer<T: DeserializeOwned>(
    client: &Client,
    owner: &str,
    query: &str,
    variables: serde_json::Value,
) -> Result<Answer<T>> {
    let body = json!({"query": query, "variables": variables});
    let mut res = client.graphql(owner, &body)?;
    let reset = rate_limit_reset(&res, Timestamp::now()).flatten();
    let answer: Answer<T> = decode("POST graphql", &mut res)?;
    let limited = |e: &Error| e.kind.as_deref() == Some("RATE_LIMITED");
    if answer.errors.iter().any(limited) {
        return Err(ForgeError::RateLimited { reset_at: reset });
    }
    Ok(answer)
}

/// The error for an answer that is no use.
pub(crate) fn failed(errors: &[Error]) -> ForgeError {
    let messages: Vec<String> = errors
        .iter()
        // A refused merge has a line per broken rule.
        .map(|e| {
            e.message
                .lines()
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(": ")
        })
        .collect();
    anyhow!("GraphQL query failed: {}", messages.join("; ")).into()
}

/// Run a query. Errors next to data are partial answers and become warnings.
fn query<T: DeserializeOwned>(
    client: &Client,
    owner: &str,
    query: &str,
    variables: serde_json::Value,
    out: &mut Overview,
) -> Result<T> {
    let answer: Answer<T> = answer(client, owner, &format!("{query}{FIELDS}"), variables)?;
    for e in &answer.errors {
        let warning = format!("GitHub: {}", e.message);
        if !out.warnings.contains(&warning) {
            out.warnings.push(warning);
        }
    }
    answer.data.ok_or_else(|| failed(&answer.errors))
}

fn add(out: &mut Overview, repo: Repo) {
    let name = repo.name_with_owner;
    let mut warn = |what: String| out.warnings.push(format!("{name}: {what}"));

    let commit = repo
        .default_branch_ref
        .and_then(|b| b.target)
        .unwrap_or_default();
    let commits: Vec<Past> = commit.history.nodes.into_iter().flatten().collect();
    let last_human_commit = commits
        .iter()
        .find(|c| !by_bot(c))
        .map(|c| c.committed_date);
    let gave_up = last_human_commit.is_none() && commit.history.page_info.has_next_page;
    let searched_back_to = commits.last().filter(|_| gave_up).map(|c| c.committed_date);

    let mut pulls = Vec::new();
    match repo.pull_requests {
        Some(found) => {
            pulls.extend(found.nodes.into_iter().flatten().map(pull));
            if found.total_count > pulls.len() {
                let (shown, all) = (pulls.len(), found.total_count);
                warn(format!("showing {shown} of {all} open pull requests"));
            }
        }
        None => warn("GitHub withheld the pull requests".into()),
    }

    let mut workflows = Vec::new();
    for entry in repo.object.unwrap_or_default().entries {
        let is_yaml = entry.name.ends_with(".yml") || entry.name.ends_with(".yaml");
        if entry.kind != "blob" || !is_yaml {
            continue;
        }
        let blob = entry.object.unwrap_or_default();
        if blob.text.is_none() || blob.is_truncated {
            warn(format!(
                "workflow {} is unreadable or cut; library versions may be missing",
                entry.name
            ));
        }
        workflows.extend(blob.text);
    }

    out.repositories.push(RepoOverview {
        name: RepoName(name),
        url: repo.url,
        private: repo.is_private,
        checks: checks(commit.status_check_rollup),
        last_human_commit,
        searched_back_to,
        latest_release: repo.latest_release.map(|r| r.tag_name),
        pulls,
        workflows,
    });
}

fn by_bot(commit: &Past) -> bool {
    commit
        .author
        .as_ref()
        .and_then(|a| a.name.as_deref())
        .is_some_and(|n| n.ends_with("[bot]"))
}

pub(crate) fn pull(p: Pull) -> PullOverview {
    let head = p.commits.nodes.into_iter().flatten().next();
    PullOverview {
        number: p.number,
        title: p.title,
        url: p.url,
        branch: p.head_ref_name,
        fork: p.is_cross_repository,
        draft: p.is_draft,
        checks: head.and_then(|h| checks(h.commit.status_check_rollup)),
        head: p.head_ref_oid,
        // Only where the branch rules require an up-to-date branch; elsewhere GitHub does not say it.
        behind: p.merge_state_status == "BEHIND",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_hold_ten_repositories_of_one_owner() {
        let ids: Vec<String> = (0..12).map(|i| format!("r{i}")).collect();
        let mut names: Vec<(&str, &str)> = ids
            .iter()
            .enumerate()
            .map(|(i, name)| (["Octo-Org", "octo-org"][i % 2], name.as_str()))
            .collect();
        names.insert(5, ("alice", "app"));
        let got = batches(&mut names);
        assert_eq!(got.iter().map(|b| b.len()).collect::<Vec<_>>(), [1, 10, 2]);
        assert_eq!(got[0], [("alice", "app")]);
        assert_eq!(got[2], [("Octo-Org", "r10"), ("octo-org", "r11")]);
        assert!(batches(&mut []).is_empty());
    }
}
