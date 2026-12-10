//! The adapter against a mocked GitHub (docs/adr/0004). Fixtures are synthetic.

use std::time::Duration;

use httpmock::prelude::*;
use jiff::{SignedDuration, Timestamp};
use pult_core::domain::{
    Actor, Permission, PullFacts, PullState, RepoName, SubjectKind, Team, Thread, ThreadId,
    WorkflowRun,
};
use pult_core::forge::{Forge, ForgeError, Poll, PollCursor};
use pult_forge_github::GitHub;

const TOKEN: &str = "test-token";

fn github(server: &MockServer) -> GitHub {
    GitHub::new(&server.base_url(), TOKEN)
}

fn repo(name: &str) -> RepoName {
    RepoName(name.to_owned())
}

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

#[test]
fn poll_follows_pages_dedupes_and_maps() {
    let server = MockServer::start();
    let page2 = format!(
        r#"<{}/notifications?all=true&page=2>; rel="next""#,
        server.base_url()
    );
    let first = server.mock(|when, then| {
        when.method(GET)
            .path("/notifications")
            .query_param("all", "true")
            .query_param_missing("page")
            .query_param_missing("since")
            .header_missing("If-Modified-Since")
            .header("Authorization", format!("Bearer {TOKEN}"))
            .header("X-GitHub-Api-Version", "2022-11-28");
        then.status(200)
            .header("Last-Modified", "Tue, 01 Dec 2026 10:00:00 GMT")
            .header("X-Poll-Interval", "30")
            .header("Link", page2)
            .body(include_str!("fixtures/notifications-page1.json"));
    });
    let second = server.mock(|when, then| {
        when.method(GET)
            .path("/notifications")
            .query_param("page", "2");
        then.status(200)
            .body(include_str!("fixtures/notifications-page2.json"));
    });

    let before = Timestamp::now();
    let poll = github(&server)
        .poll_notifications(&PollCursor::default())
        .unwrap();
    let after = Timestamp::now();
    first.assert();
    second.assert();

    let Poll::Modified {
        threads,
        cursor,
        poll_interval,
    } = poll
    else {
        panic!("expected Modified, got {poll:?}");
    };
    assert_eq!(poll_interval, Duration::from_secs(30));
    assert_eq!(
        cursor.last_modified.as_deref(),
        Some("Tue, 01 Dec 2026 10:00:00 GMT")
    );
    let since = cursor.since.unwrap();
    let lookback = SignedDuration::from_mins(10);
    assert!(before - lookback <= since && since <= after - lookback);

    let thread = |id: &str, repo_name: &str, kind, title: &str, number, reason: &str| Thread {
        id: ThreadId(id.to_owned()),
        repo: repo(repo_name),
        kind,
        title: title.to_owned(),
        number,
        reason: reason.to_owned(),
        unread: true,
        updated_at: Timestamp::UNIX_EPOCH,
        web_url: String::new(),
    };
    let expected = vec![
        Thread {
            updated_at: ts("2026-12-01T10:00:00Z"),
            web_url: "https://github.com/example/repo/pull/7".into(),
            ..thread(
                "1001",
                "example/repo",
                SubjectKind::PullRequest,
                "Add retries to the uploader",
                Some(7),
                "review_requested",
            )
        },
        Thread {
            unread: false,
            updated_at: ts("2026-12-01T09:30:00Z"),
            web_url: "https://github.com/example/repo/issues/3".into(),
            ..thread(
                "1002",
                "example/repo",
                SubjectKind::Issue,
                "Uploader times out on large files",
                Some(3),
                "mention",
            )
        },
        Thread {
            updated_at: ts("2026-12-01T08:00:00Z"),
            web_url: "https://github.com/octo-org/api/actions".into(),
            ..thread(
                "1003",
                "octo-org/api",
                SubjectKind::CheckSuite,
                "CI workflow run failed for main branch",
                None,
                "ci_activity",
            )
        },
        Thread {
            updated_at: ts("2026-12-01T07:00:00Z"),
            web_url: "https://github.com/octo-org/api".into(),
            ..thread(
                "1004",
                "octo-org/api",
                SubjectKind::Release,
                "v1.2.0",
                None,
                "subscribed",
            )
        },
    ];
    assert_eq!(threads, expected);
}

