//! `pult tui` through the built binary: the terminal refusal (spec §11). The views are tested
//! next to their code in `src/tui/`.

use std::process::{Command, Stdio};

#[test]
fn refuses_to_start_without_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_pult"))
        .arg("--config-dir")
        .arg(dir.path())
        .arg("--state-dir")
        .arg(dir.path())
        .arg("tui")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "pult tui needs a terminal\n"
    );
    assert!(out.stdout.is_empty());
}
