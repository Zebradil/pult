//! `pult deps` (docs/spec.md §14): `deps.toml` (§2.7), the `uses:` references of each repository
//! and the pull requests that would update them, which `--apply` opens.

mod apply;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use anyhow::{Context as _, Result, bail, ensure};
use jiff::{SignedDuration, Timestamp};
use regex::Regex;
use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use crate::adoption;
use crate::api::ForgeProvider;
use crate::config::Config;
use crate::domain::{ConnectionId, RepoName};
use crate::forge::{self, Forge, ForgeError, Release, RepoFile, Snapshot};
use crate::owners;

use apply::apply;
pub use apply::{Action, Done};

/// A repository's own settings, read from its default branch (§2.7).
const REPO_SETTINGS: &str = ".pult/deps.toml";

/// What a missing repository or package looks like: GitHub does not tell the two cases apart.
const UNREADABLE: &str = "not found, or not readable";

/// Repositories and packages read at the same time.
const WORKERS: usize = 8;

/// The settings that apply to one repository (§2.7).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default = "week")]
    minimum_age_days: u32,
    #[serde(default)]
    ignore: Vec<String>,
    #[serde(default)]
    groups: BTreeMap<String, Group>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    packages: Vec<String>,
    minimum_age_days: Option<u32>,
}

fn week() -> u32 {
    7
}

impl Settings {
    fn new(table: Table) -> Result<Self> {
        let settings: Self = Value::Table(table).try_into()?;
        for p in &settings.ignore {
            ensure!(
                owners::valid_pattern(p),
                "ignore: {p:?} is not `owner/*` or `owner/repo`"
            );
        }
        let mut seen: HashMap<String, &str> = HashMap::new();
        for (name, group) in &settings.groups {
            ensure!(
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "groups: {name:?} may hold only a-z, 0-9 and `-`, because it names a branch"
            );
            for p in &group.packages {
                ensure!(
                    p == "*" || owners::valid_pattern(p),
                    "groups.{name}.packages: {p:?} is not `*`, `owner/*` or `owner/repo`"
                );
                let other = seen.insert(p.to_ascii_lowercase(), name);
                if let Some(other) = other.filter(|other| other != name) {
                    bail!("groups.{name}.packages: {p:?} is already in group {other:?}");
                }
            }
        }
        Ok(settings)
    }

    fn ignores(&self, package: &str) -> bool {
        self.ignore.iter().any(|p| owners::matches(p, package))
    }

    /// The group whose pattern names `package` most precisely.
    fn group(&self, package: &str) -> Option<(&str, &Group)> {
        let precision = |p: &String| match p.as_str() {
            "*" => Some(0),
            p if !owners::matches(p, package) => None,
            p if p.ends_with("/*") => Some(1),
            _ => Some(2),
        };
        self.groups
            .iter()
            .filter_map(|(n, g)| Some((g.packages.iter().filter_map(precision).max()?, n, g)))
            .max_by_key(|(precision, ..)| *precision)
            .map(|(_, n, g)| (n.as_str(), g))
    }
}

/// `deps.toml` of the config directory, checked; empty when there is none.
fn load_default(config_dir: &Path) -> Result<Table> {
    let path = config_dir.join("deps.toml");
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        other => other.with_context(|| format!("reading {}", path.display()))?,
    };
    let table = || -> Result<Table> {
        let table: Table = toml::from_str(&text)?;
        Settings::new(table.clone())?;
        Ok(table)
    };
    table().with_context(|| format!("in {}", path.display()))
}

/// A repository's file replaces the default one, unless it says `extends = "default"`.
fn settings(default: &Table, own: Option<&str>) -> Result<Settings> {
    let Some(text) = own else {
        return Settings::new(default.clone());
    };
    let parse = || {
        let mut own: Table = toml::from_str(text)?;
        match own.remove("extends") {
            None => Settings::new(own),
            Some(Value::String(s)) if s == "default" => {
                let mut merged = default.clone();
                merge(&mut merged, own);
                Settings::new(merged)
            }
            Some(other) => bail!("extends: {other} is not \"default\""),
        }
    };
    parse().with_context(|| format!("in {REPO_SETTINGS}"))
}

/// `over` on top of `base`: tables merge key by key, any other value is replaced.
fn merge(base: &mut Table, over: Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(Value::Table(base)), Value::Table(over)) => merge(base, over),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// Where a reference stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place {
    /// Path in the repository.
    pub file: String,
    /// Line, from 1.
    pub line: usize,
}

/// What a `uses:` line pins: `owner/repo[/path]@<sha> # <tag>` or `owner/repo[/path]@<tag>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Pin {
    package: RepoName,
    /// Commit, lowercase; `None` when the line names only a tag or a branch.
    sha: Option<String>,
    /// Tag, or whatever stands in its place; empty for a commit without a comment.
    tag: String,
}

/// Whether `path` can hold `uses:` lines: a workflow, or an action's own file.
fn is_action_file(path: &str) -> bool {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    match dir {
        ".github/workflows" => name.ends_with(".yml") || name.ends_with(".yaml"),
        _ if dir.is_empty() || dir.starts_with(".github/actions/") => {
            name == "action.yml" || name == "action.yaml"
        }
        _ => false,
    }
}

/// The pins in `files`, each with every place it stands. Local actions and `docker://` images have
/// no `owner/repo@` and never match.
fn pins(files: &[RepoFile]) -> BTreeMap<Pin, Vec<Place>> {
    static USES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"^\s*(?:-\s+)?["']?uses["']?\s*:\s*["']?([\w-]+/[\w.-]+)(?:/[^@\s"']*)?@([^\s"'#]+)["']?\s*(?:#\s*(\S+))?"#,
        )
        .expect("valid pattern")
    });
    // `key: |` and its indentation, a leading `- ` included: deeper lines are a script's text.
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\s*(?:-\s+)*)[^\s#].*:\s+[|>][-+0-9]*\s*(?:#.*)?$").expect("valid pattern")
    });
    let mut found: BTreeMap<Pin, Vec<Place>> = BTreeMap::new();
    for file in files {
        let mut block: Option<usize> = None;
        for (i, line) in file.text.lines().enumerate() {
            let indent = line.len() - line.trim_start().len();
            if line.trim().is_empty() || block.is_some_and(|b| indent > b) {
                continue;
            }
            block = BLOCK.captures(line).map(|c| c[1].len());
            let Some(c) = USES.captures(line) else {
                continue;
            };
            let is_sha = c[2].len() == 40 && c[2].bytes().all(|b| b.is_ascii_hexdigit());
            let pin = Pin {
                package: RepoName(c[1].to_ascii_lowercase()),
                sha: is_sha.then(|| c[2].to_ascii_lowercase()),
                tag: match is_sha {
                    true => c.get(3).map_or("", |m| m.as_str()).to_owned(),
                    false => c[2].to_owned(),
                },
            };
            found.entry(pin).or_default().push(Place {
                file: file.path.clone(),
                line: i + 1,
            });
        }
    }
    found
}

