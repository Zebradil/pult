//! Authentication as a GitHub App (spec §2.2).

use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use httpmock::prelude::*;
use pult_core::domain::RepoName;
use pult_core::forge::{Forge, ForgeError};
use pult_forge_github::GitHub;

const INSTALLED: &str = r#"[
    {"id": 1, "account": {"login": "alice"}, "suspended_at": null},
    {"id": 2, "account": {"login": "Octo-Org"}, "suspended_at": null},
    {"id": 3, "account": {"login": "gone"}, "suspended_at": "2026-12-01T00:00:00Z"},
    {"id": 4, "account": {"slug": "some-enterprise"}}]"#;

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

    installations(&server, "[]");
    let repo = RepoName("alice/a".into());
    let e = github(&server).latest_release(&repo).unwrap_err();
    assert!(
        e.to_string().contains("not installed on any account"),
        "{e}"
    );

    let server = MockServer::start();
    server.mock(|when, then| {
        when.path("/app/installations");
        then.status(401);
    });
    let e = github(&server).latest_release(&repo).unwrap_err();
    assert!(matches!(e, ForgeError::Unauthorized(_)), "{e}");
}
