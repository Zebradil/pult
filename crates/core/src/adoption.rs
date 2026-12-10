//! `pult adoption` (docs/spec.md §12): `adoption.toml` (§2.6), the workflow scan and the report.
//! Read-only: forge calls go through `Forge`, nothing is stored.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::api::ForgeProvider;
use crate::config::Config;
use crate::domain::{ConnectionId, RepoName};
use crate::forge::{self, Forge, OpenPull};
use crate::owners;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    library: Vec<Library>,
}

/// A tracked library, one `[[library]]` of `adoption.toml` (§2.6).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Library {
    /// `owner/name` of the library.
    pub repo: RepoName,
    /// Optional when `pult.toml` has one connection.
    pub connection: Option<ConnectionId>,
    /// `owner/repo` or `owner/*` patterns never reported as consumers.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Repositories scanned although outside the connection's scope.
    #[serde(default)]
    pub include: Vec<RepoName>,
}

/// The libraries of `adoption.toml` in the config directory, in file order.
pub fn load(config_dir: &Path) -> Result<Vec<Library>> {
    let path = config_dir.join("adoption.toml");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("in {}", path.display()))
}

fn parse(text: &str) -> Result<Vec<Library>> {
    let file: File = toml::from_str(text)?;
    ensure!(!file.library.is_empty(), "no [[library]] to track");
    let is_repo = |s: &str| owners::valid_pattern(s) && !s.ends_with("/*");
    for (i, lib) in file.library.iter().enumerate() {
        ensure!(
            is_repo(&lib.repo.0),
            "library[{i}].repo: {:?} is not owner/name",
            lib.repo.0
        );
        if let Some(p) = lib.exclude.iter().find(|p| !owners::valid_pattern(p)) {
            bail!("library[{i}].exclude: {p:?} is not `owner/repo` or `owner/*`");
        }
        if let Some(r) = lib.include.iter().find(|r| !is_repo(&r.0)) {
            bail!("library[{i}].include: {:?} is not owner/name", r.0);
        }
    }
    Ok(file.library)
}

/// The report of §12.6; serialised as the `--json` object.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Tracked libraries, in `adoption.toml` order.
    pub libraries: Vec<LibraryStatus>,
    /// Repositories using at least one library, sorted by connection and repository.
    pub consumers: Vec<Consumer>,
}

/// A library's latest release and its own pending release PRs.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct LibraryStatus {
    /// Connection the library is read through.
    pub connection: ConnectionId,
    /// `owner/name`.
    pub repo: RepoName,
    /// Tag of the latest release; `None` without releases.
    pub latest: Option<String>,
    /// Open release PRs (§12.5).
    pub release_prs: Vec<OpenPull>,
}

/// A repository that uses at least one tracked library.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Consumer {
    /// Connection the repository is read through.
    pub connection: ConnectionId,
    /// `owner/name`.
    pub repo: RepoName,
    /// The libraries it uses, in `adoption.toml` order.
    pub libraries: Vec<Usage>,
    /// Open release PRs of the consumer itself (§12.5).
    pub release_prs: Vec<OpenPull>,
}

/// How one consumer uses one library.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// The library's `owner/name`.
    pub library: RepoName,
    /// Each distinct pin, sorted by tag.
    pub versions: Vec<Version>,
    /// Open Renovate PRs for this library in the consumer (§12.4).
    pub renovate_prs: Vec<OpenPull>,
}

/// One pinned version of a library in a consumer.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Version {
    /// Tag from the trailing comment.
    pub tag: String,
    /// The pinned commit.
    pub sha: String,
    /// `sha` is not the commit `tag` points to (or the tag does not exist).
    pub mismatch: bool,
    /// Against the library's latest release; `None` when the library has no release.
    pub status: Option<Status>,
}

/// A consumer's tag against the library's latest release (§12.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// The tag equals the latest release's.
    Current,
    /// Any other tag.
    Behind,
}

/// A `uses:` pin of a library: `<sha> # <tag>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pin {
    /// Tag from the trailing comment.
    pub tag: String,
    /// Commit SHA, lowercase.
    pub sha: String,
}

