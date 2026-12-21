//! Proposals, decisions and the audit log (spec §5), and the rows the command/query API reads
//! (§10.3).

use std::str::FromStr;

use anyhow::{Context, Result};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

use super::{Nanos, Store, ThreadKey, conversion, parsed, timestamp};
use crate::domain::{
    Action, ConnectionId, PullState, RepoName, SubjectKind, Thread, ThreadId, Tier,
};

/// A rule's verdict on a thread version, as `pult sync` stores it (spec §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProposal {
    /// The thread.
    pub key: ThreadKey,
    /// The thread version the verdict is for.
    pub updated_at: Timestamp,
    /// Name of the matching rule.
    pub rule: String,
    /// The rule's tier.
    pub tier: Tier,
    /// The rule's action.
    pub action: Action,
    /// The rule's `auto` flag.
    pub auto: bool,
    /// Rules fingerprint (spec §4.6).
    pub fingerprint: String,
}

/// A stored proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// Proposal id.
    pub id: i64,
    /// What was proposed.
    pub proposal: NewProposal,
    /// When it was made.
    pub created_at: Timestamp,
    /// Where it stands.
    pub status: ProposalStatus,
}

/// Lifecycle of a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalStatus {
    /// Waiting for a decision.
    Pending,
    /// Closed by a decision.
    Decided,
    /// Replaced by a newer thread version or a rule change.
    Superseded,
}

/// Who decided (spec §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// `pult triage`.
    Triage,
    /// `pult inbox`.
    Inbox,
    /// `pult tui`.
    Tui,
    /// An `auto` rule, applied by `pult sync`.
    Auto,
}

impl Origin {
    /// Stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Triage => "triage",
            Self::Inbox => "inbox",
            Self::Tui => "tui",
            Self::Auto => "auto",
        }
    }
}

/// How a decision departs from its proposal (spec §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Override {
    /// The final action differs from the proposed one.
    Changed,
    /// The user excluded the thread: no write, counts as `keep`.
    Excluded,
}

/// A pending proposal with its thread, as `pult triage --json` prints it (spec §10.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProposalRow {
    pub proposal_id: i64,
    pub connection: ConnectionId,
    pub thread_id: ThreadId,
    pub repo: RepoName,
    pub kind: SubjectKind,
    pub state: Option<PullState>,
    pub reason: String,
    pub title: String,
    /// The thread's link (spec §6.6).
    pub url: String,
    pub unread: bool,
    pub updated_at: Timestamp,
    pub rule: String,
    pub tier: Tier,
    pub action: Action,
    pub auto: bool,
}

/// A thread that needs the user (spec §9.1), as `pult inbox --json` prints it (§10.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttentionItem {
    pub connection: ConnectionId,
    pub thread_id: ThreadId,
    pub repo: RepoName,
    pub kind: SubjectKind,
    pub state: Option<PullState>,
    pub reason: String,
    pub title: String,
    /// The thread's link (spec §6.6).
    pub url: String,
    pub unread: bool,
    pub updated_at: Timestamp,
    /// The proposal's tier; `None` when no rule matched.
    pub tier: Option<Tier>,
    pub rule: Option<String>,
    pub proposal_id: Option<i64>,
}

/// A recorded forge write, including failed attempts (spec §5.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditRow {
    pub id: i64,
    pub at: Timestamp,
    pub connection: ConnectionId,
    pub thread_id: ThreadId,
    pub thread_updated_at: Timestamp,
    pub repo: RepoName,
    pub title: String,
    pub action: Action,
    pub origin: String,
    pub rule: Option<String>,
    pub result: String,
}

/// One forge write for the audit log (spec §5.5).
pub(crate) struct AuditEntry<'a> {
    pub key: &'a ThreadKey,
    pub thread: &'a Thread,
    pub action: Action,
    pub origin: Origin,
    pub rule: Option<&'a str>,
    /// `ok` or the error.
    pub result: &'a str,
}

const THREAD_ROWS: &str = "SELECT v.*, f.state FROM thread_view v
    LEFT JOIN pull_facts f ON v.kind = 'PullRequest' AND f.connection = v.connection
        AND f.repo = v.repo AND f.number = v.number";

