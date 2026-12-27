//! HTTP plumbing for the GitHub REST API: headers, status mapping and `Link` pagination.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context as _, anyhow};
use jiff::{SignedDuration, Timestamp};
use pult_core::forge::{ForgeError, Result};
use serde::de::DeserializeOwned;
use ureq::config::RedirectAuthHeaders;
use ureq::http::Response;
use ureq::typestate::{WithBody, WithoutBody};
use ureq::{Agent, Body, RequestBuilder};

use crate::app::{AccessToken, App, AppFacts, Coverage, Installation, Installations};

pub(crate) const JSON: &str = "application/vnd.github+json";

pub(crate) enum Auth {
    Token(String),
    App(App, Mutex<Installations>),
}

pub(crate) struct Client {
    agent: Agent,
    api_url: String,
    auth: Auth,
}

impl Client {
    pub(crate) fn new(api_url: &str, auth: Auth) -> Self {
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .user_agent(concat!("pult/", env!("CARGO_PKG_VERSION")))
            // A hung connection would otherwise block a scheduled sync forever.
            .timeout_global(Some(Duration::from_secs(60)))
            // Renamed repositories answer 301; the redirect must keep the token to find them.
            .redirect_auth_headers(RedirectAuthHeaders::SameHost)
            .build()
            .into();
        Self {
            agent,
            api_url: api_url.trim_end_matches('/').to_owned(),
            auth,
        }
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_owned()
        } else {
            format!("{}{path}", self.api_url)
        }
    }

    /// A GET of `path` (relative to the API URL, or absolute) with auth and version headers.
    pub(crate) fn get(&self, path: &str, accept: &str) -> Result<RequestBuilder<WithoutBody>> {
        let token = self.token(owner_of(path))?;
        Ok(headers(self.agent.get(self.url(path)), &token, accept))
    }

    /// GET `path` as JSON; `None` on 404.
    pub(crate) fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>> {
        let what = format!("GET {path}");
        check(&what, self.get(path, JSON)?.call())?
            .map(|mut res| decode(&what, &mut res))
            .transpose()
    }

    /// Every item of a list endpoint, following `Link: rel="next"`. 404 is an error.
    pub(crate) fn get_all<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let what = format!("GET {path}");
        let res = check(&what, self.get(path, JSON)?.call())?;
        self.pages(path, required(&what, res)?)
    }

    /// The items of `res`, the answer to a GET of `path`, and of every page after it.
    pub(crate) fn pages<T: DeserializeOwned>(
        &self,
        path: &str,
        res: Response<Body>,
    ) -> Result<Vec<T>> {
        // GitHub's links name a repository by number, so the owner comes from `path`.
        self.follow(path, &self.token(owner_of(path))?, res)
    }

    /// [`Client::pages`] with the token given.
    fn follow<T: DeserializeOwned>(
        &self,
        path: &str,
        token: &str,
        mut res: Response<Body>,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        let mut what = format!("GET {path}");
        loop {
            let next = header(&res, "link").and_then(|h| next_link(&h));
            items.extend(decode::<Vec<T>>(&what, &mut res)?);
            let Some(next) = next else {
                return Ok(items);
            };
            // The token goes with the request, so never follow a link off the API host.
            if !next.starts_with(&format!("{}/", self.api_url)) {
                return Err(anyhow!("{what}: next page {next} is outside the API URL").into());
            }
            what = format!("GET {next}");
            let req = headers(self.agent.get(&next), token, JSON);
            res = required(&what, check(&what, req.call())?)?;
        }
    }

    /// POST a GraphQL query about `owner`'s repositories. The endpoint sits next to the REST root:
    /// `/graphql` on github.com, `/api/graphql` beside `/api/v3` on GitHub Enterprise.
    pub(crate) fn graphql(&self, owner: &str, body: &serde_json::Value) -> Result<Response<Body>> {
        let base = self.api_url.strip_suffix("/v3").unwrap_or(&self.api_url);
        let what = "POST graphql";
        let token = self.token(Some(owner))?;
        let req = headers(self.agent.post(format!("{base}/graphql")), &token, JSON);
        required(what, check(what, req.send_json(body))?)
    }

    pub(crate) fn patch(&self, path: &str) -> Result<()> {
        self.send_empty("PATCH", path, self.agent.patch(self.url(path)))
    }

    pub(crate) fn delete(&self, path: &str) -> Result<()> {
        let req = self.agent.delete(self.url(path)).force_send_body();
        self.send_empty("DELETE", path, req)
    }

    /// POST `body` as JSON and read the answer.
    pub(crate) fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let what = format!("POST {path}");
        let token = self.token(owner_of(path))?;
        let req = headers(self.agent.post(self.url(path)), &token, JSON);
        decode(
            &what,
            &mut required(&what, check(&what, req.send_json(body))?)?,
        )
    }

    /// PATCH with `body` as JSON.
    pub(crate) fn patch_json(&self, path: &str, body: &serde_json::Value) -> Result<()> {
        let what = format!("PATCH {path}");
        let token = self.token(owner_of(path))?;
        let req = headers(self.agent.patch(self.url(path)), &token, JSON);
        required(&what, check(&what, req.send_json(body))?).map(drop)
    }

    /// The login of the App's bot, which GitHub names as the author of its commits.
    pub(crate) fn bot_login(&self) -> Result<String> {
        let Auth::App(app, state) = &self.auth else {
            return Err(
                anyhow!("opening pull requests needs a connection with a GitHub App").into(),
            );
        };
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(login) = &state.bot_login {
            return Ok(login.clone());
        }
        let what = "GET /app";
        let jwt = app.jwt(Timestamp::now())?;
        let res = headers(self.agent.get(self.url("/app")), &jwt, JSON).call();
        let AppFacts { slug } = decode(what, &mut required(what, check(what, res)?)?)?;
        let login = format!("{slug}[bot]");
        state.bot_login = Some(login.clone());
        Ok(login)
    }

    /// `owner`'s repositories the App is installed on; `None` when the identity is a user.
    pub(crate) fn installed<T: DeserializeOwned>(&self, owner: &str) -> Result<Option<Vec<T>>> {
        #[derive(serde::Deserialize)]
        struct Page<T> {
            repositories: Vec<T>,
        }
        if matches!(self.auth, Auth::Token(_)) {
            return Ok(None);
        }
        if matches!(self.coverage(owner)?, Coverage::Public) {
            return Err(anyhow!("the App is not installed on {owner}").into());
        }
        let token = self.token(Some(owner))?;
        let mut all = Vec::new();
        for page in 1.. {
            let path = format!("/installation/repositories?per_page=100&page={page}");
            let what = format!("GET {path}");
            let res = headers(self.agent.get(self.url(&path)), &token, JSON).call();
            let Page { repositories } = decode(&what, &mut required(&what, check(&what, res)?)?)?;
            let last = repositories.len() < 100;
            all.extend(repositories);
            if last {
                break;
            }
        }
        Ok(Some(all))
    }

    fn send_empty(&self, method: &str, path: &str, req: RequestBuilder<WithBody>) -> Result<()> {
        let res = headers(req, &self.token(owner_of(path))?, JSON).send_empty();
        // A thread that is already gone needs no write: the trait calls these idempotent.
        check(&format!("{method} {path}"), res).map(drop)
    }

    /// How much of `owner`'s private data the identity is meant to see.
    pub(crate) fn coverage(&self, owner: &str) -> Result<Coverage> {
        let Auth::App(app, state) = &self.auth else {
            return Ok(Coverage::Full);
        };
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        let found = self
            .installations(app, &mut state)?
            .iter()
            .find(|i| i.is_of(owner));
        Ok(match found {
            Some(i) if i.repository_selection == "all" => Coverage::Full,
            Some(_) => Coverage::Selected,
            None => Coverage::Public,
        })
    }

    /// The token for a request about `owner`; `None` stands for an endpoint about the user.
    fn token(&self, owner: Option<&str>) -> Result<String> {
        let (app, state) = match &self.auth {
            Auth::Token(token) => return Ok(token.clone()),
            Auth::App(app, state) => (app, state),
        };
        let owner = owner.ok_or_else(|| {
            anyhow!("a GitHub App has no inbox and no user: this needs a connection with a token")
        })?;
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        let all = self.installations(app, &mut state)?;
        // Any installation can read what is public elsewhere.
        let id = all
            .iter()
            .find(|i| i.is_of(owner))
            .or(all.first())
            .ok_or(ForgeError::NotInstalled)?
            .id;
        if let Some(token) = state.tokens.get(&id) {
            return Ok(token.clone());
        }
        let path = format!("/app/installations/{id}/access_tokens");
        let what = format!("POST {path}");
        let jwt = app.jwt(Timestamp::now())?;
        let req = headers(self.agent.post(self.url(&path)), &jwt, JSON);
        let mut res = required(&what, check(&what, req.send_empty())?)?;
        let AccessToken { token } = decode(&what, &mut res)?;
        state.tokens.insert(id, token.clone());
        Ok(token)
    }

    /// The App's active installations on accounts that can own repositories, asked for once.
    fn installations<'a>(
        &self,
        app: &App,
        state: &'a mut Installations,
    ) -> Result<&'a [Installation]> {
        if state.known.is_none() {
            let path = "/app/installations?per_page=100";
            let what = format!("GET {path}");
            let jwt = app.jwt(Timestamp::now())?;
            let req = headers(self.agent.get(self.url(path)), &jwt, JSON);
            let res = required(&what, check(&what, req.call())?)?;
            let mut all: Vec<Installation> = self.follow(path, &jwt, res)?;
            all.retain(|i| i.suspended_at.is_none() && i.owner().is_some());
            state.known = Some(all);
        }
        Ok(state.known.as_deref().unwrap_or_default())
    }
}

