//! Approve and merge bot pull requests from the dashboard (docs/spec.md §13.5).

use std::fmt;
use std::str::FromStr;

use anyhow::{Result, bail, ensure};
use jiff::Timestamp;

use crate::api::ForgeProvider;
use crate::dashboard::PullKind;
use crate::domain::{ConnectionId, RepoName};
use crate::forge::{Checks, PullOverview};
use crate::store::{MergeRow, Store};

/// A pull request at the commit the page showed. As text, `<connection>/<owner>/<repo>/<number>/<commit>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// Connection of the repository.
    pub connection: ConnectionId,
    /// `owner/name`.
    pub repo: RepoName,
    /// Pull request number.
    pub number: u64,
    /// SHA of the head commit.
    pub commit: String,
}

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            connection,
            repo,
            number,
            commit,
        } = self;
        write!(f, "{}/{}/{number}/{commit}", connection.0, repo.0)
    }
}

impl FromStr for Shown {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        // From the right: a connection id may hold a slash.
        let parts: Vec<&str> = s.rsplitn(5, '/').collect();
        let [commit, number, name, owner, connection] = parts[..] else {
            bail!("{s:?} does not name a pull request");
        };
        Ok(Self {
            connection: ConnectionId(connection.to_owned()),
            repo: RepoName(format!("{owner}/{name}")),
            number: number.parse()?,
            commit: commit.to_owned(),
        })
    }
}

/// Whether the page offers to merge `pull`: a ready update or release whose checks pass and that its
/// repository would take. No checks at all is not a pass.
pub fn offered(pull: &PullOverview) -> bool {
    PullKind::of(pull) != PullKind::Other
        && !pull.draft
        && pull.checks == Some(Checks::Passing)
        && !pull.behind
        && !pull.head.is_empty()
}

/// The stored pull request, while the page would still offer it at that commit.
pub fn find(store: &Store, shown: &Shown) -> Result<Option<PullOverview>> {
    let rows = store.repositories(&shown.connection)?;
    let row = rows.into_iter().find(|r| r.name == shown.repo);
    Ok(row
        .into_iter()
        .flat_map(|r| r.pulls)
        .find(|p| p.number == shown.number && p.head == shown.commit && offered(p)))
}

/// Merge what `user` confirmed and record the attempt. `forges` hands out the identities that may
/// write. The row says how it went, whatever failed: a merge cannot be taken back, so an error of the
/// store must not hide it.
pub fn merge(store: &Store, forges: &dyn ForgeProvider, shown: &Shown, user: &str) -> MergeRow {
    let (title, result) = match find(store, shown) {
        Ok(Some(pull)) => (pull.title, merge_one(forges, shown)),
        Ok(None) => (
            String::new(),
            Err(anyhow::anyhow!(
                "it changed since the page was loaded; look at it again"
            )),
        ),
        Err(e) => (String::new(), Err(e)),
    };
    let mut row = MergeRow {
        at: Timestamp::now(),
        connection: shown.connection.clone(),
        repo: shown.repo.clone(),
        number: shown.number,
        title,
        head: shown.commit.clone(),
        user: user.to_owned(),
        result: match &result {
            Ok(()) => "ok".to_owned(),
            Err(e) => format!("{e:#}"),
        },
    };
    if let Err(e) = store.record_merge(&row) {
        row.result += &format!("; recording it failed: {e:#}");
    }
    if result.is_ok()
        && let Err(e) = store.remove_pull(&shown.connection, &shown.repo, shown.number)
    {
        row.result += &format!("; the page shows it until the next refresh: {e:#}");
    }
    row
}

