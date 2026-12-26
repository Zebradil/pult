//! Current user and teams, CODEOWNERS and repository permission (spec §7.2).

use pult_core::domain::{Permission, RepoName, Team};
use pult_core::forge::Result;
use serde::Deserialize;

use anyhow::Context as _;

use crate::client::{Client, check, required};
use crate::pulls::User;

/// Where GitHub reads CODEOWNERS, in its lookup order.
const CODEOWNERS: [&str; 3] = [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];

#[derive(Deserialize)]
struct UserTeam {
    slug: String,
    organization: User,
}

#[derive(Deserialize)]
struct Repo {
    permissions: Option<Permissions>,
}

#[derive(Deserialize)]
struct Permissions {
    admin: bool,
    #[serde(default)]
    maintain: bool,
    push: bool,
    #[serde(default)]
    triage: bool,
    pull: bool,
}

pub(crate) fn current_user(client: &Client) -> Result<String> {
    let user: Option<User> = client.get_json("/user")?;
    Ok(required("GET /user", user)?.login)
}

pub(crate) fn current_teams(client: &Client) -> Result<Vec<Team>> {
    let teams: Vec<UserTeam> = client.get_all("/user/teams?per_page=100")?;
    Ok(teams
        .into_iter()
        .map(|t| Team {
            org: t.organization.login,
            slug: t.slug,
        })
        .collect())
}

pub(crate) fn codeowners(client: &Client, repo: &RepoName) -> Result<Option<String>> {
    for path in CODEOWNERS {
        let path = format!("/repos/{}/contents/{path}", repo.0);
        let what = format!("GET {path}");
        let req = client.get(&path, "application/vnd.github.raw+json")?;
        if let Some(mut res) = check(&what, req.call())? {
            return Ok(Some(res.body_mut().read_to_string().with_context(|| what)?));
        }
    }
    Ok(None)
}

pub(crate) fn permission(client: &Client, repo: &RepoName) -> Result<Option<Permission>> {
    let repo: Option<Repo> = client.get_json(&format!("/repos/{}", repo.0))?;
    let Some(p) = repo.and_then(|r| r.permissions) else {
        return Ok(None);
    };
    Ok([
        (p.admin, Permission::Admin),
        (p.maintain, Permission::Maintain),
        (p.push, Permission::Write),
        (p.triage, Permission::Triage),
        (p.pull, Permission::Read),
    ]
    .into_iter()
    .find_map(|(has, level)| has.then_some(level)))
}
