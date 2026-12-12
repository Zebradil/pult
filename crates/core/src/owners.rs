//! Repository ownership (docs/spec.md §7): patterns, the CODEOWNERS primary team, the verdict,
//! the resolution order and the `owners.toml` format (§2.5). Pure: callers do the forge and store
//! I/O.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context as _, Result};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::domain::{ConnectionId, Permission, RepoName, Team};

/// Whether `pattern` (`owner/repo` or `owner/*`) matches `repo`, case-insensitively. Other
/// patterns go through the same comparison, as in gh-tamis, and may match no repository.
pub fn matches(pattern: &str, repo: &str) -> bool {
    match pattern.strip_suffix("/*") {
        Some(owner) => repo
            .split_once('/')
            .is_some_and(|(o, _)| o.eq_ignore_ascii_case(owner)),
        None => pattern.eq_ignore_ascii_case(repo),
    }
}

/// Whether `pattern` has the form `owner/repo` or `owner/*` (§2.4).
pub fn valid_pattern(pattern: &str) -> bool {
    pattern.split_once('/').is_some_and(|(owner, name)| {
        !owner.is_empty()
            && !name.is_empty()
            && !owner.contains('*')
            && !name.contains('/')
            && (name == "*" || !name.contains('*'))
    })
}

/// The primary team of a repository: the first `@org/team` on the last CODEOWNERS line whose
/// pattern is `*` (GitHub applies the last match), as `org/team`. Later teams are backups;
/// path-specific lines are ignored, so ownership is per repository (§7.2).
pub fn primary_team(codeowners: &str) -> Option<String> {
    codeowners
        .lines()
        .map(|l| l.split('#').next().unwrap_or_default())
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            (parts.next() == Some("*")).then_some(parts)
        })
        .next_back()?
        .filter_map(|o| o.strip_prefix('@'))
        .find(|o| o.contains('/'))
        .map(str::to_owned)
}

/// An ownership verdict with its reason; also an `owners.toml` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ownership {
    /// The repository is mine.
    pub owned: bool,
    /// Why, for review in `owners.toml` and the cache.
    pub why: String,
}

/// The ownership verdict (§7.2) from the repository's CODEOWNERS text, if any, and the current
/// user's teams. With a primary team: owned exactly when it is one of `my_teams`. Without one:
/// owned exactly when `permission` is `admin`. Only the generator passes `permission`; the live
/// lookup passes `None`, so a repository without a primary team is not owned (gh-tamis parity).
pub fn verdict(
    codeowners: Option<&str>,
    my_teams: &[Team],
    permission: Option<Permission>,
) -> Ownership {
    if let Some(team) = codeowners.and_then(primary_team) {
        return Ownership {
            owned: my_teams
                .iter()
                .any(|t| team.eq_ignore_ascii_case(&format!("{}/{}", t.org, t.slug))),
            why: format!("CODEOWNERS primary team {team}"),
        };
    }
    match permission {
        Some(p) => Ownership {
            owned: p == Permission::Admin,
            why: format!(
                "permission {}, no CODEOWNERS team",
                format!("{p:?}").to_lowercase()
            ),
        },
        None => Ownership {
            owned: false,
            why: "no CODEOWNERS team".into(),
        },
    }
}

/// The verdict for a repository the forge denies reading (spec §7.4): not owned, saying why.
pub fn denied(error: &crate::forge::ForgeError) -> Ownership {
    Ownership {
        owned: false,
        why: format!("unreadable: {error}"),
    }
}

/// Resolution (§7.1) over inputs the caller has gathered: the `not_owned` and `owned` patterns
/// of `triage.toml`, the `owners.toml` entry, and a fresh cache entry. `None` means a live lookup
/// is needed.
pub fn resolve(
    repo: &str,
    owned: &[String],
    not_owned: &[String],
    generated: Option<bool>,
    cached: Option<bool>,
) -> Option<bool> {
    if not_owned.iter().any(|p| matches(p, repo)) {
        Some(false)
    } else if owned.iter().any(|p| matches(p, repo)) {
        Some(true)
    } else {
        generated.or(cached)
    }
}

/// `owners.toml` (§2.5): per connection id, repositories and their verdicts, sorted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnersFile(pub BTreeMap<ConnectionId, BTreeMap<String, Ownership>>);

impl OwnersFile {
    /// Reads `owners.toml` at `path`; a missing file is empty, since the file is optional.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(src) => Self::parse(&src).with_context(|| format!("parse {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }

    /// Parses `owners.toml` content.
    pub fn parse(src: &str) -> Result<Self> {
        Ok(toml::from_str(src)?)
    }

    /// The entry for `repo` of `connection`. Repository names compare case-insensitively, as
    /// the forge treats them.
    pub fn get(&self, connection: &ConnectionId, repo: &RepoName) -> Option<&Ownership> {
        self.0
            .get(connection)?
            .iter()
            .find(|(r, _)| r.eq_ignore_ascii_case(&repo.0))
            .map(|(_, o)| o)
    }

    /// The file content with the generator header (§2.5): one table per connection, one inline
    /// table per repository.
    pub fn render(&self, generated_at: Timestamp) -> String {
        let mut out = format!(
            "# Generated by `pult owners generate` at {generated_at}. Do not edit: rerun the \
             generator, and put\n# overrides into triage.toml `owned` / `not_owned`.\n"
        );
        for (connection, repos) in &self.0 {
            out.push_str(&format!("[{}]\n", key(&connection.0)));
            for (repo, o) in repos {
                out.push_str(&format!(
                    "{} = {{ owned = {}, why = {} }}\n",
                    key(repo),
                    o.owned,
                    toml::Value::from(o.why.as_str())
                ));
            }
        }
        out
    }
}

