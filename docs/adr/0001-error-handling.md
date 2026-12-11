# ADR 0001: Error handling

Status: accepted, 2026-12-10

## Context

pult's libraries (`pult-core`, `pult-forge-github`) are consumed only by pult's own hosts. gh-tamis uses `anyhow`
throughout. sklad uses `thiserror` in its library crates and `anyhow` in binaries. Few callers in pult branch on an
error's kind: sync must tell a rate limit (wait until the reset, exit 0) and rejected credentials (tell the user to
fix the secret) from everything else.

## Decision

- `thiserror` for the few errors a caller branches on: `ForgeError` (`Unauthorized`, `RateLimited { reset_at }`,
  `Other(anyhow::Error)`) at the `Forge` seam, and `ParseError` for tier and action names.
- `anyhow::Result` with `.context(…)` everywhere else, in libraries and the CLI. Context names the file, thread, rule
  or URL.
- The CLI prints the chain with `{:#}` and exits 1.

A new typed error needs a caller that branches on it.

## Consequences

- Little boilerplate; messages stay as informative as gh-tamis's.
- Library callers cannot match on most failures. When `pult serve` needs HTTP status mapping, it adds typed variants
  where it branches.
- `thiserror` (MIT OR Apache-2.0) joins the dependency tree; passed `cargo deny check`.
