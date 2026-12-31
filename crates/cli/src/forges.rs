//! The lazy [`ForgeProvider`] over `pult.toml` (docs/architecture.md §4): a connection's forge is
//! built, and its secret resolved, on first use and at most once per process (spec §2.3).

use std::cell::OnceCell;
use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow};
use pult_core::api::ForgeProvider;
use pult_core::config::{Config, Connection, ForgeKind, Identity};
use pult_core::domain::ConnectionId;
use pult_core::forge::Forge;
use pult_forge_github::GitHub;

use crate::UsageError;

/// A connection and its forge, or the error building it.
type Slot<'a> = (&'a Connection, OnceCell<Result<Box<dyn Forge>, String>>);

/// Forges of the configured connections, built on demand. A failed build is kept too, so a
/// broken secret command runs once, not once per forge call.
pub struct Forges<'a> {
    built: BTreeMap<&'a ConnectionId, Slot<'a>>,
    /// Use the `write_app` of each connection.
    writes: bool,
}

impl<'a> Forges<'a> {
    pub fn new(config: &'a Config) -> Self {
        Self {
            built: config
                .connections
                .iter()
                .map(|(id, c)| (id, (c, OnceCell::new())))
                .collect(),
            writes: false,
        }
    }

    /// The forges that merge (spec §13.5): each authenticated as the connection's `write_app`.
    pub fn for_writes(config: &'a Config) -> Self {
        Self {
            writes: true,
            ..Self::new(config)
        }
    }
}

impl ForgeProvider for Forges<'_> {
    fn forge(&self, id: &ConnectionId) -> Result<&dyn Forge> {
        let (connection, cell) = self
            .built
            .get(id)
            .with_context(|| format!("unknown connection {:?}", id.0))?;
        cell.get_or_init(|| build(id, connection, self.writes).map_err(|e| format!("{e:#}")))
            .as_deref()
            .map_err(|e| anyhow!("{e}"))
    }
}

fn build(id: &ConnectionId, connection: &Connection, writes: bool) -> Result<Box<dyn Forge>> {
    let url = &connection.api_url;
    let ForgeKind::Github = connection.forge;
    let identity = match writes {
        true => Identity::App(
            connection
                .write_app
                .as_ref()
                .with_context(|| format!("connection {} has no `write_app`", id.0))?,
        ),
        false => connection.identity()?,
    };
    Ok(Box::new(match identity {
        Identity::Token(token) => {
            let token = token
                .resolve()
                .with_context(|| format!("resolving the token of connection {}", id.0))?;
            GitHub::new(url, token.expose())
        }
        Identity::App(app) => {
            let of = || format!("the private key of connection {}", id.0);
            let key = app
                .private_key
                .resolve()
                .with_context(|| format!("resolving {}", of()))?;
            GitHub::with_app(url, &app.id, key.expose())
                .with_context(|| format!("reading {}", of()))?
        }
    }))
}

/// The connections named by `--connection`, or all of them. An unknown name is a usage error.
pub fn select(config: &Config, wanted: &[String]) -> Result<Vec<ConnectionId>> {
    if wanted.is_empty() {
        return Ok(config.connections.keys().cloned().collect());
    }
    wanted
        .iter()
        .map(|w| {
            let id = ConnectionId(w.clone());
            if !config.connections.contains_key(&id) {
                let known: Vec<&str> = config.connections.keys().map(|c| c.0.as_str()).collect();
                return Err(UsageError(format!(
                    "unknown connection {w:?}; pult.toml has {}",
                    known.join(", ")
                ))
                .into());
            }
            Ok(id)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(dir: &std::path::Path, token: &str) -> Config {
        std::fs::write(
            dir.join("pult.toml"),
            format!("[connections.github]\nforge = \"github\"\ntoken = {token}\n"),
        )
        .unwrap();
        Config::load(dir).unwrap()
    }

    #[test]
    fn resolves_the_secret_once_on_first_use() {
        let dir = tempfile::tempdir().unwrap();
        let token = dir.path().join("token");
        let config = config(dir.path(), &format!("{{ file = {:?} }}", token));
        let forges = Forges::new(&config);
        let gh = ConnectionId("github".into());
        // Nothing resolved yet: the missing file is no error until a forge is asked for.
        let e = forges.forge(&gh).err().unwrap();
        assert!(format!("{e:#}").contains("connection github"), "{e:#}");
        std::fs::write(&token, "t0ken\n").unwrap();
        assert!(forges.forge(&gh).is_err(), "the failure is kept");

        let forges = Forges::new(&config);
        assert!(forges.forge(&gh).is_ok());
        std::fs::remove_file(&token).unwrap();
        assert!(forges.forge(&gh).is_ok(), "the secret is resolved once");
        assert!(forges.forge(&ConnectionId("other".into())).is_err());
    }

    #[test]
    fn selects_connections() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), "{ env = \"PULT_UNUSED\" }");
        let gh = ConnectionId("github".into());
        assert_eq!(select(&config, &[]).unwrap(), [gh]);
        assert_eq!(
            select(&config, &["github".into()]).unwrap(),
            select(&config, &[]).unwrap()
        );
        let e = select(&config, &["gitlab".into()]).unwrap_err();
        assert!(e.to_string().contains("pult.toml has github"), "{e}");
        assert!(e.is::<UsageError>());
    }
}
