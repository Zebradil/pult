//! `pult deps --apply` (docs/spec.md §14.6): opens, updates and closes the planned pull requests.
//! Branches and pull requests are the only state.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use anyhow::{Context as _, Result, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::{Kind, PlannedPull, RepoPlan, Update, or_message};
use crate::api::ForgeProvider;
use crate::domain::RepoName;
use crate::forge::{BranchWrite, Forge, OpenPull, RepoFile, Snapshot};

/// Head branches pult may write.
const PREFIX: &str = "pult/";

/// What happened to one pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Action {
    /// Its head branch.
    pub branch: String,
    /// What pult did.
    pub done: Done,
    /// Web page of the pull request, when there is one.
    pub url: Option<String>,
}

/// See [`Action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Done {
    /// A new pull request.
    Opened,
    /// New content for an open one.
    Updated,
    /// Nothing to do.
    Unchanged,
    /// Nothing written: the forge has not worked out yet whether it has a conflict.
    Pending,
    /// Nothing is left to update.
    Closed,
    /// Left alone: its branch holds a commit that is not pult's.
    Foreign,
    /// Not opened: a pull request for every one of its versions was closed without a merge.
    Skipped,
}

/// The updates of a pull request, kept in its description to compare with the next plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    package: String,
    from: String,
    to: String,
    sha: String,
}

fn marks(updates: &[Update]) -> Vec<Mark> {
    let mark = |u: &Update| Mark {
        package: u.package.0.clone(),
        from: u.from.clone(),
        to: u.to.clone(),
        sha: u.sha.clone(),
    };
    updates.iter().map(mark).collect()
}

/// The marks in a description; `None` when there are none or someone broke them.
fn read_marks(body: &str) -> Option<Vec<Mark>> {
    static MARK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^<!-- pult:updates (\[.*\]) -->\s*$").expect("valid pattern")
    });
    serde_json::from_str(&MARK.captures(body)?[1]).ok()
}

fn title(pull: &PlannedPull) -> String {
    let what = match pull.updates.as_slice() {
        [one] => format!("{} to {}", one.package.0, one.to),
        _ => {
            let group = pull.branch.split('/').nth(2).unwrap_or_default();
            format!("the {group} group")
        }
    };
    let major = match pull.updates.iter().any(|u| u.kind == Kind::Major) {
        true => " (major)",
        false => "",
    };
    format!("chore(deps): update {what}{major}")
}

/// The description: what pr-autopilot reads, what pult reads, and a table for people. Its values are
/// package names and versions, which hold nothing that Markdown or HTML would act on.
fn body(updates: &[Update]) -> Result<String> {
    let kind = |u: &Update| format!("{:?}", u.kind).to_lowercase();
    let upgrades: Vec<_> = updates
        .iter()
        .map(|u| {
            serde_json::json!({
                "depName": u.package.0,
                "updateType": kind(u),
                "currentValue": u.from,
                "newValue": u.to,
                "manager": "github-actions",
            })
        })
        .collect();
    let rows: String = updates
        .iter()
        .map(|u| {
            format!(
                "| {} | `{}` → `{}` | {} |\n",
                u.package.0,
                u.from,
                u.to,
                kind(u)
            )
        })
        .collect();
    Ok(format!(
        "<!-- pr-autopilot:upgrades {} -->\n<!-- pult:updates {} -->\n\n\
         | Package | Change | Kind |\n| --- | --- | --- |\n{rows}\n\
         pult keeps this pull request current. Close it to skip these versions. After a push by \
         anyone else pult leaves it alone.\n",
        serde_json::to_string(&upgrades)?,
        serde_json::to_string(&marks(updates))?,
    ))
}

/// `line` with the commit and tag of `update` in place of its reference.
fn rewrite(line: &str, update: &Update) -> Option<String> {
    static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^([^@#]*@)([^\s"'#]+)(["']?)(\s*#\s*)?(\S+)?(.*)$"#).expect("valid pattern")
    });
    let c = REFERENCE.captures(line)?;
    let part = |i| c.get(i).map_or("", |m| m.as_str());
    // The first word of the comment is the old tag, or part of a remark.
    let remark = match part(5) {
        "" => part(6).to_owned(),
        old if old == update.from => part(6).to_owned(),
        other => format!(" {other}{}", part(6)),
    };
    let hash = match part(4) {
        "" => " # ",
        hash => hash,
    };
    let (sha, tag) = (&update.sha, &update.to);
    Some(format!("{}{sha}{}{hash}{tag}{remark}", part(1), part(3)))
}

