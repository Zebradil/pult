# ADR 0004: HTTP mocking with httpmock

Status: accepted, 2026-12-10

## Context

The GitHub adapter and the CLI smoke runs need a local HTTP server that answers like GitHub (headers such as
`Last-Modified`, `X-Poll-Interval`, `Link`; statuses `304`, `401`, `403`, `404`). The client is blocking `ureq`, so the
mock must run on its own thread and offer a blocking API. It must pass `deny.toml`'s licence allow-list.

Candidates checked by adding each to a scratch copy of the workspace and running `cargo deny check`:

- `mockito` 1.7.2: rejected. It depends on `colored` (MPL-2.0), not on the allow-list.
- `wiremock`: async-only API, needs a runtime in every test.
- `httpmock` 0.9.0 (MIT), default features: licences, bans, advisories and sources pass.

## Decision

`httpmock` `=0.9.0` as a dev-dependency, default features only (the `color` feature would bring `colored` back).
Tests use `MockServer::start()` and point the adapter's API URL at `server.base_url()`.

## Consequences

- The adapter takes its API URL as a parameter, which `api_url` in `pult.toml` exposes anyway.
- httpmock runs its server on an internal tokio runtime; that stays inside dev-dependencies.
- Enabling httpmock's `color` feature would fail `cargo deny`.
