//! The dashboard's HTTP surface (spec §13.4, §13.5). There is no login: access control is the job of
//! whatever exposes the address, and only a request with the header it sets may merge.

mod page;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::extract::{RawQuery, State as Extract};
use axum::http::{HeaderMap, HeaderName, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use jiff::Timestamp;
use maud::Markup;
use pult_core::config::Config;
use pult_core::dashboard::Settings;
use pult_core::merge::{self, Shown};
use pult_core::store::Store;

use crate::forges::Forges;
use crate::term;
use page::Section;

/// What a request needs; each one opens its own store (`Store` is not `Sync`).
pub struct State {
    pub config: Config,
    /// Header with the name of the user a proxy logged in; `None` keeps the page read-only.
    pub user_header: Option<HeaderName>,
    pub settings: Settings,
    pub state_dir: PathBuf,
}

pub fn router(state: State) -> Router {
    let asset = |kind: &'static str, body: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], body) })
    };
    Router::new()
        .route("/", get(index))
        .route("/merge", get(confirm).post(merge))
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/style.css",
            asset("text/css; charset=utf-8", include_str!("style.css")),
        )
        .route(
            "/filter.js",
            asset("text/javascript; charset=utf-8", include_str!("filter.js")),
        )
        .with_state(Arc::new(state))
}

async fn index(Extract(state): Extract<Arc<State>>, headers: HeaderMap) -> Response {
    let user = user(&state, &headers);
    page(move || render(&state, user.is_some(), Timestamp::now())).await
}

/// The selected pull requests, for the user to confirm.
async fn confirm(
    Extract(state): Extract<Arc<State>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if user(&state, &headers).is_none() {
        return forbidden();
    }
    let Ok(selected) = selected(query.unwrap_or_default().as_bytes()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    page(move || {
        let store = Store::open(&state.state_dir)?;
        let (mut offered, mut gone) = (Vec::new(), Vec::new());
        for shown in selected {
            match merge::find(&store, &shown)? {
                Some(pull) => offered.push((shown, pull)),
                None => gone.push(shown),
            }
        }
        Ok(page::confirm(&offered, &gone))
    })
    .await
}

async fn merge(Extract(state): Extract<Arc<State>>, headers: HeaderMap, body: String) -> Response {
    let Some(user) = user(&state, &headers).filter(|_| same_origin(&headers)) else {
        return forbidden();
    };
    let Ok(confirmed) = selected(body.as_bytes()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    page(move || {
        let store = Store::open(&state.state_dir)?;
        let forges = Forges::for_writes(&state.config);
        let mut rows = Vec::new();
        for shown in &confirmed {
            let r = merge::merge(&store, &forges, shown, &user);
            // The store may be as short-lived as the container; the log is collected. Written after
            // each merge, so a process killed halfway leaves a trace of the ones before.
            let (repo, number, head) = (&r.repo.0, r.number, &r.head);
            let line = format!("merge {repo}#{number} at {head} by {user}: {}", r.result);
            eprintln!("{}", term::clean(&line));
            rows.push(r);
        }
        Ok(page::merged(&rows))
    })
    .await
}

/// Whom the proxy logged in. A header sent twice is one the proxy did not replace.
fn user(state: &State, headers: &HeaderMap) -> Option<String> {
    let mut sent = headers.get_all(state.user_header.as_ref()?).iter();
    let (Some(user), None) = (sent.next(), sent.next()) else {
        return None;
    };
    let user = user.to_str().ok()?.trim();
    (!user.is_empty()).then(|| user.to_owned())
}

/// Whether the request comes from pult's own page. Browsers set `Sec-Fetch-Site` themselves, no page
/// can forge it; older ones leave `Origin` to compare with `Host`. Without either it is refused.
fn same_origin(headers: &HeaderMap) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return site == "same-origin";
    }
    let (Some(origin), Some(host)) = (headers.get(header::ORIGIN), headers.get(header::HOST))
    else {
        return false;
    };
    let origin = origin.to_str().ok().and_then(|o| o.split_once("://"));
    origin.is_some_and(|(_, authority)| authority.as_bytes() == host.as_bytes())
}

/// The `pull` fields of a form.
fn selected(form: &[u8]) -> Result<Vec<Shown>> {
    form_urlencoded::parse(form)
        .filter(|(name, _)| name == "pull")
        .map(|(_, value)| value.parse())
        .collect()
}

fn forbidden() -> Response {
    (StatusCode::FORBIDDEN, "forbidden").into_response()
}

/// Run `make` on a blocking thread and send its page.
async fn page(make: impl FnOnce() -> Result<Markup> + Send + 'static) -> Response {
    let page = tokio::task::spawn_blocking(make).await;
    match page.map_err(anyhow::Error::from).and_then(|r| r) {
        Ok(html) => (
            [
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'self'; script-src 'self'; \
                     base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
                ),
                (header::CACHE_CONTROL, "no-store"),
                // `no-referrer` would make browsers send `Origin: null`, which `same_origin` refuses.
                (header::REFERRER_POLICY, "same-origin"),
            ],
            Html(html.into_string()),
        )
            .into_response(),
        Err(e) => {
            eprintln!("{}", term::clean(&format!("page: {e:#}")));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal error; see the log",
            )
                .into_response()
        }
    }
}

fn render(state: &State, user: bool, now: Timestamp) -> Result<Markup> {
    let store = Store::open(&state.state_dir)?;
    // One state of the store, or a refresh could pair its new rows with the old age and warnings.
    let sections = store.read(|| {
        state
            .config
            .connections
            .iter()
            .map(|(id, connection)| {
                Ok(Section {
                    connection: id.clone(),
                    refresh: store.repository_refresh(id)?,
                    rows: store.repositories(id)?,
                    merges: user && connection.write_app.is_some(),
                })
            })
            .collect::<Result<Vec<_>>>()
    })?;
    Ok(page::page(&sections, &state.settings, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, value.parse().unwrap());
        }
        map
    }

    #[test]
    fn only_pults_own_page_is_the_same_origin() {
        let own = |pairs: &[_]| same_origin(&headers(pairs));
        assert!(own(&[("sec-fetch-site", "same-origin")]));
        assert!(own(&[
            ("origin", "https://pult.test"),
            ("host", "pult.test")
        ]));
        assert!(!own(&[
            ("origin", "https://evil.test"),
            ("host", "pult.test")
        ]));
        assert!(!own(&[("origin", "null"), ("host", "pult.test")]));
        assert!(!own(&[("host", "pult.test")]));
        for site in ["cross-site", "same-site", "none"] {
            let fetched = [
                ("sec-fetch-site", site),
                ("origin", "https://pult.test"),
                ("host", "pult.test"),
            ];
            assert!(!own(&fetched), "{site}");
        }
    }

    #[test]
    fn the_user_comes_from_one_configured_header() {
        let state = |user_header| State {
            config: Config {
                connections: Default::default(),
            },
            user_header,
            settings: Settings::default(),
            state_dir: PathBuf::new(),
        };
        let on = state(Some(HeaderName::from_static("remote-user")));
        assert_eq!(
            user(&on, &headers(&[("remote-user", "alice")])).unwrap(),
            "alice"
        );
        assert_eq!(user(&on, &headers(&[])), None);
        assert_eq!(user(&on, &headers(&[("remote-user", " ")])), None);
        let twice = headers(&[("remote-user", "mallory"), ("remote-user", "alice")]);
        assert_eq!(user(&on, &twice), None);
        assert_eq!(
            user(&state(None), &headers(&[("remote-user", "alice")])),
            None
        );
    }
}
