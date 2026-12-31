//! The SQLite store (spec §3, §5; ADR 0002, ADR 0003): the mirror of forge threads, poll state,
//! the ownership cache, proposals, decisions and the audit log.
//!
//! Each method is atomic on its own. [`Store::write`] groups several into one transaction, as
//! `pult sync` does for a run's changes; it must never wrap a forge call or user input (§3.6).

mod merges;
mod mirror;
mod repositories;
mod state;
mod triage;

use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use rusqlite::ToSql;
use rusqlite::types::{Assign, Type};
use rusqlite::{Connection, Row};
use serde::{Deserialize, Serialize};

use crate::domain::{ConnectionId, ThreadId};

pub use merges::MergeRow;
pub use mirror::ThreadChange;
pub use repositories::Refresh;
pub use state::{Ownership, PollState};
pub(crate) use triage::AuditEntry;
pub use triage::{
    AttentionItem, AuditRow, NewProposal, Origin, Override, Proposal, ProposalRow, ProposalStatus,
};

/// Schema migrations in order; `PRAGMA user_version` counts the applied ones. Append only.
const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001-initial.sql"),
    include_str!("../../migrations/0002-poll-login.sql"),
    include_str!("../../migrations/0003-repositories.sql"),
    include_str!("../../migrations/0004-merges.sql"),
];

/// A thread of a connection: the key of the mirror.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ThreadKey {
    /// Connection the thread belongs to.
    pub connection: ConnectionId,
    /// Forge thread id.
    pub thread: ThreadId,
}

/// An open store. Not `Sync`: each thread or process opens its own.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (creating the directory and file if needed) and migrate `pult.db` in `state_dir`.
    pub fn open(state_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(state_dir)
            .with_context(|| format!("creating state directory {}", state_dir.display()))?;
        let path = state_dir.join("pult.db");
        let conn =
            Connection::open(&path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))
            .with_context(|| format!("opening {}", path.display()))?;
        Self::init(conn).with_context(|| format!("opening {}", path.display()))
    }

    /// A private in-memory store, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        loop {
            let done = self.write(|| {
                let version: usize = self
                    .conn
                    .pragma_query_value(None, "user_version", |row| row.get(0))?;
                if version > MIGRATIONS.len() {
                    bail!(
                        "database is newer than this pult (schema {version}, this pult knows {})",
                        MIGRATIONS.len()
                    );
                }
                let Some(sql) = MIGRATIONS.get(version) else {
                    return Ok(true);
                };
                self.conn
                    .execute_batch(sql)
                    .with_context(|| format!("applying migration {}", version + 1))?;
                self.conn.pragma_update(None, "user_version", version + 1)?;
                Ok(false)
            })?;
            if done {
                return Ok(());
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Run `f` in one write transaction (`BEGIN IMMEDIATE`), committing when it returns `Ok`.
    /// Inside another `write`, `f` joins the outer transaction.
    pub fn write<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.transaction("BEGIN IMMEDIATE", f)
    }

    /// Run several reads in `f` on one state of the store, whatever other processes commit
    /// meanwhile.
    pub fn read<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.transaction("BEGIN DEFERRED", f)
    }

    fn transaction<T>(&self, begin: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.conn.is_autocommit() {
            return f();
        }
        self.conn.execute_batch(begin)?;
        let result = f().and_then(|value| {
            self.conn.execute_batch("COMMIT")?;
            Ok(value)
        });
        if result.is_err() && !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
        result
    }
}

/// A timestamp as stored: Unix nanoseconds, which fit an `i64` until 2262.
struct Nanos(Timestamp);

impl ToSql for Nanos {
    fn to_sql(&self, a: Assign) -> rusqlite::Result<()> {
        let nanos = i64::try_from(self.0.as_nanosecond())
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        a.assign_int(nanos)
    }
}

fn timestamp(row: &Row, idx: &str) -> rusqlite::Result<Timestamp> {
    let ns: i64 = row.get(idx)?;
    Timestamp::from_nanosecond(ns.into()).map_err(|e| conversion(idx, e))
}

fn opt_timestamp(row: &Row, idx: &str) -> rusqlite::Result<Option<Timestamp>> {
    row.get::<_, Option<i64>>(idx)?
        .map(|ns| Timestamp::from_nanosecond(ns.into()).map_err(|e| conversion(idx, e)))
        .transpose()
}

/// A column holding a name such as a tier or an action.
fn parsed<T>(row: &Row, idx: &str) -> rusqlite::Result<T>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    row.get::<_, String>(idx)?
        .parse()
        .map_err(|e| conversion(idx, e))
}

fn conversion(idx: &str, e: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, Type::Text, format!("column {idx}: {e}").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_from_empty_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state")).unwrap();
        let version: usize = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len());
        let mode: String = store
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        drop(store);
        Store::open(&dir.path().join("state")).unwrap();
    }

    #[test]
    fn refuses_newer_database() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .conn
            .pragma_update(None, "user_version", MIGRATIONS.len() + 1)
            .unwrap();
        drop(store);
        let err = Store::open(dir.path()).err().unwrap();
        assert!(
            format!("{err:#}").contains("newer than this pult"),
            "{err:#}"
        );
    }

    #[test]
    fn readers_proceed_during_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let writer = Store::open(dir.path()).unwrap();
        let reader = Store::open(dir.path()).unwrap();
        writer
            .write(|| {
                writer.conn.execute(
                    "INSERT INTO poll_state (connection, cursor) VALUES ('github', '{}')",
                    [],
                )?;
                assert!(reader.attention_items()?.is_empty());
                assert!(reader.poll_state(&ConnectionId("github".into()))?.is_none());
                Ok(())
            })
            .unwrap();
        assert!(
            reader
                .poll_state(&ConnectionId("github".into()))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn write_rolls_back_on_error() {
        let store = Store::open_in_memory().unwrap();
        let result: Result<()> = store.write(|| {
            store.conn.execute(
                "INSERT INTO poll_state (connection, cursor) VALUES ('github', '{}')",
                [],
            )?;
            bail!("boom")
        });
        assert!(result.is_err());
        assert!(
            store
                .poll_state(&ConnectionId("github".into()))
                .unwrap()
                .is_none()
        );
    }
}
