//! The dashboard query against a mocked GitHub (spec §13.1). Fixtures are synthetic.

use httpmock::prelude::*;
use pult_core::domain::RepoName;
use pult_core::forge::{Checks, Forge, ForgeError, Overview};
use pult_forge_github::GitHub;

fn github(server: &MockServer) -> GitHub {
    GitHub::new(&server.base_url(), "test-token")
}

fn scope(entries: &[&str]) -> Vec<String> {
    entries.iter().map(|e| e.to_string()).collect()
}

fn repo(name: &str) -> String {
    format!(
        r#"{{"nameWithOwner": "{name}", "url": "https://github.com/{name}", "isPrivate": true,
        "latestRelease": {{"tagName": "v1.0.0"}},
        "defaultBranchRef": {{"target": {{"statusCheckRollup": {{"state": "ERROR"}},
          "history": {{"pageInfo": {{"hasNextPage": true}}, "nodes": [
            {{"committedDate": "2026-12-20T10:00:00Z", "author": {{"name": "renovate[bot]"}}}},
            {{"committedDate": "2026-12-01T10:00:00Z", "author": {{"name": "Alice"}}}}]}}}}}},
        "pullRequests": {{"totalCount": 1, "nodes": [
          {{"number": 7, "title": "Update x", "url": "https://github.com/{name}/pull/7",
            "isDraft": false, "headRefName": "renovate/x", "headRefOid": "c1", "isCrossRepository": false,
            "mergeStateStatus": "BLOCKED",
            "commits": {{"nodes": [{{"commit": {{"statusCheckRollup": {{"state": "SUCCESS"}}}}}}]}}}}]}},
        "object": {{"entries": [
          {{"name": "ci.yml", "type": "blob", "object": {{"text": "on: push", "isTruncated": false}}}},
          {{"name": "README.md", "type": "blob", "object": {{"text": "no", "isTruncated": false}}}},
          {{"name": "dir.yml", "type": "tree", "object": {{}}}}]}}}}"#
    )
}

/// The overview of `example/app` when GitHub answers with `fields` changed.
fn one(from: &str, to: &str) -> Overview {
    let answer = repo("example/app");
    assert!(answer.contains(from), "{from}");
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(POST).path("/graphql");
        then.status(200).body(format!(
            r#"{{"data": {{"r0": {}}}}}"#,
            answer.replace(from, to)
        ));
    });
    github(&server).overview(&scope(&["example/app"])).unwrap()
}

#[test]
fn a_branch_is_behind_only_where_that_blocks_the_merge() {
    for (status, behind) in [("BEHIND", true), ("BLOCKED", false), ("UNKNOWN", false)] {
        let got = one("BLOCKED", status);
        assert_eq!(got.repositories[0].pulls[0].behind, behind, "{status}");
    }
}

#[test]
fn reads_every_page_of_an_owner() {
    let server = MockServer::start();
    let page = |after: &str, body: String| {
        let after = after.to_owned();
        server.mock(move |when, then| {
            when.method(POST)
                .path("/graphql")
                .header("Authorization", "Bearer test-token")
                .json_body_includes(format!(r#"{{"variables": {{"after": {after}}}}}"#));
            then.status(200).body(body);
        })
    };
    let wrap = |nodes: &str, next: &str| {
        format!(
            r#"{{"data": {{"repositoryOwner": {{"repositories": {{
                "pageInfo": {next}, "nodes": [{nodes}]}}}}}}}}"#
        )
    };
    let first = page(
        "null",
        wrap(
            &repo("octo-org/app"),
            r#"{"hasNextPage": true, "endCursor": "c1"}"#,
        ),
    );
    // An empty repository, and one the token may not read.
    let empty = r#"{"nameWithOwner": "octo-org/empty", "url": "https://github.com/octo-org/empty",
        "isPrivate": false, "latestRelease": null, "defaultBranchRef": null,
        "pullRequests": {"totalCount": 0, "nodes": []}, "object": null}, null"#;
    let second = page(
        "\"c1\"",
        wrap(empty, r#"{"hasNextPage": false, "endCursor": null}"#),
    );

    let got = github(&server).overview(&scope(&["octo-org/*"])).unwrap();
    first.assert();
    second.assert();
    assert_eq!(got.repositories.len(), 2);
    let app = &got.repositories[0];
    assert_eq!(app.name, RepoName("octo-org/app".into()));
    assert!(app.private);
    assert_eq!(app.checks, Some(Checks::Failing));
    assert_eq!(
        app.last_human_commit,
        Some("2026-12-01T10:00:00Z".parse().unwrap()),
        "the newer commit is a bot's"
    );
    assert_eq!(app.latest_release.as_deref(), Some("v1.0.0"));
    assert_eq!(app.workflows, ["on: push"]);
    assert_eq!(app.pulls.len(), 1);
    assert_eq!(app.pulls[0].checks, Some(Checks::Passing));
    assert_eq!(got.repositories[1].checks, None);
    assert_eq!(app.searched_back_to, None);
    assert_eq!(got.warnings, ["octo-org/*: GitHub withheld 1 repositories"]);
}