/// The §12.2 pattern for `library`, owner and name case-insensitive.
fn pattern(library: &RepoName) -> Regex {
    let re = format!(
        r#"(?i)uses:\s*["']?{}(/[^@\s"']*)?@([0-9a-f]{{40}})["']?\s*#\s*(\S+)"#,
        regex::escape(&library.0)
    );
    Regex::new(&re).expect("escaped library name makes a valid pattern")
}

/// Every distinct pin of `library` in the workflow `texts`, sorted.
pub fn pins(library: &RepoName, texts: &[String]) -> Vec<Pin> {
    let re = pattern(library);
    let mut pins: Vec<Pin> = texts
        .iter()
        .flat_map(|t| re.captures_iter(t))
        .map(|c| Pin {
            tag: c[3].to_owned(),
            sha: c[2].to_ascii_lowercase(),
        })
        .collect();
    pins.sort();
    pins.dedup();
    pins
}

/// Results of forge calls per connection and repository, so each runs once per report.
type Cache<T> = HashMap<(ConnectionId, RepoName), T>;

fn cached<'a, T>(
    cache: &'a mut Cache<T>,
    conn: &ConnectionId,
    repo: &RepoName,
    what: &str,
    fetch: impl FnOnce() -> forge::Result<T>,
) -> Result<&'a T> {
    let key = (conn.clone(), repo.clone());
    if !cache.contains_key(&key) {
        let value = fetch().with_context(|| format!("reading {what} of {}", repo.0))?;
        cache.insert(key.clone(), value);
    }
    Ok(&cache[&key])
}

/// Build the report: for each library its latest release, every consumer among the scanned
/// repositories (§12.1, §12.2) with versions, mismatches and Renovate PRs, and the release PRs
/// of every tracked repository.
pub fn report(
    config: &Config,
    libraries: &[Library],
    forges: &dyn ForgeProvider,
) -> Result<Report> {
    let mut scopes: HashMap<ConnectionId, Vec<RepoName>> = HashMap::new();
    let mut workflows: Cache<Vec<String>> = HashMap::new();
    let mut pulls: Cache<Vec<OpenPull>> = HashMap::new();
    let mut consumers: BTreeMap<(ConnectionId, RepoName), Consumer> = BTreeMap::new();
    let mut statuses = Vec::new();
    for lib in libraries {
        let conn = connection(config, lib)?;
        let forge = forges.forge(&conn)?;
        let latest = forge
            .latest_release(&lib.repo)
            .with_context(|| format!("reading the latest release of {}", lib.repo.0))?;
        if !scopes.contains_key(&conn) {
            let scope = in_scope(forge, &config.connections[&conn].scope)
                .with_context(|| format!("listing the repositories of connection {}", conn.0))?;
            scopes.insert(conn.clone(), scope);
        }
        let mut scanned: Vec<RepoName> = scopes[&conn]
            .iter()
            .filter(|r| !lib.exclude.iter().any(|p| owners::matches(p, &r.0)))
            .chain(&lib.include)
            .cloned()
            .collect();
        sort_dedup(&mut scanned);

        let name = lib.repo.0.split_once('/').map_or("", |(_, n)| n);
        let renovate = format!("renovate/{}", name.to_ascii_lowercase());
        let mut tags: HashMap<String, Option<String>> = HashMap::new();
        for repo in scanned {
            let texts = cached(&mut workflows, &conn, &repo, "workflows", || {
                forge.workflow_files(&repo)
            })?;
            let found = pins(&lib.repo, texts);
            if found.is_empty() {
                continue;
            }
            let mut versions = Vec::new();
            for Pin { tag, sha } in found {
                if !tags.contains_key(&tag) {
                    let commit = forge.tag_commit(&lib.repo, &tag).with_context(|| {
                        format!("reading the commit of {} tag {tag}", lib.repo.0)
                    })?;
                    tags.insert(tag.clone(), commit);
                }
                let mismatch = tags[&tag]
                    .as_deref()
                    .is_none_or(|c| !c.eq_ignore_ascii_case(&sha));
                let status = latest.as_ref().map(|l| match *l == tag {
                    true => Status::Current,
                    false => Status::Behind,
                });
                versions.push(Version {
                    tag,
                    sha,
                    mismatch,
                    status,
                });
            }
            let open = cached(&mut pulls, &conn, &repo, "open pull requests", || {
                forge.open_pulls(&repo)
            })?;
            let renovate_prs = open
                .iter()
                .filter(|p| p.branch.to_ascii_lowercase().starts_with(&renovate))
                .cloned()
                .collect();
            let consumer = consumers
                .entry((conn.clone(), repo.clone()))
                .or_insert_with(|| Consumer {
                    connection: conn.clone(),
                    repo: repo.clone(),
                    libraries: Vec::new(),
                    release_prs: release_prs(open),
                });
            consumer.libraries.push(Usage {
                library: lib.repo.clone(),
                versions,
                renovate_prs,
            });
        }

        let open = cached(&mut pulls, &conn, &lib.repo, "open pull requests", || {
            forge.open_pulls(&lib.repo)
        })?;
        statuses.push(LibraryStatus {
            connection: conn,
            repo: lib.repo.clone(),
            latest,
            release_prs: release_prs(open),
        });
    }
    let mut consumers: Vec<Consumer> = consumers.into_values().collect();
    consumers.sort_by_key(|c| (c.connection.clone(), c.repo.0.to_ascii_lowercase()));
    Ok(Report {
        libraries: statuses,
        consumers,
    })
}