#[test]
fn poll_not_modified() {
    let server = MockServer::start();
    let mock = server.mock(|when, then| {
        when.method(GET)
            .path("/notifications")
            .query_param("all", "true")
            .query_param("since", "2026-12-01T09:50:00Z")
            .header("If-Modified-Since", "Tue, 01 Dec 2026 10:00:00 GMT");
        then.status(304).header("X-Poll-Interval", "120");
    });
    let cursor = PollCursor {
        last_modified: Some("Tue, 01 Dec 2026 10:00:00 GMT".into()),
        since: Some(ts("2026-12-01T09:50:00Z")),
    };
    let poll = github(&server).poll_notifications(&cursor).unwrap();
    mock.assert();
    assert_eq!(
        poll,
        Poll::NotModified {
            poll_interval: Duration::from_secs(120)
        }
    );
}

#[test]
fn pull_facts() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/repo/pulls/7");
        then.status(200).body(include_str!("fixtures/pull.json"));
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/repo/pulls/8");
        then.status(200).body(
            r#"{"number": 8, "html_url": "https://github.com/example/repo/pull/8",
                "state": "open", "merged_at": null, "user": {"login": "alice", "type": "User"}}"#,
        );
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/repo/pulls/9");
        then.status(200).body(
            r#"{"number": 9, "html_url": "https://github.com/example/repo/pull/9",
                "state": "closed", "merged_at": null, "draft": false,
                "user": {"login": "alice", "type": "User"},
                "requested_reviewers": [], "requested_teams": []}"#,
        );
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/repo/pulls/10");
        then.status(404);
    });
    let gh = github(&server);
    let example = repo("example/repo");

    assert_eq!(
        gh.pull(&example, 7).unwrap(),
        Some(PullFacts {
            number: 7,
            author: Actor {
                login: "renovate[bot]".into(),
                bot: true,
            },
            state: PullState::Merged,
            draft: true,
            requested_reviewers: vec!["alice".into()],
            requested_teams: vec!["core".into()],
            web_url: "https://github.com/example/repo/pull/7".into(),
        })
    );
    let open = gh.pull(&example, 8).unwrap().unwrap();
    assert_eq!(open.state, PullState::Open);
    assert!(!open.author.bot && !open.draft);
    assert_eq!(
        gh.pull(&example, 9).unwrap().unwrap().state,
        PullState::Closed
    );
    assert_eq!(gh.pull(&example, 10).unwrap(), None);
}

