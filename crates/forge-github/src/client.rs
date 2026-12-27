//! HTTP plumbing for the GitHub REST API: headers, status mapping and `Link` pagination.

use std::time::Duration;

use anyhow::{Context as _, anyhow};
use jiff::{SignedDuration, Timestamp};
use pult_core::forge::{ForgeError, Result};
use serde::de::DeserializeOwned;
use ureq::config::RedirectAuthHeaders;
use ureq::http::Response;
use ureq::typestate::{WithBody, WithoutBody};
use ureq::{Agent, Body, RequestBuilder};

pub(crate) const JSON: &str = "application/vnd.github+json";

pub(crate) struct Client {
    agent: Agent,
    api_url: String,
    auth: String,
}

impl Client {
    pub(crate) fn new(api_url: &str, token: &str) -> Self {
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
            auth: format!("Bearer {token}"),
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
    pub(crate) fn get(&self, path: &str, accept: &str) -> RequestBuilder<WithoutBody> {
        self.headers(self.agent.get(self.url(path)), accept)
    }

    /// GET `path` as JSON; `None` on 404.
    pub(crate) fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>> {
        let what = format!("GET {path}");
        check(&what, self.get(path, JSON).call())?
            .map(|mut res| decode(&what, &mut res))
            .transpose()
    }

    /// Every item of a list endpoint, following `Link: rel="next"`. 404 is an error.
    pub(crate) fn get_all<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let what = format!("GET {path}");
        let res = check(&what, self.get(path, JSON).call())?;
        self.pages(&what, required(&what, res)?)
    }

    /// The items of `first` and of every page after it.
    pub(crate) fn pages<T: DeserializeOwned>(
        &self,
        what: &str,
        mut res: Response<Body>,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        let mut what = what.to_owned();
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
            res = required(&what, check(&what, self.get(&next, JSON).call())?)?;
        }
    }

    /// POST a GraphQL query. The endpoint sits next to the REST root: `/graphql` on github.com,
    /// `/api/graphql` beside `/api/v3` on GitHub Enterprise.
    pub(crate) fn graphql(&self, body: &serde_json::Value) -> Result<Response<Body>> {
        let base = self.api_url.strip_suffix("/v3").unwrap_or(&self.api_url);
        let what = "POST graphql";
        let req = self.headers(self.agent.post(format!("{base}/graphql")), JSON);
        required(what, check(what, req.send_json(body))?)
    }

    pub(crate) fn patch(&self, path: &str) -> Result<()> {
        self.send_empty(&format!("PATCH {path}"), self.agent.patch(self.url(path)))
    }

    pub(crate) fn delete(&self, path: &str) -> Result<()> {
        let req = self.agent.delete(self.url(path)).force_send_body();
        self.send_empty(&format!("DELETE {path}"), req)
    }

    fn send_empty(&self, what: &str, req: RequestBuilder<WithBody>) -> Result<()> {
        let res = self.headers(req, JSON).send_empty();
        // A thread that is already gone needs no write: the trait calls these idempotent.
        check(what, res).map(drop)
    }

    fn headers<B>(&self, req: RequestBuilder<B>, accept: &str) -> RequestBuilder<B> {
        req.header("Authorization", &self.auth)
            .header("Accept", accept)
            .header("X-GitHub-Api-Version", "2022-11-28")
    }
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
}
