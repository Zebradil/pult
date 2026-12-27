//! Test doubles for crates built on pult-core (docs/architecture.md §7). Behind the `testing`
//! feature; core's own tests always have it.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use crate::api::ForgeProvider;
use crate::domain::{
    ConnectionId, Permission, PullFacts, RepoName, SubjectKind, Team, Thread, ThreadId, WorkflowRun,
};
use crate::forge::{
    Forge, ForgeError, OpenPull, Overview, Poll, PollCursor, Release, RepoFile, Repository, Result,
};

/// One call to [`FakeForge`], with its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    PollNotifications(PollCursor),
    CurrentUser,
    CurrentTeams,
    Pull(RepoName, u64),
    MarkRead(ThreadId),
    MarkDone(ThreadId),
    FailedWorkflowRun(ThreadId),
    Codeowners(RepoName),
    Permission(RepoName),
    Repositories(String),
    Repository(RepoName),
    WorkflowFiles(RepoName),
    LatestRelease(RepoName),
    Files(RepoName),
    Releases(RepoName),
    TagCommit(RepoName, String),
    OpenPulls(RepoName),
    Overview(Vec<String>),
}

/// A `Forge` over canned data that logs every call. Set the public fields before use; script
/// polls with [`FakeForge::push_poll`] and errors with [`FakeForge::fail`]. It is also a
/// [`ForgeProvider`] that serves itself for every connection.
#[derive(Debug, Default)]
pub struct FakeForge {
    /// `current_user`.
    pub user: String,
    /// `current_teams`.
    pub teams: Vec<Team>,
    /// `pull`, by repository and number.
    pub pulls: HashMap<(RepoName, u64), PullFacts>,
    /// `failed_workflow_run`, by thread.
    pub runs: HashMap<ThreadId, WorkflowRun>,
    /// `codeowners`, by repository.
    pub codeowners: HashMap<RepoName, String>,
    /// `permission`, by repository.
    pub permissions: HashMap<RepoName, Permission>,
    /// `repositories` (filtered by owner) and `repository`.
    pub repositories: Vec<Repository>,
    /// `workflow_files`, by repository.
    pub workflows: HashMap<RepoName, Vec<String>>,
    /// `latest_release`, by repository.
    pub releases: HashMap<RepoName, String>,
    /// `files`, by repository; `wanted` filters them.
    pub files: HashMap<RepoName, Vec<RepoFile>>,
    /// `releases`, by repository.
    pub all_releases: HashMap<RepoName, Vec<Release>>,
    /// `tag_commit`, by repository and tag.
    pub tags: HashMap<(RepoName, String), String>,
    /// `open_pulls`, by repository.
    pub open_pulls: HashMap<RepoName, Vec<OpenPull>>,
    /// `overview`, by scope entry.
    pub overviews: HashMap<String, Overview>,
    polls: Mutex<VecDeque<Result<Poll>>>,
    failures: Mutex<Vec<(Call, ForgeError)>>,
    calls: Mutex<Vec<Call>>,
}

impl FakeForge {
    /// Queue the outcome of a later `poll_notifications`; with an empty queue, polls return
    /// `NotModified` with a 60 s interval.
    pub fn push_poll(&self, poll: Result<Poll>) {
        self.polls.lock().unwrap().push_back(poll);
    }

    /// Make the next call equal to `call` fail with `error`.
    pub fn fail(&self, call: Call, error: ForgeError) {
        self.failures.lock().unwrap().push((call, error));
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    /// The `mark_read` and `mark_done` calls so far, failed ones included.
    pub fn writes(&self) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|c| matches!(c, Call::MarkRead(_) | Call::MarkDone(_)))
            .collect()
    }

    fn record(&self, call: Call) -> Result<()> {
        self.calls.lock().unwrap().push(call.clone());
        let mut failures = self.failures.lock().unwrap();
        match failures.iter().position(|(c, _)| *c == call) {
            Some(i) => Err(failures.remove(i).1),
            None => Ok(()),
        }
    }
}

