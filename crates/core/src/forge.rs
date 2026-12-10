//! The `Forge` seam: every call pult makes to a forge goes through this trait (docs/architecture.md
//! §3). v1 implements it for GitHub in `pult-forge-github`; tests use a fake.

use std::time::Duration;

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
}
