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
    BranchHead, BranchWrite, Forge, ForgeError, MergeState, OpenPull, Overview, Poll, PollCursor,
    Release, RepoFile, Repository, Result, Snapshot,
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
    DeclinedPulls(RepoName),
    Branch(RepoName, String),
    NeedsRebuild(RepoName, u64),
    WriteBranch(RepoName, String),
    DeleteBranch(RepoName, String),
    CreatePull(RepoName, String),
    EditPull(RepoName, u64),
    Releases(RepoName),
    TagCommit(RepoName, String),
    BranchCommit(RepoName, String),
    OpenPulls(RepoName),
    Overview(Vec<String>),
    MergeState(RepoName, u64),
    ApproveAndMerge(RepoName, u64, String),
}

/// A pull request [`FakeForge`] was asked to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePull {
    pub repo: RepoName,
    pub branch: String,
    pub title: String,
    pub body: String,
    pub open: bool,
    pub merged: bool,
    /// pult closed it, by deleting its branch.
    pub closed_by_pult: bool,
    pub needs_rebuild: Option<bool>,
}

/// What [`FakeForge`] was asked to write; tests change it to play the other side.
#[derive(Debug, Default)]
pub struct Written {
    /// Pull request `n` is at `n - 1`.
    pub pulls: Vec<FakePull>,
    /// Files of the head commit, and the head.
    pub branches: HashMap<(RepoName, String), (Vec<RepoFile>, BranchHead)>,
    /// Someone pushes to a branch right before the next write to it.
    pub race: bool,
}

impl Written {
    /// Someone else pushes to `branch`.
    pub fn push(&mut self, repo: &RepoName, branch: &str) {
        let head = BranchHead {
            commit: "theirs".to_owned(),
            own: false,
        };
        let key = (repo.clone(), branch.to_owned());
        self.branches.insert(key, (Vec::new(), head));
    }

    /// The atomic check of a real forge.
    fn check(&mut self, repo: &RepoName, branch: &str, expected: Option<&str>) -> Result<()> {
        if std::mem::take(&mut self.race) {
            self.push(repo, branch);
        }
        let head = self.branches.get(&(repo.clone(), branch.to_owned()));
        match head.map(|(_, h)| h.commit.as_str()) == expected {
            true => Ok(()),
            false => Err(ForgeError::Other(anyhow::anyhow!("the branch has moved"))),
        }
    }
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
    /// `branch_commit`, by repository and branch.
    pub heads: HashMap<(RepoName, String), String>,
    /// `tag_commit`, by repository and tag.
    pub tags: HashMap<(RepoName, String), String>,
    /// `open_pulls`, by repository.
    pub open_pulls: HashMap<RepoName, Vec<OpenPull>>,
    /// `overview`, by scope entry.
    pub overviews: HashMap<String, Overview>,
    /// `merge_state`, by repository and number.
    pub merge_states: HashMap<(RepoName, u64), MergeState>,
    /// The dependency bot's branches and pull requests.
    pub written: Mutex<Written>,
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

    fn files(&self, repo: &RepoName, wanted: &dyn Fn(&str) -> bool) -> Result<Snapshot> {
        self.record(Call::Files(repo.clone()))?;
        let mut files = self.files.get(repo).cloned().unwrap_or_default();
        files.retain(|f| wanted(&f.path));
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let commit = "head".to_owned();
        Ok(Snapshot { commit, files })
    }

    fn declined_pulls(&self, repo: &RepoName, prefix: &str) -> Result<Vec<String>> {
        self.record(Call::DeclinedPulls(repo.clone()))?;
        let written = self.written.lock().unwrap();
        let declined = written
            .pulls
            .iter()
            .filter(|p| p.repo == *repo && p.branch.starts_with(prefix))
            .filter(|p| !p.open && !p.merged && !p.closed_by_pult);
        Ok(declined.map(|p| p.body.clone()).collect())
    }

    fn branch(&self, repo: &RepoName, branch: &str) -> Result<Option<BranchHead>> {
        self.record(Call::Branch(repo.clone(), branch.to_owned()))?;
        let key = (repo.clone(), branch.to_owned());
        let written = self.written.lock().unwrap();
        Ok(written.branches.get(&key).map(|(_, head)| head.clone()))
    }

    fn needs_rebuild(&self, repo: &RepoName, number: u64) -> Result<Option<bool>> {
        self.record(Call::NeedsRebuild(repo.clone(), number))?;
        Ok(self.written.lock().unwrap().pulls[number as usize - 1].needs_rebuild)
    }

