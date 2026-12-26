//! Smoke run of `pult serve` (spec §13): the built binary against an httpmock server standing in
//! for the GitHub API. Fixtures are synthetic.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use httpmock::prelude::*;

/// Kills the server when an assertion fails before it is stopped.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn get(address: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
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
                  "isPrivate": false, "isArchived": false, "latestRelease": null,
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
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_pult"))
            .args(["serve", "--listen", "127.0.0.1:0", "--config-dir"])
            .arg(config.path())
            .arg("--state-dir")
            .arg(state.path())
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

    let deadline = Instant::now() + Duration::from_secs(10);
    let page = loop {
        let page = get(address, "/");
        if page.contains("example/app") || Instant::now() > deadline {
            break page;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("example/app"), "{page}");
    assert!(page.contains("content-security-policy: default-src 'none'"));
    for path in ["/healthz", "/style.css", "/filter.js"] {
        assert!(get(address, path).starts_with("HTTP/1.1 200"), "{path}");
    }
    assert!(get(address, "/nope").starts_with("HTTP/1.1 404"));

    let pid = server.0.id().to_string();
    assert!(Command::new("kill").arg(&pid).status().unwrap().success());
    assert!(server.0.wait().unwrap().success(), "a clean exit");
}
