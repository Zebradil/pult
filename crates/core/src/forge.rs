//! The `Forge` seam: every call pult makes to a forge goes through this trait (docs/architecture.md
//! §3). v1 implements it for GitHub in `pult-forge-github`; tests use a fake.

use std::time::Duration;

use anyhow::anyhow;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::domain::{Permission, PullFacts, RepoName, Team, Thread, ThreadId, WorkflowRun};

/// Where the last notifications poll left off. Opaque to the core: the adapter fills it in, the
/// store keeps it per connection, and the next poll gets it back. The default cursor asks for
/// the whole inbox (first run and `pult sync --full`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollCursor {
    /// `Last-Modified` of the last full response, sent back as `If-Modified-Since`.
    pub last_modified: Option<String>,
    /// Ask only for threads updated after this time.
    pub since: Option<Timestamp>,
}

/// Outcome of one notifications poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    /// Nothing changed since the cursor; cost no rate limit on GitHub.
    NotModified {
        /// Minimum wait before the next poll (`X-Poll-Interval`).
        poll_interval: Duration,
    },
    /// Threads updated since the cursor, deduplicated by id (pages can overlap).
    Modified {
        /// Updated threads, read and unread.
        threads: Vec<Thread>,
        /// Cursor for the next poll; store it only after the run's changes are committed.
        cursor: PollCursor,
        /// Minimum wait before the next poll (`X-Poll-Interval`).
        poll_interval: Duration,
    },
}

/// A forge call that failed. Only the kinds a caller acts on get their own variant.
#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    /// The token was rejected or lacks a scope; the user must fix the secret.
    #[error("forge rejected the credentials: {0}")]
    Unauthorized(String),
    /// The credentials work, but this one resource is denied: an organisation behind SSO the token
    /// was not authorised for, or a token without access to one repository.
    #[error("forge denied access: {0}")]
    Forbidden(String),
    /// The identity is an app that no account has installed, or only accounts that suspended it, so
    /// it can read nothing, not even public data.
    #[error("the app has no active installation on any account")]
    NotInstalled,
    /// Rate limit exhausted; retry after `reset_at` when the forge says.
    #[error("forge rate limit exhausted")]
    RateLimited {
        /// When the limit resets, if the forge said.
        reset_at: Option<Timestamp>,
    },
    /// Anything else: network, unexpected status, undecodable body.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl ForgeError {
    /// Every later call would fail the same way, so a scan over many repositories stops here.
    pub fn ends_scan(&self) -> bool {
        matches!(
            self,
            Self::Unauthorized(_) | Self::NotInstalled | Self::RateLimited { .. }
        )
    }
}

/// A repository the identity can see, for the adoption scan (spec §12.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repository {
    /// `owner/name`.
    pub name: RepoName,
    /// Archived repositories are left out of the scan.
    pub archived: bool,
    /// Copy of another repository.
    pub fork: bool,
}

/// A text file on a repository's default branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoFile {
    /// Path from the repository's root.
    pub path: String,
    /// Content.
    pub text: String,
    /// It has the executable bit.
    pub executable: bool,
}

/// Files of a repository at one commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The default branch's head; empty for an empty repository.
    pub commit: String,
    /// Sorted by path.
    pub files: Vec<RepoFile>,
}

/// The head of a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchHead {
    /// Its commit.
    pub commit: String,
    /// [`Forge::write_branch`] of this identity made it.
    pub own: bool,
}

/// What [`Forge::write_branch`] writes: one commit on top of `base`.
#[derive(Debug, Clone, Copy)]
pub struct BranchWrite<'a> {
    /// The branch.
    pub branch: &'a str,
    /// Its head now; `None` when it does not exist.
    pub expected: Option<&'a str>,
    /// Parent of the new commit.
    pub base: &'a str,
    /// Commit message.
    pub message: &'a str,
    /// Files the commit changes.
    pub files: &'a [RepoFile],
}

/// A published, non-prerelease release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Its tag.
    pub tag: String,
    /// When the forge published it: the forge's own time, not one the author sets.
    pub published_at: Timestamp,
}

/// An open pull request, for the Renovate and release PRs of the adoption view (spec §12.4,
/// §12.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenPull {
    /// Pull request number.
    pub number: u64,
    /// Title.
    pub title: String,
    /// Web page of the pull request.
    pub url: String,
    /// Head branch name.
    pub branch: String,
    /// Repository of the head branch; another one for a fork, `None` when the fork is gone.
    pub head_repo: Option<RepoName>,
    /// Author login.
    pub author: String,
    /// Description; release PRs carry their changelog here. Empty when there is none.
    pub body: String,
}

