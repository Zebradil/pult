//! CLI smoke runs (docs/architecture.md §7): the built `pult` against the fixture config in
//! `tests/fixtures/config/` and an httpmock server standing in for the GitHub API.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use httpmock::prelude::*;
use tempfile::TempDir;

const NOTIFY_LOG: &str = "PULT_SMOKE_NOTIFY_LOG";

/// Not a test: the fixture's `notify_command` runs this test binary with only this test
/// selected, and it appends the arguments after `--` to the file named by `PULT_SMOKE_NOTIFY_LOG`.
/// That way the smoke runs need no shell or other program in the build sandbox.
#[test]
fn notify_helper() {
    let Some(log) = std::env::var_os(NOTIFY_LOG) else {
        return;
    };
    let args: Vec<String> = std::env::args().skip_while(|a| a != "--").skip(1).collect();
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    writeln!(file, "{}", args.join(" | ")).unwrap();
}

struct Setup {
    dir: TempDir,
    config: PathBuf,
}

impl Setup {
    /// A config directory from the fixtures, pointed at `server`.
    fn new(server: &MockServer) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        fs::create_dir(&config).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config");
        let me = std::env::current_exe().unwrap();
        for name in ["pult.toml", "triage.toml"] {
            let text = fs::read_to_string(fixtures.join(name))
                .unwrap()
                .replace("@API_URL@", &server.base_url())
                .replace("@NOTIFY@", me.to_str().unwrap());
            fs::write(config.join(name), text).unwrap();
        }
        Self { dir, config }
    }

    fn notify_log(&self) -> PathBuf {
        self.dir.path().join("notify.log")
    }

    fn pult(&self, args: &[&str]) -> (Output, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_pult"))
            .arg("--config-dir")
            .arg(&self.config)
            .arg("--state-dir")
            .arg(self.dir.path().join("state"))
            .args(args)
            .env("PULT_SMOKE_TOKEN", "smoke-token")
            .env(NOTIFY_LOG, self.notify_log())
            .output()
            .unwrap();
        let stdout = String::from_utf8(out.stdout.clone()).unwrap();
        let stderr = String::from_utf8(out.stderr.clone()).unwrap();
        (out, stdout, stderr)
    }
}

/// A notification about pull request `number` in GitHub's shape.
fn notification(id: &str, reason: &str, repo: &str, number: u64, title: &str, at: &str) -> String {
    format!(
        r#"{{"id": "{id}", "unread": true, "reason": "{reason}", "updated_at": "{at}",
            "subject": {{"title": "{title}", "type": "PullRequest",
                "url": "https://api.github.com/repos/{repo}/pulls/{number}"}},
            "repository": {{"full_name": "{repo}", "html_url": "https://github.com/{repo}"}}}}"#
    )
}

