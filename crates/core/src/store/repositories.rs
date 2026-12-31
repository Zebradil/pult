//! The dashboard snapshot (spec §13.2): repository rows and the last refresh per connection.

use anyhow::{Context, Result};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};

use super::{Nanos, Store, conversion, opt_timestamp};
use crate::dashboard::Row;
use crate::domain::{ConnectionId, RepoName};

/// How the last refresh of a connection went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refresh {
    /// The last successful refresh: the age of the rows.
    pub refreshed_at: Option<Timestamp>,
    /// Why the last refresh failed, when it did, without details that only the log may hold.
    pub error: Option<String>,
    /// What the forge withheld or cut in the last successful refresh.
    pub warnings: Vec<String>,
}

impl Store {
    /// Replace the rows of a connection after a successful refresh.
    pub fn replace_repositories(
        &self,
        connection: &ConnectionId,
        rows: &[Row],
        warnings: &[String],
        now: Timestamp,
    ) -> Result<()> {
        self.write(|| {
            self.conn.execute(
                "DELETE FROM repositories WHERE connection = ?1",
                [&connection.0],
            )?;
            for row in rows {
                self.conn.execute(
                    "INSERT INTO repositories (connection, name, data) VALUES (?1, ?2, ?3)",
                    params![connection.0, row.name.0, serde_json::to_string(row)?],
                )?;
            }
            self.conn.execute(
                "INSERT OR REPLACE INTO repository_refreshes
                 (connection, refreshed_at, error, warnings) VALUES (?1, ?2, NULL, ?3)",
                params![connection.0, Nanos(now), serde_json::to_string(warnings)?],
            )?;
            Ok(())
        })
        .with_context(|| format!("writing repositories of {}", connection.0))
    }

    /// Drop a pull request that was merged, so the page does not offer it until the next refresh.
    pub fn remove_pull(
        &self,
        connection: &ConnectionId,
        repo: &RepoName,
        number: u64,
    ) -> Result<()> {
        self.write(|| {
            let mut rows = self.repositories(connection)?;
            let Some(row) = rows.iter_mut().find(|r| r.name == *repo) else {
                return Ok(());
            };
            row.pulls.retain(|p| p.number != number);
            self.conn.execute(
                "UPDATE repositories SET data = ?3 WHERE connection = ?1 AND name = ?2",
                params![connection.0, repo.0, serde_json::to_string(row)?],
            )?;
            Ok(())
        })
    }

    /// Record a failed refresh; the rows of the last success stay. `error` is shown on the page.
    pub fn repositories_failed(&self, connection: &ConnectionId, error: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO repository_refreshes (connection, error, warnings) VALUES (?1, ?2, '[]')
             ON CONFLICT (connection) DO UPDATE SET error = excluded.error",
            [&connection.0, error],
        )
        .with_context(|| format!("writing the last refresh of {}", connection.0))?;
        Ok(())
    }

    /// The stored rows of a connection, by name.
    pub fn repositories(&self, connection: &ConnectionId) -> Result<Vec<Row>> {
        self.conn
            .prepare("SELECT data FROM repositories WHERE connection = ?1 ORDER BY name")?
            .query_map([&connection.0], |row| {
                serde_json::from_str(&row.get::<_, String>("data")?)
                    .map_err(|e| conversion("data", e))
            })?
            .collect::<rusqlite::Result<_>>()
            .with_context(|| format!("reading repositories of {}", connection.0))
    }

    /// The last refresh of a connection; empty before the first.
    pub fn repository_refresh(&self, connection: &ConnectionId) -> Result<Refresh> {
        let refresh = self
            .conn
            .query_row(
                "SELECT * FROM repository_refreshes WHERE connection = ?1",
                [&connection.0],
                |row| {
                    Ok(Refresh {
                        refreshed_at: opt_timestamp(row, "refreshed_at")?,
                        error: row.get("error")?,
                        warnings: serde_json::from_str(&row.get::<_, String>("warnings")?)
                            .map_err(|e| conversion("warnings", e))?,
                    })
                },
            )
            .optional()
            .with_context(|| format!("reading the last refresh of {}", connection.0))?;
        Ok(refresh.unwrap_or_default())
    }
}
