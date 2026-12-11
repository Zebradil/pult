//! Smoke run of `pult adoption` (spec §12): the built binary against an httpmock server standing
//! in for the GitHub API. Fixtures are synthetic.

use std::fs;
use std::process::Command;

use httpmock::prelude::*;

const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";

fn mock_github(server: &MockServer) {
    let json = |path: &str, body: String| {
        server.mock(|when, then| {
            when.method(GET).path(path.to_owned());
            then.status(200).body(body);
        });
    };
    json("/users/example/repos", "[]".into());
    json(
        "/user/repos",
        r#"[{"full_name": "example/lib", "archived": false},
            {"full_name": "example/app", "archived": false},
            {"full_name": "Example/web", "archived": false},
            {"full_name": "example/old", "archived": true}]"#
            .into(),
    );
    for repo in ["example/app", "Example/web"] {
        json(
            &format!("/repos/{repo}/contents/.github/workflows"),
            r#"[{"name": "ci.yml", "path": ".github/workflows/ci.yml", "type": "file"}]"#.into(),
        );
    }
    let workflow = |repo: &str, text: String| {
        server.mock(|when, then| {
            when.method(GET)
                .path(format!("/repos/{repo}/contents/.github/workflows/ci.yml"))
                .header("Accept", "application/vnd.github.raw+json");
            then.status(200).body(text);
        });
    };
    workflow(
        "example/app",
        format!(
            "jobs:\n  docs:\n    uses: Example/Lib/.github/workflows/docs.yml@{OLD} # v1.0.0\n"
        ),
    );
    workflow(
        "Example/web",
        format!("steps:\n  - uses: example/lib/setup@{OLD} # v1.1.0\n"),
    );
    json(
        "/repos/example/lib/releases/latest",
        r#"{"tag_name": "v1.1.0"}"#.into(),
    );
    for (tag, sha) in [("v1.0.0", OLD), ("v1.1.0", NEW)] {
        json(
            &format!("/repos/example/lib/git/ref/tags/{tag}"),
            format!(r#"{{"object": {{"sha": "{sha}", "type": "commit"}}}}"#),
        );
    }
    let pr = |repo: &str, number: u64, branch: &str, body: &str| {
        format!(
            r#"{{"number": {number}, "title": "PR {number}", "body": "{body}",
                "html_url": "https://github.com/example/x/pull/{number}",
                "user": {{"login": "bot[bot]"}},
                "head": {{"ref": "{branch}", "repo": {{"full_name": "{repo}"}}}}}}"#
        )
    };
    json(
        "/repos/example/app/pulls",
        format!(
            "[{}, {}]",
            pr("example/app", 5, "renovate/lib", ""),
            pr(
                "example/app",
                7,
                "release-please--branches--main",
                "* app fix"
            )
        ),
    );
    json("/repos/Example/web/pulls", "[]".into());
    json(
        "/repos/example/lib/pulls",
        format!(
            "[{}]",
            pr(
                "example/lib",
                9,
                "release-please--branches--main",
                "* lib feature"
            )
        ),
    );
}

#[test]
fn adoption_table_and_json() {
    let server = MockServer::start();
    mock_github(&server);
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("pult.toml"),
        format!(
            "[connections.github]\nforge = \"github\"\napi_url = \"{}\"\n\
             token = {{ env = \"PULT_SMOKE_TOKEN\" }}\nscope = [\"example/*\"]\n",
            server.base_url()
        ),
    )
    .unwrap();
    fs::write(
        dir.path().join("adoption.toml"),
        "[[library]]\nrepo = \"example/lib\"\n",
    )
    .unwrap();
    let pult = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_pult"))
            .arg("--config-dir")
            .arg(dir.path())
            .arg("adoption")
            .args(args)
            .env("PULT_SMOKE_TOKEN", "smoke-token")
            .output()
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        String::from_utf8(out.stdout).unwrap()
    };

    let table = pult(&["--changelog"]);
    println!("{table}");
    assert!(
        table.contains("example/app  v1.0.0 → v1.1.0  #5        #7\n    * app fix\n"),
        "{table}"
    );
    assert!(table.contains("Example/web  v1.1.0!  "), "{table}");
    assert!(
        table.contains("example/lib  v1.1.0  #9       PR 9\n    * lib feature\n"),
        "{table}"
    );
    assert!(!table.contains("example/old"), "{table}");

    let json: serde_json::Value = serde_json::from_str(&pult(&["--json"])).unwrap();
    assert_eq!(json["libraries"][0]["latest"], "v1.1.0");
    assert_eq!(
        json["libraries"][0]["release_prs"][0]["body"],
        "* lib feature"
    );
    let app = &json["consumers"][0];
    assert_eq!(app["repo"], "example/app");
    assert_eq!(app["libraries"][0]["versions"][0]["status"], "behind");
    assert_eq!(app["libraries"][0]["renovate_prs"][0]["number"], 5);
    assert_eq!(app["release_prs"][0]["body"], "* app fix");
    let web = &json["consumers"][1]["libraries"][0]["versions"][0];
    assert_eq!(
        (&web["mismatch"], &web["status"]),
        (&true.into(), &"current".into())
    );
}
