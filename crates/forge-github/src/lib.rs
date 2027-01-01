//! GitHub forge adapter for pult: the `Forge` trait over the GitHub REST API with blocking `ureq`.

mod adoption;
mod app;
mod bot;
mod client;
mod merge;
mod notifications;
mod overview;
mod pulls;
mod repos;
mod runs;

use pult_core::domain::{Permission, PullFacts, RepoName, Team, Thread, ThreadId, WorkflowRun};
use pult_core::forge::{
    BranchHead, BranchWrite, Forge, MergeState, OpenPull, Overview, Poll, PollCursor, Release,
    Repository, Result, Snapshot,
};

use crate::app::App;
use crate::client::{Auth, Client};

/// One GitHub connection authenticated with a token or as a GitHub App.
pub struct GitHub {
    client: Client,
}

impl GitHub {
    /// A connection to the REST API at `api_url` (`https://api.github.com`, or a GitHub
    /// Enterprise `https://host/api/v3`) authenticated with `token`.
    pub fn new(api_url: &str, token: &str) -> Self {
        Self {
            client: Client::new(api_url, Auth::Token(token.to_owned())),
        }
    }

    /// A connection as the GitHub App `id` (its client ID or App ID) with its private key in PEM
    /// form. It reaches repositories only: GitHub keeps notifications, the current user and their
    /// repository list for user tokens.
    pub fn with_app(api_url: &str, id: &str, private_key: &str) -> Result<Self> {
        let app = App::new(id, private_key)?;
        Ok(Self {
            client: Client::new(api_url, Auth::App(app, Default::default())),
        })
    }
}

impl Forge for GitHub {
    fn poll_notifications(&self, cursor: &PollCursor) -> Result<Poll> {
        notifications::poll(&self.client, cursor)
    }

    fn current_user(&self) -> Result<String> {
        repos::current_user(&self.client)
    }

    fn current_teams(&self) -> Result<Vec<Team>> {
        repos::current_teams(&self.client)
    }

    fn pull(&self, repo: &RepoName, number: u64) -> Result<Option<PullFacts>> {
        pulls::pull(&self.client, repo, number)
    }

    fn mark_read(&self, thread: &ThreadId) -> Result<()> {
        self.client
            .patch(&format!("/notifications/threads/{}", thread.0))
    }

    fn mark_done(&self, thread: &ThreadId) -> Result<()> {
        self.client
            .delete(&format!("/notifications/threads/{}", thread.0))
    }

    fn failed_workflow_run(&self, thread: &Thread) -> Result<Option<WorkflowRun>> {
        runs::failed_run(&self.client, thread)
    }

    fn codeowners(&self, repo: &RepoName) -> Result<Option<String>> {
        repos::codeowners(&self.client, repo)
    }

    fn permission(&self, repo: &RepoName) -> Result<Option<Permission>> {
        repos::permission(&self.client, repo)
    }

    fn repositories(&self, owner: &str) -> Result<Vec<Repository>> {
        adoption::repositories(&self.client, owner)
    }

    fn repository(&self, repo: &RepoName) -> Result<Option<Repository>> {
        adoption::repository_named(&self.client, repo)
    }

    fn workflow_files(&self, repo: &RepoName) -> Result<Vec<String>> {
        adoption::workflow_files(&self.client, repo)
    }

    fn latest_release(&self, repo: &RepoName) -> Result<Option<String>> {
        adoption::latest_release(&self.client, repo)
    }

    fn files(&self, repo: &RepoName, wanted: &dyn Fn(&str) -> bool) -> Result<Snapshot> {
        adoption::files(&self.client, repo, wanted)
    }

    fn releases(&self, repo: &RepoName) -> Result<Option<Vec<Release>>> {
        adoption::releases(&self.client, repo)
    }

    fn branch_commit(&self, repo: &RepoName, branch: &str) -> Result<Option<String>> {
        bot::branch_commit(&self.client, repo, branch)
    }

    fn tag_commit(&self, repo: &RepoName, tag: &str) -> Result<Option<String>> {
        adoption::tag_commit(&self.client, repo, tag)
    }

    fn open_pulls(&self, repo: &RepoName) -> Result<Vec<OpenPull>> {
        adoption::open_pulls(&self.client, repo)
    }

    fn declined_pulls(&self, repo: &RepoName, prefix: &str) -> Result<Vec<String>> {
        bot::declined_pulls(&self.client, repo, prefix)
    }

    fn branch(&self, repo: &RepoName, branch: &str) -> Result<Option<BranchHead>> {
        bot::branch(&self.client, repo, branch)
    }

    fn needs_rebuild(&self, repo: &RepoName, number: u64) -> Result<Option<bool>> {
        bot::needs_rebuild(&self.client, repo, number)
    }

    fn write_branch(&self, repo: &RepoName, write: &BranchWrite<'_>) -> Result<()> {
        bot::write_branch(&self.client, repo, write)
    }

    fn delete_branch(&self, repo: &RepoName, branch: &str, expected: &str) -> Result<()> {
        bot::delete_branch(&self.client, repo, branch, expected)
    }

    fn create_pull(
        &self,
        repo: &RepoName,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String> {
        bot::create_pull(&self.client, repo, branch, title, body)
    }

    fn edit_pull(&self, repo: &RepoName, number: u64, title: &str, body: &str) -> Result<()> {
        bot::edit_pull(&self.client, repo, number, title, body)
    }

    fn merge_state(&self, repo: &RepoName, number: u64) -> Result<Option<MergeState>> {
        merge::merge_state(&self.client, repo, number)
    }

    fn approve_and_merge(&self, repo: &RepoName, number: u64, commit: &str) -> Result<()> {
        merge::approve_and_merge(&self.client, repo, number, commit)
    }

    fn overview(&self, scope: &[String]) -> Result<Overview> {
        overview::overview(&self.client, scope)
    }
}