/// `1`, `v1`, `v1.2` or `v1.2.3` as numbers; anything else is not a version.
fn numbers(tag: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> = tag
        .strip_prefix('v')
        .unwrap_or(tag)
        .split('.')
        .map(|p| p.parse().ok())
        .collect();
    parts.filter(|p| p.len() <= 3)
}

type Version = [u64; 3];

fn version(tag: &str) -> Option<Version> {
    numbers(tag)?.try_into().ok()
}

/// How far an update goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The first number changes.
    Major,
    /// The second number changes.
    Minor,
    /// The third number changes.
    Patch,
    /// The version stays, its commit is added; a moving tag such as `v4` becomes the release it
    /// points at.
    Pin,
}

/// One dependency's change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Update {
    /// `owner/name` of the action's repository, lowercase.
    pub package: RepoName,
    /// Tag in use.
    pub from: String,
    /// New tag.
    pub to: String,
    /// Commit of the new tag.
    pub sha: String,
    /// How far it goes.
    pub kind: Kind,
    /// Lines to change.
    pub places: Vec<Place>,
}

/// A pull request the bot would keep open.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct PlannedPull {
    /// Its head branch (§14.4).
    pub branch: String,
    /// What it changes, sorted by package.
    pub updates: Vec<Update>,
}

/// Something about a dependency the user should know: no update is possible, or not yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    /// `owner/name` of the action's repository, lowercase.
    pub package: RepoName,
    /// What about it.
    pub text: String,
}

/// The plan for one repository.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct RepoPlan {
    /// Connection the repository is read through.
    pub connection: ConnectionId,
    /// `owner/name`, or the `owner/*` whose repositories could not be listed.
    pub repo: RepoName,
    /// Pull requests, sorted by branch.
    pub pulls: Vec<PlannedPull>,
    /// Sorted by package.
    pub notes: Vec<Note>,
    /// What `--apply` did, in its order.
    pub actions: Vec<Action>,
    /// Why the plan is missing or incomplete, or could not be carried out. Nothing is written for an
    /// incomplete one: what it leaves out would look finished.
    pub error: Option<String>,
    /// The files the plan was made from.
    #[serde(skip)]
    snapshot: Option<Snapshot>,
    /// The repository uses an action.
    #[serde(skip)]
    references: bool,
}

/// A stable release, newest version first in [`Releases`].
struct Stable {
    version: Version,
    tag: String,
    published_at: Timestamp,
}

type Releases = Result<Vec<Stable>, String>;

fn stable(releases: Vec<Release>) -> Vec<Stable> {
    let mut stable: Vec<Stable> = releases
        .into_iter()
        .filter_map(|r| {
            Some(Stable {
                version: version(&r.tag)?,
                tag: r.tag,
                published_at: r.published_at,
            })
        })
        .collect();
    stable.sort_by_key(|r| std::cmp::Reverse(r.version));
    stable
}

/// A release to update to.
struct Target {
    kind: Kind,
    tag: String,
    sha: String,
}

/// What to do about one pin.
#[derive(Default)]
struct Outcome {
    updates: Vec<Target>,
    notes: Vec<String>,
    /// What could not be found out.
    problems: Vec<String>,
}

/// What to do about one pin (§14.3): at most one update inside the major version in use and one to
/// a later major version.
fn updates_of(
    pin: &Pin,
    releases: &[Stable],
    published_until: Timestamp,
    commit: &dyn Fn(&str) -> forge::Result<Option<String>>,
) -> forge::Result<Outcome> {
    let mut notes = Vec::new();
    let mut problems = Vec::new();
    let Some(parts) = numbers(&pin.tag) else {
        let what = match pin.tag.as_str() {
            "" => "pinned to a commit without a version".to_owned(),
            tag => format!("follows `{tag}`, which is not a version"),
        };
        return Ok(Outcome {
            notes: vec![what],
            ..Outcome::default()
        });
    };
    if releases.is_empty() {
        notes.push("publishes no releases".to_owned());
    }
    let (current, tag) = match version(&pin.tag) {
        Some(v) => {
            if pin.sha.is_some() && pin.sha != commit(&pin.tag)? {
                notes.push(format!("the pinned commit is not the one of `{}`", pin.tag));
            }
            (v, Some(pin.tag.as_str()))
        }
        // `v4` does not say which v4; the commit does.
        None => {
            let sha = match &pin.sha {
                Some(sha) => Some(sha.clone()),
                None => {
                    let sha = commit(&pin.tag)?;
                    if sha.is_none() {
                        problems.push(format!("there is no tag or branch `{}`", pin.tag));
                    }
                    sha
                }
            };
            let mut found = None;
            // The tag's own releases first; a wrong comment can hide another one.
            let (own, others): (Vec<_>, Vec<_>) = releases
                .iter()
                .filter(|r| r.version[0] == parts[0])
                .partition(|r| r.version.starts_with(&parts));
            for r in own.into_iter().chain(others) {
                if sha.is_some() && commit(&r.tag)? == sha {
                    if !r.version.starts_with(&parts) {
                        notes.push(format!("the commit behind `{}` is `{}`", pin.tag, r.tag));
                    }
                    found = Some((r.version, Some(r.tag.as_str())));
                    break;
                }
            }
            found.unwrap_or_else(|| {
                if sha.is_some() && !releases.is_empty() {
                    notes.push(format!("the commit behind `{}` is not a release", pin.tag));
                }
                // Nothing with the same first number may replace it: that could be a step back.
                ([parts[0], u64::MAX, u64::MAX], None)
            })
        }
    };

    let old_enough = |r: &&Stable| r.published_at <= published_until;
    let newest = |newer: &dyn Fn(Version) -> bool| {
        let mut path = releases.iter().filter(|r| newer(r.version)).peekable();
        let young = path.peek().copied().filter(|r| !old_enough(r));
        (path.find(old_enough), young)
    };
    let (inside, young_inside) = newest(&|v| v[0] == current[0] && v > current);
    let (beyond, young_beyond) = newest(&|v| v[0] > current[0]);

    let mut updates = Vec::new();
    let mut add = |kind, tag: &str| -> forge::Result<()> {
        match commit(tag)? {
            Some(sha) => updates.push(Target {
                kind,
                tag: tag.to_owned(),
                sha,
            }),
            None => problems.push(format!("there is no tag `{tag}`")),
        }
        Ok(())
    };
    match (inside, tag) {
        (Some(r), _) if r.version[1] != current[1] => add(Kind::Minor, &r.tag)?,
        (Some(r), _) => add(Kind::Patch, &r.tag)?,
        (None, Some(tag)) if pin.sha.is_none() => add(Kind::Pin, tag)?,
        (None, _) => {}
    }
    if let Some(r) = beyond {
        add(Kind::Major, &r.tag)?;
    }

    for r in [young_inside, young_beyond].into_iter().flatten() {
        let day = r.published_at.strftime("%Y-%m-%d");
        notes.push(format!("`{}` of {day} is too new", r.tag));
    }
    Ok(Outcome {
        updates,
        notes,
        problems,
    })
}