    fn write_branch(&self, repo: &RepoName, write: &BranchWrite<'_>) -> Result<()> {
        self.record(Call::WriteBranch(repo.clone(), write.branch.to_owned()))?;
        assert_eq!(write.base, "head", "the commit the plan was made from");
        let mut written = self.written.lock().unwrap();
        written.check(repo, write.branch, write.expected)?;
        let head = BranchHead {
            commit: format!("own-{}", self.calls.lock().unwrap().len()),
            own: true,
        };
        let key = (repo.clone(), write.branch.to_owned());
        written.branches.insert(key, (write.files.to_vec(), head));
        for p in &mut written.pulls {
            if p.repo == *repo && p.branch == write.branch {
                p.needs_rebuild = Some(false);
            }
        }
        Ok(())
    }

    fn delete_branch(&self, repo: &RepoName, branch: &str, expected: &str) -> Result<()> {
        self.record(Call::DeleteBranch(repo.clone(), branch.to_owned()))?;
        let mut written = self.written.lock().unwrap();
        written.check(repo, branch, Some(expected))?;
        written.branches.remove(&(repo.clone(), branch.to_owned()));
        // As GitHub does.
        for p in &mut written.pulls {
            if p.open && p.repo == *repo && p.branch == branch {
                p.open = false;
                p.closed_by_pult = true;
            }
        }
        Ok(())
    }

    fn create_pull(
        &self,
        repo: &RepoName,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String> {
        self.record(Call::CreatePull(repo.clone(), branch.to_owned()))?;
        let mut written = self.written.lock().unwrap();
        written.pulls.push(FakePull {
            repo: repo.clone(),
            branch: branch.to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
            open: true,
            merged: false,
            closed_by_pult: false,
            needs_rebuild: Some(false),
        });
        Ok(format!("https://example.test/{}", written.pulls.len()))
    }

    fn edit_pull(&self, repo: &RepoName, number: u64, title: &str, body: &str) -> Result<()> {
        self.record(Call::EditPull(repo.clone(), number))?;
        let pull = &mut self.written.lock().unwrap().pulls[number as usize - 1];
        pull.title = title.to_owned();
        pull.body = body.to_owned();
        Ok(())
    }

    fn releases(&self, repo: &RepoName) -> Result<Option<Vec<Release>>> {
        self.record(Call::Releases(repo.clone()))?;
        let mut releases = self.all_releases.get(repo).cloned();
        if let Some(releases) = &mut releases {
            releases.truncate(100);
        }
        Ok(releases)
    }

    fn branch_commit(&self, repo: &RepoName, branch: &str) -> Result<Option<String>> {
        self.record(Call::BranchCommit(repo.clone(), branch.to_owned()))?;
        Ok(self.heads.get(&(repo.clone(), branch.to_owned())).cloned())
    }

    fn tag_commit(&self, repo: &RepoName, tag: &str) -> Result<Option<String>> {
        self.record(Call::TagCommit(repo.clone(), tag.to_owned()))?;
        Ok(self.tags.get(&(repo.clone(), tag.to_owned())).cloned())
    }

    fn open_pulls(&self, repo: &RepoName) -> Result<Vec<OpenPull>> {
        self.record(Call::OpenPulls(repo.clone()))?;
        let mut pulls = self.open_pulls.get(repo).cloned().unwrap_or_default();
        let written = self.written.lock().unwrap();
        for (i, p) in written.pulls.iter().enumerate() {
            if p.open && p.repo == *repo {
                pulls.push(OpenPull {
                    number: i as u64 + 1,
                    title: p.title.clone(),
                    url: format!("https://example.test/{}", i + 1),
                    branch: p.branch.clone(),
                    head_repo: Some(repo.clone()),
                    author: "pult[bot]".to_owned(),
                    body: p.body.clone(),
                });
            }
        }
        Ok(pulls)
    }

    fn merge_state(&self, repo: &RepoName, number: u64) -> Result<Option<MergeState>> {
        self.record(Call::MergeState(repo.clone(), number))?;
        Ok(self.merge_states.get(&(repo.clone(), number)).cloned())
    }

    fn approve_and_merge(&self, repo: &RepoName, number: u64, commit: &str) -> Result<()> {
        self.record(Call::ApproveAndMerge(
            repo.clone(),
            number,
            commit.to_owned(),
        ))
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
