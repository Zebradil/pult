//! Authentication as a GitHub App (spec §2.2).

use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use httpmock::prelude::*;
use pult_core::domain::RepoName;
use pult_core::forge::{BranchHead, BranchWrite, Forge, ForgeError, RepoFile};
use pult_forge_github::GitHub;

const INSTALLED: &str = r#"[
    {"id": 9, "account": null, "repository_selection": "all", "suspended_at": null},
    {"id": 1, "account": {"login": "alice"}, "repository_selection": "all", "suspended_at": null},
    {"id": 2, "account": {"login": "Octo-Org"}, "repository_selection": "selected", "suspended_at": null},
    {"id": 3, "account": {"login": "gone"}, "repository_selection": "all", "suspended_at": "2026-12-01T00:00:00Z"},
    {"id": 4, "account": {"slug": "some-enterprise"}, "repository_selection": "all",
     "suspended_at": null}]"#;

fn github(server: &MockServer) -> GitHub {
    let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(key.as_der().unwrap().as_ref())
    );
    GitHub::with_app(&server.base_url(), "Iv1.abc", &pem).unwrap()
}

fn installations<'a>(server: &'a MockServer, body: &str) -> httpmock::Mock<'a> {
    server.mock(|when, then| {
        when.method(GET)
            .path("/app/installations")
            .header_matches("authorization", r"^Bearer [\w-]+\.[\w-]+\.[\w-]+$");
        then.status(200).body(body);
    })
}

fn token(server: &MockServer, id: u64) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(POST)
            .path(format!("/app/installations/{id}/access_tokens"))
            .header_matches("authorization", r"^Bearer [\w-]+\.[\w-]+\.[\w-]+$");
        then.status(201).body(format!(
            r#"{{"token": "t{id}", "expires_at": "2026-12-27T13:00:00Z"}}"#
        ));
    })
}

fn release<'a>(server: &'a MockServer, repo: &str, token: &str) -> httpmock::Mock<'a> {
    server.mock(|when, then| {
        when.method(GET)
            .path(format!("/repos/{repo}/releases/latest"))
            .header("authorization", format!("Bearer {token}"));
        then.status(200).body(r#"{"tag_name": "v1.0.0"}"#);
    })
}

#[test]
fn each_owner_is_read_with_its_own_token_bought_once() {
    let server = MockServer::start();
    let list = installations(&server, INSTALLED);
    let (t1, t2) = (token(&server, 1), token(&server, 2));
    let reads = [
        release(&server, "alice/a", "t1"),
        release(&server, "alice/b", "t1"),
        release(&server, "octo-org/a", "t2"),
        // Not installed there, or suspended: any token reads public data.
        release(&server, "stranger/a", "t1"),
        release(&server, "gone/a", "t1"),
    ];
    let github = github(&server);
    for repo in ["alice/a", "alice/b", "octo-org/a", "stranger/a", "gone/a"] {
        let got = github.latest_release(&RepoName(repo.into())).unwrap();
        assert_eq!(got.as_deref(), Some("v1.0.0"), "{repo}");
    }
    for mock in reads.iter().chain([&list, &t1, &t2]) {
        mock.assert();
    }
}

#[test]
fn an_owner_on_a_later_page_of_installations_is_found() {
    let server = MockServer::start();
    let jwt = r"^Bearer [\w-]+\.[\w-]+\.[\w-]+$";
    server.mock(|when, then| {
        when.path("/app/installations")
            .query_param_missing("page")
            .header_matches("authorization", jwt);
        then.status(200)
            .header(
                "link",
                format!(
                    r#"<{}>; rel="next""#,
                    server.url("/app/installations?per_page=100&page=2")
                ),
            )
            .body(INSTALLED);
    });
    server.mock(|when, then| {
        when.path("/app/installations")
            .query_param("page", "2")
            .header_matches("authorization", jwt);
        then.status(200).body(
            r#"[{"id": 5, "account": {"login": "late"}, "repository_selection": "all",
                "suspended_at": null}]"#,
        );
    });
    token(&server, 5);
    let read = release(&server, "late/a", "t5");
    let repo = RepoName("late/a".into());
    github(&server).latest_release(&repo).unwrap();
    read.assert();
}

