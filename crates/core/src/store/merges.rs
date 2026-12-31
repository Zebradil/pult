//! The audit log of merges from the dashboard (spec §13.5).

use anyhow::{Context, Result};
use jiff::Timestamp;
use rusqlite::params;
use serde::Serialize;

use super::{Nanos, Store, timestamp};
use crate::domain::{ConnectionId, RepoName};

/// One attempt to merge a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergeRow {
    /// When it ended.
    pub at: Timestamp,
    /// Connection of the repository.
    pub connection: ConnectionId,
    /// `owner/name`.
    pub repo: RepoName,
    /// Pull request number.
    pub number: u64,
    /// Its title as the user saw it.
    pub title: String,
    /// The commit the user confirmed.
    pub head: String,
    /// Who confirmed, as the proxy named them.
    pub user: String,
    /// `ok` or the error.
    pub result: String,
}

impl Store {
    /// Append an attempt.
    pub(crate) fn record_merge(&self, m: &MergeRow) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO merges (at, connection, repo, number, title, head, user, result)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    Nanos(m.at),
                    m.connection.0,
                    m.repo.0,
                    m.number,
                    m.title,
                    m.head,
                    m.user,
                    m.result,
                ],
            )
            .context("recording a merge")?;
        Ok(())
    }

    /// Recorded merges in append order, optionally starting at an inclusive timestamp.
    pub fn merges(&self, since: Option<Timestamp>) -> Result<Vec<MergeRow>> {
        let rows = self
            .conn
            .prepare("SELECT * FROM merges WHERE ?1 IS NULL OR at >= ?1 ORDER BY id")?
            .query_map([since.map(Nanos)], |row| {
                Ok(MergeRow {
                    at: timestamp(row, "at")?,
                    connection: ConnectionId(row.get("connection")?),
                    repo: RepoName(row.get("repo")?),
                    number: row.get("number")?,
                    title: row.get("title")?,
                    head: row.get("head")?,
                    user: row.get("user")?,
                    result: row.get("result")?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}