/// The connection a library is read through: its own, or the only one in `pult.toml`.
fn connection(config: &Config, lib: &Library) -> Result<ConnectionId> {
    let what = || format!("adoption.toml: library {}", lib.repo.0);
    match &lib.connection {
        Some(c) if config.connections.contains_key(c) => Ok(c.clone()),
        Some(c) => bail!("{}: unknown connection {:?}", what(), c.0),
        None if config.connections.len() == 1 => {
            Ok(config.connections.keys().next().cloned().unwrap())
        }
        None => bail!(
            "{}: `connection` is required unless pult.toml has exactly one connection",
            what()
        ),
    }
}

/// Repositories matching `scope`, archived ones dropped. `owner/repo` patterns missing from the
/// listing are kept: the listing has only repositories the identity is affiliated with, not
/// every public one it can read.
fn in_scope(forge: &dyn Forge, scope: &[String]) -> forge::Result<Vec<RepoName>> {
    if scope.is_empty() {
        return Ok(Vec::new());
    }
    let listed = forge.repositories()?;
    let mut repos: Vec<RepoName> = listed
        .iter()
        .filter(|r| !r.archived && scope.iter().any(|p| owners::matches(p, &r.name.0)))
        .map(|r| r.name.clone())
        .collect();
    repos.extend(
        scope
            .iter()
            .filter(|p| !p.ends_with("/*") && !listed.iter().any(|r| owners::matches(p, &r.name.0)))
            .map(|p| RepoName(p.clone())),
    );
    Ok(repos)
}

/// Sorted case-insensitively, names that differ only in case kept once.
fn sort_dedup(repos: &mut Vec<RepoName>) {
    repos.sort_by_key(|r| r.0.to_ascii_lowercase());
    repos.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
}

