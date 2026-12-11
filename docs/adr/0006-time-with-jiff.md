# ADR 0006: Time with jiff; cel without chrono

Status: accepted, 2026-12-10

## Context

gh-tamis used `chrono`, which came in through `cel`'s default features. A trial `cargo deny check` now fails on
RUSTSEC-2026-0543: "The chrono crate is unmaintained; all versions are affected", recommending `jiff` or `time`.
`cel` 0.16.1 pulls `chrono` and `chrono-tz` only through its optional `chrono` feature (on by default). gh-tamis rules
use `matches()`, `contains`, `in` and comparisons, never `timestamp()` or `duration()`. sklad already uses `jiff`.

## Decision

- `jiff` `=1.1.1` with `serde` for every timestamp in pult (`jiff::Timestamp`, RFC 3339 on the wire and in JSON).
- `cel` `=0.16.1` with `default-features = false, features = ["regex"]`.

## Consequences

- `cargo deny check` passes with no advisory ignore.
- CEL's `timestamp()` and `duration()` functions are unavailable in rules (spec §4.3). A rule needing time would get
  a time variable from pult instead.
- `jiff` is "Unlicense OR MIT"; MIT is on the allow-list.
- M3 confirms gh-tamis's rules behave the same on `cel` 0.16 (gh-tamis used 0.15) through the parity test.