/// Combined state of every check on a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Checks {
    /// Every check passed.
    Passing,
    /// At least one check failed.
    Failing,
    /// Some check has not finished, and none failed.
    Pending,
}

/// An open pull request as the dashboard shows it (spec §13.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullOverview {
    /// Pull request number.
    pub number: u64,
    /// Title.
    pub title: String,
    /// Web page of the pull request.
    pub url: String,
    /// Head branch name.
    pub branch: String,
    /// The head branch lives in another repository.
    pub fork: bool,
    /// Not ready for review.
    pub draft: bool,
    /// Checks of the head commit; `None` when it has none.
    pub checks: Option<Checks>,
    /// SHA of the head commit; empty in a row stored before pult read it.
    #[serde(default)]
    pub head: String,
    /// The branch lacks commits of its base, and the repository refuses to merge it like that.
    #[serde(default)]
    pub behind: bool,
}

/// A pull request as it is right before a merge (spec §13.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeState {
    /// The facts the dashboard shows.
    pub pull: PullOverview,
    /// Neither merged nor closed.
    pub open: bool,
    /// A bot opened it.
    pub by_bot: bool,
    /// It has a conflict with its base; `None` while the forge is still working out whether it can be
    /// merged, and then `pull.behind` is not known either.
    pub conflict: Option<bool>,
}

/// One repository with everything the dashboard derives its row from (spec §13.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoOverview {
    /// `owner/name`.
    pub name: RepoName,
    /// Web page of the repository.
    pub url: String,
    /// Visible to its members only.
    pub private: bool,
    /// Checks of the default branch's head; `None` when it has none.
    pub checks: Option<Checks>,
    /// Latest commit on the default branch that no bot authored; `None` when the recent ones all
    /// are a bot's.
    pub last_human_commit: Option<Timestamp>,
    /// Date of the oldest commit examined when the search for a human's gave up with older ones
    /// left: the last human commit is older than this. `None` when the search was complete.
    pub searched_back_to: Option<Timestamp>,
    /// Tag of the latest release.
    pub latest_release: Option<String>,
    /// Open pull requests.
    pub pulls: Vec<PullOverview>,
    /// Texts of the workflow files, as in [`Forge::workflow_files`].
    pub workflows: Vec<String>,
}

/// Outcome of [`Forge::overview`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overview {
    /// The repositories.
    pub repositories: Vec<RepoOverview>,
    /// What the forge withheld or cut, one message each: missing data must not look like good news.
    pub warnings: Vec<String>,
}

/// Result of a forge call.
pub type Result<T, E = ForgeError> = std::result::Result<T, E>;

/// One forge connection authenticated as one identity. Calls are blocking; callers may run them
/// on several threads at once, hence `Sync`.
///
/// Methods that look something up return `Ok(None)` when it does not exist on the forge.
pub trait Forge: Send + Sync {
    /// Notification threads updated since `cursor`, as a conditional request (spec §6.2).
    fn poll_notifications(&self, cursor: &PollCursor) -> Result<Poll>;

    /// Login of the authenticated user.
    fn current_user(&self) -> Result<String>;

    /// Teams the authenticated user belongs to, across organisations.
    fn current_teams(&self) -> Result<Vec<Team>>;

    /// Facts of pull request `number` in `repo`.
    fn pull(&self, repo: &RepoName, number: u64) -> Result<Option<PullFacts>>;

    /// Mark a thread read. Idempotent.
    fn mark_read(&self, thread: &ThreadId) -> Result<()>;

    /// Mark a thread done, removing it from the forge inbox until new activity. Idempotent.
    fn mark_done(&self, thread: &ThreadId) -> Result<()>;

    /// The failed workflow run a `CheckSuite` thread reports: the latest failed run that matches
    /// the thread's workflow and branch and is not newer than the thread (spec §6.6).
    fn failed_workflow_run(&self, thread: &Thread) -> Result<Option<WorkflowRun>>;

    /// Text of the repository's CODEOWNERS file, from the first location the forge reads it.
    fn codeowners(&self, repo: &RepoName) -> Result<Option<String>>;

    /// The authenticated user's permission on `repo`.
    fn permission(&self, repo: &RepoName) -> Result<Option<Permission>>;

    /// Every repository of `owner`, a user or an organisation, the identity can read (spec §12.1).
    fn repositories(&self, _owner: &str) -> Result<Vec<Repository>> {
        Err(not_supported())
    }