/// A TOML key: bare when it can be, quoted otherwise.
fn key(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        s.to_owned()
    } else {
        toml::Value::from(s).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_patterns() {
        assert!(matches("Zebradil/*", "zebradil/know"));
        assert!(matches("org/repo", "org/repo"));
        assert!(matches("Org/Repo", "org/repo"));
        assert!(!matches("org/repo", "org/repo2"));
        assert!(!matches("org/*", "organisation/repo"));
        assert!(matches("octo-org", "OCTO-ORG"), "malformed: literal match");
        assert!(!matches("octo-org", "octo-org/api"));
    }

    #[test]
    fn pattern_validity() {
        for ok in ["octo-org/api", "octo-org/*", "a/b.c"] {
            assert!(valid_pattern(ok), "{ok}");
        }
        for bad in [
            "octo-org",
            "/api",
            "octo-org/",
            "*/api",
            "a/b/c",
            "a/b*",
            "",
        ] {
            assert!(!valid_pattern(bad), "{bad}");
        }
    }

    #[test]
    fn first_team_on_last_star_line() {
        let co = "\
# owners
* @old/team
* @alice @org/primary @org/backup  # comment
/charts/ @org/other
";
        assert_eq!(primary_team(co).as_deref(), Some("org/primary"));
        assert_eq!(primary_team("* @alice @bob"), None);
        assert_eq!(primary_team("/docs/ @org/docs"), None);
        assert_eq!(primary_team("# * @org/commented"), None);
        assert_eq!(primary_team(""), None);
    }

    fn team(org: &str, slug: &str) -> Team {
        Team {
            org: org.into(),
            slug: slug.into(),
        }
    }

    #[test]
    fn verdict_by_primary_team() {
        let mine = [team("Octo-Org", "Platform")];
        let co = "* @octo-org/platform @octo-org/frontend";
        let v = verdict(Some(co), &mine, Some(Permission::Read));
        assert_eq!(
            v,
            Ownership {
                owned: true,
                why: "CODEOWNERS primary team octo-org/platform".into()
            }
        );
        // A primary team decides even against admin permission.
        let other = "* @octo-org/frontend @octo-org/platform";
        let v = verdict(Some(other), &mine, Some(Permission::Admin));
        assert!(!v.owned);
        assert_eq!(v.why, "CODEOWNERS primary team octo-org/frontend");
    }

    #[test]
    fn verdict_without_primary_team() {
        let admin = verdict(Some("* @alice"), &[], Some(Permission::Admin));
        assert_eq!(
            admin,
            Ownership {
                owned: true,
                why: "permission admin, no CODEOWNERS team".into()
            }
        );
        let write = verdict(None, &[], Some(Permission::Write));
        assert_eq!(
            (write.owned, write.why.as_str()),
            (false, "permission write, no CODEOWNERS team")
        );
        let live = verdict(None, &[team("octo-org", "platform")], None);
        assert_eq!(
            (live.owned, live.why.as_str()),
            (false, "no CODEOWNERS team")
        );
    }

    #[test]
    fn resolution_order() {
        let owned = ["octo-org/*".to_owned()];
        let not_owned = ["octo-org/web".to_owned()];
        let r = |repo, generated, cached| resolve(repo, &owned, &not_owned, generated, cached);
        assert_eq!(r("octo-org/web", Some(true), Some(true)), Some(false));
        assert_eq!(r("octo-org/api", Some(false), Some(false)), Some(true));
        assert_eq!(r("example/repo", Some(false), Some(true)), Some(false));
        assert_eq!(r("example/repo", None, Some(true)), Some(true));
        assert_eq!(r("example/repo", None, None), None);
    }

    const SAMPLE: &str = r#"# Generated by `pult owners generate` at 2026-12-10T09:00:00Z. Do not edit: rerun the generator, and put
# overrides into triage.toml `owned` / `not_owned`.
[github]
"alice/dotfiles" = { owned = true, why = "permission admin, no CODEOWNERS team" }
"octo-org/api" = { owned = true, why = "CODEOWNERS primary team octo-org/platform" }
"octo-org/web" = { owned = false, why = "CODEOWNERS primary team octo-org/frontend" }
"#;

    #[test]
    fn owners_file_round_trip() {
        let file = OwnersFile::parse(SAMPLE).unwrap();
        let at = "2026-12-10T09:00:00Z".parse().unwrap();
        assert_eq!(file.render(at), SAMPLE);

        let github = ConnectionId("github".into());
        let web = file.get(&github, &RepoName("Octo-Org/Web".into())).unwrap();
        assert!(!web.owned);
        assert!(
            file.get(&github, &RepoName("example/repo".into()))
                .is_none()
        );
        assert!(
            file.get(
                &ConnectionId("forgejo".into()),
                &RepoName("octo-org/web".into())
            )
            .is_none()
        );
    }

    #[test]
    fn render_quotes_what_needs_it() {
        let mut file = OwnersFile::default();
        file.0
            .entry(ConnectionId("my host".into()))
            .or_default()
            .insert(
                "a/b".into(),
                Ownership {
                    owned: false,
                    why: "quote \" and \\".into(),
                },
            );
        let text = file.render(Timestamp::UNIX_EPOCH);
        assert!(text.contains("[\"my host\"]\n"), "{text}");
        assert_eq!(OwnersFile::parse(&text).unwrap(), file);
    }

    #[test]
    fn owners_file_rejects_unknown_fields_and_tolerates_absence() {
        assert!(
            OwnersFile::parse("[github]\n\"a/b\" = { owned = true, why = \"\", x = 1 }").is_err()
        );
        let missing = OwnersFile::load(Path::new("/nonexistent/owners.toml")).unwrap();
        assert_eq!(missing, OwnersFile::default());
    }
}
