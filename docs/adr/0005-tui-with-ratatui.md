# ADR 0005: TUI with ratatui on crossterm

Status: accepted, 2026-12-10; amended by ADR 0011 (a blocking key read replaces the timeout poll)

## Context

The TUI (spec §11) runs on macOS and Linux terminals. `ratatui` is the maintained successor of `tui-rs`; its backends
are `crossterm`, `termion` (Unix only) and `termwiz`.

## Decision

`ratatui` `=0.30.2` with its default `crossterm` backend, using the re-export `ratatui::crossterm` instead of a
direct `crossterm` dependency, so the two can never disagree on versions. Only `pult-cli` depends on it.

## Consequences

- One event loop: poll crossterm events with a timeout, redraw, call the command/query API; no async.
- Licences: `ratatui` and `crossterm` (both MIT) passed a trial `cargo deny check`.
- Hyperlinks in ratatui cells are unreliable, so the TUI opens links with a key (`o`) instead of OSC 8.
