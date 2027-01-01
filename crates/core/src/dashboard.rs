//! The repository dashboard (docs/spec.md §13): refresh the stored snapshot from the forges, and
//! derive from it what needs the user.

use std::path::Path;

use anyhow::{Context as _, Result, ensure};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::adoption::{self, Library};
use crate::api::ForgeProvider;
use crate::config::Config;
use crate::domain::{ConnectionId, RepoName};
use crate::forge::{Checks, ForgeError, Overview, PullOverview, RepoOverview};
use crate::owners;
use crate::store::Store;

/// `dashboard.toml` (§13.3). Every key is optional, and so is the file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// A repository is quiet after this many days without a commit by a human.
    pub quiet_after_days: u32,
    /// `owner/repo` or `owner/*` patterns that are never quiet.
    pub active: Vec<String>,
    /// Patterns that are always quiet; `active` wins.
    pub quiet: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quiet_after_days: 30,
            active: Vec::new(),
            quiet: Vec::new(),
        }
    }
}

impl Settings {
    /// `dashboard.toml` in the config directory; the defaults when there is none.
    pub fn load(config_dir: &Path) -> Result<Self> {
        let path = config_dir.join("dashboard.toml");
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    fn parse(text: &str) -> Result<Self> {
        let settings: Self = toml::from_str(text)?;
        for p in settings.active.iter().chain(&settings.quiet) {
            ensure!(
                owners::valid_pattern(p),
                "{p:?} is not `owner/repo` or `owner/*`"
            );
        }
        Ok(settings)
    }

    fn is_quiet(&self, row: &Row, now: Timestamp) -> bool {
        let any = |patterns: &[String]| patterns.iter().any(|p| owners::matches(p, &row.name.0));
        if any(&self.active) {
            return false;
        }
        let limit = SignedDuration::from_hours(24 * i64::from(self.quiet_after_days));
        // Without a human commit found, the oldest one examined bounds how recent it can be.
        any(&self.quiet)
            || row
                .last_human_commit
                .or(row.searched_back_to)
                .is_none_or(|t| now.duration_since(t) > limit)
    }
}

/// A tracked library (§2.6) a repository pins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryUse {
    /// `owner/name` of the library.
    pub library: RepoName,
    /// Each distinct tag pinned in the workflows, sorted.
    pub tags: Vec<String>,
    /// Tag of the library's latest release.
    pub latest: Option<String>,
}

impl LibraryUse {
    /// Some pin is not the latest release.
    pub fn behind(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|latest| self.tags.iter().any(|t| t != latest))
    }
}

/// One stored repository row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// `owner/name`.
    pub name: RepoName,
    /// Web page of the repository.
    pub url: String,
    /// Visible to its members only.
    pub private: bool,
    /// Checks of the default branch's head.
    pub checks: Option<Checks>,
    /// Latest commit by a human on the default branch.
    pub last_human_commit: Option<Timestamp>,
    /// As in [`RepoOverview::searched_back_to`].
    pub searched_back_to: Option<Timestamp>,
    /// Tag of the latest release.
    pub latest_release: Option<String>,
    /// Open pull requests.
    pub pulls: Vec<PullOverview>,
    /// Tracked libraries it uses, in `adoption.toml` order.
    pub libraries: Vec<LibraryUse>,
}

/// What an open pull request is for, told by its branch (§13.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullKind {
    /// A pending release by release-please.
    Release,
    /// A dependency or lock file update by a bot.
    Update,
    /// Anything else; also every pull request from a fork, whose branch name proves nothing.
    Other,
}

impl PullKind {
    /// The kind of `pull`.
    pub fn of(pull: &PullOverview) -> Self {
        let from = |prefix: &str| pull.branch.starts_with(prefix);
        if pull.fork {
            Self::Other
        } else if from("release-please--branches--") {
            Self::Release
        } else if from("renovate/")
            || from("dependabot/")
            || from("pult/")
            || pull.branch == "automation/flake-update"
        {
            Self::Update
        } else {
            Self::Other
        }
    }
}

/// Where a row is shown (§13.4), in page order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// Something waits for the user.
    NeedsYou,
    /// Active, nothing waiting.
    Active,
    /// No recent work by a human, and nothing but bot updates waiting.
    Quiet,
}

