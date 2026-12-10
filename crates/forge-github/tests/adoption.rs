//! The adoption methods against a mocked GitHub (spec §12). Fixtures are synthetic.

use httpmock::prelude::*;
use pult_core::domain::RepoName;
use pult_core::forge::{Forge, OpenPull, Repository};
use pult_forge_github::GitHub;

const SHA: &str = "2222222222222222222222222222222222222222";

fn github(server: &MockServer) -> GitHub {
    GitHub::new(&server.base_url(), "test-token")
}

fn repo(name: &str) -> RepoName {
    RepoName(name.to_owned())
}

#[test]
fn repositories_follow_pages() {
    let server = MockServer::start();
    let next = format!(
        r#"<{}/user/repos?per_page=100&page=2>; rel="next""#,
        server.base_url()
    );
    server.mock(|when, then| {
        when.method(GET)
            .path("/user/repos")
            .query_param_missing("page")
            .header("Authorization", "Bearer test-token");
        then.status(200)
            .header("Link", next)
            .body(r#"[{"full_name": "example/app", "archived": false}]"#);
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/user/repos")
            .query_param("page", "2");
        then.status(200)
            .body(r#"[{"full_name": "octo-org/old", "archived": true}]"#);
    });
    assert_eq!(
        github(&server).repositories().unwrap(),
        [
            Repository {
                name: repo("example/app"),
                archived: false
            },
            Repository {
                name: repo("octo-org/old"),
                archived: true
            },
        ]
    );
}

#[test]
fn workflow_files_reads_yaml_files_only() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/app/contents/.github/workflows");
        then.status(200).body(
            r#"[
                {"name": "ci.yml", "path": ".github/workflows/ci.yml", "type": "file"},
                {"name": "docs.yaml", "path": ".github/workflows/docs.yaml", "type": "file"},
                {"name": "README.md", "path": ".github/workflows/README.md", "type": "file"},
                {"name": "sub.yml", "path": ".github/workflows/sub.yml", "type": "dir"}
            ]"#,
        );
    });
    for (name, text) in [("ci.yml", "ci text"), ("docs.yaml", "docs text")] {
        server.mock(|when, then| {
            when.method(GET)
                .path(format!(
                    "/repos/example/app/contents/.github/workflows/{name}"
                ))
                .header("Accept", "application/vnd.github.raw+json");
            then.status(200).body(text);
        });
    }
    let gh = github(&server);
    assert_eq!(
        gh.workflow_files(&repo("example/app")).unwrap(),
        ["ci text", "docs text"]
    );
    assert!(gh.workflow_files(&repo("example/none")).unwrap().is_empty());
}

#[test]
fn latest_release_and_its_absence() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/lib/releases/latest");
        then.status(200)
            .body(r#"{"tag_name": "v1.2.0", "prerelease": false}"#);
    });
    let gh = github(&server);
    assert_eq!(
        gh.latest_release(&repo("example/lib")).unwrap().as_deref(),
        Some("v1.2.0")
    );
    assert_eq!(gh.latest_release(&repo("example/bare")).unwrap(), None);
}

#[test]
fn tag_commit_peels_annotated_tags() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/lib/git/ref/tags/v1.0.0");
        then.status(200).body(format!(
            r#"{{"ref": "refs/tags/v1.0.0", "object": {{"sha": "{SHA}", "type": "commit"}}}}"#
        ));
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/lib/git/ref/tags/v2.0.0");
        then.status(200)
            .body(r#"{"ref": "refs/tags/v2.0.0", "object": {"sha": "aaaa", "type": "tag"}}"#);
    });
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/lib/git/tags/aaaa");
        then.status(200).body(format!(
            r#"{{"object": {{"sha": "{SHA}", "type": "commit"}}}}"#
        ));
    });
    let gh = github(&server);
    let lib = repo("example/lib");
    assert_eq!(gh.tag_commit(&lib, "v1.0.0").unwrap().as_deref(), Some(SHA));
    assert_eq!(gh.tag_commit(&lib, "v2.0.0").unwrap().as_deref(), Some(SHA));
    assert_eq!(gh.tag_commit(&lib, "v9.9.9").unwrap(), None);
}

#[test]
fn open_pulls_map_branch_author_and_body() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/app/pulls")
            .query_param("state", "open");
        then.status(200).body(
            r###"[
                {"number": 7, "title": "chore(main): release 1.1.0",
                 "html_url": "https://github.com/example/app/pull/7",
                 "body": "## 1.1.0\n* feature", "user": {"login": "release-bot[bot]", "type": "Bot"},
                 "head": {"ref": "release-please--branches--main"}},
                {"number": 8, "title": "Update example/lib to v2",
                 "html_url": "https://github.com/example/app/pull/8",
                 "body": null, "user": {"login": "renovate[bot]", "type": "Bot"},
                 "head": {"ref": "renovate/lib"}}
            ]"###,
        );
    });
    let pulls = github(&server).open_pulls(&repo("example/app")).unwrap();
    assert_eq!(
        pulls[0],
        OpenPull {
            number: 7,
            title: "chore(main): release 1.1.0".into(),
            url: "https://github.com/example/app/pull/7".into(),
            branch: "release-please--branches--main".into(),
            author: "release-bot[bot]".into(),
            body: "## 1.1.0\n* feature".into(),
        }
    );
    assert_eq!(
        (pulls[1].branch.as_str(), pulls[1].body.as_str()),
        ("renovate/lib", "")
    );
}
