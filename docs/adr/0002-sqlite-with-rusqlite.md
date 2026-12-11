# ADR 0002: SQLite through rusqlite, bundled

Status: accepted, 2026-12-10

## Context

The store holds the mirror, proposals, decisions and the audit log (spec §3, §5). gh-tamis used a JSON file; pult
needs queries (batches by rule, attention items, override rates) and concurrent readers (launchd sync next to an open
triage prompt). Candidates: `rusqlite` (blocking), `sqlx` (async, used by sklad), `diesel` (ORM).

## Decision

`rusqlite` `=0.43.0` with the `bundled` feature (compiles SQLite into the binary). Blocking calls match `ureq`
([ADR 0008](0008-blocking-io.md)). The store opens with `journal_mode=WAL`, `busy_timeout=5000`,
`foreign_keys=ON`. Queries are plain SQL.

## Consequences

- No async runtime, no system SQLite, the same SQLite version on macOS and Linux.
- The build compiles SQLite's C source once (cached by crane's dependency build).
- Licence: `rusqlite` and `libsqlite3-sys` are MIT; SQLite is public domain and not a crate. A trial
  `cargo deny check` with `rusqlite` added passed.
- Moving to an async server later (`pult serve`) can keep rusqlite behind a blocking thread.