#[test]
fn sync_seeds_silently_then_notifies_new_mentions() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/user");
        then.status(200)
            .body(r#"{"login": "alice", "type": "User"}"#);
    });
    server.mock(|when, then| {
        when.method(GET).path("/user/teams");
        then.status(200).body("[]");
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/alice/dotfiles/pulls/3");
        then.status(200).body(
            r#"{"number": 3, "html_url": "https://github.com/alice/dotfiles/pull/3",
                "state": "open", "user": {"login": "bob", "type": "User"}}"#,
        );
    });
    let mut seed = server.mock(|when, then| {
        when.method(GET)
            .path("/notifications")
            .query_param_missing("since")
            .header("Authorization", "Bearer smoke-token");
        then.status(200)
            .header("Last-Modified", "Thu, 10 Dec 2026 09:00:00 GMT")
            .header("X-Poll-Interval", "1")
            .body(format!(
                "[{}, {}]",
                notification(
                    "100",
                    "review_requested",
                    "example/repo",
                    1,
                    "Bump deps",
                    "2026-12-10T08:00:00Z"
                ),
                notification(
                    "101",
                    "mention",
                    "alice/dotfiles",
                    2,
                    "Old mention",
                    "2026-12-10T08:30:00Z"
                ),
            ));
    });
    let setup = Setup::new(&server);

    let (out, stdout, stderr) = setup.pult(&["sync"]);
    assert!(out.status.success(), "{stderr}");
    seed.assert();
    assert_eq!(
        stdout,
        "- - - example/repo PullRequest review_requested * Bump deps\n\
         notify keep mention alice/dotfiles PullRequest mention * Old mention\n"
    );
    assert!(
        stderr.contains("github: 2 threads (notify 1, none 1), 0 auto, 0 notified"),
        "{stderr}"
    );
    assert!(!setup.notify_log().exists(), "the seed run notified");

    seed.delete();
    let next = server.mock(|when, then| {
        when.method(GET)
            .path("/notifications")
            .query_param_exists("since")
            .header("If-Modified-Since", "Thu, 10 Dec 2026 09:00:00 GMT");
        then.status(200)
            .header("X-Poll-Interval", "1")
            .body(format!(
                "[{}]",
                notification(
                    "102",
                    "mention",
                    "alice/dotfiles",
                    3,
                    "Look at {url}",
                    "2026-12-10T09:30:00Z"
                ),
            ));
    });
    let (out, stdout, stderr) = setup.pult(&["sync"]);
    assert!(out.status.success(), "{stderr}");
    next.assert();
    assert_eq!(
        stdout,
        "notify keep mention alice/dotfiles PullRequest mention * Look at {url}\n"
    );
    assert!(
        stderr.contains("github: 1 threads (notify 1), 0 auto, 1 notified"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_to_string(setup.notify_log()).unwrap(),
        "alice/dotfiles | mention | https://github.com/alice/dotfiles/pull/3 | Look at {url}\n"
    );
}

#[test]
fn owners_generate_writes_the_file() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/user/teams");
        then.status(200)
            .body(r#"[{"slug": "platform", "organization": {"login": "octo-org"}}]"#);
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/octo-org/api/contents/.github/CODEOWNERS");
        then.status(200).body("* @octo-org/platform\n");
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/alice/dotfiles");
        then.status(200)
            .body(r#"{"permissions": {"admin": true, "push": true, "pull": true}}"#);
    });
    let setup = Setup::new(&server);

    let (out, stdout, stderr) = setup.pult(&[
        "owners",
        "generate",
        "--repo",
        "octo-org/api",
        "--repo",
        "alice/dotfiles",
    ]);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stdout.ends_with("owners.toml: 2 added, 0 changed, 0 removed\n"),
        "{stdout}"
    );
    let text = fs::read_to_string(setup.config.join("owners.toml")).unwrap();
    assert!(
        text.ends_with(
            "[github]\n\
             \"alice/dotfiles\" = { owned = true, why = \"permission admin, no CODEOWNERS team\" }\n\
             \"octo-org/api\" = { owned = true, why = \"CODEOWNERS primary team octo-org/platform\" }\n"
        ),
        "{text}"
    );

    // Usage errors exit 2 (spec §10.4).
    let (out, _, stderr) = setup.pult(&["owners", "generate", "--repo", "octo-org/*"]);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("is not owner/name"), "{stderr}");
    let (out, _, stderr) = setup.pult(&["owners", "generate", "--connection", "nope"]);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("unknown connection \"nope\""), "{stderr}");
}

#[test]
fn unimplemented_commands_fail_cleanly() {
    let server = MockServer::start();
    let setup = Setup::new(&server);
    for command in ["triage", "inbox", "adoption"] {
        let (out, _, stderr) = setup.pult(&[command, "--json"]);
        assert_eq!(out.status.code(), Some(1), "{command}");
        assert!(stderr.contains("not implemented yet"), "{stderr}");
    }
    let (out, _, _) = setup.pult(&["triage", "--tier", "urgent"]);
    assert_eq!(out.status.code(), Some(2), "usage errors exit 2");
}
