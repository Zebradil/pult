//! Poll state per connection (spec §3.5) and the ownership cache (§3.4).

use anyhow::{Context, Result};
use jiff::{SignedDuration, Timestamp};
use rusqlite::{OptionalExtension, params};

use super::{Nanos, Store, conversion, opt_timestamp, timestamp};
use crate::domain::{ConnectionId, RepoName};
use crate::forge::PollCursor;

/// Where polling a connection stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PollState {
    /// Cursor for the next poll.
    pub cursor: PollCursor,
    /// No poll before this time (spec §6.1).
    pub next_poll_at: Option<Timestamp>,
    /// The first successful sync; `None` until the seed run commits (§6.8).
    pub seeded_at: Option<Timestamp>,
    /// The user's login as of the last sync that enriched threads; re-proposal computes
    /// `direct` from it without a forge call (§5.6).
    pub login: Option<String>,
}

/// A cached live ownership verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ownership {
    /// The repository is owned.
    pub owned: bool,
    /// Why, as the verdict explains it.
    pub why: String,
    /// When the lookup ran.
    pub checked_at: Timestamp,
}

const OWNERSHIP_TTL: SignedDuration = SignedDuration::from_hours(24);

impl Ownership {
    /// Younger than 24 h; stale entries are used only where no forge call may happen (§5.6).
    pub fn is_fresh(&self, now: Timestamp) -> bool {
        now.duration_since(self.checked_at) < OWNERSHIP_TTL
    }
}

impl Store {
    /// The poll state of a connection; `None` before its first sync.
    pub fn poll_state(&self, connection: &ConnectionId) -> Result<Option<PollState>> {
        self.conn
            .query_row(
                "SELECT * FROM poll_state WHERE connection = ?1",
                [&connection.0],
                |row| {
                    Ok(PollState {
                        cursor: serde_json::from_str(&row.get::<_, String>("cursor")?)
                            .map_err(|e| conversion("cursor", e))?,
                        next_poll_at: opt_timestamp(row, "next_poll_at")?,
                        seeded_at: opt_timestamp(row, "seeded_at")?,
                        login: row.get("login")?,
                    })
                },
            )
            .optional()
            .with_context(|| format!("reading poll state of {}", connection.0))
    }

    /// Replace the poll state of a connection.
    pub fn set_poll_state(&self, connection: &ConnectionId, state: &PollState) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO poll_state (connection, cursor, next_poll_at, seeded_at, login)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                connection.0,
                serde_json::to_string(&state.cursor)?,
                state.next_poll_at.map(Nanos),
                state.seeded_at.map(Nanos),
                state.login,
            ],
        )?;
        Ok(())
    }

    /// The cached verdict for a repository, fresh or not.
    pub fn cached_ownership(
        &self,
        connection: &ConnectionId,
        repo: &RepoName,
    ) -> Result<Option<Ownership>> {
        self.conn
            .query_row(
                "SELECT * FROM ownership_cache WHERE connection = ?1 AND repo = ?2",
                params![connection.0, repo.0],
                |row| {
                    Ok(Ownership {
                        owned: row.get("owned")?,
                        why: row.get("why")?,
                        checked_at: timestamp(row, "checked_at")?,
                    })
                },
            )
            .optional()
            .context("reading the ownership cache")
    }

    /// Cache a live lookup's verdict.
    pub fn cache_ownership(
        &self,
        connection: &ConnectionId,
        repo: &RepoName,
        ownership: &Ownership,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO ownership_cache (connection, repo, owned, why, checked_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                connection.0,
                repo.0,
                ownership.owned,
                ownership.why,
                Nanos(ownership.checked_at)
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_state_round_trips() {
        let store = Store::open_in_memory().unwrap();
        let github = ConnectionId("github".into());
        assert_eq!(store.poll_state(&github).unwrap(), None);
        let state = PollState {
            cursor: PollCursor {
                last_modified: Some("Thu, 10 Dec 2026 09:00:00 GMT".into()),
                since: Some("2026-12-10T08:50:00Z".parse().unwrap()),
            },
            next_poll_at: Some("2026-12-10T09:01:00Z".parse().unwrap()),
            seeded_at: Some("2026-12-10T09:00:00.123456Z".parse().unwrap()),
            login: Some("alice".into()),
        };
        store.set_poll_state(&github, &state).unwrap();
        assert_eq!(store.poll_state(&github).unwrap(), Some(state));
    }

    #[test]
    fn ownership_cache_and_freshness() {
        let store = Store::open_in_memory().unwrap();
        let github = ConnectionId("github".into());
        let repo = RepoName("octo-org/api".into());
        let checked_at: Timestamp = "2026-12-10T09:00:00Z".parse().unwrap();
        let entry = Ownership {
            owned: true,
            why: "CODEOWNERS primary team octo-org/platform".into(),
            checked_at,
        };
        store.cache_ownership(&github, &repo, &entry).unwrap();
        let cached = store.cached_ownership(&github, &repo).unwrap().unwrap();
        assert_eq!(cached, entry);
        assert!(cached.is_fresh(checked_at + SignedDuration::from_hours(23)));
        assert!(!cached.is_fresh(checked_at + SignedDuration::from_hours(24)));
    }
}