/// The stored row can be a refresh old, so the forge is asked again before anything is written.
fn merge_one(forges: &dyn ForgeProvider, shown: &Shown) -> Result<()> {
    let forge = forges.forge(&shown.connection)?;
    let Some(state) = forge.merge_state(&shown.repo, shown.number)? else {
        bail!("the forge does not show it to the App that merges");
    };
    ensure!(state.open, "it is no longer open");
    ensure!(
        state.pull.head == shown.commit,
        "it has new commits; look at it again"
    );
    ensure!(state.by_bot, "a person opened it");
    ensure!(state.conflict != Some(true), "it has a conflict");
    ensure!(
        !state.pull.behind,
        "its branch is behind its base, and the repository requires it to be up to date"
    );
    ensure!(
        offered(&state.pull),
        "it is a draft or its checks do not pass"
    );
    Ok(forge.approve_and_merge(&shown.repo, shown.number, &shown.commit)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dashboard::Row;
    use crate::forge::{ForgeError, MergeState};
    use crate::testing::{Call, FakeForge};

    fn pull(number: u64) -> PullOverview {
        PullOverview {
            number,
            title: format!("Update {number}"),
            url: format!("https://github.com/example/app/pull/{number}"),
            branch: format!("renovate/{number}"),
            fork: false,
            draft: false,
            checks: Some(Checks::Passing),
            head: format!("c{number}"),
            behind: false,
        }
    }

    fn state(number: u64) -> MergeState {
        MergeState {
            pull: pull(number),
            open: true,
            by_bot: true,
            conflict: Some(false),
        }
    }

    fn shown(number: u64) -> Shown {
        format!("gh/example/app/{number}/c{number}")
            .parse()
            .unwrap()
    }

    fn repo() -> RepoName {
        RepoName("example/app".into())
    }

    /// A store and a forge that both know pull requests 1 to 3 in the same state.
    fn setup() -> (Store, FakeForge) {
        let store = Store::open_in_memory().unwrap();
        let row = Row {
            name: repo(),
            url: String::new(),
            private: false,
            checks: None,
            last_human_commit: None,
            searched_back_to: None,
            latest_release: None,
            pulls: (1..=3).map(pull).collect(),
            libraries: Vec::new(),
        };
        store
            .replace_repositories(&shown(1).connection, &[row], &[], Timestamp::now())
            .unwrap();
        let mut forge = FakeForge::default();
        forge.merge_states = (1..=3).map(|n| ((repo(), n), state(n))).collect();
        (store, forge)
    }

    fn merged(forge: &FakeForge) -> Vec<u64> {
        let number = |c| match c {
            Call::ApproveAndMerge(_, n, commit) => {
                assert_eq!(commit, format!("c{n}"));
                Some(n)
            }
            _ => None,
        };
        forge.calls().into_iter().filter_map(number).collect()
    }

    #[test]
    fn a_shown_pull_request_survives_the_form() {
        let odd = Shown {
            connection: ConnectionId("a/b".into()),
            ..shown(1)
        };
        for s in [shown(1), odd] {
            assert_eq!(s.to_string().parse::<Shown>().unwrap(), s);
        }
        for bad in ["", "example/app/1/c1", "gh/example/app/x/c1"] {
            assert!(bad.parse::<Shown>().is_err(), "{bad}");
        }
    }

    #[test]
    fn offers_only_ready_green_bot_pull_requests() {
        let with = |f: &dyn Fn(&mut PullOverview)| {
            let mut p = pull(1);
            f(&mut p);
            offered(&p)
        };
        assert!(with(&|_| {}));
        assert!(with(&|p| p.branch = "release-please--branches--main".into()));
        assert!(!with(&|p| p.branch = "fix".into()));
        assert!(!with(&|p| p.fork = true));
        assert!(!with(&|p| p.draft = true));
        assert!(!with(&|p| p.checks = None));
        assert!(!with(&|p| p.checks = Some(Checks::Pending)));
        assert!(!with(&|p| p.checks = Some(Checks::Failing)));
        assert!(!with(&|p| p.behind = true));
        assert!(!with(&|p| p.head.clear()), "stored by an older pult");
    }

    #[test]
    fn records_each_attempt_and_drops_what_was_merged() {
        let (store, forge) = setup();
        forge.fail(
            Call::ApproveAndMerge(repo(), 1, "c1".into()),
            ForgeError::Other(anyhow::anyhow!("blocked")),
        );
        let rows = [1, 2].map(|n| merge(&store, &forge, &shown(n), "alice"));
        let results: Vec<_> = rows.iter().map(|r| r.result.as_str()).collect();
        assert_eq!(results, ["blocked", "ok"]);
        assert_eq!(store.merges(None).unwrap(), rows);
        assert_eq!(
            (rows[1].user.as_str(), rows[1].title.as_str()),
            ("alice", "Update 2")
        );

        // The merged one is gone from the page, the other one stays.
        let left: Vec<u64> = store.repositories(&shown(1).connection).unwrap()[0]
            .pulls
            .iter()
            .map(|p| p.number)
            .collect();
        assert_eq!(left, [1, 3]);
    }

    #[test]
    fn a_broken_store_is_a_failed_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        rusqlite::Connection::open(dir.path().join("pult.db"))
            .unwrap()
            .execute(
                "INSERT INTO repositories (connection, name, data) VALUES ('gh', 'example/app', '{')",
                [],
            )
            .unwrap();
        let forge = FakeForge::default();
        let row = merge(&store, &forge, &shown(1), "alice");
        assert!(
            row.result.contains("reading repositories"),
            "{}",
            row.result
        );
        assert_eq!(store.merges(None).unwrap(), [row]);
        assert_eq!(forge.calls(), []);
    }

    #[test]
    fn merges_nothing_the_page_does_not_offer() {
        let (store, forge) = setup();
        let unknown = [
            "gh/example/app/1/other",
            "gh/example/app/9/c9",
            "gh/example/other/1/c1",
            "other/example/app/1/c1",
        ]
        .map(|s| s.parse().unwrap());
        for shown in unknown {
            let row = merge(&store, &forge, &shown, "alice");
            assert!(row.result.contains("changed since"), "{}", row.result);
        }
        assert_eq!(forge.calls(), [], "the forge is not even asked");
    }

    #[test]
    fn asks_the_forge_again_before_it_merges() {
        type Change = fn(&mut MergeState);
        let cases: [(Change, &str); 7] = [
            (|s| s.open = false, "no longer open"),
            (|s| s.pull.head = "pushed".into(), "new commits"),
            (|s| s.by_bot = false, "a person"),
            (|s| s.conflict = Some(true), "conflict"),
            (|s| s.pull.behind = true, "behind its base"),
            (|s| s.pull.checks = Some(Checks::Failing), "checks"),
            (|s| s.pull.draft = true, "draft"),
        ];
        for (change, why) in cases {
            let (store, mut forge) = setup();
            change(forge.merge_states.get_mut(&(repo(), 1)).unwrap());
            let row = merge(&store, &forge, &shown(1), "alice");
            assert!(row.result.contains(why), "{}", row.result);
            assert_eq!(merged(&forge), [0; 0], "{why}");
        }
        let (store, mut forge) = setup();
        forge.merge_states.get_mut(&(repo(), 1)).unwrap().conflict = None;
        merge(&store, &forge, &shown(1), "alice");
        assert_eq!(merged(&forge), [1], "GitHub refuses a conflict itself");
    }
}
