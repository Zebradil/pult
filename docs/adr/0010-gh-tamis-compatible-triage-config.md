# ADR 0010: triage.toml accepts a gh-tamis config unchanged

Status: accepted, 2026-12-10

## Context

gh-tamis's rules must work in pult unchanged, and the parity run compares both tools on the same inbox. gh-tamis's
config holds `bot_suffixes`, `owned`, `not_owned`, `notify_command` and the `[[rule]]` list. pult adds connections
and secrets, which belong in `pult.toml`.

## Decision

`triage.toml` takes exactly gh-tamis's keys, with the same defaults, plus two optional per-rule keys: `action` and
`auto` (spec §2.4). Connections, tokens and scope live in `pult.toml`.

## Consequences

- Migrating is copying gh-tamis's `config.toml` to `triage.toml` and writing a short `pult.toml`.
- The parity test uses gh-tamis's `config.example.toml` verbatim as its fixture.
- Unknown keys are rejected, so a later gh-tamis key would fail loudly; gh-tamis is feature-frozen.
