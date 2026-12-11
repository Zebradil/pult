//! Secret references and their resolution (spec §2.3). A [`SecretRef`] in config says where a
//! secret lives; [`SecretRef::resolve`] reads it. Errors and `Debug` output never contain the value.

use std::fmt;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Where a secret lives: a TOML inline table with exactly one key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretRef {
    /// `{ env = "GH_TOKEN" }`: an environment variable.
    Env(String),
    /// `{ file = "~/.config/pult/token" }`: a file's content; `~/` expands to `$HOME`.
    File(String),
    /// `{ command = ["gh", "auth", "token"] }`: a command's stdout, run without a shell.
    Command(Vec<String>),
}

fn not_a_table<E: de::Error>() -> E {
    E::custom("a secret must be a table such as { env = \"GH_TOKEN\" }, never the value itself")
}

// Hand-written so that a plain string, which is likely the secret itself, never appears in the
// error: serde's derived messages quote the offending value.
impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OneKeyTable;

        impl<'de> Visitor<'de> for OneKeyTable {
            type Value = SecretRef;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a table with one key: env, file or command")
            }

            fn visit_str<E: de::Error>(self, _: &str) -> Result<SecretRef, E> {
                Err(not_a_table())
            }

            fn visit_i64<E: de::Error>(self, _: i64) -> Result<SecretRef, E> {
                Err(not_a_table())
            }

            fn visit_u64<E: de::Error>(self, _: u64) -> Result<SecretRef, E> {
                Err(not_a_table())
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<SecretRef, E> {
                Err(not_a_table())
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<SecretRef, E> {
                Err(not_a_table())
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SecretRef, A::Error> {
                const KEYS: &[&str] = &["env", "file", "command"];
                let one_key =
                    || de::Error::custom("a secret has exactly one key: env, file or command");
                let key: String = map.next_key()?.ok_or_else(one_key)?;
                let secret = match key.as_str() {
                    "env" => SecretRef::Env(map.next_value()?),
                    "file" => SecretRef::File(map.next_value()?),
                    "command" => SecretRef::Command(map.next_value()?),
                    other => return Err(de::Error::unknown_field(other, KEYS)),
                };
                if map.next_key::<String>()?.is_some() {
                    return Err(one_key());
                }
                Ok(secret)
            }
        }

        deserializer.deserialize_any(OneKeyTable)
    }
}

/// A resolved secret value. `Debug` hides it; read it with [`Secret::expose`].
pub struct Secret(String);

