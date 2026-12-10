# ADR 0007: ureq with rustls and webpki-roots; allow CDLA-Permissive-2.0

Status: accepted, 2026-12-10

## Context

gh-tamis uses `ureq` with default features: rustls and the bundled Mozilla root certificates (`webpki-roots`). A
trial `cargo deny check` with `ureq` `=3.6.0` fails: `webpki-roots` is licensed `CDLA-Permissive-2.0`, which pult's
`deny.toml` does not allow. sklad's `deny.toml` allows it. Alternatives: ureq's `platform-verifier` feature (OS trust
store, needs ureq's internal provider features) or `native-tls` (OpenSSL on Linux).

## Decision

Keep ureq's default TLS stack, as gh-tamis does on the work MacBook, and add `"CDLA-Permissive-2.0"` to the
`deny.toml` allow-list with a comment naming `webpki-roots`. M2 makes that change together with adding `ureq`; until
then the entry would only produce a "license not encountered" warning.

## Consequences

- Same TLS behaviour as gh-tamis, which works today.
- A network that intercepts TLS with a private root would need the platform verifier. Not observed; revisit then.
- ureq's default `rustls` uses `aws-lc-rs`, which compiles C code in the crane build. If that fails on a platform,
  M2 records it and switches to the platform verifier rather than disabling checks.
