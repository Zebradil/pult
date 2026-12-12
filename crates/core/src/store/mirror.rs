//! The domain mirror: threads, pull request facts, workflow runs (spec §3.1–§3.3), retention
//! (§3.7) and the thread-update reset (§5.4).

use anyhow::{Context, Result};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{OptionalExtension, params};

use super::{Nanos, Store, ThreadKey, conversion, timestamp};
use crate::domain::{
    Action, Actor, ConnectionId, PullFacts, PullState, RepoName, SubjectKind, Thread, ThreadId,
    WorkflowRun,
};

/// What [`Store::upsert_thread`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadChange {
    /// Not mirrored before.
    New,
    /// A newer version: its pending proposal was superseded and its `done` flag cleared.
    Updated,
    /// Same version (fields such as `unread` refreshed), or an older one (ignored).
    Unchanged,
}

const RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);

impl Store {
    /// Mirror a thread as the forge reports it. A newer `updated_at` than the mirror's is a
    /// thread update (spec §5.4): the open proposal becomes superseded and `done` clears, so the
    /// decision on the previous version stops governing the thread. The caller proposes again.
    pub fn upsert_thread(
        &self,
        connection: &ConnectionId,
        thread: &Thread,
    ) -> Result<ThreadChange> {
        let now = Nanos(Timestamp::now());
        self.write(|| {
            let stored: Option<Timestamp> = self
                .conn
                .query_row(
                    "SELECT updated_at FROM threads WHERE connection = ?1 AND thread_id = ?2",
                    params![connection.0, thread.id.0],
                    |row| timestamp(row, "updated_at"),
                )
                .optional()?;
            let change = match stored {
                None => ThreadChange::New,
                Some(old) if thread.updated_at > old => ThreadChange::Updated,
                Some(old) if thread.updated_at == old => ThreadChange::Unchanged,
                Some(_) => return Ok(ThreadChange::Unchanged),
            };
            if change == ThreadChange::Updated {
                self.conn.execute(
                    "UPDATE proposals SET status = 'superseded'
                     WHERE connection = ?1 AND thread_id = ?2 AND status = 'pending'",
                    params![connection.0, thread.id.0],
                )?;
            }
            self.conn.execute(
                "INSERT INTO threads (connection, thread_id, repo, kind, title, number, reason,
                     unread, updated_at, web_url, first_seen, last_synced, done)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, 0)
                 ON CONFLICT (connection, thread_id) DO UPDATE SET
                     repo = excluded.repo, kind = excluded.kind, title = excluded.title,
                     number = excluded.number, reason = excluded.reason, unread = excluded.unread,
                     web_url = excluded.web_url, last_synced = excluded.last_synced,
                     done = CASE WHEN excluded.updated_at > threads.updated_at THEN 0 ELSE threads.done END,
                     updated_at = excluded.updated_at",
                params![
                    connection.0,
                    thread.id.0,
                    thread.repo.0,
                    thread.kind.as_str(),
                    thread.title,
                    thread.number,
                    thread.reason,
                    thread.unread,
                    Nanos(thread.updated_at),
                    thread.web_url,
                    now,
                ],
            )?;
            Ok(change)
        })
        .with_context(|| format!("mirroring thread {} of {}", thread.id.0, connection.0))
    }

    /// A mirrored thread.
    pub fn thread(&self, key: &ThreadKey) -> Result<Option<Thread>> {
        self.conn
            .query_row(
                "SELECT * FROM threads WHERE connection = ?1 AND thread_id = ?2",
                params![key.connection.0, key.thread.0],
                |row| {
                    Ok(Thread {
                        id: ThreadId(row.get("thread_id")?),
                        repo: RepoName(row.get("repo")?),
                        kind: SubjectKind::from(row.get::<_, String>("kind")?),
                        title: row.get("title")?,
                        number: row.get("number")?,
                        reason: row.get("reason")?,
                        unread: row.get("unread")?,
                        updated_at: timestamp(row, "updated_at")?,
                        web_url: row.get("web_url")?,
                    })
                },
            )
            .optional()
            .context("reading thread")
    }

    /// pult marked the mirrored thread's current version done.
    pub(crate) fn is_done(&self, key: &ThreadKey) -> Result<bool> {
        let done = self
            .conn
            .query_row(
                "SELECT done FROM threads WHERE connection = ?1 AND thread_id = ?2",
                params![key.connection.0, key.thread.0],
                |row| row.get(0),
            )
            .optional()
            .context("reading thread")?;
        Ok(done.unwrap_or(false))
    }

    /// Repositories of a connection's mirrored threads, sorted.
    pub fn repos(&self, connection: &ConnectionId) -> Result<Vec<RepoName>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT repo FROM threads WHERE connection = ?1 ORDER BY repo")?;
        let repos = stmt
            .query_map([&connection.0], |row| Ok(RepoName(row.get(0)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(repos)
    }

    /// Store freshly fetched pull request facts, replacing older ones.
    pub fn upsert_pull_facts(
        &self,
        connection: &ConnectionId,
        repo: &RepoName,
        facts: &PullFacts,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO pull_facts (connection, repo, number, author, author_bot,
                 state, draft, requested_reviewers, requested_teams, web_url, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                connection.0,
                repo.0,
                facts.number,
                facts.author.login,
                facts.author.bot,
                facts.state.as_str(),
                facts.draft,
                serde_json::to_string(&facts.requested_reviewers)?,
                serde_json::to_string(&facts.requested_teams)?,
                facts.web_url,
                Nanos(Timestamp::now()),
            ],
        )?;
        Ok(())
    }

    /// Stored facts of a pull request.
    pub fn pull_facts(
        &self,
        connection: &ConnectionId,
        repo: &RepoName,
        number: u64,
    ) -> Result<Option<PullFacts>> {
        let json = |row: &rusqlite::Row, idx: &str| -> rusqlite::Result<Vec<String>> {
            serde_json::from_str(&row.get::<_, String>(idx)?).map_err(|e| conversion(idx, e))
        };
        self.conn
            .query_row(
                "SELECT * FROM pull_facts WHERE connection = ?1 AND repo = ?2 AND number = ?3",
                params![connection.0, repo.0, number],
                |row| {
                    Ok(PullFacts {
                        number: row.get("number")?,
                        author: Actor {
                            login: row.get("author")?,
                            bot: row.get("author_bot")?,
                        },
                        state: match row.get::<_, String>("state")?.as_str() {
                            "open" => PullState::Open,
                            "merged" => PullState::Merged,
                            _ => PullState::Closed,
                        },
                        draft: row.get("draft")?,
                        requested_reviewers: json(row, "requested_reviewers")?,
                        requested_teams: json(row, "requested_teams")?,
                        web_url: row.get("web_url")?,
                    })
                },
            )
            .optional()
            .context("reading pull request facts")
    }

    /// Record the failed-run lookup for the thread version `thread_updated_at`: the run found,
    /// or `None` when there was none (spec §3.3).
    pub fn set_workflow_run(
        &self,
        key: &ThreadKey,
        thread_updated_at: Timestamp,
        run: Option<&WorkflowRun>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO workflow_runs (connection, thread_id, thread_updated_at,
                 run_id, name, branch, web_url, run_updated_at, looked_up_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                key.connection.0,
                key.thread.0,
                Nanos(thread_updated_at),
                run.map(|r| r.id),
                run.map(|r| &r.name),
                run.map(|r| &r.branch),
                run.map(|r| &r.web_url),
                run.map(|r| Nanos(r.updated_at)),
                Nanos(Timestamp::now()),
            ],
        )?;
        Ok(())
    }

    /// Mirror pult's own write of `action` on the thread version `updated_at`: `read` clears
    /// `unread`, `done` sets `done`. A newer version in the mirror is left alone.
    pub(crate) fn record_write(
        &self,
        key: &ThreadKey,
        updated_at: Timestamp,
        action: Action,
    ) -> Result<()> {
        let set = match action {
            Action::Keep => return Ok(()),
            Action::Read => "unread = 0",
            Action::Done => "done = 1",
        };
        self.conn.execute(
            &format!(
                "UPDATE threads SET {set}
                 WHERE connection = ?1 AND thread_id = ?2 AND updated_at = ?3"
            ),
            params![key.connection.0, key.thread.0, Nanos(updated_at)],
        )?;
        Ok(())
    }

    /// Mark done every mirrored thread of `connection` missing from `listed`, a listing of the
    /// whole forge inbox: it was marked done outside pult (spec §6.2). Returns the number marked.
    pub(crate) fn mark_unlisted_done(
        &self,
        connection: &ConnectionId,
        listed: &[Thread],
    ) -> Result<usize> {
        let listed: std::collections::HashSet<&str> =
            listed.iter().map(|t| t.id.0.as_str()).collect();
        let mut stmt = self
            .conn
            .prepare("SELECT thread_id FROM threads WHERE connection = ?1 AND NOT done")?;
        let open: Vec<String> = stmt
            .query_map(params![connection.0], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut marked = 0;
        for id in open.iter().filter(|id| !listed.contains(id.as_str())) {
            marked += self.conn.execute(
                "UPDATE threads SET done = 1 WHERE connection = ?1 AND thread_id = ?2",
                params![connection.0, id],
            )?;
        }
        Ok(marked)
    }

    /// Prune threads not updated for 30 days that have no pending proposal and are no attention
    /// item, with their proposals, workflow runs and now unreferenced PR facts (spec §3.7).
    /// Decisions and audit entries stay. Returns the number of threads pruned.
    pub fn prune(&self, now: Timestamp) -> Result<usize> {
        let cutoff = Nanos(now - RETENTION);
        self.write(|| {
            let pruned = self.conn.execute(
                "DELETE FROM threads
                 WHERE updated_at < ?1
                   AND NOT EXISTS (SELECT 1 FROM proposals p
                       WHERE p.connection = threads.connection AND p.thread_id = threads.thread_id
                         AND p.status = 'pending')
                   AND NOT EXISTS (SELECT 1 FROM thread_view v
                       WHERE v.connection = threads.connection AND v.thread_id = threads.thread_id
                         AND v.attention)",
                [cutoff],
            )?;
            self.conn.execute(
                "DELETE FROM pull_facts WHERE NOT EXISTS (SELECT 1 FROM threads t
                     WHERE t.connection = pull_facts.connection AND t.repo = pull_facts.repo
                       AND t.number = pull_facts.number)",
                [],
            )?;
            Ok(pruned)
        })
        .context("pruning the mirror")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Tier;
    use crate::store::NewProposal;
    use crate::testing::thread;

    fn gh() -> ConnectionId {
        ConnectionId("github".into())
    }

    fn key(id: &str) -> ThreadKey {
        ThreadKey {
            connection: gh(),
            thread: ThreadId(id.into()),
        }
    }

    fn urls(store: &Store) -> Vec<String> {
        let mut stmt = store
            .conn()
            .prepare("SELECT thread_id || ' ' || url FROM thread_view ORDER BY thread_id")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn facts() -> PullFacts {
        PullFacts {
            number: 1,
            author: Actor {
                login: "renovate[bot]".into(),
                bot: true,
            },
            state: PullState::Merged,
            draft: true,
            requested_reviewers: vec!["alice".into()],
            requested_teams: vec!["platform".into()],
            web_url: "https://github.com/example/repo/pull/1#facts".into(),
        }
    }

    #[test]
    fn upsert_reports_changes_and_ignores_older_versions() {
        let store = Store::open_in_memory().unwrap();
        let t = thread("1");
        assert_eq!(store.upsert_thread(&gh(), &t).unwrap(), ThreadChange::New);
        let read = Thread {
            unread: false,
            ..t.clone()
        };
        assert_eq!(
            store.upsert_thread(&gh(), &read).unwrap(),
            ThreadChange::Unchanged
        );
        assert_eq!(store.thread(&key("1")).unwrap(), Some(read.clone()));
        // An equal version leaves the pending proposal and the done flag alone.
        let p = store
            .propose(&NewProposal {
                key: key("1"),
                updated_at: t.updated_at,
                rule: "r".into(),
                tier: Tier::Clear,
                action: Action::Done,
                auto: false,
                fingerprint: "fp".into(),
            })
            .unwrap();
        store
            .record_write(&key("1"), t.updated_at, Action::Done)
            .unwrap();
        assert_eq!(
            store.upsert_thread(&gh(), &read).unwrap(),
            ThreadChange::Unchanged
        );
        assert_eq!(store.pending_proposals().unwrap()[0].id, p);
        let done: bool = store
            .conn()
            .query_row("SELECT done FROM threads", [], |r| r.get(0))
            .unwrap();
        assert!(done);
        let older = Thread {
            updated_at: "2026-12-09T09:00:00Z".parse().unwrap(),
            title: "stale".into(),
            ..t.clone()
        };
        assert_eq!(
            store.upsert_thread(&gh(), &older).unwrap(),
            ThreadChange::Unchanged
        );
        assert_eq!(store.thread(&key("1")).unwrap(), Some(read));
        assert_eq!(
            store.repos(&gh()).unwrap(),
            [RepoName("example/repo".into())]
        );
    }

    #[test]
    fn links_prefer_run_then_pull_facts() {
        let store = Store::open_in_memory().unwrap();
        let pr = thread("pr");
        let ci = Thread {
            kind: SubjectKind::CheckSuite,
            number: None,
            web_url: "https://github.com/example/repo/actions".into(),
            ..thread("ci")
        };
        store.upsert_thread(&gh(), &pr).unwrap();
        store.upsert_thread(&gh(), &ci).unwrap();
        store.upsert_pull_facts(&gh(), &pr.repo, &facts()).unwrap();
        assert_eq!(store.pull_facts(&gh(), &pr.repo, 1).unwrap(), Some(facts()));
        store
            .set_workflow_run(&key("ci"), ci.updated_at, None)
            .unwrap();
        assert_eq!(
            urls(&store),
            [
                "ci https://github.com/example/repo/actions",
                "pr https://github.com/example/repo/pull/1#facts"
            ]
        );
        let run = WorkflowRun {
            id: 7,
            name: "CI".into(),
            branch: "main".into(),
            web_url: "https://github.com/example/repo/actions/runs/7".into(),
            updated_at: ci.updated_at,
        };
        store
            .set_workflow_run(&key("ci"), ci.updated_at, Some(&run))
            .unwrap();
        assert_eq!(
            urls(&store)[0],
            "ci https://github.com/example/repo/actions/runs/7"
        );
        // A newer thread version has not been looked up yet.
        let newer = Thread {
            updated_at: "2026-12-10T10:00:00Z".parse().unwrap(),
            ..ci
        };
        store.upsert_thread(&gh(), &newer).unwrap();
        assert_eq!(
            urls(&store)[0],
            "ci https://github.com/example/repo/actions"
        );
    }

    #[test]
    fn prune_keeps_recent_pending_and_attention_threads() {
        let store = Store::open_in_memory().unwrap();
        let old: Timestamp = "2026-10-01T00:00:00Z".parse().unwrap();
        let now: Timestamp = "2026-12-10T00:00:00Z".parse().unwrap();
        let t = |id: &str, number: u64, unread: bool, updated_at: Timestamp| Thread {
            unread,
            updated_at,
            number: Some(number),
            ..thread(id)
        };
        // "gone": old and read, its PR facts go too. "keep": old, unread, no rule: attention.
        // "pend": old with a pending proposal. "recent": read but young.
        for th in [
            t("gone", 1, false, old),
            t("keep", 2, true, old),
            t("pend", 3, false, old),
            t("recent", 4, false, now),
        ] {
            store.upsert_thread(&gh(), &th).unwrap();
            let f = PullFacts {
                number: th.number.unwrap(),
                ..facts()
            };
            store.upsert_pull_facts(&gh(), &th.repo, &f).unwrap();
        }
        store
            .propose(&NewProposal {
                key: key("pend"),
                updated_at: old,
                rule: "r".into(),
                tier: Tier::Clear,
                action: Action::Done,
                auto: false,
                fingerprint: "fp".into(),
            })
            .unwrap();
        assert_eq!(store.prune(now).unwrap(), 1);
        assert_eq!(store.thread(&key("gone")).unwrap(), None);
        let repo = RepoName("example/repo".into());
        assert_eq!(store.pull_facts(&gh(), &repo, 1).unwrap(), None);
        for (id, number) in [("keep", 2), ("pend", 3), ("recent", 4)] {
            assert!(store.thread(&key(id)).unwrap().is_some(), "{id}");
            assert!(
                store.pull_facts(&gh(), &repo, number).unwrap().is_some(),
                "{id}"
            );
        }
    }
}
