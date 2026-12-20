//! `pult triage` through the built binary: the terminal refusal and `--json` (spec §8.5, §8.6).
//! The prompt itself is tested next to its code in `src/cmd/triage.rs`.

use std::fs;
use std::process::{Command, Output};

use pult_core::api::ThreadKey;
use pult_core::domain::{Action, ConnectionId, RepoName, Thread, Tier};
use pult_core::store::{NewProposal, Store};
use pult_core::testing::thread;
use serde_json::{Value, json};
use tempfile::TempDir;

/// The token is never set: listing must not resolve it.
const PULT_TOML: &str = r#"
[connections.github]
forge = "github"
token = { env = "PULT_TRIAGE_TEST_UNSET_TOKEN" }
"#;

const TRIAGE_TOML: &str = r#"
[[rule]]
name = "mention"
when = 'reason == "mention"'
tier = "notify"

[[rule]]
name = "review"
when = 'reason == "review_requested"'
tier = "list"
"#;

fn pult(dir: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pult"))
        .arg("--config-dir")
        .arg(dir.path().join("config"))
        .arg("--state-dir")
        .arg(dir.path().join("state"))
        .args(args)
        .output()
        .unwrap()
}

/// Config and a store holding three proposals. Thread 3's proposal was made under other rules
/// (`old`), so triage's re-proposal moves it to `review`.
fn setup() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    fs::create_dir(&config).unwrap();
    fs::write(config.join("pult.toml"), PULT_TOML).unwrap();
    fs::write(config.join("triage.toml"), TRIAGE_TOML).unwrap();
    let store = Store::open(&dir.path().join("state")).unwrap();
    let gh = ConnectionId("github".into());
    let seed = |t: Thread, rule: &str, tier: Tier, action: Action| {
        store.upsert_thread(&gh, &t).unwrap();
        store
            .propose(&NewProposal {
                key: ThreadKey {
                    connection: gh.clone(),
                    thread: t.id.clone(),
                },
                updated_at: t.updated_at,
                rule: rule.into(),
                tier,
                action,
                auto: false,
                fingerprint: "old".into(),
            })
            .unwrap();
    };
    seed(
        Thread {
            reason: "mention".into(),
            repo: RepoName("alice/dotfiles".into()),
            ..thread("1")
        },
        "mention",
        Tier::Notify,
        Action::Keep,
    );
    seed(
        Thread {
            updated_at: "2026-12-10T10:00:00Z".parse().unwrap(),
            ..thread("2")
        },
        "review",
        Tier::List,
        Action::Read,
    );
    seed(thread("3"), "old", Tier::Clear, Action::Done);
    dir
}

fn json_of(out: &Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn refuses_to_prompt_without_a_terminal() {
    let dir = setup();
    let out = pult(&dir, &["triage"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "pult triage needs a terminal; use --json to list proposals\n"
    );
    assert!(out.stdout.is_empty());
}

#[test]
fn json_lists_pending_proposals_in_batch_order() {
    let dir = setup();
    let rows = json_of(&pult(&dir, &["triage", "--json"]));
    let ids: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["thread_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["1", "2", "3"]);
    let first = &rows[0];
    assert!(first["proposal_id"].is_i64());
    assert_eq!(
        *first,
        json!({
            "proposal_id": first["proposal_id"],
            "connection": "github",
            "thread_id": "1",
            "repo": "alice/dotfiles",
            "kind": "PullRequest",
            "state": null,
            "reason": "mention",
            "title": "Thread 1",
            "url": "https://github.com/example/repo/pull/1",
            "unread": true,
            "updated_at": "2026-12-10T09:00:00Z",
            "rule": "mention",
            "tier": "notify",
            "action": "keep",
            "auto": false,
        })
    );
    assert_eq!(
        (&rows[2]["rule"], &rows[2]["tier"], &rows[2]["action"]),
        (&json!("review"), &json!("list"), &json!("read")),
        "re-proposed under the current rules"
    );
}

#[test]
fn json_applies_the_filters() {
    let dir = setup();
    let ids = |args: &[&str]| -> Vec<String> {
        let rows = json_of(&pult(&dir, &[&["triage", "--json"], args].concat()));
        rows.as_array()
            .unwrap()
            .iter()
            .map(|r| r["thread_id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ids(&["--rule", "review"]), ["2", "3"]);
    assert_eq!(
        ids(&["--tier", "notify", "--tier", "list"]),
        ["1", "2", "3"]
    );
    assert_eq!(ids(&["--tier", "clear"]), Vec::<String>::new());
    assert_eq!(ids(&["--repo", "alice/*"]), ["1"]);
    assert_eq!(
        ids(&["--repo", "example/repo", "--rule", "mention"]),
        Vec::<String>::new()
    );
    assert_eq!(
        ids(&["--connection", "github", "--limit", "1"]),
        ["1", "2", "3"]
    );

    let out = pult(&dir, &["triage", "--json", "--connection", "gitlab"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown connection \"gitlab\""));
}

#[test]
fn limit_zero_is_a_usage_error() {
    let dir = setup();
    let out = pult(&dir, &["triage", "--json", "--limit", "0"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn a_rule_error_in_re_proposal_changes_nothing() {
    let dir = setup();
    let broken =
        format!("[[rule]]\nname = \"broken\"\nwhen = 'title'\ntier = \"list\"\n{TRIAGE_TOML}");
    fs::write(dir.path().join("config/triage.toml"), broken).unwrap();
    let pending = || {
        Store::open(&dir.path().join("state"))
            .unwrap()
            .pending_proposals()
            .unwrap()
    };
    let before = pending();
    let out = pult(&dir, &["triage", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("rule \"broken\""), "{stderr}");
    assert_eq!(pending(), before);
}