impl Store {
    /// Store a proposal for a thread version, superseding the thread's pending one (a thread has
    /// at most one). Returns the new proposal's id.
    pub fn propose(&self, p: &NewProposal) -> Result<i64> {
        self.write(|| {
            self.conn.execute(
                "UPDATE proposals SET status = 'superseded'
                 WHERE connection = ?1 AND thread_id = ?2 AND status = 'pending'",
                params![p.key.connection.0, p.key.thread.0],
            )?;
            self.conn.execute(
                "INSERT INTO proposals (connection, thread_id, updated_at, rule, tier, action,
                     auto, fingerprint, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    p.key.connection.0,
                    p.key.thread.0,
                    Nanos(p.updated_at),
                    p.rule,
                    p.tier.as_str(),
                    p.action.as_str(),
                    p.auto,
                    p.fingerprint,
                    Nanos(Timestamp::now()),
                ],
            )?;
            Ok(self.conn.last_insert_rowid())
        })
        .with_context(|| format!("storing proposal for thread {}", p.key.thread.0))
    }

    /// Supersede a pending proposal without a replacement (re-proposal found no matching rule).
    /// Returns `false` when it was no longer pending.
    pub fn supersede(&self, id: i64) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE proposals SET status = 'superseded' WHERE id = ?1 AND status = 'pending'",
            [id],
        )?;
        Ok(n == 1)
    }

    /// Record that a pending proposal's verdict still holds under new rules (spec §5.6).
    pub fn set_fingerprint(&self, id: i64, fingerprint: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE proposals SET fingerprint = ?2 WHERE id = ?1 AND status = 'pending'",
            params![id, fingerprint],
        )?;
        Ok(())
    }

    /// A proposal by id.
    pub fn proposal(&self, id: i64) -> Result<Option<Proposal>> {
        self.conn
            .query_row("SELECT * FROM proposals WHERE id = ?1", [id], proposal_row)
            .optional()
            .context("reading proposal")
    }

    /// Every pending proposal, oldest first.
    pub fn pending_proposals(&self) -> Result<Vec<Proposal>> {
        let mut stmt = self
            .conn
            .prepare("SELECT * FROM proposals WHERE status = 'pending' ORDER BY id")?;
        let rows = stmt
            .query_map([], proposal_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub(crate) fn pending_proposal(&self, key: &ThreadKey) -> Result<Option<Proposal>> {
        self.conn
            .query_row(
                "SELECT * FROM proposals
                 WHERE connection = ?1 AND thread_id = ?2 AND status = 'pending'",
                params![key.connection.0, key.thread.0],
                proposal_row,
            )
            .optional()
            .context("reading pending proposal")
    }

    /// Close a pending proposal with a decision. Returns `false`, recording nothing, when it is
    /// no longer pending (a concurrent sync superseded it).
    pub(crate) fn decide(
        &self,
        p: &Proposal,
        thread: &Thread,
        final_action: Action,
        override_: Option<Override>,
        origin: Origin,
    ) -> Result<bool> {
        self.write(|| {
            let n = self.conn.execute(
                "UPDATE proposals SET status = 'decided' WHERE id = ?1 AND status = 'pending'",
                [p.id],
            )?;
            if n == 0 {
                return Ok(false);
            }
            self.conn.execute(
                "INSERT INTO decisions (proposal_id, connection, thread_id, thread_updated_at,
                     repo, title, rule, tier, proposed_action, final_action, override, origin,
                     decided_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    p.id,
                    p.proposal.key.connection.0,
                    p.proposal.key.thread.0,
                    Nanos(p.proposal.updated_at),
                    thread.repo.0,
                    thread.title,
                    p.proposal.rule,
                    p.proposal.tier.as_str(),
                    p.proposal.action.as_str(),
                    final_action.as_str(),
                    override_.map(|o| match o {
                        Override::Changed => "changed",
                        Override::Excluded => "excluded",
                    }),
                    origin.as_str(),
                    Nanos(Timestamp::now()),
                ],
            )?;
            Ok(true)
        })
    }

    pub(crate) fn audit(&self, e: &AuditEntry) -> Result<()> {
        self.conn.execute(
            "INSERT INTO audit_log (at, connection, thread_id, thread_updated_at, repo, title,
                 action, origin, rule, result)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                Nanos(Timestamp::now()),
                e.key.connection.0,
                e.key.thread.0,
                Nanos(e.thread.updated_at),
                e.thread.repo.0,
                e.thread.title,
                e.action.as_str(),
                e.origin.as_str(),
                e.rule,
                e.result,
            ],
        )?;
        Ok(())
    }

    /// Recorded writes in append order, optionally starting at an inclusive timestamp.
    pub fn audit_log(&self, since: Option<Timestamp>) -> Result<Vec<AuditRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT * FROM audit_log WHERE ?1 IS NULL OR at >= ?1 ORDER BY id")?;
        let rows = stmt
            .query_map([since.map(Nanos)], |row| {
                Ok(AuditRow {
                    id: row.get("id")?,
                    at: timestamp(row, "at")?,
                    connection: ConnectionId(row.get("connection")?),
                    thread_id: ThreadId(row.get("thread_id")?),
                    thread_updated_at: timestamp(row, "thread_updated_at")?,
                    repo: RepoName(row.get("repo")?),
                    title: row.get("title")?,
                    action: parsed(row, "action")?,
                    origin: row.get("origin")?,
                    rule: row.get("rule")?,
                    result: row.get("result")?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Pending proposals with their threads, unordered.
    pub(crate) fn pending_rows(&self) -> Result<Vec<ProposalRow>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{THREAD_ROWS} WHERE status = 'pending'"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ProposalRow {
                    proposal_id: row.get("proposal_id")?,
                    connection: ConnectionId(row.get("connection")?),
                    thread_id: ThreadId(row.get("thread_id")?),
                    repo: RepoName(row.get("repo")?),
                    kind: SubjectKind::from(row.get::<_, String>("kind")?),
                    state: optional_parsed(row, "state")?,
                    reason: row.get("reason")?,
                    title: row.get("title")?,
                    url: row.get("url")?,
                    unread: row.get("unread")?,
                    updated_at: timestamp(row, "updated_at")?,
                    rule: row.get("rule")?,
                    tier: parsed(row, "tier")?,
                    action: parsed(row, "action")?,
                    auto: row.get("auto")?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Attention items (spec §9.1), unordered.
    pub(crate) fn attention_items(&self) -> Result<Vec<AttentionItem>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{THREAD_ROWS} WHERE attention"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(AttentionItem {
                    connection: ConnectionId(row.get("connection")?),
                    thread_id: ThreadId(row.get("thread_id")?),
                    repo: RepoName(row.get("repo")?),
                    kind: SubjectKind::from(row.get::<_, String>("kind")?),
                    state: optional_parsed(row, "state")?,
                    reason: row.get("reason")?,
                    title: row.get("title")?,
                    url: row.get("url")?,
                    unread: row.get("unread")?,
                    updated_at: timestamp(row, "updated_at")?,
                    tier: optional_parsed(row, "tier")?,
                    rule: row.get("rule")?,
                    proposal_id: row.get("proposal_id")?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}

fn optional_parsed<T>(row: &Row, idx: &str) -> rusqlite::Result<Option<T>>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    row.get::<_, Option<String>>(idx)?
        .map(|value| value.parse().map_err(|e| conversion(idx, e)))
        .transpose()
}

fn proposal_row(row: &Row) -> rusqlite::Result<Proposal> {
    Ok(Proposal {
        id: row.get("id")?,
        proposal: NewProposal {
            key: ThreadKey {
                connection: ConnectionId(row.get("connection")?),
                thread: ThreadId(row.get("thread_id")?),
            },
            updated_at: timestamp(row, "updated_at")?,
            rule: row.get("rule")?,
            tier: parsed(row, "tier")?,
            action: parsed(row, "action")?,
            auto: row.get("auto")?,
            fingerprint: row.get("fingerprint")?,
        },
        created_at: timestamp(row, "created_at")?,
        status: match row.get::<_, String>("status")?.as_str() {
            "pending" => ProposalStatus::Pending,
            "decided" => ProposalStatus::Decided,
            _ => ProposalStatus::Superseded,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Actor, PullFacts};
    use crate::testing::thread;

    fn new(id: &str, rule: &str) -> NewProposal {
        let t = thread(id);
        NewProposal {
            key: ThreadKey {
                connection: ConnectionId("github".into()),
                thread: t.id,
            },
            updated_at: t.updated_at,
            rule: rule.into(),
            tier: Tier::Clear,
            action: Action::Done,
            auto: false,
            fingerprint: "fp1".into(),
        }
    }

    #[test]
    fn listings_include_pull_state_and_unread() {
        let store = Store::open_in_memory().unwrap();
        let gh = ConnectionId("github".into());
        let cases = [
            (
                "open",
                SubjectKind::PullRequest,
                1,
                Some(PullState::Open),
                true,
            ),
            (
                "merged",
                SubjectKind::PullRequest,
                2,
                Some(PullState::Merged),
                true,
            ),
            (
                "closed",
                SubjectKind::PullRequest,
                3,
                Some(PullState::Closed),
                false,
            ),
            ("missing", SubjectKind::PullRequest, 4, None, true),
            ("issue", SubjectKind::Issue, 1, None, true),
        ];
        for (id, kind, number, state, unread) in &cases {
            let t = Thread {
                kind: kind.clone(),
                number: Some(*number),
                unread: *unread,
                ..thread(id)
            };
            store.upsert_thread(&gh, &t).unwrap();
            if let Some(state) = state {
                store
                    .upsert_pull_facts(
                        &gh,
                        &t.repo,
                        &PullFacts {
                            number: *number,
                            author: Actor {
                                login: "bob".into(),
                                bot: false,
                            },
                            state: *state,
                            draft: false,
                            requested_reviewers: Vec::new(),
                            requested_teams: Vec::new(),
                            web_url: t.web_url.clone(),
                        },
                    )
                    .unwrap();
            }
            store
                .propose(&NewProposal {
                    action: Action::Keep,
                    ..new(id, "r")
                })
                .unwrap();
        }
        let pending = store.pending_rows().unwrap();
        let inbox = store.attention_items().unwrap();
        for (id, _, _, state, unread) in cases {
            let p = pending.iter().find(|row| row.thread_id.0 == id).unwrap();
            assert_eq!((p.state, p.unread), (state, unread));
            let i = inbox.iter().find(|row| row.thread_id.0 == id);
            assert_eq!(
                i.map(|row| (row.state, row.unread)),
                unread.then_some((state, unread))
            );
        }
    }

    #[test]
    fn proposal_lifecycle_for_re_proposal() {
        let store = Store::open_in_memory().unwrap();
        for id in ["1", "2"] {
            store
                .upsert_thread(&ConnectionId("github".into()), &thread(id))
                .unwrap();
        }
        let first = store.propose(&new("1", "old")).unwrap();
        let second = store.propose(&new("1", "new")).unwrap();
        let other = store.propose(&new("2", "r")).unwrap();
        assert_eq!(
            store.proposal(first).unwrap().unwrap().status,
            ProposalStatus::Superseded
        );
        let pending: Vec<i64> = store
            .pending_proposals()
            .unwrap()
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(pending, [second, other]);

        store.set_fingerprint(second, "fp2").unwrap();
        let p = store.proposal(second).unwrap().unwrap();
        assert_eq!(
            (p.proposal.fingerprint.as_str(), p.status),
            ("fp2", ProposalStatus::Pending)
        );

        assert!(store.supersede(other).unwrap());
        assert!(!store.supersede(other).unwrap());
        store.set_fingerprint(other, "fp2").unwrap();
        assert_eq!(
            store.proposal(other).unwrap().unwrap().proposal.fingerprint,
            "fp1"
        );
        assert_eq!(store.pending_proposals().unwrap().len(), 1);
        assert_eq!(store.proposal(999).unwrap(), None);
    }
}
