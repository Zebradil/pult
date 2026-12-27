//! Smoke run of `pult deps` (spec §14): the built binary against an httpmock server standing in
//! for the GitHub API. Fixtures are synthetic.

use std::fs;
use std::process::Command;

use httpmock::prelude::*;

const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";

#[test]
fn prints_the_plan() {
    let server = MockServer::start();
    let json = |path: &str, body: String| {
        server.mock(|when, then| {
            when.method(GET).path(path.to_owned());
            then.status(200).body(body);
        });
    };
    json(
        "/repos/example/app",
        r#"{"full_name": "example/app"}"#.into(),
    );
    json(
        "/repos/example/app/commits",
        format!(r#"[{{"sha": "{NEW}"}}]"#),
    );
    json(
        &format!("/repos/example/app/git/trees/{NEW}"),
        r#"{"truncated": false,
            "tree": [{"path": ".github/workflows/ci.yml", "mode": "100644"}]}"#
            .into(),
    );
    json(
        "/repos/example/app/contents/.github/workflows/ci.yml",
        format!("steps:\n  - uses: octo-org/tool@{OLD} # v1.0.0\n  - uses: octo-org/tool@main\n"),
    );
    let release =
        |tag| format!(r#"{{"tag_name": "{tag}", "published_at": "2026-01-01T00:00:00Z"}}"#);
    json(
        "/repos/octo-org/tool/releases",
        format!("[{}, {}]", release("v1.1.0"), release("v1.0.0")),
    );
    for (tag, sha) in [("v1.0.0", OLD), ("v1.1.0", NEW)] {
        json(
            &format!("/repos/octo-org/tool/git/ref/tags/{tag}"),
            format!(r#"{{"object": {{"sha": "{sha}", "type": "commit"}}}}"#),
        );
    }

    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("pult.toml"),
        format!(
            "[connections.github]\nforge = \"github\"\napi_url = \"{}\"\n\
             token = {{ env = \"TEST_TOKEN\" }}\nscope = [\"example/app\"]\n",
            server.base_url()
        ),
    )
    .unwrap();
    let pult = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_pult"))
            .arg("--config-dir")
            .arg(dir.path())
            .arg("deps")
            .args(args)
            .env("TEST_TOKEN", "t0ken")
            .output()
            .unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            err,
        )
    };

    let (code, out, err) = pult(&[]);
    assert_eq!((code, err.as_str()), (Some(0), ""));
    assert_eq!(
        out,
        "example/app\n  \
           pult/package/octo-org/tool/non-major\n    \
             octo-org/tool v1.0.0 → v1.1.0 (minor)\n  \
           note: octo-org/tool: follows `main`, which is not a version\n\
         \n1 repositories, 1 pull requests, 0 errors\n"
    );
    let (_, out, _) = pult(&["--json", "example/app"]);
    let plan: serde_json::Value = serde_json::from_str(&out).unwrap();
    let update = &plan[0]["pulls"][0]["updates"][0];
    assert_eq!(update["sha"], NEW);
    assert_eq!(update["places"][0]["line"], 2);
    let (code, _, err) = pult(&["example/other"]);
    assert_eq!(code, Some(1));
    assert!(err.contains("example/other"), "{err}");
}
