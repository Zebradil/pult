//! `pult inbox` through the built binary without a terminal (spec §9.3, §9.4, §10.3), over a
//! store seeded in a temp directory. The prompt itself is tested in `src/cmd/inbox.rs`.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use httpmock::prelude::*;
use jiff::{SignedDuration, Timestamp};
use pult_core::api::ThreadKey;
use pult_core::domain::{Action, ConnectionId, RepoName, Thread, Tier};
use pult_core::store::{NewProposal, Store};
use pult_core::testing::thread;
use tempfile::TempDir;

/// No forge call happens: listing and `--json` never build one.
const UNUSED_API: &str = "http://127.0.0.1:9";

/// Config and state directories, the connection pointed at `api_url`; the state holds three attention items and one thread with a
/// pending `done` proposal, which is not one.
fn setup(api_url: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/pult.toml"),
        format!(
            "[connections.github]\nforge = \"github\"\napi_url = \"{api_url}\"\n\
             token = {{ env = \"PULT_TEST_TOKEN\" }}\n"
        ),
    )
    .unwrap();
    let store = Store::open(&dir.path().join("state")).unwrap();
    let gh = ConnectionId("github".into());
    let now = Timestamp::now();
    let seed = |id: &str, repo: &str, hours: i64, verdict: Option<(Tier, Action)>| {
        let t = Thread {
            repo: RepoName(repo.into()),
            title: format!("Title {id}"),
            updated_at: now - SignedDuration::from_hours(hours),
            web_url: format!("https://github.com/{repo}/pull/{id}"),
            ..thread(id)
        };
        store.upsert_thread(&gh, &t).unwrap();
        if let Some((tier, action)) = verdict {
            store
                .propose(&NewProposal {
                    key: ThreadKey {
                        connection: gh.clone(),
                        thread: t.id.clone(),
                    },
                    updated_at: t.updated_at,
                    rule: format!("rule-{}", tier.as_str()),
                    tier,
                    action,
                    auto: false,
                    fingerprint: "fp".into(),
                })
                .unwrap();
        }
    };
    seed("10", "example/repo", 2, None);
    seed("11", "octo-org/api", 5, Some((Tier::Notify, Action::Keep)));
    seed("12", "example/repo", 3, Some((Tier::Digest, Action::Keep)));
    seed(
        "13",
        "example/repo",
        1,
        Some((Tier::OnDemand, Action::Done)),
    );
    dir
}

