//! Forge-neutral domain types: the mirror of forge entities the rules need (docs/spec.md §3) and
//! the triage vocabulary (tiers and actions, §4.4). Forge adapters produce these types; the store,
//! the rules and the hosts consume them.

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// Name of a configured connection: the `<name>` of `[connections.<name>]` in `pult.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConnectionId(pub String);

/// A notification thread id as the forge assigns it; unique within one connection.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThreadId(pub String);

/// A repository as `owner/name`, spelled as the forge returns it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepoName(pub String);

impl RepoName {
    /// The part before the first `/`; the whole name if there is none.
    pub fn owner(&self) -> &str {
        self.0.split_once('/').map_or(&self.0, |(owner, _)| owner)
    }
}

/// What a notification thread is about. Serialized as the GitHub subject type (`PullRequest`,
/// `CheckSuite`, …), which is also the value of the CEL variable `kind`; other forges map their
/// subject types onto these names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum SubjectKind {
    /// A pull request (a merge request on other forges).
    PullRequest,
    /// An issue.
    Issue,
    /// A published release.
    Release,
    /// A CI run: on GitHub, a failed or fixed workflow run.
    CheckSuite,
    /// A discussion.
    Discussion,
    /// A commit comment.
    Commit,
    /// Any other subject type, kept verbatim so rules can still match it.
    Other(String),
}

impl SubjectKind {
    /// The subject type name, as rules see it in `kind`.
    pub fn as_str(&self) -> &str {
        match self {
            Self::PullRequest => "PullRequest",
            Self::Issue => "Issue",
            Self::Release => "Release",
            Self::CheckSuite => "CheckSuite",
            Self::Discussion => "Discussion",
            Self::Commit => "Commit",
            Self::Other(kind) => kind,
        }
    }
}

impl From<String> for SubjectKind {
    fn from(kind: String) -> Self {
        match kind.as_str() {
            "PullRequest" => Self::PullRequest,
            "Issue" => Self::Issue,
            "Release" => Self::Release,
            "CheckSuite" => Self::CheckSuite,
            "Discussion" => Self::Discussion,
            "Commit" => Self::Commit,
            _ => Self::Other(kind),
        }
    }
}

impl From<SubjectKind> for String {
    fn from(kind: SubjectKind) -> Self {
        match kind {
            SubjectKind::Other(kind) => kind,
            known => known.as_str().to_owned(),
        }
    }
}

impl fmt::Display for SubjectKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One notification thread as the forge reports it (spec §3.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    /// Forge thread id.
    pub id: ThreadId,
    /// Repository the thread belongs to.
    pub repo: RepoName,
    /// What the thread is about.
    pub kind: SubjectKind,
    /// Subject title.
    pub title: String,
    /// Number of the pull request or issue behind the thread, when there is one.
    pub number: Option<u64>,
    /// Why the forge notified, in GitHub's vocabulary (`review_requested`, `mention`,
    /// `ci_activity`, …); other forges map onto it. The CEL variable `reason`.
    pub reason: String,
    /// Unread on the forge.
    pub unread: bool,
    /// Last activity on the thread; a newer value than the stored one is a thread update (§5.4).
    pub updated_at: Timestamp,
    /// Best web link the forge can give without extra calls: the PR or issue page, otherwise
    /// the repository page, or for CI threads the repository's workflow runs page (§6.6).
    pub web_url: String,
}

/// An account that authored something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    /// Login name.
    pub login: String,
    /// The forge itself marks the account as a bot (GitHub user type `Bot`). Login-suffix
    /// matching from `bot_suffixes` happens in the rules, not here.
    pub bot: bool,
}

/// Lifecycle state of a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullState {
    /// Open, draft or not.
    Open,
    /// Merged.
    Merged,
    /// Closed without merging.
    Closed,
}

impl PullState {
    /// The value of the CEL variable `state`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }
}

impl FromStr for PullState {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::Open, Self::Merged, Self::Closed]
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| ParseError {
                what: "pull request state",
                value: s.to_owned(),
            })
    }
}

