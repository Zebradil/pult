//! `pult owners generate` (docs/spec.md §7.3): ownership verdicts with the generator's admin
//! fallback (§7.2), written to `owners.toml` atomically.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use jiff::Timestamp;

use crate::api::ForgeProvider;
use crate::domain::{ConnectionId, RepoName, Team};
use crate::forge::{self, Forge, ForgeError};
use crate::owners::{self, OwnersFile};
use crate::store::Store;

/// How the entries of the regenerated connections compare with the file before.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Repositories new to the file.
    pub added: usize,
    /// Repositories whose `owned` flipped.
    pub changed: usize,
    /// Repositories no longer in the mirror nor asked for.
    pub removed: usize,
}

/// Compute the verdict for every repository of each connection in the mirror plus `extra`,
/// replace those connections' tables in the `owners.toml` at `path` (other connections stay),
/// and rewrite the file atomically. Any forge error leaves the file untouched.
pub fn generate(
    path: &Path,
    store: &Store,
    forges: &dyn ForgeProvider,
    connections: &[ConnectionId],
    extra: &[RepoName],
    now: Timestamp,
) -> Result<Counts> {
    let mut file = OwnersFile::load(path)?;
    let mut counts = Counts::default();
    for conn in connections {
        let forge = forges.forge(conn)?;
        let mut repos = store.repos(conn)?;
        repos.extend(extra.iter().cloned());
        repos.sort();
        repos.dedup();
        let teams = forge
            .current_teams()
            .context("reading the current user's teams")?;
        let mut table = BTreeMap::new();
        for repo in repos {
            let verdict = match lookup(forge, &repo, &teams) {
                Ok(verdict) => verdict,
                Err(e @ ForgeError::Forbidden(_)) => owners::denied(&e),
                Err(e) => {
                    return Err(e).with_context(|| format!("reading ownership of {}", repo.0));
                }
            };
            table.insert(repo.0, verdict);
        }
        let old = file.0.insert(conn.clone(), table).unwrap_or_default();
        let new = &file.0[conn];
        for (repo, o) in new {
            match old.get(repo) {
                None => counts.added += 1,
                Some(before) if before.owned != o.owned => counts.changed += 1,
                Some(_) => {}
            }
        }
        counts.removed += old.keys().filter(|r| !new.contains_key(*r)).count();
    }
    write_atomic(path, &file.render(now))?;
    Ok(counts)
}

/// Write via a temporary file in the same directory and a rename, so readers never see half a
/// file.
/// The generator's verdict (§7.2): CODEOWNERS, then the permission when it names no team.
fn lookup(forge: &dyn Forge, repo: &RepoName, teams: &[Team]) -> forge::Result<owners::Ownership> {
    let codeowners = forge.codeowners(repo)?;
    let permission = match codeowners.as_deref().and_then(owners::primary_team) {
        Some(_) => None,
        None => forge.permission(repo)?,
    };
    Ok(owners::verdict(codeowners.as_deref(), teams, permission))
}