#[test]
fn current_user_and_teams() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/user");
        then.status(200)
            .body(r#"{"login": "alice", "type": "User"}"#);
    });
    let next = format!(r#"<{}/user/teams?page=2>; rel="next""#, server.base_url());
    server.mock(|when, then| {
        when.method(GET)
            .path("/user/teams")
            .query_param_missing("page");
        then.status(200)
            .header("Link", next)
            .body(r#"[{"slug": "core", "organization": {"login": "octo-org"}}]"#);
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/user/teams")
            .query_param("page", "2");
        then.status(200)
            .body(r#"[{"slug": "docs", "organization": {"login": "example"}}]"#);
    });
    let gh = github(&server);
    assert_eq!(gh.current_user().unwrap(), "alice");
    assert_eq!(
        gh.current_teams().unwrap(),
        vec![
            Team {
                org: "octo-org".into(),
                slug: "core".into()
            },
            Team {
                org: "example".into(),
                slug: "docs".into()
            },
        ]
    );
}

#[test]
fn mark_read_and_done() {
    let server = MockServer::start();
    let read = server.mock(|when, then| {
        when.method(PATCH)
            .path("/notifications/threads/1001")
            .header("Authorization", format!("Bearer {TOKEN}"));
        then.status(205);
    });
    let done = server.mock(|when, then| {
        when.method(DELETE)
            .path("/notifications/threads/1001")
            .header("Authorization", format!("Bearer {TOKEN}"));
        then.status(204);
    });
    let gh = github(&server);
    let id = ThreadId("1001".into());
    gh.mark_read(&id).unwrap();
    gh.mark_done(&id).unwrap();
    read.assert();
    done.assert();
}

#[test]
fn status_mapping() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/repos/a/unauthorized");
        then.status(401);
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/a/forbidden");
        then.status(403);
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/a/primary");
        then.status(403)
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset", "1796000000");
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/a/secondary");
        then.status(429).header("retry-after", "120");
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/a/bare-429");
        then.status(429);
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/a/secondary-403");
        then.status(403)
            .header("x-ratelimit-remaining", "4000")
            .body(r#"{"message": "You have exceeded a secondary rate limit."}"#);
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/a/broken");
        then.status(500);
    });
    let gh = github(&server);
    let err = |name: &str| gh.permission(&repo(&format!("a/{name}"))).unwrap_err();

    assert!(matches!(err("unauthorized"), ForgeError::Unauthorized(_)));
    assert!(matches!(err("forbidden"), ForgeError::Unauthorized(_)));
    let ForgeError::RateLimited { reset_at } = err("primary") else {
        panic!("expected RateLimited");
    };
    assert_eq!(
        reset_at,
        Some(Timestamp::from_second(1_796_000_000).unwrap())
    );
    let before = Timestamp::now();
    let ForgeError::RateLimited {
        reset_at: Some(reset_at),
    } = err("secondary")
    else {
        panic!("expected RateLimited with a reset time");
    };
    assert!(reset_at >= before + SignedDuration::from_secs(120));
    for name in ["bare-429", "secondary-403"] {
        assert!(
            matches!(err(name), ForgeError::RateLimited { reset_at: None }),
            "{name}"
        );
    }
    let other = err("broken");
    assert!(matches!(other, ForgeError::Other(_)));
    assert!(other.to_string().contains("HTTP 500"));
    assert!(!format!("{other:?}").contains(TOKEN));
}

fn ci_thread(title: &str) -> Thread {
    Thread {
        id: ThreadId("1003".into()),
        repo: repo("octo-org/api"),
        kind: SubjectKind::CheckSuite,
        title: title.into(),
        number: None,
        reason: "ci_activity".into(),
        unread: true,
        updated_at: ts("2026-12-01T08:00:00Z"),
        web_url: "https://github.com/octo-org/api/actions".into(),
    }
}

#[test]
fn failed_run_matches_workflow_and_branch() {
    let server = MockServer::start();
    let mock = server.mock(|when, then| {
        when.method(GET)
            .path("/repos/octo-org/api/actions/runs")
            .query_param("status", "failure")
            .query_param("branch", "main");
        then.status(200).body(include_str!("fixtures/runs.json"));
    });
    let run = github(&server)
        .failed_workflow_run(&ci_thread("CI workflow run failed for main branch"))
        .unwrap();
    mock.assert();
    // Run 30 is newer than the thread; 10 is the latest older CI run although it was updated
    // after the thread.
    assert_eq!(
        run,
        Some(WorkflowRun {
            id: 10,
            name: "CI".into(),
            branch: "main".into(),
            web_url: "https://github.com/octo-org/api/actions/runs/10".into(),
            updated_at: ts("2026-12-01T08:00:30Z"),
        })
    );
}

#[test]
fn failed_run_without_title_match_takes_latest() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/octo-org/api/actions/runs")
            .query_param("status", "failure")
            .query_param_missing("branch");
        then.status(200).body(include_str!("fixtures/runs.json"));
    });
    let run = github(&server)
        .failed_workflow_run(&ci_thread("Something failed"))
        .unwrap();
    assert_eq!(run.map(|r| r.id), Some(20));
}

#[test]
fn failed_run_misses() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/octo-org/api/actions/runs")
            .query_param("branch", "main");
        then.status(200).body(include_str!("fixtures/runs.json"));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/octo-org/api/actions/runs")
            .query_param("branch", "gone");
        then.status(404);
    });
    let gh = github(&server);
    let miss = |title: &str| gh.failed_workflow_run(&ci_thread(title)).unwrap();
    assert_eq!(miss("Deploy workflow run failed for main branch"), None);
    assert_eq!(miss("CI workflow run failed for gone branch"), None);
}

