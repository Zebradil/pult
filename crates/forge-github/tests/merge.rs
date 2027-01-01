//! Approving and merging against a mocked GitHub (spec §13.5). Fixtures are synthetic.

use std::sync::atomic::{AtomicUsize, Ordering};

use httpmock::Mock;
use httpmock::prelude::*;
use pult_core::domain::RepoName;
use pult_core::forge::{Checks, Forge};
use pult_forge_github::GitHub;

fn github(server: &MockServer) -> GitHub {
    GitHub::new(&server.base_url(), "test-token")
}

fn app() -> RepoName {
    RepoName("example/app".into())
}

/// Answer the GraphQL request whose text has `part` and whose variables include `variables`.
fn graphql<'a>(server: &'a MockServer, part: &str, variables: &str, reply: &str) -> Mock<'a> {
    server.mock(|when, then| {
        when.method(POST)
            .path("/graphql")
            .body_includes(part)
            .json_body_includes(format!(r#"{{"variables": {variables}}}"#));
        then.status(200).body(reply);
    })
}

const APPROVAL: &str = r#"{"id": "P7", "commit": "c1"}"#;
const DONE: &str = r#"{"data": {}}"#;
const REFUSED: &str = r#"{"data": {"x": null}, "errors": [{"type": "UNPROCESSABLE", "message": "Not today\n\nNor tomorrow"}]}"#;

/// What pult asks before it writes to `example/app#7`.
fn target<'a>(server: &'a MockServer, squash: bool, merged: bool) -> Mock<'a> {
    let reply = format!(
        r#"{{"data": {{"repository": {{"squashMergeAllowed": {squash}, "rebaseMergeAllowed": true,
            "pullRequest": {{"id": "P7", "merged": {merged}}}}}}}}}"#
    );
    let variables = r#"{"owner": "example", "name": "app", "number": 7}"#;
    graphql(server, "squashMergeAllowed", variables, &reply)
}

/// GitHub's answer about `example/app#7`.
fn state(state: &str, author: &str, mergeable: &str, status: &str) -> String {
    format!(
        r#"{{"data": {{"repository": {{"pullRequest": {{
            "state": "{state}", "mergeable": "{mergeable}", "author": {author},
            "number": 7, "title": "Update x", "url": "https://github.com/example/app/pull/7",
            "isDraft": false, "headRefName": "renovate/x", "headRefOid": "c1",
            "isCrossRepository": false, "mergeStateStatus": "{status}",
            "commits": {{"nodes": [{{"commit": {{"statusCheckRollup": {{"state": "SUCCESS"}}}}}}]}}
        }}}}}}}}"#
    )
}

#[test]
fn looks_again_until_both_states_are_known() {
    for first in [("MERGEABLE", "UNKNOWN"), ("UNKNOWN", "BLOCKED")] {
        let server = MockServer::start();
        let bot = r#"{"__typename": "Bot"}"#;
        let early = state("OPEN", bot, first.0, first.1);
        let settled = state("OPEN", bot, "MERGEABLE", "BEHIND");
        let looks = AtomicUsize::new(0);
        let asked = server.mock(|when, then| {
            when.method(POST).path("/graphql");
            then.respond_with(move |_: &HttpMockRequest| {
                let body = match looks.fetch_add(1, Ordering::SeqCst) {
                    0 => &early,
                    _ => &settled,
                };
                HttpMockResponse::builder()
                    .status(200)
                    .body(body.as_str())
                    .build()
            });
        });
        let got = github(&server).merge_state(&app(), 7).unwrap().unwrap();
        assert_eq!((got.conflict, got.pull.behind), (Some(false), true));
        asked.assert_calls(2);
    }
}

#[test]
fn reads_what_decides_about_a_merge() {
    for (open, author, mergeable, status, want, calls) in [
        (
            "OPEN",
            r#"{"__typename": "Bot"}"#,
            "MERGEABLE",
            "BEHIND",
            (true, true, Some(false), true),
            1,
        ),
        (
            "MERGED",
            r#"{"__typename": "User"}"#,
            "CONFLICTING",
            "DIRTY",
            (false, false, Some(true), false),
            1,
        ),
        // Asked again, but not forever.
        (
            "CLOSED",
            "null",
            "UNKNOWN",
            "UNKNOWN",
            (false, false, None, false),
            3,
        ),
    ] {
        let server = MockServer::start();
        let reply = state(open, author, mergeable, status);
        let asked = graphql(&server, "headRefOid", r#"{"number": 7}"#, &reply);
        let got = github(&server).merge_state(&app(), 7).unwrap().unwrap();
        asked.assert_calls(calls);
        assert_eq!((got.open, got.by_bot, got.conflict, got.pull.behind), want);
        assert_eq!(got.pull.head, "c1");
        assert_eq!(got.pull.checks, Some(Checks::Passing));
    }
}

#[test]
fn approves_and_merges_the_commit_it_was_given() {
    for (squash, method) in [(true, "SQUASH"), (false, "REBASE")] {
        let server = MockServer::start();
        target(&server, squash, false);
        let approve = graphql(&server, "addPullRequestReview", APPROVAL, DONE);
        let variables = format!(r#"{{"id": "P7", "commit": "c1", "method": "{method}"}}"#);
        let merge = graphql(&server, "expectedHeadOid: $commit", &variables, DONE);
        github(&server).approve_and_merge(&app(), 7, "c1").unwrap();
        approve.assert();
        merge.assert();
    }
}

#[test]
fn does_not_merge_without_the_approval() {
    let server = MockServer::start();
    target(&server, true, false);
    graphql(&server, "addPullRequestReview", APPROVAL, REFUSED);
    let merge = graphql(&server, "mergePullRequest", APPROVAL, DONE);
    let e = github(&server)
        .approve_and_merge(&app(), 7, "c1")
        .unwrap_err();
    let e = format!("{:#}", anyhow::Error::from(e));
    assert!(e.contains("not approved") && e.contains("Not today"), "{e}");
    merge.assert_calls(0);
}

#[test]
fn tries_a_refused_merge_twice_unless_it_worked_after_all() {
    for (merged, calls) in [(false, 2), (true, 1)] {
        let server = MockServer::start();
        target(&server, true, merged);
        graphql(&server, "addPullRequestReview", APPROVAL, DONE);
        let merge = graphql(&server, "mergePullRequest", APPROVAL, REFUSED);
        let got = github(&server).approve_and_merge(&app(), 7, "c1");
        merge.assert_calls(calls);
        match merged {
            true => got.unwrap(),
            false => {
                let e = format!("{:#}", anyhow::Error::from(got.unwrap_err()));
                assert!(e.contains("the merge is not confirmed"), "{e}");
                assert!(e.contains("Not today: Nor tomorrow"), "{e}");
            }
        }
    }
}

#[test]
fn a_rate_limited_merge_still_says_that_the_approval_stays() {
    let server = MockServer::start();
    target(&server, true, false);
    graphql(&server, "addPullRequestReview", APPROVAL, DONE);
    let merge = server.mock(|when, then| {
        when.method(POST)
            .path("/graphql")
            .body_includes("mergePullRequest");
        then.status(403).header("retry-after", "60");
    });
    let e = github(&server)
        .approve_and_merge(&app(), 7, "c1")
        .unwrap_err();
    let e = format!("{:#}", anyhow::Error::from(e));
    assert!(
        e.contains("approved, but") && e.contains("rate limit"),
        "{e}"
    );
    merge.assert_calls(1);
}