fn headers<B>(req: RequestBuilder<B>, token: &str, accept: &str) -> RequestBuilder<B> {
    req.header("Authorization", format!("Bearer {token}"))
        .header("Accept", accept)
        .header("X-GitHub-Api-Version", "2022-11-28")
}

/// The owner whose data `path` asks for.
fn owner_of(path: &str) -> Option<&str> {
    path.strip_prefix("/repos/")
        .or_else(|| path.strip_prefix("/users/"))?
        .split(['/', '?'])
        .next()
}

/// Maps a response to the result callers act on: success and `304` pass, `404` is `None`, auth
/// and rate-limit statuses get their `ForgeError` variants.
pub(crate) fn check(
    what: &str,
    res: std::result::Result<Response<Body>, ureq::Error>,
) -> Result<Option<Response<Body>>> {
    let mut res = res.with_context(|| what.to_owned())?;
    let status = res.status().as_u16();
    match status {
        200..=299 | 304 => Ok(Some(res)),
        404 => Ok(None),
        401 => Err(ForgeError::Unauthorized(format!("{what}: HTTP 401"))),
        403 | 429 => Err(match rate_limit_reset(&res, Timestamp::now()) {
            Some(reset_at) => ForgeError::RateLimited { reset_at },
            None if status == 429 || mentions_rate_limit(&mut res) => {
                ForgeError::RateLimited { reset_at: None }
            }
            None => ForgeError::Forbidden(format!("{what}: HTTP 403")),
        }),
        _ => Err(anyhow!("{what}: HTTP {status}").into()),
    }
}