#[test]
fn codeowners_location_order() {
    let server = MockServer::start();
    let github_dir = server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/repo/contents/.github/CODEOWNERS");
        then.status(404);
    });
    let root = server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/repo/contents/CODEOWNERS")
            .header("Accept", "application/vnd.github.raw+json");
        then.status(200).body("* @octo-org/core\n");
    });
    let docs = server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/repo/contents/docs/CODEOWNERS");
        then.status(200).body("* @octo-org/docs\n");
    });
    for path in [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"] {
        server.mock(|when, then| {
            when.method(GET)
                .path(format!("/repos/example/none/contents/{path}"));
            then.status(404);
        });
    }
    let gh = github(&server);
    assert_eq!(
        gh.codeowners(&repo("example/repo")).unwrap().as_deref(),
        Some("* @octo-org/core\n")
    );
    github_dir.assert();
    root.assert();
    docs.assert_calls(0);
    assert_eq!(gh.codeowners(&repo("example/none")).unwrap(), None);
}

#[test]
fn permission_is_highest_granted() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/repo");
        then.status(200).body(
            r#"{"full_name": "example/repo", "permissions":
                {"admin": false, "maintain": true, "push": true, "triage": true, "pull": true}}"#,
        );
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/public");
        then.status(200).body(
            r#"{"full_name": "example/public", "permissions":
                {"admin": false, "push": false, "pull": true}}"#,
        );
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/gone");
        then.status(404);
    });
    let gh = github(&server);
    assert_eq!(
        gh.permission(&repo("example/repo")).unwrap(),
        Some(Permission::Maintain)
    );
    assert_eq!(
        gh.permission(&repo("example/public")).unwrap(),
        Some(Permission::Read)
    );
    assert_eq!(gh.permission(&repo("example/gone")).unwrap(), None);
}

#[test]
fn pagination_stays_on_api_host() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/user/teams");
        then.status(200)
            .header(
                "Link",
                r#"<https://elsewhere.example/user/teams?page=2>; rel="next""#,
            )
            .body("[]");
    });
    let err = github(&server).current_teams().unwrap_err();
    assert!(err.to_string().contains("outside the API URL"), "{err}");
}

#[test]
fn poll_sends_since_in_whole_seconds() {
    let server = MockServer::start();
    let mock = server.mock(|when, then| {
        when.method(GET)
            .path("/notifications")
            .query_param("since", "2026-12-01T09:50:00Z");
        then.status(200).body("[]");
    });
    // The cursor a previous poll stored carries sub-second precision.
    let cursor = PollCursor {
        last_modified: None,
        since: Some(ts("2026-12-01T09:50:00.123456789Z")),
    };
    let poll = github(&server).poll_notifications(&cursor).unwrap();
    mock.assert();
    let Poll::Modified { poll_interval, .. } = poll else {
        panic!("expected Modified, got {poll:?}");
    };
    assert_eq!(poll_interval, Duration::from_secs(60));
}

#[test]
fn mark_gone_thread_is_ok() {
    let server = MockServer::start();
    let gone = server.mock(|when, then| {
        when.path("/notifications/threads/1009");
        then.status(404);
    });
    let gh = github(&server);
    let id = ThreadId("1009".into());
    gh.mark_read(&id).unwrap();
    gh.mark_done(&id).unwrap();
    gone.assert_calls(2);
}

#[test]
fn redirect_keeps_auth() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/old-name");
        then.status(301)
            .header("Location", server.url("/repos/example/repo"));
    });
    let renamed = server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/repo")
            .header("Authorization", format!("Bearer {TOKEN}"));
        then.status(200)
            .body(r#"{"permissions": {"admin": true, "push": true, "pull": true}}"#);
    });
    assert_eq!(
        github(&server)
            .permission(&repo("example/old-name"))
            .unwrap(),
        Some(Permission::Admin)
    );
    renamed.assert();
}