impl Forge for FakeForge {
    fn poll_notifications(&self, cursor: &PollCursor) -> Result<Poll> {
        self.record(Call::PollNotifications(cursor.clone()))?;
        self.polls
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(Poll::NotModified {
                poll_interval: Duration::from_secs(60),
            }))
    }

    fn current_user(&self) -> Result<String> {
        self.record(Call::CurrentUser)?;
        Ok(self.user.clone())
    }

    fn current_teams(&self) -> Result<Vec<Team>> {
        self.record(Call::CurrentTeams)?;
        Ok(self.teams.clone())
    }

    fn pull(&self, repo: &RepoName, number: u64) -> Result<Option<PullFacts>> {
        self.record(Call::Pull(repo.clone(), number))?;
        Ok(self.pulls.get(&(repo.clone(), number)).cloned())
    }

    fn mark_read(&self, thread: &ThreadId) -> Result<()> {
        self.record(Call::MarkRead(thread.clone()))
    }

    fn mark_done(&self, thread: &ThreadId) -> Result<()> {
        self.record(Call::MarkDone(thread.clone()))
    }

    fn failed_workflow_run(&self, thread: &Thread) -> Result<Option<WorkflowRun>> {
        self.record(Call::FailedWorkflowRun(thread.id.clone()))?;
        Ok(self.runs.get(&thread.id).cloned())
    }

    fn codeowners(&self, repo: &RepoName) -> Result<Option<String>> {
        self.record(Call::Codeowners(repo.clone()))?;
        Ok(self.codeowners.get(repo).cloned())
    }

    fn permission(&self, repo: &RepoName) -> Result<Option<Permission>> {
        self.record(Call::Permission(repo.clone()))?;
        Ok(self.permissions.get(repo).copied())
    }

    fn repositories(&self, owner: &str) -> Result<Vec<Repository>> {
        self.record(Call::Repositories(owner.to_owned()))?;
        let pattern = format!("{owner}/*");
        Ok(self
            .repositories
            .iter()
            .filter(|r| crate::owners::matches(&pattern, &r.name.0))
            .cloned()
            .collect())
    }

    fn repository(&self, repo: &RepoName) -> Result<Option<Repository>> {
        self.record(Call::Repository(repo.clone()))?;
        Ok(self.repositories.iter().find(|r| r.name == *repo).cloned())
    }

    fn workflow_files(&self, repo: &RepoName) -> Result<Vec<String>> {
        self.record(Call::WorkflowFiles(repo.clone()))?;
        Ok(self.workflows.get(repo).cloned().unwrap_or_default())
    }

    fn latest_release(&self, repo: &RepoName) -> Result<Option<String>> {
        self.record(Call::LatestRelease(repo.clone()))?;
        Ok(self.releases.get(repo).cloned())
    }

    fn files(&self, repo: &RepoName, wanted: &dyn Fn(&str) -> bool) -> Result<Vec<RepoFile>> {
        self.record(Call::Files(repo.clone()))?;
        let mut files = self.files.get(repo).cloned().unwrap_or_default();
        files.retain(|f| wanted(&f.path));
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    fn releases(&self, repo: &RepoName) -> Result<Option<Vec<Release>>> {
        self.record(Call::Releases(repo.clone()))?;
        let mut releases = self.all_releases.get(repo).cloned();
        if let Some(releases) = &mut releases {
            releases.truncate(100);
        }
        Ok(releases)
    }

    fn tag_commit(&self, repo: &RepoName, tag: &str) -> Result<Option<String>> {
        self.record(Call::TagCommit(repo.clone(), tag.to_owned()))?;
        Ok(self.tags.get(&(repo.clone(), tag.to_owned())).cloned())
    }

    fn open_pulls(&self, repo: &RepoName) -> Result<Vec<OpenPull>> {
        self.record(Call::OpenPulls(repo.clone()))?;
        Ok(self.open_pulls.get(repo).cloned().unwrap_or_default())
    }

    fn overview(&self, scope: &[String]) -> Result<Overview> {
        self.record(Call::Overview(scope.to_vec()))?;
        let mut all = Overview::default();
        for found in scope.iter().filter_map(|s| self.overviews.get(s)) {
            all.repositories.extend(found.repositories.clone());
            all.warnings.extend(found.warnings.clone());
        }
        Ok(all)
    }
}

impl ForgeProvider for FakeForge {
    fn forge(&self, _connection: &ConnectionId) -> anyhow::Result<&dyn Forge> {
        Ok(self)
    }
}

/// An unread `PullRequest` thread #1 in `example/repo`, updated 2026-12-10T09:00:00Z; adjust
/// fields with struct update syntax.
pub fn thread(id: &str) -> Thread {
    Thread {
        id: ThreadId(id.to_owned()),
        repo: RepoName("example/repo".to_owned()),
        kind: SubjectKind::PullRequest,
        title: format!("Thread {id}"),
        number: Some(1),
        reason: "review_requested".to_owned(),
        unread: true,
        updated_at: "2026-12-10T09:00:00Z".parse().expect("valid timestamp"),
        web_url: "https://github.com/example/repo/pull/1".to_owned(),
    }
}