/// `Some` when a 403 or 429 is a rate limit: the primary limit (`x-ratelimit-remaining: 0`,
/// reset from `x-ratelimit-reset`) or a secondary one (`retry-after` seconds).
pub(crate) fn rate_limit_reset(res: &Response<Body>, now: Timestamp) -> Option<Option<Timestamp>> {
    if let Some(secs) = header(res, "retry-after").and_then(|v| v.parse().ok()) {
        return Some(now.checked_add(SignedDuration::from_secs(secs)).ok());
    }
    (header(res, "x-ratelimit-remaining").as_deref() == Some("0")).then(|| {
        header(res, "x-ratelimit-reset")
            .and_then(|v| v.parse().ok())
            .and_then(|secs| Timestamp::from_second(secs).ok())
    })
}

/// GitHub's secondary rate limit can come as a bare 403 whose message names it.
fn mentions_rate_limit(res: &mut Response<Body>) -> bool {
    res.body_mut()
        .read_to_string()
        .is_ok_and(|body| body.to_ascii_lowercase().contains("rate limit"))
}

pub(crate) fn required<T>(what: &str, value: Option<T>) -> Result<T> {
    value.ok_or_else(|| anyhow!("{what}: HTTP 404").into())
}

pub(crate) fn decode<T: DeserializeOwned>(what: &str, res: &mut Response<Body>) -> Result<T> {
    Ok(res
        .body_mut()
        .read_json()
        .with_context(|| format!("decode {what}"))?)
}

pub(crate) fn header(res: &Response<Body>, name: &str) -> Option<String> {
    res.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

fn next_link(header: &str) -> Option<String> {
    header
        .split(',')
        .find(|part| part.contains(r#"rel="next""#))
        .and_then(|part| Some(part.split_once('<')?.1.split_once('>')?.0.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_next_link() {
        let h = r#"<https://api.github.com/x?page=2>; rel="next", <https://api.github.com/x?page=9>; rel="last""#;
        assert_eq!(
            next_link(h).as_deref(),
            Some("https://api.github.com/x?page=2")
        );
        assert_eq!(next_link(r#"<https://a/x?page=1>; rel="prev""#), None);
    }

    #[test]
    fn finds_the_owner_a_path_asks_about() {
        for (path, owner) in [
            ("/repos/Octo-Org/app/pulls?state=open", Some("Octo-Org")),
            ("/repos/alice/app", Some("alice")),
            ("/users/alice/repos?per_page=100", Some("alice")),
            ("/users/alice?x=1", Some("alice")),
            ("/user", None),
            ("/user/repos?per_page=100", None),
            ("/notifications/threads/1", None),
        ] {
            assert_eq!(owner_of(path), owner, "{path}");
        }
    }
}
