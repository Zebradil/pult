//! Config and state directories (spec §2.1, §3.6) and `pult.toml` with its connections (spec §2.2).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::domain::ConnectionId;
use crate::secret::SecretRef;

/// The config directory: `flag` (`--config-dir`), `$PULT_CONFIG_DIR`, `$XDG_CONFIG_HOME/pult`,
/// then `$HOME/.config/pult` (on macOS too).
pub fn config_dir(flag: Option<&Path>) -> Result<PathBuf> {
    pick_dir(
        flag,
        "PULT_CONFIG_DIR",
        "XDG_CONFIG_HOME",
        ".config",
        &env_var,
    )
}

/// The state directory holding `pult.db` and `sync.lock`: `flag` (`--state-dir`),
/// `$PULT_STATE_DIR`, `$XDG_STATE_HOME/pult`, then `$HOME/.local/state/pult`.
pub fn state_dir(flag: Option<&Path>) -> Result<PathBuf> {
    pick_dir(
        flag,
        "PULT_STATE_DIR",
        "XDG_STATE_HOME",
        ".local/state",
        &env_var,
    )
}

fn env_var(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

fn pick_dir(
    flag: Option<&Path>,
    own: &str,
    xdg: &str,
    under_home: &str,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<PathBuf> {
    if let Some(dir) = flag {
        return Ok(dir.to_owned());
    }
    if let Some(dir) = env(own) {
        return Ok(dir.into());
    }
    if let Some(dir) = env(xdg) {
        return Ok(PathBuf::from(dir).join("pult"));
    }
    let home = env("HOME")
        .with_context(|| format!("cannot pick a directory: none of {own}, {xdg} or HOME is set"))?;
    Ok(PathBuf::from(home).join(under_home).join("pult"))
}

/// `pult.toml`: the connections. Holds no secret values, only references.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Connections by id, the `<id>` of `[connections.<id>]`.
    pub connections: BTreeMap<ConnectionId, Connection>,
}

/// One forge instance plus the identity pult uses there.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    /// Which adapter talks to the forge.
    pub forge: ForgeKind,
    /// API base URL.
    #[serde(default = "default_api_url")]
    pub api_url: String,
    /// A token, as a secret reference.
    pub token: Option<SecretRef>,
    /// A GitHub App, in place of a token.
    pub app: Option<App>,
    /// A second GitHub App, which `pult serve` merges with. The identity above stays read-only.
    pub write_app: Option<App>,
    /// `owner/*` and `owner/repo` patterns for `owners generate` and `adoption`.
    #[serde(default)]
    pub scope: Vec<String>,
}

/// A GitHub App as the identity of a connection.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// The App's client ID or App ID.
    pub id: String,
    /// The App's private key in PEM form, as a secret reference.
    pub private_key: SecretRef,
}

/// How a connection authenticates.
pub enum Identity<'a> {
    /// With a token.
    Token(&'a SecretRef),
    /// As a GitHub App.
    App(&'a App),
}

impl Connection {
    /// The one identity of the connection; naming none or both is a config error.
    pub fn identity(&self) -> Result<Identity<'_>> {
        match (&self.token, &self.app) {
            (Some(token), None) => Ok(Identity::Token(token)),
            (None, Some(app)) => Ok(Identity::App(app)),
            _ => bail!("needs exactly one of `token` and `app`"),
        }
    }
}

/// Forges pult has an adapter for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForgeKind {
    /// GitHub or GitHub Enterprise.
    Github,
}

fn default_api_url() -> String {
    "https://api.github.com".to_owned()
}

impl Config {
    /// Read and validate `pult.toml` in the config directory.
    pub fn load(config_dir: &Path) -> Result<Self> {
        let path = config_dir.join("pult.toml");
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text).map_err(|e| toml_error(text, &e))?;
        for (id, connection) in &config.connections {
            connection
                .identity()
                .with_context(|| format!("connections.{}", id.0))?;
            for pattern in &connection.scope {
                if !is_repo_pattern(pattern) {
                    bail!(
                        "connections.{}.scope: {pattern:?} is not `owner/repo` or `owner/*`",
                        id.0
                    );
                }
            }
        }
        Ok(config)
    }
}

/// toml's message with the line and the key, without toml's own rendering: that quotes the source
/// line, which may hold a secret pasted where a reference belongs.
fn toml_error(text: &str, e: &toml::de::Error) -> anyhow::Error {
    let Some(span) = e.span() else {
        return anyhow!("{}", e.message());
    };
    let line = text[..span.start].matches('\n').count();
    let lines: Vec<&str> = text.lines().take(line + 1).map(str::trim).collect();
    let table = lines
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix('[')?.split(']').next());
    let key = lines
        .last()
        .filter(|l| !l.starts_with('['))
        .and_then(|l| l.split_once('='))
        .map(|(key, _)| key.trim());
    let path = match (table, key) {
        (Some(table), Some(key)) => format!("{table}.{key}"),
        (Some(table), None) => table.to_owned(),
        (None, Some(key)) => key.to_owned(),
        (None, None) => return anyhow!("line {}: {}", line + 1, e.message()),
    };
    anyhow!("line {}, key {path}: {}", line + 1, e.message())
}