/// Open PRs from release-please (§12.5).
fn release_prs(open: &[OpenPull]) -> Vec<OpenPull> {
    open.iter()
        .filter(|p| p.branch.starts_with("release-please--branches--"))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Connection, ForgeKind};
    use crate::forge::Repository;
    use crate::secret::SecretRef;
    use crate::testing::{Call, FakeForge};

    const SHA_OLD: &str = "1111111111111111111111111111111111111111";
    const SHA_NEW: &str = "2222222222222222222222222222222222222222";

    fn repo(s: &str) -> RepoName {
        RepoName(s.to_owned())
    }

    fn lib(s: &str) -> Library {
        Library {
            repo: repo(s),
            connection: None,
            exclude: Vec::new(),
            include: Vec::new(),
        }
    }

    fn config(scope: &[&str]) -> Config {
        let connection = Connection {
            forge: ForgeKind::Github,
            api_url: "http://unused".into(),
            token: SecretRef::Env("UNUSED".into()),
            scope: scope.iter().map(|s| s.to_string()).collect(),
        };
        Config {
            connections: [(ConnectionId("github".into()), connection)].into(),
        }
    }

    fn pull(number: u64, branch: &str) -> OpenPull {
        OpenPull {
            number,
            title: format!("PR {number}"),
            url: format!("https://example.test/pull/{number}"),
            branch: branch.to_owned(),
            author: "alice".to_owned(),
            body: format!("body {number}"),
        }
    }

    #[test]
    fn parses_adoption_toml() {
        let libs = parse(
            r#"
            [[library]]
            repo = "example/lib"
            connection = "github"
            exclude = ["example/sandbox", "other/*"]
            include = ["outside/repo"]

            [[library]]
            repo = "example/ci"
            "#,
        )
        .unwrap();
        assert_eq!(libs.len(), 2);
        assert_eq!(libs[0].connection, Some(ConnectionId("github".into())));
        assert_eq!(libs[0].include, [repo("outside/repo")]);
        assert_eq!(libs[1], lib("example/ci"));

        for (bad, want) in [
            ("", "no [[library]]"),
            ("[[library]]\nrepo = \"example\"\n", "library[0].repo"),
            ("[[library]]\nrepo = \"a/*\"\n", "library[0].repo"),
            (
                "[[library]]\nrepo = \"a/b\"\nexclude = [\"x\"]\n",
                "library[0].exclude",
            ),
            (
                "[[library]]\nrepo = \"a/b\"\ninclude = [\"x/*\"]\n",
                "library[0].include",
            ),
            ("[[library]]\nrepo = \"a/b\"\ntypo = 1\n", "typo"),
        ] {
            let e = format!("{:#}", parse(bad).unwrap_err());
            assert!(e.contains(want), "{bad:?}: {e}");
        }
    }

    #[test]
    fn scans_pins() {
        let text = format!(
            "jobs:\n\
             \x20 docs:\n\
             \x20   uses: Example/Lib/.github/workflows/docs.yml@{SHA_OLD} # v0.11.1\n\
             \x20 build:\n\
             \x20   steps:\n\
             \x20     - uses: example/lib/actions/setup@{SHA_OLD}  #  v0.11.1\n\
             \x20     - uses: 'example/LIB/x@{}' # v0.12.0\n\
             \x20     - uses: example/lib@{SHA_NEW}\n\
             \x20     - uses: example/lib@v0.12.0\n\
             \x20     - uses: example/library@{SHA_NEW} # v9\n\
             \x20     - uses: other/lib@{SHA_NEW} # v8\n",
            SHA_NEW.to_uppercase()
        );
        let found = pins(&repo("example/lib"), &[text, String::new()]);
        let pin = |tag: &str, sha: &str| Pin {
            tag: tag.into(),
            sha: sha.into(),
        };
        assert_eq!(
            found,
            [pin("v0.11.1", SHA_OLD), pin("v0.12.0", SHA_NEW)],
            "owner casing, path suffixes, quotes; no tag comment, unpinned and other repos skipped"
        );
        assert!(pins(&repo("example/lib"), &["uses: example/lib@main".into()]).is_empty());
    }

    #[test]
    fn builds_the_report() {
        let mut fake = FakeForge::default();
        let r = |name: &str, archived| Repository {
            name: repo(name),
            archived,
        };
        fake.repositories = vec![
            r("example/lib", false),
            r("example/app", false),
            r("Example/web", false),
            r("example/old", true),
            r("example/sandbox", false),
            r("elsewhere/skip", false),
        ];
        let uses = |sha: &str, tag: &str| vec![format!("uses: example/lib@{sha} # {tag}")];
        fake.workflows = [
            (repo("example/app"), uses(SHA_OLD, "v1.0.0")),
            (repo("Example/web"), uses(SHA_OLD, "v2.0.0")),
            (repo("example/old"), uses(SHA_OLD, "v1.0.0")),
            (repo("example/sandbox"), uses(SHA_OLD, "v1.0.0")),
            (repo("elsewhere/skip"), uses(SHA_OLD, "v1.0.0")),
            (repo("outside/one"), uses(SHA_NEW, "v2.0.0")),
            (repo("single/repo"), uses(SHA_NEW, "v2.0.0")),
        ]
        .into();
        fake.releases = [(repo("example/lib"), "v2.0.0".to_owned())].into();
        fake.tags = [
            ((repo("example/lib"), "v1.0.0".into()), SHA_OLD.into()),
            ((repo("example/lib"), "v2.0.0".into()), SHA_NEW.into()),
        ]
        .into();
        fake.open_pulls = [
            (
                repo("example/app"),
                vec![
                    pull(5, "renovate/LIB"),
                    pull(6, "renovate/other"),
                    pull(7, "release-please--branches--main"),
                    pull(8, "feature"),
                ],
            ),
            (
                repo("example/lib"),
                vec![pull(9, "release-please--branches--main--components--lib")],
            ),
        ]
        .into();
        let mut library = lib("example/lib");
        library.exclude = vec!["example/sandbox".into()];
        library.include = vec![repo("outside/one")];
        let config = config(&["example/*", "single/repo"]);

        let report = report(&config, &[library, lib("example/unused")], &fake).unwrap();

        let gh = ConnectionId("github".into());
        let repos: Vec<&str> = report.consumers.iter().map(|c| c.repo.0.as_str()).collect();
        assert_eq!(
            repos,
            ["example/app", "Example/web", "outside/one", "single/repo"],
            "archived, excluded and out-of-scope repositories are not consumers"
        );
        let app = &report.consumers[0];
        assert_eq!(app.connection, gh);
        assert_eq!(
            app.libraries,
            [Usage {
                library: repo("example/lib"),
                versions: vec![Version {
                    tag: "v1.0.0".into(),
                    sha: SHA_OLD.into(),
                    mismatch: false,
                    status: Some(Status::Behind),
                }],
                renovate_prs: vec![pull(5, "renovate/LIB")],
            }]
        );
        assert_eq!(app.release_prs, [pull(7, "release-please--branches--main")]);
        let web = &report.consumers[1].libraries[0].versions[0];
        assert_eq!(
            (web.mismatch, web.status),
            (true, Some(Status::Current)),
            "SHA is not the tag's commit"
        );

        assert_eq!(report.libraries.len(), 2);
        assert_eq!(report.libraries[0].latest.as_deref(), Some("v2.0.0"));
        assert_eq!(
            report.libraries[0].release_prs,
            [pull(9, "release-please--branches--main--components--lib")]
        );
        assert_eq!(report.libraries[1].latest, None);

        let calls = fake.calls();
        let count = |c: Call| calls.iter().filter(|x| **x == c).count();
        assert_eq!(count(Call::Repositories), 1, "listed once per connection");
        assert_eq!(
            count(Call::WorkflowFiles(repo("example/app"))),
            1,
            "read once for both libraries"
        );
        assert_eq!(
            count(Call::TagCommit(repo("example/lib"), "v1.0.0".into())),
            1
        );
        assert_eq!(count(Call::WorkflowFiles(repo("example/old"))), 0);
    }

    #[test]
    fn library_without_release_has_no_status_and_unknown_tag_mismatches() {
        let mut fake = FakeForge::default();
        fake.workflows = [(
            repo("example/app"),
            vec![format!("uses: example/lib@{SHA_OLD} # v0.1.0")],
        )]
        .into();
        let mut library = lib("example/lib");
        library.include = vec![repo("example/app")];
        let report = report(&config(&[]), &[library], &fake).unwrap();
        let v = &report.consumers[0].libraries[0].versions[0];
        assert_eq!((v.mismatch, v.status), (true, None));
        assert!(
            !fake.calls().contains(&Call::Repositories),
            "an empty scope lists nothing"
        );
    }

    #[test]
    fn resolves_connections() {
        let mut two = config(&[]);
        let other = two.connections.values().next().unwrap().clone();
        two.connections.insert(ConnectionId("other".into()), other);
        let fake = FakeForge::default();
        let e = report(&two, &[lib("example/lib")], &fake).unwrap_err();
        assert!(e.to_string().contains("`connection` is required"), "{e}");
        let mut named = lib("example/lib");
        named.connection = Some(ConnectionId("missing".into()));
        let e = report(&config(&[]), &[named], &fake).unwrap_err();
        assert!(e.to_string().contains("unknown connection"), "{e}");
    }
}