/// The group of `row`.
pub fn group(row: &Row, settings: &Settings, now: Timestamp) -> Group {
    let waits = |kinds: &[PullKind]| {
        row.pulls
            .iter()
            .any(|p| !p.draft && kinds.contains(&PullKind::of(p)))
    };
    if row.checks == Some(Checks::Failing) || waits(&[PullKind::Other]) {
        Group::NeedsYou
    } else if settings.is_quiet(row, now) {
        Group::Quiet
    } else if waits(&[PullKind::Release, PullKind::Update]) {
        Group::NeedsYou
    } else {
        Group::Active
    }
}

/// Refresh the snapshot of every connection (§13.2). A connection that fails keeps its old rows
/// and records a summary of the error; only a store failure is returned. Returns the full errors,
/// for the log.
pub fn refresh(
    store: &Store,
    config: &Config,
    libraries: &[Library],
    forges: &dyn ForgeProvider,
) -> Result<Vec<(ConnectionId, String)>> {
    let mut failed = Vec::new();
    for id in config.connections.keys() {
        match fetch(config, id, libraries, forges) {
            Ok((rows, warnings)) => {
                store.replace_repositories(id, &rows, &warnings, Timestamp::now())?;
            }
            Err(e) => {
                store.repositories_failed(id, &summary(&e))?;
                failed.push((id.clone(), format!("{e:#}")));
            }
        }
    }
    Ok(failed)
}

/// What the page may say about a failed refresh. The page has no login, and the error itself names
/// files, commands and URLs of the deployment.
fn summary(e: &anyhow::Error) -> String {
    match e.chain().find_map(|c| c.downcast_ref::<ForgeError>()) {
        Some(ForgeError::Unauthorized(_)) => "the forge rejected the credentials".into(),
        Some(ForgeError::Forbidden(_)) => "the forge denied access".into(),
        Some(e @ ForgeError::NotInstalled) => e.to_string(),
        Some(ForgeError::RateLimited { reset_at }) => match reset_at {
            Some(t) => format!("the forge's rate limit is exhausted until {t:.0}"),
            None => "the forge's rate limit is exhausted".into(),
        },
        _ => "the log of `pult serve` has the reason".into(),
    }
}

fn fetch(
    config: &Config,
    id: &ConnectionId,
    libraries: &[Library],
    forges: &dyn ForgeProvider,
) -> Result<(Vec<Row>, Vec<String>)> {
    let forge = forges.forge(id)?;
    let Overview {
        repositories: mut repos,
        warnings,
    } = forge
        .overview(&config.connections[id].scope)
        .with_context(|| format!("reading the repositories of connection {}", id.0))?;
    // Scope entries may overlap (`owner/*` and `owner/repo`).
    repos.sort_by_key(|r| r.name.0.to_ascii_lowercase());
    repos.dedup_by(|a, b| a.name.0.eq_ignore_ascii_case(&b.name.0));

    let mut tracked = Vec::new();
    for lib in libraries {
        if adoption::connection(config, lib)? != *id {
            continue;
        }
        let known = repos
            .iter()
            .find(|r| r.name.0.eq_ignore_ascii_case(&lib.repo.0));
        let latest = match known {
            Some(r) => r.latest_release.clone(),
            None => forge
                .latest_release(&lib.repo)
                .with_context(|| format!("reading the latest release of {}", lib.repo.0))?,
        };
        tracked.push((lib, latest));
    }
    let rows = repos.into_iter().map(|r| row(r, &tracked)).collect();
    Ok((rows, warnings))
}

