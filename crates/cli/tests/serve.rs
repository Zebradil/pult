//! Smoke run of `pult serve` (spec §13): the built binary against an httpmock server standing in
//! for the GitHub API. Fixtures are synthetic.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use httpmock::prelude::*;
use serde_json::Value;

/// Kills the server when an assertion fails before it is stopped.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn send(address: &str, method: &str, path: &str, headers: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n{headers}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

fn get(address: &str, path: &str) -> String {
    send(address, "GET", path, "", "")
}

/// `pult serve` on a free port, and its address.
fn serve(config: &Path, state: &Path, args: &[&str]) -> (Server, String) {
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_pult"))
            .args(["serve", "--listen", "127.0.0.1:0", "--config-dir"])
            .arg(config)
            .arg("--state-dir")
            .arg(state)
            .args(args)
            .env("PULT_TEST_TOKEN", "test-token")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let address = line.trim().strip_prefix("listening on http://").unwrap();
    (server, address.to_owned())
}

/// The page once the first refresh is through.
fn refreshed(address: &str, headers: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let page = send(address, "GET", "/", headers, "");
        if page.contains("example/app") || Instant::now() > deadline {
            return page;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn serves_the_refreshed_snapshot_and_stops_on_sigterm() {
    let github = MockServer::start();
    github.mock(|when, then| {
        when.method(POST)
            .path("/graphql")
            .header("Authorization", "Bearer test-token");
        then.status(200).body(
            r#"{"data": {"repositoryOwner": {"repositories": {
                "pageInfo": {"hasNextPage": false, "endCursor": null},
                "nodes": [{"nameWithOwner": "example/app", "url": "https://github.com/example/app",
                  "isPrivate": false, "latestRelease": null,
                  "defaultBranchRef": null, "pullRequests": {"totalCount": 0, "nodes": []},
                  "object": null}]}}}}"#,
        );
    });
    let config = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    fs::write(
        config.path().join("pult.toml"),
        format!(
            "[connections.gh]\nforge = \"github\"\napi_url = \"{}\"\n\
             token = {{ env = \"PULT_TEST_TOKEN\" }}\nscope = [\"example/*\"]\n",
            github.base_url()
        ),
    )
    .unwrap();
    let (mut server, address) = serve(config.path(), state.path(), &[]);
    let address = address.as_str();
    let page = refreshed(address, "");
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("example/app"), "{page}");
    assert!(page.contains("content-security-policy: default-src 'none'"));
    for path in ["/healthz", "/style.css", "/filter.js"] {
        assert!(get(address, path).starts_with("HTTP/1.1 200"), "{path}");
    }
    let user = "Remote-User: alice\r\n";
    let answer = send(address, "GET", "/merge", user, "");
    assert!(answer.starts_with("HTTP/1.1 403"), "read-only: {answer}");
    assert!(get(address, "/nope").starts_with("HTTP/1.1 404"));

    let pid = server.0.id().to_string();
    assert!(Command::new("kill").arg(&pid).status().unwrap().success());
    assert!(server.0.wait().unwrap().success(), "a clean exit");
}

