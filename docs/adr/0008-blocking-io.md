# ADR 0008: Blocking I/O, threads for parallelism

Status: accepted, 2026-12-10

## Context

v1 is one-shot commands. gh-tamis proved blocking `ureq` with eight scoped threads enough: a seed run over 851
threads took 76 s, idle polls are a `304` in 0.6 s. An async stack (`tokio`, `reqwest`, `sqlx`) would suit `pult
serve` but adds a runtime to every command now.

## Decision

- The `Forge` trait is blocking and `Send + Sync`. HTTP is `ureq`, storage `rusqlite`.
- Parallel enrichment uses `std::thread::scope` with at most 8 workers, as gh-tamis does.
- No async runtime in `pult-core` or `pult-cli` (httpmock's runtime stays in dev-dependencies).

## Consequences

- Simple control flow and tests; the prompts and the TUI call the API directly.
- `pult serve` later either runs the blocking core on worker threads or revisits this ADR.