fn row(repo: RepoOverview, tracked: &[(&Library, Option<String>)]) -> Row {
    let libraries = tracked
        .iter()
        .filter(|(lib, _)| !lib.exclude.iter().any(|p| owners::matches(p, &repo.name.0)))
        .filter_map(|(lib, latest)| {
            let mut tags: Vec<String> = adoption::pins(&lib.repo, &repo.workflows)
                .into_iter()
                .map(|p| p.tag)
                .collect();
            tags.dedup();
            (!tags.is_empty()).then(|| LibraryUse {
                library: lib.repo.clone(),
                tags,
                latest: latest.clone(),
            })
        })
        .collect();
    Row {
        name: repo.name,
        url: repo.url,
        private: repo.private,
        checks: repo.checks,
        last_human_commit: repo.last_human_commit,
        searched_back_to: repo.searched_back_to,
        latest_release: repo.latest_release,
        pulls: repo.pulls,
        libraries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Call, FakeForge};

    const SHA: &str = "1111111111111111111111111111111111111111";

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn overview(name: &str) -> RepoOverview {
        RepoOverview {
            name: RepoName(name.into()),
            url: format!("https://github.com/{name}"),
            private: false,
            checks: Some(Checks::Passing),
            last_human_commit: Some(at("2026-12-20T00:00:00Z")),
            searched_back_to: None,
            latest_release: None,
            pulls: Vec::new(),
            workflows: Vec::new(),
        }
    }

    fn pull(branch: &str) -> PullOverview {
        PullOverview {
            number: 1,
            title: "A change".into(),
            url: "https://github.com/example/app/pull/1".into(),
            branch: branch.into(),
            fork: false,
            draft: false,
            checks: Some(Checks::Passing),
            head: "c1".into(),
            behind: false,
        }
    }

    fn config(scope: &str) -> Config {
        toml::from_str(&format!(
            "[connections.gh]\nforge = \"github\"\ntoken = {{ env = \"T\" }}\nscope = {scope}"
        ))
        .unwrap()
    }

    fn library(repo: &str) -> Library {
        Library {
            repo: RepoName(repo.into()),
            connection: None,
            exclude: vec!["example/sandbox".into()],
            include: Vec::new(),
        }
    }

    fn id() -> ConnectionId {
        ConnectionId("gh".into())
    }

    #[test]
    fn refresh_stores_rows_with_library_versions() {
        let uses = |tag: &str| vec![format!("uses: example/lib/x@{SHA} # {tag}\n")];
        let lib = RepoOverview {
            latest_release: Some("v2".into()),
            ..overview("example/lib")
        };
        let app = RepoOverview {
            workflows: uses("v1"),
            ..overview("example/app")
        };
        let sandbox = RepoOverview {
            workflows: uses("v1"),
            ..overview("example/sandbox")
        };
        let mut forge = FakeForge::default();
        forge.overviews = [
            (
                "example/*".into(),
                Overview {
                    repositories: vec![lib, app.clone(), sandbox],
                    warnings: vec!["cut".into()],
                },
            ),
            (
                "Example/App".into(),
                Overview {
                    repositories: vec![app],
                    warnings: vec![],
                },
            ),
        ]
        .into();
        let store = Store::open_in_memory().unwrap();
        let config = config(r#"["example/*", "Example/App"]"#);
        let failed = refresh(&store, &config, &[library("example/lib")], &forge).unwrap();
        assert!(failed.is_empty(), "{failed:?}");

        let rows = store.repositories(&id()).unwrap();
        let names: Vec<_> = rows.iter().map(|r| r.name.0.as_str()).collect();
        assert_eq!(names, ["example/app", "example/lib", "example/sandbox"]);
        assert_eq!(
            rows[0].libraries,
            [LibraryUse {
                library: RepoName("example/lib".into()),
                tags: vec!["v1".into()],
                latest: Some("v2".into()),
            }]
        );
        assert!(rows[0].libraries[0].behind());
        assert!(rows[2].libraries.is_empty(), "excluded");
        let state = store.repository_refresh(&id()).unwrap();
        assert!(state.refreshed_at.is_some());
        assert_eq!(state.warnings, ["cut"]);
        assert!(
            !forge
                .calls()
                .contains(&Call::LatestRelease(RepoName("example/lib".into()))),
            "the overview already has it"
        );
    }

    #[test]
    fn a_failed_refresh_keeps_the_rows_and_a_success_clears_the_error() {
        let mut forge = FakeForge::default();
        forge.overviews = [(
            "example/*".into(),
            Overview {
                repositories: vec![overview("example/app")],
                warnings: vec![],
            },
        )]
        .into();
        let store = Store::open_in_memory().unwrap();
        let config = config(r#"["example/*"]"#);
        refresh(&store, &config, &[], &forge).unwrap();
        let first = store.repository_refresh(&id()).unwrap().refreshed_at;

        forge.fail(
            Call::Overview(vec!["example/*".into()]),
            ForgeError::Unauthorized("GET /user: HTTP 401".into()),
        );
        let failed = refresh(&store, &config, &[], &forge).unwrap();
        assert!(failed[0].1.contains("GET /user"), "{}", failed[0].1);
        let state = store.repository_refresh(&id()).unwrap();
        assert_eq!(state.refreshed_at, first, "the age of the rows stays");
        assert_eq!(state.error.unwrap(), "the forge rejected the credentials");
        assert_eq!(store.repositories(&id()).unwrap().len(), 1);

        refresh(&store, &config, &[], &forge).unwrap();
        assert_eq!(store.repository_refresh(&id()).unwrap().error, None);
    }

    #[test]
    fn groups_follow_waiting_work_and_activity() {
        let now = at("2026-12-27T00:00:00Z");
        let settings = Settings {
            active: vec!["example/pinned".into()],
            quiet: vec!["example/*".into()],
            ..Settings::default()
        };
        let old = Some(at("2026-10-01T00:00:00Z"));
        let of = |f: &dyn Fn(&mut Row), s: &Settings| {
            let mut r = row(overview("alice/app"), &[]);
            f(&mut r);
            group(&r, s, now)
        };
        let d = &Settings::default();
        assert_eq!(of(&|_| {}, d), Group::Active);
        assert_eq!(of(&|r| r.last_human_commit = old, d), Group::Quiet);
        assert_eq!(of(&|r| r.last_human_commit = None, d), Group::Quiet);
        let only_bots_since = |s: &str| {
            let t = Some(at(s));
            of(
                &move |r| {
                    r.last_human_commit = None;
                    r.searched_back_to = t;
                },
                d,
            )
        };
        assert_eq!(only_bots_since("2026-10-01T00:00:00Z"), Group::Quiet);
        assert_eq!(
            only_bots_since("2026-12-20T00:00:00Z"),
            Group::Active,
            "a human may have worked on it a week ago"
        );
        assert_eq!(
            of(&|r| r.pulls = vec![pull("renovate/x")], d),
            Group::NeedsYou
        );
        let quiet_with = |p: PullOverview| {
            of(
                &|r| {
                    r.last_human_commit = old;
                    r.pulls = vec![p.clone()];
                },
                d,
            )
        };
        assert_eq!(quiet_with(pull("renovate/x")), Group::Quiet);
        assert_eq!(quiet_with(pull("automation/flake-update")), Group::Quiet);
        assert_eq!(quiet_with(pull("pult/group/actions/major")), Group::Quiet);
        assert_eq!(quiet_with(pull("fix")), Group::NeedsYou);
        let fork = PullOverview {
            fork: true,
            ..pull("renovate/x")
        };
        assert_eq!(quiet_with(fork), Group::NeedsYou, "a fork picks its names");
        let draft = PullOverview {
            draft: true,
            ..pull("fix")
        };
        assert_eq!(quiet_with(draft), Group::Quiet);
        assert_eq!(
            of(
                &|r| {
                    r.last_human_commit = old;
                    r.checks = Some(Checks::Failing);
                },
                d
            ),
            Group::NeedsYou
        );
        let named = |n: &'static str| move |r: &mut Row| r.name = RepoName(n.into());
        assert_eq!(of(&named("example/app"), &settings), Group::Quiet);
        assert_eq!(of(&named("example/pinned"), &settings), Group::Active);
    }

    #[test]
    fn settings_reject_typos() {
        assert_eq!(Settings::parse("").unwrap(), Settings::default());
        assert!(Settings::parse("quiet = [\"nope\"]").is_err());
        assert!(Settings::parse("quite = []").is_err());
    }

    #[test]
    fn an_unknown_error_is_not_shown() {
        let e = anyhow::anyhow!("reading secret file /run/secrets/token");
        assert!(!summary(&e.context("resolving the token")).contains("/run"));
        let e = anyhow::Error::from(ForgeError::NotInstalled).context("reading /run");
        assert_eq!(
            summary(&e),
            "the app has no active installation on any account"
        );
    }

    #[test]
    fn one_read_sees_one_state() {
        let dir = tempfile::tempdir().unwrap();
        let (reader, writer) = (
            Store::open(dir.path()).unwrap(),
            Store::open(dir.path()).unwrap(),
        );
        reader
            .read(|| {
                assert_eq!(reader.repository_refresh(&id())?.refreshed_at, None);
                let rows = [row(overview("example/app"), &[])];
                writer.replace_repositories(&id(), &rows, &[], Timestamp::now())?;
                assert_eq!(reader.repositories(&id())?, []);
                Ok(())
            })
            .unwrap();
        assert_eq!(reader.repositories(&id()).unwrap().len(), 1);
    }
}