/// The files `updates` change, with their new text.
fn edit(files: &[RepoFile], updates: &[Update]) -> Result<Vec<RepoFile>> {
    let mut changes: BTreeMap<(&str, usize), &Update> = BTreeMap::new();
    for u in updates {
        for p in &u.places {
            changes.insert((&p.file, p.line), u);
        }
    }
    let mut edited = Vec::new();
    for file in files {
        let mut text = String::with_capacity(file.text.len());
        for (i, line) in file.text.split_inclusive('\n').enumerate() {
            let Some(update) = changes.remove(&(file.path.as_str(), i + 1)) else {
                text.push_str(line);
                continue;
            };
            let bare = line.trim_end_matches(['\n', '\r']);
            let new = rewrite(bare, update)
                .with_context(|| format!("{}:{}: no reference to change", file.path, i + 1))?;
            text.push_str(&new);
            text.push_str(&line[bare.len()..]);
        }
        if text != file.text {
            edited.push(RepoFile {
                path: file.path.clone(),
                text,
            });
        }
    }
    ensure!(changes.is_empty(), "a planned line is gone");
    Ok(edited)
}

/// Carry out the plans, one repository after the other. A repository that fails gets an error, the
/// others go on.
pub(super) fn apply(plans: &mut [RepoPlan], forges: &dyn ForgeProvider) -> Result<()> {
    for plan in plans.iter_mut().filter(|p| p.error.is_none()) {
        let forge = forges.forge(&plan.connection)?;
        let Some(snapshot) = plan.snapshot.take() else {
            continue;
        };
        let mut actions = Vec::new();
        let result = apply_one(forge, &plan.repo, &snapshot, &plan.pulls, &mut actions);
        plan.actions = actions;
        plan.error = or_message(result)
            .with_context(|| format!("writing to {}", plan.repo.0))?
            .err();
    }
    Ok(())
}

fn apply_one(
    forge: &dyn Forge,
    repo: &RepoName,
    snapshot: &Snapshot,
    planned: &[PlannedPull],
    actions: &mut Vec<Action>,
) -> Result<()> {
    let mut open: BTreeMap<String, OpenPull> = forge
        .open_pulls(repo)?
        .into_iter()
        .filter(|p| p.branch.starts_with(PREFIX))
        .filter(|p| {
            p.head_repo
                .as_ref()
                .is_some_and(|h| h.0.eq_ignore_ascii_case(&repo.0))
        })
        .map(|p| (p.branch.clone(), p))
        .collect();
    let mut act = |branch: &str, done, url: Option<String>| {
        let branch = branch.to_owned();
        actions.push(Action { branch, done, url });
    };

    // From every branch: a package may have moved to another group since.
    let declined: Vec<Mark> = match planned {
        [] => Vec::new(),
        _ => forge.declined_pulls(repo, PREFIX)?,
    }
    .iter()
    .filter_map(|body| read_marks(body))
    .flatten()
    .collect();
    for pull in planned {
        let branch = pull.branch.as_str();
        let mut updates = pull.updates.clone();
        updates.retain(|u| {
            !declined
                .iter()
                .any(|d| d.package == u.package.0 && d.to == u.to)
        });
        if updates.is_empty() {
            // An open one stays in `open` and is closed below.
            if !open.contains_key(branch) {
                act(branch, Done::Skipped, None);
            }
            continue;
        }

        let known = open.remove(branch);
        let url = known.as_ref().map(|p| p.url.clone());
        let head = forge.branch(repo, branch)?;
        if head.as_ref().is_some_and(|h| !h.own) {
            act(branch, Done::Foreign, url);
            continue;
        }
        if let Some(p) = &known
            && read_marks(&p.body).as_ref() == Some(&marks(&updates))
        {
            let done = match forge.has_conflict(repo, p.number)? {
                Some(false) => Some(Done::Unchanged),
                None => Some(Done::Pending),
                Some(true) => None,
            };
            if let Some(done) = done {
                act(branch, done, url);
                continue;
            }
        }

        let files = edit(&snapshot.files, &updates)?;
        let body = body(&updates)?;
        let title = title(&PlannedPull {
            branch: branch.to_owned(),
            updates,
        });
        let write = BranchWrite {
            branch,
            expected: head.as_ref().map(|h| h.commit.as_str()),
            base: &snapshot.commit,
            message: &title,
            files: &files,
        };
        forge.write_branch(repo, &write)?;
        match known {
            Some(p) => {
                forge.edit_pull(repo, p.number, &title, &body)?;
                act(branch, Done::Updated, url);
            }
            None => {
                let url = forge.create_pull(repo, branch, &title, &body)?;
                act(branch, Done::Opened, Some(url));
            }
        }
    }

    for (branch, p) in open {
        let Some(head) = forge.branch(repo, &branch)?.filter(|h| h.own) else {
            act(&branch, Done::Foreign, Some(p.url));
            continue;
        };
        // Without its marks a closed pull request does not count as declined.
        let body = "Nothing is left to update here, so pult closed this pull request.\n";
        forge.edit_pull(repo, p.number, &p.title, body)?;
        // The branch goes first: as long as it is there the pull request stays open, and the next
        // run finds it.
        if let Err(e) = forge.delete_branch(repo, &branch, &head.commit) {
            forge.edit_pull(repo, p.number, &p.title, &p.body)?;
            return Err(e.into());
        }
        forge.close_pull(repo, p.number)?;
        act(&branch, Done::Closed, Some(p.url));
    }
    Ok(())
}