impl Secret {
    /// The secret value, for the one place that sends it (an auth header).
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl SecretRef {
    /// Read the secret. Callers resolve it on first forge use and keep the result (spec §2.3).
    pub fn resolve(&self) -> Result<Secret> {
        let (value, source) = match self {
            Self::Env(name) => (
                match std::env::var(name) {
                    Ok(value) => value,
                    Err(std::env::VarError::NotPresent) => String::new(),
                    Err(std::env::VarError::NotUnicode(_)) => {
                        bail!("environment variable {name} is not UTF-8")
                    }
                },
                format!("environment variable {name}"),
            ),
            Self::File(path) => {
                let path = expand_home(path)?;
                let text = std::fs::read_to_string(&path)
                    .with_context(|| format!("reading secret file {}", path.display()))?;
                (text, format!("secret file {}", path.display()))
            }
            Self::Command(argv) => (
                run(argv, COMMAND_TIMEOUT)?,
                format!("secret command {argv:?}"),
            ),
        };
        let value = value.trim();
        if value.is_empty() {
            bail!("{source} is unset or empty");
        }
        Ok(Secret(value.to_owned()))
    }
}

fn expand_home(path: &str) -> Result<PathBuf> {
    match path.strip_prefix("~/") {
        Some(rest) => {
            let home = std::env::var_os("HOME").context("cannot expand ~/: HOME is not set")?;
            Ok(PathBuf::from(home).join(rest))
        }
        None => Ok(PathBuf::from(path)),
    }
}

/// Run `argv` without a shell and return its stdout; a non-zero exit quotes stderr's first line.
fn run(argv: &[String], timeout: Duration) -> Result<String> {
    let (program, args) = argv.split_first().context("secret command is empty")?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running secret command {program}"))?;
    // Drain both pipes on threads so a chatty command cannot block on a full pipe.
    let drain = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            pipe.read_to_end(&mut buf).map(|_| buf)
        })
    };
    let stdout = drain(Box::new(child.stdout.take().expect("piped stdout")));
    let stderr = drain(Box::new(child.stderr.take().expect("piped stderr")));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "secret command {program} timed out after {}s",
                timeout.as_secs_f32()
            );
        }
        thread::sleep(Duration::from_millis(20));
    };
    let joined = |handle: thread::JoinHandle<std::io::Result<Vec<u8>>>| {
        handle
            .join()
            .map_err(|_| anyhow!("reading output of secret command {program}"))?
            .with_context(|| format!("reading output of secret command {program}"))
    };
    let stdout = joined(stdout)?;
    let stderr = joined(stderr)?;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        let first = stderr.lines().next().unwrap_or("").trim();
        bail!("secret command {program} failed ({status}): {first}");
    }
    String::from_utf8(stdout)
        .map_err(|_| anyhow!("secret command {program} printed non-UTF-8 output"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Vec<String> {
        vec!["/bin/sh".into(), "-c".into(), script.into()]
    }

    fn parse(toml: &str) -> Result<SecretRef, toml::de::Error> {
        #[derive(Deserialize)]
        struct Holder {
            token: SecretRef,
        }
        toml::from_str::<Holder>(toml).map(|h| h.token)
    }

    #[test]
    fn parses_one_key_tables_only() {
        assert_eq!(
            parse(r#"token = { env = "GH_TOKEN" }"#).unwrap(),
            SecretRef::Env("GH_TOKEN".into())
        );
        assert_eq!(
            parse(r#"token = { command = ["gh", "auth", "token"] }"#).unwrap(),
            SecretRef::Command(vec!["gh".into(), "auth".into(), "token".into()])
        );
        let err = parse(r#"token = "ghp_plain""#).unwrap_err();
        assert!(!err.message().contains("ghp_plain"), "{}", err.message());
        let err = parse("token = 12345678").unwrap_err();
        assert!(!err.message().contains("12345678"), "{}", err.message());
        assert!(parse(r#"token = { env = "A", file = "b" }"#).is_err());
        assert!(parse(r#"token = { vault = "x" }"#).is_err());
    }

    #[test]
    fn command_output_is_trimmed() {
        let secret = SecretRef::Command(sh("echo '  s3cret  '"))
            .resolve()
            .unwrap();
        assert_eq!(secret.expose(), "s3cret");
        assert_eq!(format!("{secret:?}"), "Secret(..)");
    }

    #[test]
    fn command_failure_quotes_first_stderr_line() {
        let err = SecretRef::Command(sh(
            "echo s3cret; echo 'no account' >&2; echo more >&2; exit 3",
        ))
        .resolve()
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("no account"), "{msg}");
        assert!(!msg.contains("more") && !msg.contains("s3cret"), "{msg}");
    }

    #[test]
    fn command_times_out() {
        let err = run(&sh("while :; do :; done"), Duration::from_millis(100)).unwrap_err();
        assert!(format!("{err:#}").contains("timed out"), "{err:#}");
    }

    #[test]
    fn empty_values_are_errors() {
        assert!(SecretRef::Command(sh("echo '   '")).resolve().is_err());
        assert!(
            SecretRef::Env("PULT_TEST_SURELY_UNSET_VARIABLE".into())
                .resolve()
                .is_err()
        );
    }

    #[test]
    fn file_secret_and_errors_hide_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        std::fs::write(&path, "s3cret\n").unwrap();
        let file = SecretRef::File(path.display().to_string());
        assert_eq!(file.resolve().unwrap().expose(), "s3cret");

        std::fs::write(&path, "\n").unwrap();
        let msg = format!("{:#}", file.resolve().unwrap_err());
        assert!(msg.contains("is unset or empty"), "{msg}");
        let missing = SecretRef::File(dir.path().join("nope").display().to_string());
        assert!(missing.resolve().is_err());
    }
}
