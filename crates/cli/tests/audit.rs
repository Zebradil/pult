//! `pult audit` reads history from the store without config or credentials (spec §5.5).

use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use pult_core::api::{Api, Origin, ThreadKey, ThreadVersion};
use pult_core::domain::{Action, ConnectionId, ThreadId};
use pult_core::forge::ForgeError;
use pult_core::store::Store;
use pult_core::testing::{Call, FakeForge, thread};
use serde_json::Value;

#[test]
fn lists_successful_and_failed_writes_after_pruning() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let forge = FakeForge::default();
    let api = Api::new(&store, &[], &forge);
    let connection = ConnectionId("github".into());
    let long_title = "long title ".repeat(20);
    for id in ["1", "2"] {
        let mut t = thread(id);
        t.title = format!("Title {id}\x1b[2J {long_title}end");
        store.upsert_thread(&connection, &t).unwrap();
        if id == "2" {
            forge.fail(
                Call::MarkDone(t.id.clone()),
                ForgeError::Other(anyhow::anyhow!("boom")),
            );
        }
        api.act(
            &[ThreadVersion {
                key: ThreadKey {
                    connection: connection.clone(),
                    thread: ThreadId(id.into()),
                },
                updated_at: t.updated_at,
            }],
            Action::Done,
            Origin::Tui,
        )
        .unwrap();
    }
    let after = Timestamp::now() + SignedDuration::from_secs(60);
    assert_eq!(
        store
            .prune(after + SignedDuration::from_hours(24 * 90))
            .unwrap(),
        1
    );
    let pult = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_pult"))
            .arg("--config-dir")
            .arg(dir.path().join("no-config"))
            .arg("--state-dir")
            .arg(dir.path())
            .arg("audit")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let text = pult(&[]);
    assert!(text.contains("Title 1") && text.contains("boom"));
    assert!(text.contains(&format!("{long_title}end")));
    assert!(!text.contains('\x1b'));
    let rows: Vec<Value> = serde_json::from_str(&pult(&["--json"])).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["thread_id"], "1");
    assert_eq!(rows[0]["repo"], "example/repo");
    assert_eq!(rows[0]["action"], "done");
    assert_eq!(rows[0]["origin"], "tui");
    assert_eq!(rows[0]["result"], "ok");
    assert!(rows[0]["rule"].is_null());
    assert_eq!(rows[1]["thread_id"], "2");
    assert_eq!(rows[1]["result"], "boom");
    let filtered = pult(&["--json", "--since", rows[0]["at"].as_str().unwrap()]);
    assert_eq!(serde_json::from_str::<Vec<Value>>(&filtered).unwrap(), rows);
    let filtered = pult(&["--json", "--since", &after.to_string()]);
    assert_eq!(
        serde_json::from_str::<Vec<Value>>(&filtered).unwrap().len(),
        0
    );
}