/// Commits by lowercase package and tag, so each is asked for once.
type Commits = Mutex<HashMap<(String, String), Option<String>>>;

/// The pull requests for one repository's `pins`, notes, and what could not be found out.
fn plan(
    forge: &dyn Forge,
    settings: &Settings,
    pins: &BTreeMap<Pin, Vec<Place>>,
    releases: &HashMap<String, Releases>,
    commits: &Commits,
    now: Timestamp,
) -> Result<(Vec<PlannedPull>, Vec<Note>, Vec<String>)> {
    let mut pulls: BTreeMap<String, Vec<Update>> = BTreeMap::new();
    let mut notes = Vec::new();
    let mut problems = Vec::new();
    for (pin, places) in pins {
        let package = &pin.package;
        let mut note = |text| {
            let package = package.clone();
            let note = Note { package, text };
            if !notes.contains(&note) {
                notes.push(note);
            }
        };
        let releases = match &releases[&package.0] {
            Ok(releases) => releases,
            Err(e) => {
                problems.push(format!("{}: {e}", package.0));
                continue;
            }
        };
        let group = settings.group(&package.0);
        let days = group
            .and_then(|(_, g)| g.minimum_age_days)
            .unwrap_or(settings.minimum_age_days);
        let until = now
            .checked_sub(SignedDuration::from_hours(24 * i64::from(days)))
            .context("minimum_age_days reaches back too far")?;
        let commit = |tag: &str| {
            let key = (package.0.clone(), tag.to_owned());
            if let Some(known) = commits.lock().expect("no panic under the lock").get(&key) {
                return Ok(known.clone());
            }
            let mut found = forge.tag_commit(package, tag)?;
            // Some actions keep `v3` as a branch. A full version has to be a tag.
            if found.is_none() && version(tag).is_none() {
                found = forge.branch_commit(package, tag)?;
            }
            let found = found.map(|c| c.to_ascii_lowercase());
            commits
                .lock()
                .expect("no panic under the lock")
                .insert(key, found.clone());
            Ok(found)
        };
        let outcome = updates_of(pin, releases, until, &commit)
            .with_context(|| format!("reading the tags of {}", package.0))?;
        outcome.notes.into_iter().for_each(&mut note);
        problems.extend(
            outcome
                .problems
                .into_iter()
                .map(|p| format!("{}: {p}", package.0)),
        );
        for Target { kind, tag, sha } in outcome.updates {
            let part = match kind {
                Kind::Major => "major",
                _ => "non-major",
            };
            let branch = match group {
                Some((name, _)) => format!("pult/group/{name}/{part}"),
                None => format!("pult/package/{}/{part}", package.0),
            };
            pulls.entry(branch).or_default().push(Update {
                package: package.clone(),
                from: pin.tag.clone(),
                to: tag,
                sha,
                kind,
                places: places.clone(),
            });
        }
    }
    let pulls = pulls
        .into_iter()
        .map(|(branch, updates)| PlannedPull { branch, updates })
        .collect();
    problems.dedup();
    Ok((pulls, notes, problems))
}

/// What a repository's files say.
struct Read {
    settings: Settings,
    pins: BTreeMap<Pin, Vec<Place>>,
    snapshot: Snapshot,
}

/// `f` over `items`, up to [`WORKERS`] at a time, results in order.
fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let f = &f;
    items
        .chunks(WORKERS)
        .flat_map(|chunk| {
            std::thread::scope(|s| {
                let calls: Vec<_> = chunk.iter().map(|item| s.spawn(move || f(item))).collect();
                calls
                    .into_iter()
                    .map(|c| c.join().expect("a forge call panicked"))
                    .collect::<Vec<_>>()
            })
        })
        .collect()
}

/// `result`, unless its error would hit every later call too; such an error ends the run.
fn or_message<T>(result: Result<T>) -> Result<Result<T, String>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(e)
            if e.chain().any(|c| {
                c.downcast_ref::<ForgeError>()
                    .is_some_and(ForgeError::ends_scan)
            }) =>
        {
            Err(e)
        }
        Err(e) => Ok(Err(format!("{e:#}"))),
    }
}

/// Repositories, and scope entries that could not be read with the reason.
type Scope = (Vec<RepoName>, Vec<(RepoName, String)>);

/// The repositories of `scope`, archived ones dropped, and of an `owner/*` entry the forks too.
/// `only` leaves out the entries and repositories it does not name.
fn in_scope(forge: &dyn Forge, scope: &[String], only: &[RepoName]) -> Result<Scope> {
    let wanted =
        |pattern: &str| only.is_empty() || only.iter().any(|o| owners::matches(pattern, &o.0));
    let mut repos = Vec::new();
    let mut failed = Vec::new();
    for entry in scope.iter().filter(|e| wanted(e)) {
        let found = match entry.strip_suffix("/*") {
            Some(owner) => forge.repositories(owner).map(|mut found| {
                found.retain(|r| !r.fork);
                Ok(found)
            }),
            None => forge
                .repository(&RepoName(entry.clone()))
                .map(|r| r.map(|r| vec![r]).ok_or_else(|| UNREADABLE.to_owned())),
        };
        let found =
            or_message(found.map_err(Into::into)).with_context(|| format!("looking up {entry}"))?;
        match found.and_then(|found| found) {
            Ok(found) => repos.extend(found.into_iter().filter(|r| !r.archived).map(|r| r.name)),
            Err(e) => failed.push((RepoName(entry.clone()), e)),
        }
    }
    repos.retain(|r| wanted(&r.0));
    adoption::sort_dedup(&mut repos);
    Ok((repos, failed))
}

/// The plans of every repository in the connections' scope that uses an action, sorted by
/// connection and name. `only` narrows the scope to the repositories it names. With `write` the
/// plans are carried out.
pub fn run(
    config: &Config,
    config_dir: &Path,
    connections: &[ConnectionId],
    only: &[RepoName],
    forges: &dyn ForgeProvider,
    now: Timestamp,
    write: bool,
) -> Result<Vec<RepoPlan>> {
    let mut plans = report(config, config_dir, connections, only, forges, now)?;
    if write {
        // Also where no reference is left: an open pull request may be.
        apply(&mut plans, forges)?;
    }
    plans.retain(|p| p.references || !p.actions.is_empty() || p.error.is_some());
    Ok(plans)
}