/// The dashboard reads with one identity and merges with another; only the user the proxy names, on
/// pult's own page, can make it merge.
#[test]
fn merges_what_the_user_confirmed() {
    const PULL: &str = r#""number": 7, "title": "Update x", "url": "https://github.com/example/app/pull/7",
        "isDraft": false, "headRefName": "renovate/x", "headRefOid": "c1", "isCrossRepository": false,
        "mergeStateStatus": "BLOCKED",
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]}"#;
    let github = MockServer::start();
    let graphql = |token: &str, part: &str, body: String| {
        let (token, part) = (format!("Bearer {token}"), part.to_owned());
        github.mock(move |when, then| {
            when.method(POST)
                .path("/graphql")
                .header("Authorization", token)
                .body_includes(part);
            then.status(200).body(body);
        })
    };
    graphql(
        "test-token",
        "repositoryOwner",
        format!(
            r#"{{"data": {{"repositoryOwner": {{"repositories": {{
                "pageInfo": {{"hasNextPage": false, "endCursor": null}},
                "nodes": [{{"nameWithOwner": "example/app", "url": "https://github.com/example/app",
                  "isPrivate": false, "latestRelease": null, "defaultBranchRef": null,
                  "pullRequests": {{"totalCount": 1, "nodes": [{{{PULL}}}]}},
                  "object": null}}]}}}}}}}}"#
        ),
    );
    github.mock(|when, then| {
        when.path("/app/installations");
        then.status(200).body(
            r#"[{"id": 1, "account": {"login": "example"}, "repository_selection": "all",
                "suspended_at": null}]"#,
        );
    });
    github.mock(|when, then| {
        when.path("/app/installations/1/access_tokens");
        then.status(201).body(r#"{"token": "write-token"}"#);
    });
    let write = |part: &str, body: String| graphql("write-token", part, body);
    write(
        "mergeable author",
        format!(
            r#"{{"data": {{"repository": {{"pullRequest": {{"state": "OPEN", "mergeable": "MERGEABLE",
                "author": {{"__typename": "Bot"}}, {PULL}}}}}}}}}"#
        ),
    );
    write(
        "squashMergeAllowed",
        r#"{"data": {"repository": {"squashMergeAllowed": true, "rebaseMergeAllowed": false,
            "pullRequest": {"id": "P7", "merged": false}}}}"#
            .into(),
    );
    let approve = write("addPullRequestReview", r#"{"data": {}}"#.into());
    let merge = write("mergePullRequest", r#"{"data": {}}"#.into());

    let (config, state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let key = config.path().join("key.pem");
    let der = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = STANDARD.encode(der.as_der().unwrap().as_ref());
    fs::write(
        &key,
        format!("-----BEGIN PRIVATE KEY-----\n{der}\n-----END PRIVATE KEY-----\n"),
    )
    .unwrap();
    fs::write(
        config.path().join("pult.toml"),
        format!(
            "[connections.gh]\nforge = \"github\"\napi_url = \"{}\"\n\
             token = {{ env = \"PULT_TEST_TOKEN\" }}\nscope = [\"example/*\"]\n\
             write_app = {{ id = \"Iv1.abc\", private_key = {{ file = {key:?} }} }}\n",
            github.base_url()
        ),
    )
    .unwrap();
    let (_server, address) = serve(
        config.path(),
        state.path(),
        &["--user-header", "Remote-User"],
    );
    let address = address.as_str();

    let anonymous = refreshed(address, "");
    assert!(anonymous.contains("Update x") && !anonymous.contains("checkbox"));
    let user = "Remote-User: alice\r\n";
    let page = send(address, "GET", "/", user, "");
    let shown = "gh/example/app/7/c1";
    assert!(page.contains(&format!("value=\"{shown}\"")), "{page}");

    let form = format!("pull={}", shown.replace('/', "%2F"));
    let confirm = send(address, "GET", &format!("/merge?{form}"), user, "");
    assert!(confirm.contains("Approve and merge 1"), "{confirm}");
    // With `no-referrer` the form would send `Origin: null`.
    assert!(
        confirm.contains("referrer-policy: same-origin"),
        "{confirm}"
    );

    let own = "Sec-Fetch-Site: same-origin\r\n";
    for headers in [
        String::new(),
        own.to_owned(),
        user.to_owned(),
        format!("{user}Sec-Fetch-Site: cross-site\r\n"),
        format!("Remote-User: mallory\r\n{user}{own}"),
    ] {
        let answer = send(address, "POST", "/merge", &headers, &form);
        assert!(answer.starts_with("HTTP/1.1 403"), "{headers}: {answer}");
    }
    merge.assert_calls(0);

    let answer = send(address, "POST", "/merge", &format!("{user}{own}"), &form);
    assert!(answer.contains(">merged<"), "{answer}");
    let again = send(address, "POST", "/merge", &format!("{user}{own}"), &form);
    assert!(again.contains("changed since"), "{again}");
    approve.assert_calls(1);
    merge.assert_calls(1);
    assert!(!send(address, "GET", "/", user, "").contains("Update x"));

    let audit = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_pult"))
            .args(["audit", "--merges", "--state-dir"])
            .arg(state.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let rows: Vec<Value> = serde_json::from_str(&audit(&["--json"])).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["user"], "alice");
    assert_eq!(rows[0]["head"], "c1");
    assert_eq!(rows[0]["result"], "ok");
    assert!(audit(&[]).contains("example/app#7"));
}

#[test]
fn a_user_header_without_anything_to_merge_with_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("pult.toml"),
        "[connections.gh]\nforge = \"github\"\ntoken = { env = \"T\" }\nscope = [\"example/*\"]\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_pult"))
        .args(["serve", "--listen", "127.0.0.1:0", "--user-header"])
        .args(["Remote-User", "--config-dir"])
        .arg(dir.path())
        .arg("--state-dir")
        .arg(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("write_app"));
}
