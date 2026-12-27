//! The adoption methods against a mocked GitHub (spec §12). Fixtures are synthetic.

use httpmock::prelude::*;
use pult_core::domain::RepoName;
use pult_core::forge::{Forge, OpenPull, Release, RepoFile, Repository, Snapshot};
use pult_forge_github::GitHub;

const SHA: &str = "2222222222222222222222222222222222222222";

fn github(server: &MockServer) -> GitHub {
    GitHub::new(&server.base_url(), "test-token")
}

fn repo(name: &str) -> RepoName {
    RepoName(name.to_owned())
}

#[test]
fn repositories_of_an_owner_merge_affiliated_and_public() {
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
        then.status(200).header("Link", next).body(
            r#"[{"full_name": "octo-org/private", "archived": false},
                {"full_name": "alice/own", "archived": false}]"#,
        );
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/user/repos")
            .query_param("page", "2");
        then.status(200)
            .body(r#"[{"full_name": "octo-org/old", "archived": true}]"#);
    });
    server.mock(|when, then| {
        when.method(GET).path("/users/Octo-Org/repos");
        then.status(200).body(
            r#"[{"full_name": "Octo-Org/Private", "archived": false},
                {"full_name": "octo-org/public", "archived": false}]"#,
        );
    });
    let r = |name: &str, archived| Repository {
        name: repo(name),
        archived,
        fork: false,
    };
    assert_eq!(
        github(&server).repositories("Octo-Org").unwrap(),
        [
            r("octo-org/private", false),
            r("octo-org/old", true),
            r("octo-org/public", false),
        ],
        "other owners dropped, the public listing adds what affiliation misses"
    );
}

#[test]
fn repository_lookup_reads_archived() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/gone");
        then.status(200)
            .body(r#"{"full_name": "example/gone", "archived": true}"#);
    });
    let gh = github(&server);
    assert_eq!(
        gh.repository(&repo("example/gone")).unwrap(),
        Some(Repository {
            name: repo("example/gone"),
            archived: true,
            fork: false,
        })
    );
    assert_eq!(gh.repository(&repo("example/none")).unwrap(), None);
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
                 "head": {"ref": "release-please--branches--main",
                          "repo": {"full_name": "example/app"}}},
                {"number": 8, "title": "Update example/lib to v2",
                 "html_url": "https://github.com/example/app/pull/8",
                 "body": null, "user": {"login": "renovate[bot]", "type": "Bot"},
                 "head": {"ref": "renovate/lib", "repo": null}}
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
            head_repo: Some(repo("example/app")),
            author: "release-bot[bot]".into(),
            body: "## 1.1.0\n* feature".into(),
        }
    );
    assert_eq!(
        (
            pulls[1].branch.as_str(),
            pulls[1].body.as_str(),
            &pulls[1].head_repo
        ),
        ("renovate/lib", "", &None)
    );
}

#[test]
fn paths_and_tags_are_percent_encoded() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/app/contents/.github/workflows");
        then.status(200).body(
            r#"[{"name": "my ci.yml", "path": ".github/workflows/my ci.yml", "type": "file"}]"#,
        );
    });
    let file = server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/app/contents/.github/workflows/my%20ci.yml");
        then.status(200).body("ci text");
    });
    let mut tags = Vec::new();
    for (tag, encoded) in [
        ("<v1>", "%3Cv1%3E"),
        ("v1#x", "v1%23x"),
        ("release/v1?", "release/v1%3F"),
    ] {
        tags.push(server.mock(|when, then| {
            when.method(GET)
                .path(format!("/repos/example/lib/git/ref/tags/{encoded}"));
            then.status(200).body(format!(
                r#"{{"object": {{"sha": "{SHA}", "type": "commit"}}}}"#
            ));
        }));
        let gh = github(&server);
        assert_eq!(
            gh.tag_commit(&repo("example/lib"), tag).unwrap().as_deref(),
            Some(SHA),
            "{tag}"
        );
    }
    assert_eq!(
        github(&server)
            .workflow_files(&repo("example/app"))
            .unwrap(),
        ["ci text"]
    );
    file.assert();
    for tag in tags {
        tag.assert();
    }
}

#[test]
fn branch_commit_is_the_head() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/repos/example/lib/git/ref/heads/v3");
        then.status(200).body(format!(
            r#"{{"ref": "refs/heads/v3", "object": {{"sha": "{SHA}", "type": "commit"}}}}"#
        ));
    });
    let gh = github(&server);
    let lib = repo("example/lib");
    assert_eq!(gh.branch_commit(&lib, "v3").unwrap().as_deref(), Some(SHA));
    assert_eq!(gh.branch_commit(&lib, "v4").unwrap(), None);
}

#[test]
fn tag_commit_stops_after_five_tag_objects() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/lib/git/ref/tags/loop");
        then.status(200)
            .body(r#"{"object": {"sha": "aaaa", "type": "tag"}}"#);
    });
    let tag = server.mock(|when, then| {
        when.method(GET).path("/repos/example/lib/git/tags/aaaa");
        then.status(200)
            .body(r#"{"object": {"sha": "aaaa", "type": "tag"}}"#);
    });
    let e = github(&server)
        .tag_commit(&repo("example/lib"), "loop")
        .unwrap_err();
    assert!(e.to_string().contains("nests too deep"), "{e}");
    tag.assert_calls(4);
}