fn is_repo_pattern(pattern: &str) -> bool {
    matches!(pattern.split_once('/'), Some((owner, repo)) if !owner.is_empty() && !repo.is_empty() && !repo.contains('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_precedence() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                vars.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        let all = env(&[
            ("PULT_STATE_DIR", "/own"),
            ("XDG_STATE_HOME", "/xdg"),
            ("HOME", "/home/alice"),
        ]);
        let pick = |flag: Option<&Path>, env: &dyn Fn(&str) -> Option<OsString>| {
            pick_dir(
                flag,
                "PULT_STATE_DIR",
                "XDG_STATE_HOME",
                ".local/state",
                env,
            )
            .unwrap()
        };
        assert_eq!(pick(Some(Path::new("/flag")), &all), Path::new("/flag"));
        assert_eq!(pick(None, &all), Path::new("/own"));
        let xdg = env(&[("XDG_STATE_HOME", "/xdg"), ("HOME", "/home/alice")]);
        assert_eq!(pick(None, &xdg), Path::new("/xdg/pult"));
        let home = env(&[("HOME", "/home/alice")]);
        assert_eq!(
            pick(None, &home),
            Path::new("/home/alice/.local/state/pult")
        );
        assert!(pick_dir(None, "A", "B", ".x", &env(&[])).is_err());
    }

    #[test]
    fn parses_spec_example() {
        let config = Config::parse(
            r#"
            [connections.github]
            forge = "github"
            token = { command = ["gh", "auth", "token", "--user", "alice"] }
            scope = ["alice/*", "octo-org/*"]
            "#,
        )
        .unwrap();
        let github = &config.connections[&ConnectionId("github".into())];
        assert_eq!(github.forge, ForgeKind::Github);
        assert_eq!(github.api_url, "https://api.github.com");
        assert_eq!(github.scope, ["alice/*", "octo-org/*"]);
    }

    #[test]
    fn a_connection_has_one_identity() {
        let parse = |identity: &str| {
            Config::parse(&format!("[connections.gh]\nforge = \"github\"\n{identity}"))
        };
        let app = "app = { id = \"Iv1.abc\", private_key = { file = \"/key.pem\" } }\n";
        let config = parse(app).unwrap();
        let Identity::App(got) = config.connections[&ConnectionId("gh".into())]
            .identity()
            .unwrap()
        else {
            panic!("not an App");
        };
        assert_eq!(got.id, "Iv1.abc");
        assert_eq!(got.private_key, SecretRef::File("/key.pem".into()));
        for bad in ["", &format!("{app}token = {{ env = \"T\" }}\n")] {
            let msg = format!("{:#}", parse(bad).unwrap_err());
            assert!(msg.contains("connections.gh: needs exactly one"), "{msg}");
        }
        let both = parse(&format!("{app}write_{app}")).unwrap();
        assert!(
            both.connections[&ConnectionId("gh".into())]
                .write_app
                .is_some()
        );
        let pasted = parse("app = { id = \"1\", private_key = \"s3cret\" }\n").unwrap_err();
        assert!(!format!("{pasted:#}").contains("s3cret"), "{pasted:#}");
    }

    #[test]
    fn rejects_unknown_keys_plain_tokens_and_bad_scope() {
        let base = r#"
            [connections.github]
            forge = "github"
            token = { env = "GH_TOKEN" }
        "#;
        let err = Config::parse(&format!("{base}app_id = 1\n")).unwrap_err();
        assert!(format!("{err:#}").contains("app_id"), "{err:#}");
        let err =
            Config::parse(&base.replace(r#"{ env = "GH_TOKEN" }"#, r#""ghp_s3cret""#)).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            !msg.contains("ghp_s3cret") && msg.contains("line 4"),
            "{msg}"
        );
        assert!(Config::parse(&base.replace("github\"\n", "gitlab\"\n")).is_err());
        let err = Config::parse(&format!("{base}scope = \"alice/*\"\n")).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("line 5, key connections.github.scope"),
            "{msg}"
        );
        let err = Config::parse(&base.replace(r#"{ env = "GH_TOKEN" }"#, "12345678")).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            !msg.contains("12345678") && msg.contains("key connections.github.token"),
            "{msg}"
        );
        let err = Config::parse(&format!("{base}scope = [\"alice\"]\n")).unwrap_err();
        assert!(
            format!("{err:#}").contains("connections.github.scope"),
            "{err:#}"
        );
    }

    #[test]
    fn load_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pult.toml"), "typo = 1\n").unwrap();
        let err = Config::load(dir.path()).unwrap_err();
        assert!(format!("{err:#}").contains("pult.toml"), "{err:#}");
    }
}