    /// One repository, for `owner/repo` scope entries (spec §12.1).
    fn repository(&self, _repo: &RepoName) -> Result<Option<Repository>> {
        Err(not_supported())
    }

    /// Texts of the `*.yml` and `*.yaml` files in the repository's `.github/workflows/` on the
    /// default branch; empty when there is no such directory.
    fn workflow_files(&self, _repo: &RepoName) -> Result<Vec<String>> {
        Err(not_supported())
    }

    /// Tag of the latest published, non-prerelease release (spec §12.3).
    fn latest_release(&self, _repo: &RepoName) -> Result<Option<String>> {
        Err(not_supported())
    }

    /// The files on the default branch whose path `wanted` accepts.
    fn files(&self, _repo: &RepoName, _wanted: &dyn Fn(&str) -> bool) -> Result<Snapshot> {
        Err(not_supported())
    }

    /// The most recent published, non-prerelease releases, at most 100.
    fn releases(&self, _repo: &RepoName) -> Result<Option<Vec<Release>>> {
        Err(not_supported())
    }

    /// SHA of the head commit of `branch`; `None` when there is no such branch.
    fn branch_commit(&self, _repo: &RepoName, _branch: &str) -> Result<Option<String>> {
        Err(not_supported())
    }

    /// SHA of the commit `tag` points to, annotated tags peeled.
    fn tag_commit(&self, _repo: &RepoName, _tag: &str) -> Result<Option<String>> {
        Err(not_supported())
    }

    /// Open pull requests of `repo`.
    fn open_pulls(&self, _repo: &RepoName) -> Result<Vec<OpenPull>> {
        Err(not_supported())
    }

    /// Descriptions of the pull requests that someone other than this identity closed without a
    /// merge and whose head branch starts with `prefix`, forks' left out.
    fn declined_pulls(&self, _repo: &RepoName, _prefix: &str) -> Result<Vec<String>> {
        Err(not_supported())
    }

    /// The head of `branch`; `None` when there is no such branch.
    fn branch(&self, _repo: &RepoName, _branch: &str) -> Result<Option<BranchHead>> {
        Err(not_supported())
    }

    /// Whether the pull request can only be merged after its branch is made again from its base: it
    /// has a conflict, or it lacks commits of the base where the branch rules require them. `None`
    /// while the forge is still working that out.
    fn needs_rebuild(&self, _repo: &RepoName, _number: u64) -> Result<Option<bool>> {
        Err(not_supported())
    }

    /// Create or replace a branch. Fails, with the branch untouched, when its head is not the
    /// expected one at that moment.
    fn write_branch(&self, _repo: &RepoName, _write: &BranchWrite<'_>) -> Result<()> {
        Err(not_supported())
    }

    /// Delete `branch`, which closes its pull request. Fails, with the branch untouched, when its head is not `expected` at that
    /// moment.
    fn delete_branch(&self, _repo: &RepoName, _branch: &str, _expected: &str) -> Result<()> {
        Err(not_supported())
    }

    /// Open a pull request from `branch` to the default branch; its web page.
    fn create_pull(
        &self,
        _repo: &RepoName,
        _branch: &str,
        _title: &str,
        _body: &str,
    ) -> Result<String> {
        Err(not_supported())
    }

    /// Replace title and description.
    fn edit_pull(&self, _repo: &RepoName, _number: u64, _title: &str, _body: &str) -> Result<()> {
        Err(not_supported())
    }

    /// What decides whether pull request `number` may be merged.
    fn merge_state(&self, _repo: &RepoName, _number: u64) -> Result<Option<MergeState>> {
        Err(not_supported())
    }

    /// Approve pull request `number` and merge it. Fails, with nothing merged, when its head is not
    /// `commit` at that moment. The approval stays when only the merge fails.
    fn approve_and_merge(&self, _repo: &RepoName, _number: u64, _commit: &str) -> Result<()> {
        Err(not_supported())
    }

    /// Repositories of the scope entries with their state, for the dashboard (spec §13.1):
    /// `owner/repo` names one repository, `owner/*` all but archived ones and forks. Entries may
    /// overlap, and so may the answer.
    fn overview(&self, _scope: &[String]) -> Result<Overview> {
        Err(not_supported())
    }
}

/// The adoption, dashboard and dependency methods have default bodies so adapters without them still compile.
fn not_supported() -> ForgeError {
    ForgeError::Other(anyhow!("not supported"))
}