#[test]
fn files_reads_the_wanted_regular_files() {
    let server = MockServer::start();
    let head = |repo: &str| {
        server.mock(|when, then| {
            when.path(format!("/repos/{repo}/commits"));
            then.status(200).body(format!(r#"[{{"sha": "{SHA}"}}]"#));
        });
    };
    head("example/app");
    server.mock(|when, then| {
        when.method(GET)
            .path(format!("/repos/example/app/git/trees/{SHA}"))
            .query_param("recursive", "1");
        then.status(200).body(
            r#"{"truncated": false, "tree": [
                {"path": ".github", "mode": "040000"},
                {"path": ".github/a b.yml", "mode": "100644"},
                {"path": ".github/link.yml", "mode": "120000"},
                {"path": ".github/Z.yml", "mode": "100755"},
                {"path": "README.md", "mode": "100644"}]}"#,
        );
    });
    server.mock(|when, then| {
        when.method(GET)
            .path("/repos/example/app/contents/.github/a%20b.yml")
            .query_param("ref", SHA)
            .header("Accept", "application/vnd.github.raw+json");
        then.status(200).body("on: push\n");
    });
    server.mock(|when, then| {
        when.path("/repos/example/app/contents/.github/Z.yml");
        then.status(200).body("on: push\n");
    });
    let files = github(&server)
        .files(&repo("example/app"), &|p| p.ends_with(".yml"))
        .unwrap();
    let file = |path: &str, executable| RepoFile {
        path: path.into(),
        text: "on: push\n".into(),
        executable,
    };
    assert_eq!(files.commit, SHA);
    assert_eq!(
        files.files,
        [file(".github/Z.yml", true), file(".github/a b.yml", false)],
        "sorted, no symlink, no unwanted file"
    );
}

#[test]
fn files_of_an_empty_repository_and_of_a_cut_list() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.path("/repos/example/empty/commits");
        then.status(409)
            .body(r#"{"message": "Git Repository is empty."}"#);
    });
    server.mock(|when, then| {
        when.path("/repos/example/huge/commits");
        then.status(200).body(format!(r#"[{{"sha": "{SHA}"}}]"#));
    });
    server.mock(|when, then| {
        when.path(format!("/repos/example/huge/git/trees/{SHA}"));
        then.status(200).body(r#"{"truncated": true, "tree": []}"#);
    });
    let gh = github(&server);
    assert_eq!(
        gh.files(&repo("example/empty"), &|_| true).unwrap(),
        Snapshot::default()
    );
    assert!(gh.files(&repo("example/huge"), &|_| true).is_err());
    assert!(gh.files(&repo("example/gone"), &|_| true).is_err());
}

#[test]
fn releases_leaves_out_drafts_and_prereleases() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.path("/repos/example/lib/releases");
        then.status(200).body(
            r#"[{"tag_name": "v3", "draft": true, "prerelease": false, "published_at": null},
                {"tag_name": "v2", "draft": false, "prerelease": true, "published_at": "2026-12-02T00:00:00Z"},
                {"tag_name": "v1", "draft": false, "prerelease": false, "published_at": "2026-12-01T00:00:00Z"}]"#,
        );
    });
    let gh = github(&server);
    let expected = Release {
        tag: "v1".into(),
        published_at: "2026-12-01T00:00:00Z".parse().unwrap(),
    };
    assert_eq!(
        gh.releases(&repo("example/lib")).unwrap(),
        Some(vec![expected])
    );
    assert_eq!(gh.releases(&repo("example/gone")).unwrap(), None);
}

#[test]
fn releases_reads_on_until_it_has_100_stable_ones() {
    let server = MockServer::start();
    let page = |repo: &str, page: u32, count: u32, prerelease: bool| {
        let releases: Vec<String> = (0..count)
            .map(|i| {
                format!(
                    r#"{{"tag_name": "v{page}.{i}.0", "prerelease": {prerelease},
                        "published_at": "2026-12-01T00:00:00Z"}}"#
                )
            })
            .collect();
        server.mock(|when, then| {
            when.path(format!("/repos/{repo}/releases"))
                .query_param("page", page.to_string());
            then.status(200).body(format!("[{}]", releases.join(",")));
        })
    };
    page("example/lib", 1, 100, true);
    page("example/lib", 2, 1, false);
    page("example/busy", 1, 100, false);
    let unread = page("example/busy", 2, 100, false);
    let gh = github(&server);
    let tags = |name| -> Vec<String> {
        let releases = gh.releases(&repo(name)).unwrap().unwrap();
        releases.into_iter().map(|r| r.tag).collect()
    };
    assert_eq!(
        tags("example/lib"),
        ["v2.0.0"],
        "page 1 has only prereleases"
    );
    assert_eq!(tags("example/busy").len(), 100);
    unread.assert_calls(0);
}