#[test]
fn names_share_requests_of_ten() {
    let server = MockServer::start();
    let names: Vec<String> = (0..11).map(|i| format!("octo-org/r{i}")).collect();
    let answer = |names: &[String]| {
        let repos: Vec<String> = names
            .iter()
            .enumerate()
            .map(|(i, n)| format!(r#""r{i}": {}"#, repo(n)))
            .collect();
        format!(r#"{{"data": {{{}}}}}"#, repos.join(","))
    };
    let first = server.mock(|when, then| {
        when.method(POST)
            .path("/graphql")
            .json_body_includes(r#"{"variables": {"o0": "octo-org", "n0": "r0", "n9": "r9"}}"#);
        then.status(200).body(answer(&names[..10]));
    });
    let second = server.mock(|when, then| {
        when.method(POST)
            .path("/graphql")
            .json_body_includes(r#"{"variables": {"n0": "r10"}}"#);
        then.status(200).body(answer(&names[10..]));
    });
    let got = github(&server).overview(&names).unwrap();
    first.assert();
    second.assert();
    let found: Vec<_> = got.repositories.iter().map(|r| &r.name.0).collect();
    assert_eq!(found, names.iter().collect::<Vec<_>>());
    assert_eq!(got.warnings, [""; 0]);
}

#[test]
fn missing_repositories_are_named_once_and_the_rest_stays() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(POST).path("/graphql");
        then.status(200).body(format!(
            r#"{{"data": {{"r0": {}, "r1": null, "r2": null}}, "errors": [{{"type": "NOT_FOUND",
                "message": "Could not resolve to a Repository with the name 'example/app2'."}}]}}"#,
            repo("example/ok")
        ));
    });
    let got = github(&server)
        .overview(&scope(&["example/ok", "example/app2", "example/app"]))
        .unwrap();
    assert_eq!(got.repositories.len(), 1);
    assert_eq!(
        got.warnings,
        [
            "GitHub: Could not resolve to a Repository with the name 'example/app2'.",
            "example/app: withheld by GitHub",
        ]
    );
}

#[test]
fn withheld_and_cut_data_is_reported() {
    let warnings = |from, to| one(from, to).warnings;
    assert_eq!(
        warnings(
            r#""totalCount": 1, "nodes": ["#,
            r#""totalCount": 2, "nodes": [null, "#
        ),
        ["example/app: showing 1 of 2 open pull requests"],
        "a withheld pull request is not a shown one"
    );
    let unreadable = "example/app: workflow ci.yml is unreadable or cut; \
                      library versions may be missing";
    assert_eq!(
        warnings(r#""text": "on: push""#, r#""text": null"#),
        [unreadable]
    );
    assert_eq!(
        warnings(
            r#""on: push", "isTruncated": false"#,
            r#""on: push", "isTruncated": true"#
        ),
        [unreadable]
    );
    let withheld = one(r#""pullRequests": {"#, r#""pullRequests": null, "x": {"#);
    assert_eq!(
        withheld.warnings,
        ["example/app: GitHub withheld the pull requests"]
    );
}

#[test]
fn a_search_that_finds_only_bots_says_how_far_it_got() {
    let left = &one("Alice", "github-actions[bot]").repositories[0];
    assert_eq!(left.last_human_commit, None);
    assert_eq!(
        left.searched_back_to,
        Some("2026-12-01T10:00:00Z".parse().unwrap())
    );
    let all = one(
        r#""hasNextPage": true}, "nodes": [
            {"committedDate": "2026-12-20T10:00:00Z", "author": {"name": "renovate[bot]"}},
            {"committedDate": "2026-12-01T10:00:00Z", "author": {"name": "Alice"}}"#,
        r#""hasNextPage": false}, "nodes": [
            {"committedDate": "2026-12-20T10:00:00Z", "author": {"name": "renovate[bot]"}}"#,
    );
    assert_eq!(
        all.repositories[0].searched_back_to, None,
        "nothing is left"
    );
}

#[test]
fn equal_errors_next_to_data_become_one_warning() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(POST).path("/graphql");
        then.status(200).body(format!(
            r#"{{"data": {{"r0": {}}}, "errors": [
                {{"type": "FORBIDDEN", "message": "Resource not accessible"}},
                {{"type": "FORBIDDEN", "message": "Resource not accessible"}}]}}"#,
            repo("octo-org/app")
        ));
    });
    let got = github(&server).overview(&scope(&["octo-org/app"])).unwrap();
    assert_eq!(got.repositories.len(), 1);
    assert_eq!(got.warnings, ["GitHub: Resource not accessible"]);
}

#[test]
fn failures_are_errors() {
    let answer = |body: &str| {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(POST).path("/graphql");
            then.status(200).body(body);
        });
        github(&server).overview(&scope(&["nobody/*"])).unwrap_err()
    };
    let limited = answer(r#"{"errors": [{"type": "RATE_LIMITED", "message": "slow down"}]}"#);
    assert!(
        matches!(limited, ForgeError::RateLimited { .. }),
        "{limited}"
    );
    let broken = answer(r#"{"errors": [{"message": "Something went wrong"}]}"#);
    assert!(broken.to_string().contains("Something went wrong"));
    let unknown = answer(r#"{"data": {"repositoryOwner": null}}"#);
    assert!(unknown.to_string().contains("nobody"), "{unknown}");
}