#[test]
fn a_whole_owner_with_selected_repositories_is_a_warning() {
    let server = MockServer::start();
    installations(&server, INSTALLED);
    token(&server, 1);
    token(&server, 2);
    server.mock(|when, then| {
        when.method(POST).path("/graphql");
        then.status(200).body(
            r#"{"data": {"repositoryOwner": {"repositories": {
                "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []}}}}"#,
        );
    });
    let scope = ["octo-org/*", "alice/*"].map(String::from);
    let got = github(&server).overview(&scope).unwrap();
    assert_eq!(
        got.warnings,
        [
            "octo-org/*: the GitHub App is installed on selected repositories only, so other \
          private ones are missing"
        ]
    );
}

#[test]
fn later_pages_keep_the_token_of_the_first() {
    let server = MockServer::start();
    installations(&server, INSTALLED);
    token(&server, 2);
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/octo-org/a/pulls")
            .header("authorization", "Bearer t2");
        then.status(200)
            .header(
                "link",
                format!(
                    r#"<{}>; rel="next""#,
                    server.url("/repositories/9/pulls?page=2")
                ),
            )
            .body("[]");
    });
    let second = server.mock(|when, then| {
        when.method(GET)
            .path("/repositories/9/pulls")
            .header("authorization", "Bearer t2");
        then.status(200).body("[]");
    });
    let pulls = github(&server).open_pulls(&RepoName("octo-org/a".into()));
    assert_eq!(pulls.unwrap(), []);
    second.assert();
}

#[test]
fn the_overview_asks_per_owner_and_names_owners_without_the_app() {
    let server = MockServer::start();
    installations(&server, INSTALLED);
    token(&server, 1);
    token(&server, 2);
    let asks = [("alice", "t1"), ("octo-org", "t2"), ("stranger", "t1")].map(|(owner, token)| {
        server.mock(|when, then| {
            when.method(POST)
                .path("/graphql")
                .header("authorization", format!("Bearer {token}"))
                .json_body_includes(format!(r#"{{"variables": {{"o0": "{owner}"}}}}"#));
            then.status(200).body(r#"{"data": {"r0": null}}"#);
        })
    });
    let scope = ["octo-org/a", "alice/a", "stranger/a"].map(String::from);
    let got = github(&server).overview(&scope).unwrap();
    for ask in asks {
        ask.assert();
    }
    assert_eq!(
        got.warnings,
        [
            "alice/a: withheld by GitHub",
            "octo-org/a: withheld by GitHub",
            "stranger/a: withheld by GitHub",
            "stranger: the GitHub App is not installed there, so private data is missing",
        ]
    );
}

#[test]
fn what_an_app_cannot_do_is_a_clear_error() {
    let server = MockServer::start();
    let e = github(&server).current_user().unwrap_err();
    assert!(
        e.to_string().contains("needs a connection with a token"),
        "{e}"
    );

    let repo = RepoName("alice/a".into());
    let suspended = r#"[{"id": 3, "account": {"login": "alice"}, "repository_selection": "all",
        "suspended_at": "2026-12-01T00:00:00Z"}]"#;
    for none in ["[]", suspended] {
        let server = MockServer::start();
        installations(&server, none);
        let e = github(&server).latest_release(&repo).unwrap_err();
        assert!(matches!(e, ForgeError::NotInstalled), "{e}");
    }

    let server = MockServer::start();
    server.mock(|when, then| {
        when.path("/app/installations");
        then.status(401);
    });
    let e = github(&server).latest_release(&repo).unwrap_err();
    assert!(matches!(e, ForgeError::Unauthorized(_)), "{e}");
}

#[test]
fn lists_the_repositories_the_app_is_installed_on() {
    let server = MockServer::start();
    installations(&server, INSTALLED);
    token(&server, 2);
    server.mock(|when, then| {
        when.path("/installation/repositories")
            .query_param("page", "1")
            .header("authorization", "Bearer t2");
        then.status(200).body(
            r#"{"total_count": 1, "repositories": [{"full_name": "octo-org/a", "fork": true}]}"#,
        );
    });
    let github = github(&server);
    let found = github.repositories("octo-org").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name.0, "octo-org/a");
    assert!(found[0].fork);
    let e = github.repositories("stranger").unwrap_err().to_string();
    assert!(e.contains("not installed on stranger"), "{e}");
}

const COMMIT: &str = "1111111111111111111111111111111111111111";

