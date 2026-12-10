//! Pull request facts (spec §3.2).

use pult_core::domain::{Actor, PullFacts, PullState, RepoName};
use pult_core::forge::Result;
use serde::Deserialize;

use crate::client::Client;

#[derive(Deserialize)]
struct Pull {
    number: u64,
    html_url: String,
    user: User,
    state: String,
    merged_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    requested_reviewers: Vec<User>,
    #[serde(default)]
    requested_teams: Vec<TeamRef>,
}

#[derive(Deserialize)]
pub(crate) struct User {
    pub(crate) login: String,
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Deserialize)]
struct TeamRef {
    slug: String,
}

pub(crate) fn pull(client: &Client, repo: &RepoName, number: u64) -> Result<Option<PullFacts>> {
    let pull: Option<Pull> = client.get_json(&format!("/repos/{}/pulls/{number}", repo.0))?;
    Ok(pull.map(|p| PullFacts {
        number: p.number,
        author: Actor {
            bot: p.user.kind == "Bot",
            login: p.user.login,
        },
        state: match (p.state.as_str(), p.merged_at) {
            ("open", _) => PullState::Open,
            (_, Some(_)) => PullState::Merged,
            _ => PullState::Closed,
        },
        draft: p.draft,
        requested_reviewers: p.requested_reviewers.into_iter().map(|u| u.login).collect(),
        requested_teams: p.requested_teams.into_iter().map(|t| t.slug).collect(),
        web_url: p.html_url,
    }))
}