/// The pull request facts behind a `PullRequest` thread, used to enrich rule inputs (§3.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullFacts {
    /// Pull request number.
    pub number: u64,
    /// Author of the pull request.
    pub author: Actor,
    /// Open, merged or closed.
    pub state: PullState,
    /// Marked as draft.
    pub draft: bool,
    /// Logins asked for review by name whose review is still pending.
    pub requested_reviewers: Vec<String>,
    /// Slugs of teams whose review is still pending; a team drops out once it has reviewed.
    pub requested_teams: Vec<String>,
    /// Web page of the pull request.
    pub web_url: String,
}

/// A failed CI workflow run, looked up for a `CheckSuite` thread so links reach the run (§6.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRun {
    /// Forge run id.
    pub id: u64,
    /// Workflow name.
    pub name: String,
    /// Branch the run ran on.
    pub branch: String,
    /// Web page of the run.
    pub web_url: String,
    /// Last update of the run.
    pub updated_at: Timestamp,
}

/// A team the current user belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Team {
    /// Organisation login.
    pub org: String,
    /// Team slug within the organisation.
    pub slug: String,
}

/// The current user's permission on a repository, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    /// Read only.
    Read,
    /// Triage issues and pull requests.
    Triage,
    /// Push.
    Write,
    /// Manage the repository without admin rights.
    Maintain,
    /// Full admin.
    Admin,
}

/// How much attention a thread deserves; the verdict of a rule (§4.4). Ordered by urgency, so
/// sorting by tier puts `notify` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tier {
    /// Needs me now; pushed through `notify_command`.
    Notify,
    /// Worth a look later.
    Digest,
    /// Seen at a glance; marked read.
    List,
    /// Only when I go looking; marked done.
    OnDemand,
    /// Resolved without me; marked done.
    Clear,
}

impl Tier {
    /// The name used in config, output and `--tier`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Notify => "notify",
            Self::Digest => "digest",
            Self::List => "list",
            Self::OnDemand => "on-demand",
            Self::Clear => "clear",
        }
    }

    /// The action a rule of this tier proposes unless it sets its own `action` (§4.4).
    pub fn default_action(self) -> Action {
        match self {
            Self::Notify | Self::Digest => Action::Keep,
            Self::List => Action::Read,
            Self::OnDemand | Self::Clear => Action::Done,
        }
    }
}

impl FromStr for Tier {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [
            Self::Notify,
            Self::Digest,
            Self::List,
            Self::OnDemand,
            Self::Clear,
        ]
        .into_iter()
        .find(|t| t.as_str() == s)
        .ok_or_else(|| ParseError {
            what: "tier",
            value: s.to_owned(),
        })
    }
}

/// What to do with a thread on the forge (§4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Leave the thread as it is; no forge write.
    Keep,
    /// Mark the thread read; it stays in the forge inbox.
    Read,
    /// Mark the thread done; it leaves the forge inbox until new activity.
    Done,
}

impl Action {
    /// The name used in config, output and prompt commands.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Read => "read",
            Self::Done => "done",
        }
    }
}

impl FromStr for Action {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::Keep, Self::Read, Self::Done]
            .into_iter()
            .find(|a| a.as_str() == s)
            .ok_or_else(|| ParseError {
                what: "action",
                value: s.to_owned(),
            })
    }
}

/// An unknown tier or action name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {what} {value:?}")]
pub struct ParseError {
    what: &'static str,
    value: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_serde() {
        for tier in ["notify", "digest", "list", "on-demand", "clear"] {
            let parsed: Tier = tier.parse().unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), tier);
        }
        for action in ["keep", "read", "done"] {
            let parsed: Action = action.parse().unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), action);
        }
        assert!("ondemand".parse::<Tier>().is_err());
    }

    #[test]
    fn subject_kind_keeps_unknown_names() {
        assert_eq!(
            SubjectKind::from("CheckSuite".to_owned()),
            SubjectKind::CheckSuite
        );
        let other = SubjectKind::from("RepositoryVulnerabilityAlert".to_owned());
        assert_eq!(other.as_str(), "RepositoryVulnerabilityAlert");
        assert_eq!(String::from(other), "RepositoryVulnerabilityAlert");
    }

    #[test]
    fn repo_owner() {
        assert_eq!(RepoName("octo-org/api".into()).owner(), "octo-org");
    }
}