/// `alice/a` with an App whose slug is `pult-bot`.
fn bot(server: &MockServer) -> GitHub {
    installations(server, INSTALLED);
    token(server, 1);
    server.mock(|when, then| {
        when.path("/app");
        then.status(200).body(r#"{"slug": "pult-bot"}"#);
    });
    github(server)
}

fn answer(server: &MockServer, path: &str, body: String) {
    server.mock(|when, then| {
        when.method(GET).path(path);
        then.status(200).body(body);
    });
}

#[test]
fn tells_its_own_commit_from_any_other() {
    let server = MockServer::start();
    let github = bot(&server);
    let repo = RepoName("alice/a".into());
    let cases = [
        ("own", "pult-bot[bot]", r#"{"login": "web-flow"}"#, 1),
        ("amended", "pult-bot[bot]", r#"{"login": "alice"}"#, 1),
        ("unknown", "pult-bot[bot]", "null", 1),
        ("web-edit", "alice", r#"{"login": "web-flow"}"#, 1),
        ("merged", "pult-bot[bot]", r#"{"login": "web-flow"}"#, 2),
    ];
    for (branch, author, committer, parents) in cases {
        let sha = format!("sha-{branch}");
        answer(
            &server,
            &format!("/repos/alice/a/git/ref/heads/pult/{branch}"),
            format!(r#"{{"object": {{"sha": "{sha}"}}}}"#),
        );
        let parents = vec![format!(r#"{{"sha": "{COMMIT}"}}"#); parents].join(",");
        answer(
            &server,
            &format!("/repos/alice/a/commits/{sha}"),
            format!(
                r#"{{"author": {{"login": "{author}"}}, "committer": {committer},
                    "parents": [{parents}]}}"#
            ),
        );
        let head = github.branch(&repo, &format!("pult/{branch}")).unwrap();
        let own = branch == "own";
        assert_eq!(head, Some(BranchHead { commit: sha, own }), "{branch}");
    }
    assert_eq!(github.branch(&repo, "pult/none").unwrap(), None);

    let user = GitHub::new(&server.base_url(), "t");
    let e = user.branch(&repo, "pult/own").unwrap_err();
    assert!(e.to_string().contains("GitHub App"), "{e}");
}

const ZERO: &str = "0000000000000000000000000000000000000000";

/// The GraphQL calls that move `pult/x` of `alice/a` from `before` to `after`.
fn moves<'a>(server: &'a MockServer, before: &str, after: &str, reply: &str) -> httpmock::Mock<'a> {
    server.mock(|when, then| {
        when.method(POST)
            .path("/graphql")
            .body_includes("{ id }")
            .json_body_includes(r#"{"variables": {"owner": "alice", "name": "a"}}"#);
        then.status(200)
            .body(r#"{"data": {"repository": {"id": "R1"}}}"#);
    });
    let refs = serde_json::json!({"variables": {"id": "R1", "refs": [{
        "name": "refs/heads/pult/x", "beforeOid": before, "afterOid": after, "force": true
    }]}});
    server.mock(|when, then| {
        when.method(POST)
            .path("/graphql")
            .header("authorization", "Bearer t1")
            .body_includes("updateRefs")
            .json_body_includes(refs.to_string());
        then.status(200).body(reply);
    })
}

const MOVED: &str = r#"{"data": {"updateRefs": {"clientMutationId": null}}}"#;

#[test]
fn writes_a_branch_as_one_commit() {
    for expected in [None, Some("old")] {
        let server = MockServer::start();
        let github = bot(&server);
        answer(
            &server,
            &format!("/repos/alice/a/git/commits/{COMMIT}"),
            r#"{"tree": {"sha": "tree0"}}"#.into(),
        );
        let post = |path: &str, body: serde_json::Value, sha: &str| {
            server.mock(|when, then| {
                when.method(POST)
                    .path(format!("/repos/alice/a/git/{path}"))
                    .header("authorization", "Bearer t1")
                    .json_body(body);
                then.status(201).body(format!(r#"{{"sha": "{sha}"}}"#));
            })
        };
        let entry = serde_json::json!(
            {"path": "action.yml", "mode": "100644", "type": "blob", "content": "x\n"}
        );
        let tree = serde_json::json!({"base_tree": "tree0", "tree": [entry]});
        // No author: GitHub then signs it as the App's bot.
        let commit = serde_json::json!({"message": "m", "tree": "tree1", "parents": [COMMIT]});
        let calls = [
            post("trees", tree, "tree1"),
            post("commits", commit, "new"),
            moves(&server, expected.unwrap_or(ZERO), "new", MOVED),
        ];
        let files = [RepoFile {
            path: "action.yml".into(),
            text: "x\n".into(),
        }];
        let write = BranchWrite {
            branch: "pult/x",
            expected,
            base: COMMIT,
            message: "m",
            files: &files,
        };
        let repo = RepoName("alice/a".into());
        github.write_branch(&repo, &write).unwrap();
        for call in calls {
            call.assert();
        }
    }
}

#[test]
fn a_branch_is_deleted_only_at_the_expected_commit() {
    let repo = RepoName("alice/a".into());
    let server = MockServer::start();
    let moved = moves(&server, "old", ZERO, MOVED);
    bot(&server).delete_branch(&repo, "pult/x", "old").unwrap();
    moved.assert();

    let server = MockServer::start();
    let refused = r#"{"data": {"updateRefs": null}, "errors": [{"message": "ref has moved"}]}"#;
    moves(&server, "old", ZERO, refused);
    let e = bot(&server).delete_branch(&repo, "pult/x", "old");
    let e = format!("{:#}", anyhow::Error::from(e.unwrap_err()));
    assert!(
        e.contains("may have moved") && e.contains("ref has moved"),
        "{e}"
    );
}

#[test]
fn opens_and_closes_pull_requests() {
    let server = MockServer::start();
    let github = bot(&server);
    let repo = RepoName("alice/a".into());
    answer(
        &server,
        "/repos/alice/a",
        r#"{"default_branch": "trunk"}"#.into(),
    );
    server.mock(|when, then| {
        when.method(POST)
            .path("/repos/alice/a/pulls")
            .json_body(serde_json::json!(
                {"title": "t", "body": "b", "head": "pult/x", "base": "trunk"}
            ));
        then.status(201)
            .body(r#"{"html_url": "https://example.test/5"}"#);
    });
    let url = github.create_pull(&repo, "pult/x", "t", "b").unwrap();
    assert_eq!(url, "https://example.test/5");

    let closed = server.mock(|when, then| {
        when.method(httpmock::Method::PATCH)
            .path("/repos/alice/a/pulls/5")
            .json_body(serde_json::json!({"state": "closed"}));
        then.status(200).body("{}");
    });
    github.close_pull(&repo, 5).unwrap();
    closed.assert();
    // GitHub rejects closing pull request 6, which went with its branch, and 7 for another reason.
    for (number, state) in [(6, "closed"), (7, "open")] {
        let path = format!("/repos/alice/a/pulls/{number}");
        server.mock(|when, then| {
            when.method(httpmock::Method::PATCH).path(&path);
            then.status(422);
        });
        let body = format!(r#"{{"state": "{state}", "mergeable": null}}"#);
        answer(&server, &path, body);
        assert_eq!(github.close_pull(&repo, number).is_ok(), state == "closed");
    }
}

#[test]
fn finds_declined_pull_requests_on_every_page() {
    let server = MockServer::start();
    let page = |after: serde_json::Value, next: &str, nodes: &str| {
        let variables = serde_json::json!({"variables": {"after": after}});
        server.mock(|when, then| {
            when.path("/graphql")
                .body_includes("states: [CLOSED]")
                .json_body_includes(variables.to_string());
            then.status(200).body(format!(
                r#"{{"data": {{"repository": {{"pullRequests": {{
                    "pageInfo": {{"hasNextPage": {}, "endCursor": "{next}"}},
                    "nodes": [{nodes}]}}}}}}}}"#,
                !next.is_empty()
            ));
        });
    };
    let node = |branch: &str, fork: bool, body: &str| {
        format!(r#"{{"headRefName": "{branch}", "isCrossRepository": {fork}, "body": "{body}"}}"#)
    };
    let first = [node("pult/a", false, "one"), node("pult/a", true, "fork")].join(",");
    page(serde_json::Value::Null, "c1", &first);
    let second = [
        node("feature", false, "other"),
        node("pult/b", false, "two"),
    ]
    .join(",");
    page("c1".into(), "", &second);
    let found = bot(&server).declined_pulls(&RepoName("alice/a".into()), "pult/");
    assert_eq!(found.unwrap(), ["one", "two"]);
}

#[test]
fn waits_for_the_conflict_state_but_not_forever() {
    let server = MockServer::start();
    let github = bot(&server);
    let repo = RepoName("alice/a".into());
    let states = [
        (1, "false", Some(true)),
        (2, "true", Some(false)),
        (3, "null", None),
    ];
    for (number, mergeable, conflict) in states {
        answer(
            &server,
            &format!("/repos/alice/a/pulls/{number}"),
            format!(r#"{{"mergeable": {mergeable}}}"#),
        );
        assert_eq!(github.has_conflict(&repo, number).unwrap(), conflict);
    }
}