fn write_atomic(path: &Path, content: &str) -> Result<()> {
    let name = path
        .file_name()
        .with_context(|| format!("{} is not a file path", path.display()))?;
    let tmp = path.with_file_name(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let written = write_synced(&tmp, content)
        .with_context(|| format!("writing {}", tmp.display()))
        .and_then(|()| {
            std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Write and fsync, so a crash after the rename cannot leave an empty file at the final path.
fn write_synced(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Permission, Team, Thread};
    use crate::testing::{FakeForge, thread};

    fn repo(name: &str) -> RepoName {
        RepoName(name.into())
    }

    #[test]
    fn generates_with_admin_fallback_and_counts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owners.toml");
        std::fs::write(
            &path,
            "[github]\n\
             \"alice/gone\" = { owned = true, why = \"x\" }\n\
             \"octo-org/api\" = { owned = false, why = \"x\" }\n\
             [forgejo]\n\
             \"alice/x\" = { owned = true, why = \"kept\" }\n",
        )
        .unwrap();
        let store = Store::open_in_memory().unwrap();
        let gh = ConnectionId("github".into());
        for (id, name) in [("1", "octo-org/api"), ("2", "octo-org/web")] {
            let t = Thread {
                repo: repo(name),
                ..thread(id)
            };
            store.upsert_thread(&gh, &t).unwrap();
        }
        let mut forge = FakeForge::default();
        forge.teams = vec![Team {
            org: "octo-org".into(),
            slug: "platform".into(),
        }];
        forge.codeowners.insert(
            repo("octo-org/api"),
            "* @octo-org/platform @octo-org/backup\n".into(),
        );
        forge
            .codeowners
            .insert(repo("octo-org/web"), "* @octo-org/frontend\n".into());
        forge
            .permissions
            .insert(repo("alice/dotfiles"), Permission::Admin);

        let now: Timestamp = "2026-12-10T09:00:00Z".parse().unwrap();
        let counts =
            generate(&path, &store, &forge, &[gh], &[repo("alice/dotfiles")], now).unwrap();
        assert_eq!(
            counts,
            Counts {
                added: 2,
                changed: 1,
                removed: 1
            }
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Generated by `pult owners generate` at 2026-12-10T09:00:00Z"));
        assert!(text.contains(
            "[github]\n\
             \"alice/dotfiles\" = { owned = true, why = \"permission admin, no CODEOWNERS team\" }\n\
             \"octo-org/api\" = { owned = true, why = \"CODEOWNERS primary team octo-org/platform\" }\n\
             \"octo-org/web\" = { owned = false, why = \"CODEOWNERS primary team octo-org/frontend\" }\n"
        ), "{text}");
        assert!(text.contains("\"alice/x\" = { owned = true, why = \"kept\" }"));
        let parsed = OwnersFile::parse(&text).unwrap();
        assert_eq!(parsed.0.len(), 2);
        // Permission is read only where CODEOWNERS names no team.
        let permission_calls = forge
            .calls()
            .into_iter()
            .filter(|c| matches!(c, crate::testing::Call::Permission(_)))
            .count();
        assert_eq!(permission_calls, 1);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "temporary file left behind");
    }

    #[test]
    fn a_denied_repository_is_not_owned_and_the_rest_is_written() {
        use crate::testing::Call;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owners.toml");
        let store = Store::open_in_memory().unwrap();
        let gh = ConnectionId("github".into());
        let forge = FakeForge::default();
        let denied = || ForgeError::Forbidden("HTTP 403".into());
        forge.fail(Call::Codeowners(repo("sso-org/api")), denied());
        forge.fail(Call::Permission(repo("alice/x")), denied());
        let now: Timestamp = "2026-12-10T09:00:00Z".parse().unwrap();
        let extra = [repo("sso-org/api"), repo("alice/x"), repo("alice/y")];
        generate(
            &path,
            &store,
            &forge,
            std::slice::from_ref(&gh),
            &extra,
            now,
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for denied in ["sso-org/api", "alice/x"] {
            assert!(
                text.contains(&format!(
                    "\"{denied}\" = {{ owned = false, why = \"unreadable: forge denied access: HTTP 403\" }}"
                )),
                "{text}"
            );
        }
        assert!(text.contains("\"alice/y\" = { owned = false, why = \"no CODEOWNERS team\" }"));

        forge.fail(
            Call::Codeowners(repo("alice/y")),
            ForgeError::Unauthorized("HTTP 401".into()),
        );
        let e = generate(&path, &store, &forge, &[gh], &extra, now).unwrap_err();
        assert!(
            format!("{e:#}").contains("reading ownership of alice/y"),
            "{e:#}"
        );
    }

    #[test]
    fn failed_write_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        // A non-empty directory where the file belongs makes the rename fail.
        let path = dir.path().join("owners.toml");
        std::fs::create_dir_all(path.join("x")).unwrap();
        assert!(write_atomic(&path, "x").is_err());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["owners.toml"]);
    }
}
