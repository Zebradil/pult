//! The dashboard's HTTP surface (spec §13.4). Read-only and without a login: access control is
//! the job of whatever exposes the address.

mod page;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use axum::Router;
use axum::extract::State as Extract;
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use jiff::Timestamp;
use pult_core::dashboard::Settings;
use pult_core::domain::ConnectionId;
use pult_core::store::Store;

use crate::term;
use page::Section;

/// What a request needs; each one opens its own store (`Store` is not `Sync`).
pub struct State {
    pub connections: Vec<ConnectionId>,
    pub settings: Settings,
    pub state_dir: PathBuf,
}

pub fn router(state: State) -> Router {
    let asset = |kind: &'static str, body: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], body) })
    };
    Router::new()
        .route("/", get(index))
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

async fn index(Extract(state): Extract<Arc<State>>) -> Response {
    let page = tokio::task::spawn_blocking(move || render(&state, Timestamp::now())).await;
    match page.map_err(anyhow::Error::from).and_then(|r| r) {
        Ok(html) => (
            [
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'self'; script-src 'self'; \
                     base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
                ),
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
            ],
            Html(html),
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

fn render(state: &State, now: Timestamp) -> Result<String> {
    let store = Store::open(&state.state_dir)?;
    // One state of the store, or a refresh could pair its new rows with the old age and warnings.
    let sections = store.read(|| {
        state
            .connections
            .iter()
            .map(|id| {
                Ok(Section {
                    connection: id.clone(),
                    refresh: store.repository_refresh(id)?,
                    rows: store.repositories(id)?,
                })
            })
            .collect::<Result<Vec<_>>>()
    })?;
    Ok(page::page(&sections, &state.settings, now).into_string())
}
