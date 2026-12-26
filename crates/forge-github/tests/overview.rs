//! The dashboard query against a mocked GitHub (spec §13.1). Fixtures are synthetic.

use httpmock::prelude::*;
use pult_core::domain::RepoName;
use pult_core::forge::{Checks, Forge, ForgeError};
use pult_forge_github::GitHub;

fn github(server: &MockServer) -> GitHub {
    GitHub::new(&server.base_url(), "test-token")
}

fn repo(name: &str, archived: bool) -> String {
    format!(
        r#"{{"nameWithOwner": "{name}", "url": "https://github.com/{name}", "isPrivate": true,
        "isArchived": {archived}, "latestRelease": {{"tagName": "v1.0.0"}},
        "defaultBranchRef": {{"target": {{"statusCheckRollup": {{"state": "ERROR"}},
          "history": {{"nodes": [
            {{"committedDate": "2026-12-20T10:00:00Z", "author": {{"name": "renovate[bot]"}}}},
            {{"committedDate": "2026-12-01T10:00:00Z", "author": {{"name": "Alice"}}}}]}}}}}},
        "pullRequests": {{"totalCount": 2, "nodes": [
          {{"number": 7, "title": "Update x", "url": "https://github.com/{name}/pull/7",
            "isDraft": false, "headRefName": "renovate/x", "isCrossRepository": false,
            "commits": {{"nodes": [{{"commit": {{"statusCheckRollup": {{"state": "SUCCESS"}}}}}}]}}}}]}},
        "object": {{"entries": [{{"name": "ci.yml", "object": {{"text": "on: push"}}}},
          {{"name": "README.md", "object": {{"text": "no"}}}}, {{"name": "dir", "object": {{}}}}]}}}}"#
    )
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
            &repo("octo-org/app", false),
            r#"{"hasNextPage": true, "endCursor": "c1"}"#,
        ),
    );
    // An empty repository, and one the token may not read.
    let empty = r#"{"nameWithOwner": "octo-org/empty", "url": "https://github.com/octo-org/empty",
        "isPrivate": false, "isArchived": false, "latestRelease": null, "defaultBranchRef": null,
        "pullRequests": {"totalCount": 0, "nodes": []}, "object": null}, null"#;
    let second = page(
        "\"c1\"",
        wrap(empty, r#"{"hasNextPage": false, "endCursor": null}"#),
    );

    let got = github(&server).overview("octo-org/*").unwrap();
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
    assert_eq!(
        got.warnings,
        ["octo-org/app: showing 1 of 2 open pull requests"]
    );
}

#[test]
fn partial_answers_become_warnings() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(POST).path("/graphql");
        then.status(200).body(format!(
            r#"{{"data": {{"repository": {}}}, "errors": [
                {{"type": "FORBIDDEN", "message": "Resource not accessible"}},
                {{"type": "FORBIDDEN", "message": "Resource not accessible"}}]}}"#,
            repo("octo-org/app", false)
        ));
    });
    let got = github(&server).overview("octo-org/app").unwrap();
    assert_eq!(got.repositories.len(), 1);
    assert_eq!(
        got.warnings
            .iter()
            .filter(|w| w.contains("not accessible"))
            .count(),
        1
    );
}

#[test]
fn an_archived_repository_is_left_out() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(POST).path("/graphql");
        then.status(200).body(format!(
            r#"{{"data": {{"repository": {}}}}}"#,
            repo("octo-org/old", true)
        ));
    });
    let got = github(&server).overview("octo-org/old").unwrap();
    assert_eq!(got.repositories, []);
}

#[test]
fn failures_are_errors() {
    let answer = |body: &str| {
        let server = MockServer::start();
        server.mock(|when, then| {
            when.method(POST).path("/graphql");
            then.status(200).body(body);
        });
        github(&server).overview("nobody/*").unwrap_err()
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