fn report(
    config: &Config,
    config_dir: &Path,
    connections: &[ConnectionId],
    only: &[RepoName],
    forges: &dyn ForgeProvider,
    now: Timestamp,
) -> Result<Vec<RepoPlan>> {
    let default = load_default(config_dir)?;
    let mut plans = Vec::new();
    let mut unknown: Vec<&RepoName> = only.iter().collect();
    for conn in connections {
        let forge = forges.forge(conn)?;
        let (repos, failed) = in_scope(forge, &config.connections[conn].scope, only)
            .with_context(|| format!("in connection {}", conn.0))?;
        let failures = failed.iter().map(|(entry, _)| entry);
        for found in repos.iter().chain(failures) {
            unknown.retain(|o| !owners::matches(&found.0, &o.0));
        }
        let first = plans.len();
        plans.extend(failed.into_iter().map(|(repo, error)| RepoPlan {
            connection: conn.clone(),
            repo,
            pulls: vec![],
            notes: vec![],
            actions: vec![],
            error: Some(error),
            snapshot: None,
            references: true,
        }));

        let read = |repo: &RepoName| -> Result<_> {
            let snapshot = forge.files(repo, &|p| p == REPO_SETTINGS || is_action_file(p))?;
            let own = snapshot.files.iter().find(|f| f.path == REPO_SETTINGS);
            let settings = settings(&default, own.map(|f| f.text.as_str()))?;
            let mut pins = pins(&snapshot.files);
            pins.retain(|p, _| !settings.ignores(&p.package.0));
            Ok(Read {
                settings,
                pins,
                snapshot,
            })
        };
        let read = parallel(&repos, read)
            .into_iter()
            .map(or_message)
            .collect::<Result<Vec<_>>>()
            .context("reading the repositories")?;

        let mut packages: Vec<RepoName> = read
            .iter()
            .flatten()
            .flat_map(|r| r.pins.keys().map(|p| p.package.clone()))
            .collect();
        packages.sort_by(|a, b| a.0.cmp(&b.0));
        packages.dedup();
        let releases = parallel(&packages, |p| {
            Ok(match forge.releases(p)? {
                Some(releases) => stable(releases),
                None => bail!(UNREADABLE),
            })
        })
        .into_iter()
        .map(or_message)
        .collect::<Result<Vec<_>>>()
        .context("reading releases")?;
        let releases: HashMap<String, Releases> =
            packages.into_iter().map(|p| p.0).zip(releases).collect();

        let commits = Commits::default();
        let work: Vec<_> = repos.into_iter().zip(read).collect();
        let planned = parallel(&work, |(_, read)| match read {
            Ok(r) => or_message(plan(forge, &r.settings, &r.pins, &releases, &commits, now)),
            Err(e) => Ok(Err(e.clone())),
        });
        for ((repo, read), planned) in work.into_iter().zip(planned) {
            let references = read.as_ref().map_or(true, |r| !r.pins.is_empty());
            let (pulls, notes, error) = match planned? {
                Ok((pulls, notes, problems)) => {
                    let error = (!problems.is_empty()).then(|| problems.join("; "));
                    (pulls, notes, error)
                }
                Err(e) => (vec![], vec![], Some(e)),
            };
            plans.push(RepoPlan {
                connection: conn.clone(),
                repo,
                pulls,
                notes,
                actions: vec![],
                error,
                snapshot: read.ok().map(|r| r.snapshot),
                references,
            });
        }
        plans[first..].sort_by_key(|p| p.repo.0.to_ascii_lowercase());
    }
    if let Some(repo) = unknown.first() {
        bail!(
            "{} is in no selected connection's scope, or archived",
            repo.0
        );
    }
    Ok(plans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Connection, ForgeKind};
    use crate::forge::Repository;
    use crate::secret::SecretRef;
    use crate::testing::{Call, FakeForge};

    const NOW: &str = "2026-12-27T00:00:00Z";
    const DEFAULT: &str = r#"
        [groups.actions]
        packages = ["*"]
        [groups.own]
        packages = ["alice/*"]
        minimum_age_days = 0
    "#;

    fn repo(s: &str) -> RepoName {
        RepoName(s.to_owned())
    }

    fn sha(c: char) -> String {
        c.to_string().repeat(40)
    }

    fn file(path: &str, text: &str) -> RepoFile {
        RepoFile {
            path: path.to_owned(),
            text: text.to_owned(),
            executable: false,
        }
    }

    /// `example/app` with one workflow. `releases`: package, tag, the digit its commit is made of,
    /// publish date.
    fn forge(workflow: &str, releases: &[(&str, &str, char, &str)]) -> FakeForge {
        let mut forge = FakeForge::default();
        forge.repositories.push(Repository {
            name: repo("example/app"),
            archived: false,
            fork: false,
        });
        forge.files.insert(
            repo("example/app"),
            vec![file(".github/workflows/ci.yml", workflow)],
        );
        for (package, tag, commit, day) in releases {
            let release = Release {
                tag: tag.to_string(),
                published_at: format!("{day}T00:00:00Z").parse().unwrap(),
            };
            let package = repo(package);
            forge
                .tags
                .insert((package.clone(), tag.to_string()), sha(*commit));
            forge.all_releases.entry(package).or_default().push(release);
        }
        forge
    }

    fn try_report(forge: &FakeForge, default: &str, only: &[&str]) -> Result<Vec<RepoPlan>> {
        report_scope(forge, default, &["example/*"], only, false)
    }

    fn report_scope(
        forge: &FakeForge,
        default: &str,
        scope: &[&str],
        only: &[&str],
        write: bool,
    ) -> Result<Vec<RepoPlan>> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("deps.toml"), default).unwrap();
        let conn = ConnectionId("github".into());
        let connection = Connection {
            forge: ForgeKind::Github,
            api_url: "http://unused".into(),
            token: Some(SecretRef::Env("UNUSED".into())),
            app: None,
            write_app: None,
            scope: scope.iter().map(|s| s.to_string()).collect(),
        };
        let config = Config {
            connections: [(conn.clone(), connection)].into(),
        };
        let only: Vec<RepoName> = only.iter().map(|r| repo(r)).collect();
        let now = NOW.parse().unwrap();
        super::run(&config, dir.path(), &[conn], &only, forge, now, write)
    }

    /// The plan of the only repository, one line per update and note.
    fn lines(forge: &FakeForge) -> Vec<String> {
        let plans = try_report(forge, DEFAULT, &[]).unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].error, None);
        let updates = plans[0].pulls.iter().flat_map(|p| {
            p.updates.iter().map(|u| {
                let branch = p.branch.trim_start_matches("pult/");
                let sha = &u.sha[..1];
                format!(
                    "{branch}: {} {} {} {sha} {:?}",
                    u.package.0, u.from, u.to, u.kind
                )
            })
        });
        let notes = plans[0]
            .notes
            .iter()
            .map(|n| format!("{}: {}", n.package.0, n.text));
        updates.chain(notes).collect()
    }

    const TOOL: &[(&str, &str, char, &str)] = &[
        ("octo-org/tool", "v2.0.0", '6', "2026-11-01"),
        ("octo-org/tool", "v1.2.1", '4', "2026-12-26"),
        ("octo-org/tool", "v1.2.0", '3', "2026-12-01"),
        ("octo-org/tool", "v1.1.1", '2', "2026-11-01"),
        ("octo-org/tool", "v1.1.0", '1', "2026-10-01"),
    ];

    #[test]
    fn splits_major_from_the_rest_and_waits_for_the_minimum_age() {
        let pinned = format!("- uses: octo-org/tool@{} # v1.1.0", sha('1'));
        assert_eq!(
            lines(&forge(&pinned, TOOL)),
            [
                "group/actions/major: octo-org/tool v1.1.0 v2.0.0 6 Major",
                "group/actions/non-major: octo-org/tool v1.1.0 v1.2.0 3 Minor",
                "octo-org/tool: `v1.2.1` of 2026-12-26 is too new",
            ]
        );
        // The same with one more week.
        let old: Vec<_> = TOOL.iter().map(|r| (r.0, r.1, r.2, "2026-10-01")).collect();
        let pinned = format!("- uses: octo-org/tool@{} # v1.2.0", sha('3'));
        let non_major = &lines(&forge(&pinned, &old))[1];
        assert!(non_major.ends_with("v1.2.0 v1.2.1 4 Patch"), "{non_major}");
    }

    #[test]
    fn a_too_young_release_is_only_a_note() {
        let pinned = format!("- uses: octo-org/tool@{} # v1.2.0", sha('3'));
        assert_eq!(
            lines(&forge(&pinned, &TOOL[1..])),
            ["octo-org/tool: `v1.2.1` of 2026-12-26 is too new"]
        );
        // An own package waits for nothing.
        let own = [
            ("alice/kit", "v1.0.1", '2', "2026-12-26"),
            ("alice/kit", "v1.0.0", '1', "2026-10-01"),
        ];
        let pinned = format!("- uses: alice/kit/.github/actions/x@{} # v1.0.0", sha('1'));
        assert_eq!(
            lines(&forge(&pinned, &own)),
            ["group/own/non-major: alice/kit v1.0.0 v1.0.1 2 Patch"]
        );
    }

    #[test]
    fn an_ignored_package_is_not_looked_at() {
        // Its releases are unknown to the forge, which is an error for any other package.
        let workflow = format!(
            "- uses: alice/kit@v1.0.0\n- uses: octo-org/tool@{} # v1.1.1",
            sha('2')
        );
        let forge = forge(&workflow, &TOOL[2..]);
        let error = |default: &str| {
            let plan = try_report(&forge, default, &[]).unwrap().remove(0);
            assert_eq!(plan.pulls.len(), 1, "the other package is still updated");
            plan.error
        };
        assert!(error(DEFAULT).is_some());
        assert_eq!(error(&format!("ignore = [\"Alice/*\"]\n{DEFAULT}")), None);
    }

    #[test]
    fn versions_order_as_numbers() {
        let releases = [
            ("octo-org/tool", "v1.9.0", '1', "2026-10-01"),
            ("octo-org/tool", "v1.10.0", '2', "2026-10-02"),
        ];
        let pinned = format!("- uses: octo-org/tool@{} # v1.9.0", sha('1'));
        assert!(lines(&forge(&pinned, &releases))[0].contains("v1.9.0 v1.10.0"));
        let pinned = format!("- uses: octo-org/tool@{} # v1.10.0", sha('2'));
        assert!(lines(&forge(&pinned, &releases)).is_empty());
    }

    #[test]
    fn a_moving_tag_becomes_the_release_it_points_at() {
        let v1 = |commit| {
            let mut forge = forge("uses: octo-org/tool@v1", &TOOL[1..]);
            let key = (repo("octo-org/tool"), "v1".to_owned());
            forge.tags.insert(key, sha(commit));
            lines(&forge)
        };
        // Already in use, so its age does not matter, and going back would be a downgrade.
        assert_eq!(
            v1('4'),
            ["group/actions/non-major: octo-org/tool v1 v1.2.1 4 Pin"]
        );
        assert_eq!(
            v1('9'),
            ["octo-org/tool: the commit behind `v1` is not a release"]
        );
        assert!(v1('1')[0].ends_with("v1 v1.2.0 3 Minor"));
        // A release with a higher first number is still newer.
        let mut unknown = forge("uses: octo-org/tool@v1", TOOL);
        let key = (repo("octo-org/tool"), "v1".to_owned());
        unknown.tags.insert(key, sha('9'));
        assert_eq!(
            lines(&unknown),
            [
                "group/actions/major: octo-org/tool v1 v2.0.0 6 Major",
                "octo-org/tool: the commit behind `v1` is not a release",
            ]
        );
        // A pin falls behind its moving tag by design: that is an update, not a wrong commit.
        let mut behind = forge(
            &format!("uses: octo-org/tool@{} # v1", sha('1')),
            &TOOL[2..],
        );
        let key = (repo("octo-org/tool"), "v1".to_owned());
        behind.tags.insert(key, sha('3'));
        assert_eq!(
            lines(&behind),
            ["group/actions/non-major: octo-org/tool v1 v1.2.0 3 Minor"]
        );
        let pinned = format!("uses: octo-org/tool@{} # v1", sha('4'));
        assert_eq!(
            lines(&forge(&pinned, &TOOL[1..])),
            [""; 0],
            "pinned to the newest v1"
        );
    }

    #[test]
    fn a_release_without_a_commit_gets_one() {
        assert_eq!(
            lines(&forge("uses: 'octo-org/tool@v1.2.1'", &TOOL[1..])),
            ["group/actions/non-major: octo-org/tool v1.2.1 v1.2.1 4 Pin"]
        );
    }

    #[test]
    fn a_commit_counts_more_than_a_wrong_comment() {
        let releases = [
            ("octo-org/tool", "v1.3.1", '3', "2026-10-03"),
            ("octo-org/tool", "v1.3.0", '2', "2026-10-02"),
            ("octo-org/tool", "v1.2.0", '1', "2026-10-01"),
        ];
        let pinned = format!("uses: octo-org/tool@{} # v1.2", sha('2'));
        assert_eq!(
            lines(&forge(&pinned, &releases)),
            [
                "group/actions/non-major: octo-org/tool v1.2 v1.3.1 3 Patch",
                "octo-org/tool: the commit behind `v1.2` is `v1.3.0`",
            ]
        );
    }

    #[test]
    fn a_package_without_releases_still_has_its_tags_checked() {
        let without = |uses: &str| {
            let mut forge = forge(uses, &[]);
            forge.all_releases.insert(repo("octo-org/tool"), vec![]);
            for tag in ["v1", "v1.0.0"] {
                let key = (repo("octo-org/tool"), tag.to_owned());
                forge.tags.insert(key, sha('1'));
            }
            lines(&forge)
        };
        let none = "octo-org/tool: publishes no releases";
        let pinned = |c| format!("uses: octo-org/tool@{} # v1.0.0", sha(c));
        assert_eq!(without(&pinned('1')), [none]);
        assert_eq!(
            without(&pinned('9')),
            [
                none,
                "octo-org/tool: the pinned commit is not the one of `v1.0.0`"
            ]
        );
        assert_eq!(
            without("uses: octo-org/tool@v1.0.0"),
            [
                "group/actions/non-major: octo-org/tool v1.0.0 v1.0.0 1 Pin",
                none
            ],
            "a commit needs no release"
        );
        assert_eq!(without("uses: octo-org/tool@v1"), [none]);
    }

    #[test]
    fn says_why_a_reference_cannot_be_updated() {
        let workflow = format!(
            "- uses: octo-org/tool@{} # v1.2.0\n- uses: octo-org/tool@main\n\
             - uses: octo-org/tool@{}",
            sha('9'),
            sha('8'),
        );
        assert_eq!(
            lines(&forge(&workflow, &TOOL[2..])),
            [
                "octo-org/tool: follows `main`, which is not a version",
                "octo-org/tool: pinned to a commit without a version",
                "octo-org/tool: the pinned commit is not the one of `v1.2.0`",
            ]
        );
    }

    #[test]
    fn finds_references_with_their_places() {
        let text = "jobs:\n  a:\n    uses: Octo-Org/tool/.github/workflows/x.yml@v1 # note\n    \
                    steps:\n      - uses: \"octo-org/tool@v1\"\n      # - uses: octo-org/tool@v1\n      \
                    - uses: ./local\n      - uses: docker://alpine:3\n      - run: echo uses: a/b@v1\n";
        let found = pins(&[
            file("a.yml", text),
            file("b.yml", "- uses: octo-org/tool@v1"),
        ]);
        let place = |file: &str, line| Place {
            file: file.to_owned(),
            line,
        };
        let pin = Pin {
            package: repo("octo-org/tool"),
            sha: None,
            tag: "v1".to_owned(),
        };
        let places = vec![place("a.yml", 3), place("a.yml", 5), place("b.yml", 1)];
        assert_eq!(found, [(pin, places)].into());
    }

    #[test]
    fn reads_workflows_and_action_files_only() {
        for yes in [
            ".github/workflows/ci.yml",
            ".github/workflows/ci.yaml",
            "action.yml",
            ".github/actions/a/b/action.yaml",
        ] {
            assert!(is_action_file(yes), "{yes}");
        }
        for no in [
            ".github/workflows/old/ci.yml",
            ".github/workflows/ci.sh",
            ".github/actions/a/other.yml",
            "vendor/x/action.yml",
            "my-action.yml",
        ] {
            assert!(!is_action_file(no), "{no}");
        }
    }

    #[test]
    fn a_repository_file_replaces_or_extends_the_default() {
        let default: Table = toml::from_str(DEFAULT).unwrap();
        let of = |own| settings(&default, own).map_err(|e| format!("{e:#}"));
        assert_eq!(of(None).unwrap().groups.len(), 2);
        assert_eq!(of(Some("")).unwrap().groups.len(), 0, "replaced");
        let s = of(Some(
            "extends = \"default\"\nminimum_age_days = 1\n\
             [groups.own]\nminimum_age_days = 3\n[groups.x]\npackages = [\"alice/kit\"]",
        ))
        .unwrap();
        assert_eq!(s.minimum_age_days, 1);
        assert_eq!(s.groups["own"].minimum_age_days, Some(3));
        assert_eq!(s.groups["own"].packages, ["alice/*"], "kept");
        let group = |package| s.group(package).unwrap().0;
        assert_eq!(group("Alice/Kit"), "x", "the exact name wins");
        assert_eq!(group("alice/other"), "own");
        assert_eq!(group("octo-org/tool"), "actions");

        assert!(of(Some("[groups.a]\npackages = [\"o/r\", \"O/R\"]")).is_ok());
        for (own, message) in [
            ("extends = \"other\"", "is not \"default\""),
            ("minimum_age_day = 1", "unknown field"),
            ("ignore = [\"*\"]", "is not `owner/*`"),
            ("[groups.A]\npackages = []", "names a branch"),
            ("[groups.a]\npackages = [\"tool\"]", "is not `*`"),
            (
                "[groups.a]\npackages = [\"o/r\"]\n[groups.b]\npackages = [\"O/R\"]",
                "already in group",
            ),
        ] {
            let e = of(Some(own)).unwrap_err();
            assert!(e.contains(message) && e.contains(REPO_SETTINGS), "{e}");
        }
    }

    #[test]
    fn one_broken_repository_does_not_stop_the_others() {
        let mut forge = forge("uses: octo-org/tool@v1.2.0", &TOOL[2..]);
        for name in ["example/bad", "example/docs", "example/fork"] {
            forge.repositories.push(Repository {
                name: repo(name),
                archived: false,
                fork: name == "example/fork",
            });
        }
        let bad = vec![
            file(REPO_SETTINGS, "nonsense = 1"),
            file("action.yml", "uses: octo-org/tool@v1"),
        ];
        forge.files.insert(repo("example/bad"), bad);
        let plans = try_report(&forge, DEFAULT, &[]).unwrap();
        let names: Vec<&str> = plans.iter().map(|p| p.repo.0.as_str()).collect();
        assert_eq!(
            names,
            ["example/app", "example/bad"],
            "no forks, none without actions"
        );
        assert!(plans[1].error.as_ref().unwrap().contains(REPO_SETTINGS));
        assert_eq!(plans[0].pulls.len(), 1);

        assert_eq!(
            try_report(&forge, DEFAULT, &["Example/App"]).unwrap().len(),
            1
        );
        let e = try_report(&forge, DEFAULT, &["example/nope"]).unwrap_err();
        assert!(e.to_string().contains("example/nope"), "{e}");
    }

    #[test]
    fn a_scope_entry_that_cannot_be_read_is_an_error_row() {
        let rows = |plans: Vec<RepoPlan>| -> Vec<(String, Option<String>)> {
            plans.into_iter().map(|p| (p.repo.0, p.error)).collect()
        };
        let denied = || ForgeError::Forbidden("HTTP 403".into());
        let scope = &["example/*", "octo-org/gone", "octo-org/denied", "alice/*"];
        let forge = forge("uses: octo-org/tool@v1.2.0", &TOOL[2..]);
        forge.fail(Call::Repository(repo("octo-org/denied")), denied());
        forge.fail(Call::Repositories("alice".into()), denied());
        let error = |e: &str| Some(e.to_owned());
        assert_eq!(
            rows(report_scope(&forge, DEFAULT, scope, &[], false).unwrap()),
            [
                ("alice/*".into(), error("forge denied access: HTTP 403")),
                ("example/app".into(), None),
                (
                    "octo-org/denied".into(),
                    error("forge denied access: HTTP 403")
                ),
                ("octo-org/gone".into(), error(UNREADABLE)),
            ]
        );
        // Asked for one repository, the others' troubles stay out.
        let one = |name| rows(report_scope(&forge, DEFAULT, scope, &[name], false).unwrap());
        assert_eq!(one("example/app"), [("example/app".into(), None)]);
        assert_eq!(
            one("octo-org/gone"),
            [("octo-org/gone".into(), error(UNREADABLE))]
        );
        forge.fail(Call::Repositories("alice".into()), denied());
        assert_eq!(one("alice/kit")[0].0, "alice/*");
    }

    #[test]
    fn rejected_credentials_end_the_run() {
        let forge = forge("uses: octo-org/tool@v1.2.0", TOOL);
        let call = Call::Files(repo("example/app"));
        forge.fail(call, ForgeError::Unauthorized("401".into()));
        assert!(try_report(&forge, DEFAULT, &[]).is_err());
    }
    #[test]
    fn text_of_a_script_is_no_reference() {
        let text = "steps:\n  - run: |\n      cat > x.yml <<EOF\n\n      - uses: a/b@v1\n      EOF\n    \
                    name: x\n  - uses: a/c@v1\n  - with:\n      script: >- # why\n        uses: a/d@v1\n      \
                    y: 1\n    uses: a/e@v1\n";
        let found = pins(&[file("a.yml", text)]);
        let names: Vec<&str> = found.keys().map(|p| p.package.0.as_str()).collect();
        assert_eq!(names, ["a/c", "a/e"]);
    }

    /// One run with `--apply`, whose every repository is `example/app`.
    fn write(forge: &FakeForge) -> Vec<RepoPlan> {
        report_scope(forge, DEFAULT, &["example/*"], &[], true).unwrap()
    }

    /// What such a run did, per branch.
    fn run(forge: &FakeForge) -> Vec<String> {
        let plans = write(forge);
        let Some(plan) = plans.first() else {
            return vec![];
        };
        assert_eq!(plan.error, None);
        let line = |a: &Action| {
            let branch = a.branch.trim_start_matches("pult/");
            let number = a
                .url
                .as_deref()
                .map_or("", |u| u.rsplit('/').next().unwrap());
            format!("{branch} {:?} {number}", a.done)
        };
        plan.actions.iter().map(line).collect()
    }

    /// The error of such a run, and that it wrote nothing.
    fn refused(forge: &FakeForge) -> String {
        let before = writes(forge);
        let error = write(forge).remove(0).error.unwrap();
        assert_eq!(writes(forge), before);
        error
    }

    fn writes(forge: &FakeForge) -> usize {
        let is_write = |c: &&Call| {
            matches!(
                c,
                Call::WriteBranch(..)
                    | Call::DeleteBranch(..)
                    | Call::CreatePull(..)
                    | Call::EditPull(..)
            )
        };
        forge.calls().iter().filter(is_write).count()
    }

    fn publish(forge: &mut FakeForge, tag: &str, commit: char) {
        let tool = repo("octo-org/tool");
        forge
            .tags
            .insert((tool.clone(), tag.to_owned()), sha(commit));
        forge.all_releases.entry(tool).or_default().push(Release {
            tag: tag.to_owned(),
            published_at: "2026-10-01T00:00:00Z".parse().unwrap(),
        });
    }

    fn set_workflow(forge: &mut FakeForge, text: &str) {
        let files = vec![file(".github/workflows/ci.yml", text)];
        forge.files.insert(repo("example/app"), files);
    }

    const BRANCH: &str = "pult/group/actions/non-major";

    /// Someone else pushes to the bot's branch.
    fn push(forge: &FakeForge) {
        forge
            .written
            .lock()
            .unwrap()
            .push(&repo("example/app"), BRANCH);
    }

    fn branch() -> (RepoName, String) {
        (repo("example/app"), BRANCH.to_owned())
    }

    /// One pull request to v1.1.1 is open.
    fn with_open_pull() -> FakeForge {
        let mut forge = forge(
            "steps:\r\n  - uses: \"octo-org/tool/x@v1.1.0\" # why\r\n",
            &[],
        );
        publish(&mut forge, "v1.1.0", '1');
        publish(&mut forge, "v1.1.1", '2');
        assert_eq!(run(&forge), ["group/actions/non-major Opened 1"]);
        forge
    }

    #[test]
    fn opens_a_pull_request_once_and_keeps_it_current() {
        let mut forge = with_open_pull();
        {
            let written = forge.written.lock().unwrap();
            let pull = &written.pulls[0];
            assert_eq!(pull.title, "chore(deps): update octo-org/tool to v1.1.1");
            assert!(pull.body.starts_with(
                "<!-- pr-autopilot:upgrades [{\"currentValue\":\"v1.1.0\",\"depName\":\"octo-org/tool\",\
                 \"manager\":\"github-actions\",\"newValue\":\"v1.1.1\",\"updateType\":\"patch\"}] -->\n"
            ));
            let text = format!(
                "steps:\r\n  - uses: \"octo-org/tool/x@{}\" # v1.1.1 why\r\n",
                sha('2')
            );
            assert_eq!(written.branches[&branch()].0[0].text, text);
        }
        assert_eq!(run(&forge), ["group/actions/non-major Unchanged 1"]);

        publish(&mut forge, "v1.2.0", '3');
        assert_eq!(run(&forge), ["group/actions/non-major Updated 1"]);
        assert!(
            forge.written.lock().unwrap().pulls[0]
                .title
                .ends_with("to v1.2.0")
        );
        assert_eq!(run(&forge), ["group/actions/non-major Unchanged 1"]);

        forge.written.lock().unwrap().pulls[0].needs_rebuild = Some(true);
        assert_eq!(run(&forge), ["group/actions/non-major Updated 1"]);
        assert_eq!(run(&forge), ["group/actions/non-major Unchanged 1"]);
    }

    #[test]
    fn a_pull_request_closed_by_someone_skips_its_version_only() {
        let mut forge = with_open_pull();
        forge.written.lock().unwrap().pulls[0].open = false;
        assert_eq!(run(&forge), ["group/actions/non-major Skipped "]);
        publish(&mut forge, "v1.1.2", '3');
        assert_eq!(run(&forge), ["group/actions/non-major Opened 2"]);
    }

    #[test]
    fn closes_what_is_done_and_may_open_it_again() {
        let mut forge = with_open_pull();
        let before = forge.files[&repo("example/app")][0].text.clone();
        set_workflow(
            &mut forge,
            &format!("uses: octo-org/tool@{} # v1.1.1", sha('2')),
        );
        assert_eq!(run(&forge), ["group/actions/non-major Closed 1"]);
        assert!(
            !forge
                .written
                .lock()
                .unwrap()
                .branches
                .contains_key(&branch())
        );
        // The update was reverted: that pult closed the first one does not count as a no.
        set_workflow(&mut forge, &before);
        assert_eq!(run(&forge), ["group/actions/non-major Opened 2"]);
    }

    #[test]
    fn leaves_a_branch_with_foreign_commits_alone() {
        let mut forge = with_open_pull();
        push(&forge);
        publish(&mut forge, "v1.2.0", '3');
        let before = writes(&forge);
        assert_eq!(
            run(&forge),
            ["group/actions/non-major Foreign 1"],
            "to update"
        );
        set_workflow(
            &mut forge,
            &format!("uses: octo-org/tool@{} # v1.2.0", sha('3')),
        );
        assert_eq!(
            run(&forge),
            ["group/actions/non-major Foreign 1"],
            "to close"
        );
        // Also when the branch is gone and its pull request not closed yet.
        let theirs = forge.written.lock().unwrap().branches.remove(&branch());
        for text in ["uses: octo-org/tool@v1.1.0", ""] {
            set_workflow(&mut forge, text);
            assert_eq!(run(&forge), ["group/actions/non-major Foreign 1"], "{text}");
        }
        let mut written = forge.written.lock().unwrap();
        written.branches.insert(branch(), theirs.unwrap());
        drop(written);
        // And when its pull request is gone.
        forge.written.lock().unwrap().pulls[0].open = false;
        set_workflow(&mut forge, "uses: octo-org/tool@v1.1.0");
        assert_eq!(
            run(&forge),
            ["group/actions/non-major Foreign "],
            "to reopen"
        );
        assert_eq!(writes(&forge), before);
    }

    #[test]
    fn never_touches_pull_requests_of_others() {
        let mut forge = forge("uses: octo-org/tool@main", &TOOL[2..]);
        let pull = |number, branch: &str, head: &str| crate::forge::OpenPull {
            number,
            title: String::new(),
            url: String::new(),
            branch: branch.to_owned(),
            head_repo: Some(repo(head)),
            author: "alice".to_owned(),
            body: String::new(),
        };
        let others = vec![
            pull(7, "feature", "example/app"),
            pull(8, BRANCH, "alice/app"),
            pull(9, "pult-notes", "example/app"),
        ];
        forge.open_pulls.insert(repo("example/app"), others);
        assert_eq!(run(&forge), [""; 0]);
    }

    #[test]
    fn goes_on_after_a_run_that_broke_off() {
        let app = || repo("example/app");
        let broken = |forge: &FakeForge, call| {
            forge.fail(call, ForgeError::Other(anyhow::anyhow!("HTTP 500")));
            assert_eq!(write(forge)[0].error.as_deref(), Some("HTTP 500"));
        };
        let mut forge = forge("uses: octo-org/tool@v1.1.0", &[]);
        publish(&mut forge, "v1.1.0", '1');
        broken(&forge, Call::CreatePull(app(), BRANCH.into()));
        assert_eq!(run(&forge), ["group/actions/non-major Opened 1"]);

        publish(&mut forge, "v1.1.1", '2');
        broken(&forge, Call::EditPull(app(), 1));
        assert_eq!(run(&forge), ["group/actions/non-major Updated 1"]);

        set_workflow(&mut forge, "");
        broken(&forge, Call::DeleteBranch(app(), BRANCH.into()));
        assert_eq!(run(&forge), ["group/actions/non-major Closed 1"]);
        assert!(forge.written.lock().unwrap().branches.is_empty());
    }

    #[test]
    fn a_push_in_the_middle_of_a_run_wins() {
        let race = |forge: &FakeForge| {
            forge.written.lock().unwrap().race = true;
            let error = write(forge).remove(0).error.unwrap();
            assert_eq!(error, "the branch has moved");
            let written = forge.written.lock().unwrap();
            assert_eq!(written.branches[&branch()].1.commit, "theirs");
            assert!(written.pulls[0].open);
            assert!(
                !forge
                    .calls()
                    .contains(&Call::EditPull(repo("example/app"), 1))
            );
        };
        let mut to_update = with_open_pull();
        publish(&mut to_update, "v1.2.0", '3');
        race(&to_update);
        assert_eq!(run(&to_update), ["group/actions/non-major Foreign 1"]);
        let mut to_close = with_open_pull();
        set_workflow(&mut to_close, "");
        race(&to_close);
        assert_eq!(run(&to_close), ["group/actions/non-major Foreign 1"]);
    }

    #[test]
    fn writes_nothing_for_an_incomplete_plan() {
        let mut forge = with_open_pull();
        let tool = repo("octo-org/tool");
        let releases = forge.all_releases.remove(&tool).unwrap();
        assert_eq!(refused(&forge), "octo-org/tool: not found, or not readable");
        forge.all_releases.insert(tool.clone(), releases);
        let tag = forge.tags.remove(&(tool, "v1.1.1".to_owned())).unwrap();
        assert_eq!(refused(&forge), "octo-org/tool: there is no tag `v1.1.1`");
        forge
            .tags
            .insert((repo("octo-org/tool"), "v1.1.1".to_owned()), tag);
        assert_eq!(run(&forge), ["group/actions/non-major Unchanged 1"]);

        set_workflow(&mut forge, "uses: octo-org/tool@v1");
        assert_eq!(
            refused(&forge),
            "octo-org/tool: there is no tag or branch `v1`"
        );
    }

    #[test]
    fn a_version_branch_counts_like_a_moving_tag() {
        let tool = || repo("octo-org/tool");
        let mut forge = forge("uses: octo-org/tool@v1", &[]);
        publish(&mut forge, "v1.1.0", '1');
        forge.heads.insert((tool(), "v1".to_owned()), sha('1'));
        assert_eq!(run(&forge), ["group/actions/non-major Opened 1"]);
        let written = forge.written.lock().unwrap();
        let text = &written.branches[&branch()].0[0].text;
        assert!(text.contains(&format!("{} # v1.1.0", sha('1'))), "{text}");
        drop(written);

        // A branch named like a full version is not that release.
        let tag = (tool(), "v1.1.0".to_owned());
        let commit = forge.tags.remove(&tag).unwrap();
        forge.heads.insert(tag, commit);
        set_workflow(&mut forge, "uses: octo-org/tool@v1.1.0");
        assert_eq!(refused(&forge), "octo-org/tool: there is no tag `v1.1.0`");
    }

    #[test]
    fn keeps_the_executable_bit() {
        for executable in [false, true] {
            let mut forge = forge("uses: octo-org/tool@v1.1.0", &[]);
            publish(&mut forge, "v1.1.0", '1');
            forge.files.get_mut(&repo("example/app")).unwrap()[0].executable = executable;
            assert_eq!(run(&forge), ["group/actions/non-major Opened 1"]);
            let written = forge.written.lock().unwrap();
            assert_eq!(written.branches[&branch()].0[0].executable, executable);
        }
    }

    #[test]
    fn closes_the_pull_request_when_no_reference_is_left() {
        let mut forge = with_open_pull();
        set_workflow(&mut forge, "steps: []");
        assert_eq!(run(&forge), ["group/actions/non-major Closed 1"]);
        assert!(write(&forge).is_empty(), "nothing to tell any more");
    }

    #[test]
    fn a_declined_version_stays_declined_in_another_group() {
        let mut forge = with_open_pull();
        forge.written.lock().unwrap().pulls[0].open = false;
        let moved = file(
            REPO_SETTINGS,
            "[groups.other]\npackages = [\"octo-org/tool\"]",
        );
        forge
            .files
            .get_mut(&repo("example/app"))
            .unwrap()
            .push(moved);
        assert_eq!(run(&forge), ["group/other/non-major Skipped "]);
    }

    #[test]
    fn an_unknown_state_is_not_called_unchanged() {
        let forge = with_open_pull();
        forge.written.lock().unwrap().pulls[0].needs_rebuild = None;
        assert_eq!(run(&forge), ["group/actions/non-major Pending 1"]);
    }
}