/// Run `pult` with stdin and stdout not terminals; returns exit code, stdout and stderr.
fn pult(dir: &TempDir, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_pult"))
        .arg("--config-dir")
        .arg(dir.path().join("config"))
        .arg("--state-dir")
        .arg(dir.path().join("state"))
        .arg("inbox")
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn prints_the_table_with_urls_and_exits_without_a_terminal() {
    let dir = setup(UNUSED_API);
    let (code, stdout, stderr) = pult(&dir, &[]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "#  tier    repo          kind         reason            state  *  age  url                                      title\n\
         1  notify  octo-org/api  PullRequest  review_requested         *  5h   https://github.com/octo-org/api/pull/11  Title 11\n\
         2  digest  example/repo  PullRequest  review_requested         *  3h   https://github.com/example/repo/pull/12  Title 12\n\
         3  -       example/repo  PullRequest  review_requested         *  2h   https://github.com/example/repo/pull/10  Title 10\n"
    );
}

#[test]
fn filters_narrow_the_list() {
    let dir = setup(UNUSED_API);
    let titles = |args: &[&str]| -> Vec<String> {
        let (code, stdout, stderr) = pult(&dir, args);
        assert_eq!(code, Some(0), "{stderr}");
        stdout
            .lines()
            .skip(1)
            .map(|l| l.rsplit("  ").next().unwrap().to_owned())
            .collect()
    };
    assert_eq!(titles(&["--tier", "none"]), ["Title 10"]);
    assert_eq!(
        titles(&["--tier", "none", "--tier", "notify"]),
        ["Title 11", "Title 10"]
    );
    assert_eq!(titles(&["--repo", "example/*"]), ["Title 12", "Title 10"]);
    assert_eq!(titles(&["--limit", "1"]), ["Title 11"]);
    assert_eq!(
        titles(&["--connection", "github", "--limit", "2"]),
        ["Title 11", "Title 12"]
    );

    let (code, _, stderr) = pult(&dir, &["--connection", "gitlab"]);
    assert_eq!(code, Some(2));
    assert!(stderr.contains("unknown connection \"gitlab\""), "{stderr}");
    let (code, _, _) = pult(&dir, &["--tier", "urgent"]);
    assert_eq!(code, Some(2));
}

#[test]
fn filter_expression_combines_with_flags_before_limiting() {
    let dir = setup(UNUSED_API);
    let (code, stdout, stderr) = pult(&dir, &["--filter", "repo:example/*", "--limit", "1"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("Title 12"), "{stdout}");
    assert!(!stdout.contains("Title 11") && !stdout.contains("Title 10"));

    let (code, stdout, stderr) = pult(
        &dir,
        &[
            "--filter",
            r#"tier:notify|digest is:unread age<4h "TITLE 12""#,
            "--tier",
            "digest",
            "--repo",
            "EXAMPLE/*",
            "--connection",
            "github",
            "--limit",
            "1",
            "--json",
        ],
    );
    assert_eq!(code, Some(0), "{stderr}");
    let items: Vec<serde_json::Value> = serde_json::from_str(&stdout).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["thread_id"], "12");

    let (code, stdout, stderr) = pult(
        &dir,
        &["--tier", "notify", "--filter", "tier:digest", "--json"],
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout.trim(), "[]");

    let (code, stdout, stderr) = pult(&dir, &["--filter", "unknown:key"]);
    assert_eq!(code, Some(2));
    assert!(stdout.is_empty());
    assert!(stderr.contains("unknown filter key"), "{stderr}");
}

#[test]
fn json_lists_attention_items_in_order() {
    let dir = setup(UNUSED_API);
    let (code, stdout, stderr) = pult(&dir, &["--json"]);
    assert_eq!(code, Some(0), "{stderr}");
    let items: Vec<serde_json::Value> = serde_json::from_str(&stdout).unwrap();
    let first = items[0].as_object().unwrap();
    let mut keys: Vec<&str> = first.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "connection",
            "kind",
            "proposal_id",
            "reason",
            "repo",
            "rule",
            "state",
            "thread_id",
            "tier",
            "title",
            "unread",
            "updated_at",
            "url"
        ]
    );
    assert_eq!(first["connection"], "github");
    assert_eq!(first["thread_id"], "11");
    assert_eq!(first["repo"], "octo-org/api");
    assert_eq!(first["kind"], "PullRequest");
    assert!(first["state"].is_null());
    assert_eq!(first["unread"], true);
    assert_eq!(first["tier"], "notify");
    assert_eq!(first["rule"], "rule-notify");
    assert_eq!(first["url"], "https://github.com/octo-org/api/pull/11");
    assert!(first["proposal_id"].is_i64());
    let at: Timestamp = first["updated_at"].as_str().unwrap().parse().unwrap();
    assert!(first["updated_at"].as_str().unwrap().ends_with('Z'));
    assert!(Timestamp::now().duration_since(at) > SignedDuration::from_hours(4));

    let ids: Vec<&str> = items
        .iter()
        .map(|i| i["thread_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["11", "12", "10"]);
    let last = &items[2];
    assert!(last["tier"].is_null() && last["rule"].is_null() && last["proposal_id"].is_null());
}

/// The prompt on a real terminal: the binary runs under util-linux `script`, which gives it a
/// pseudo-terminal and feeds it our input.
#[test]
fn prompt_marks_threads_on_a_terminal() {
    if let Err(why) = Command::new("script")
        .args(["-qec", "true", "/dev/null"])
        .output()
        .map_err(|e| e.to_string())
        .and_then(|o| match o.status.success() {
            true => Ok(()),
            false => Err(String::from_utf8_lossy(&o.stderr).into_owned()),
        })
    {
        eprintln!("skipped: `script` cannot run a pseudo-terminal here: {why}");
        return;
    }
    let server = MockServer::start();
    let read = server.mock(|when, then| {
        when.method(PATCH)
            .path("/notifications/threads/12")
            .header("Authorization", "Bearer t0ken");
        then.status(205);
    });
    let done = server.mock(|when, then| {
        when.method(DELETE).path("/notifications/threads/11");
        then.status(204);
    });
    let dir = setup(&server.base_url());
    let pult = format!(
        "'{}' --config-dir '{}' --state-dir '{}' inbox",
        env!("CARGO_BIN_EXE_pult"),
        dir.path().join("config").display(),
        dir.path().join("state").display(),
    );
    let mut child = Command::new("script")
        .args(["-qec", &pult, "/dev/null"])
        .env("PULT_TEST_TOKEN", "t0ken")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"r 2\nd 1,9\nd 1\nq\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{text}");
    read.assert();
    done.assert();
    for line in [
        "\x1b]8;;https://github.com/example/repo/pull/12\x1b\\Title 12\x1b]8;;\x1b\\",
        "2: marked read  Title 12",
        "error: row 9 is not in the table (1-2)",
        "1: marked done  Title 11",
    ] {
        assert!(text.contains(line), "{line:?} missing: {text}");
    }
}
