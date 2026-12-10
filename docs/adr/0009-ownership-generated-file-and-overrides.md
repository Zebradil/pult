# ADR 0009: Ownership from a generated file, hand overrides in triage.toml

Status: accepted, 2026-12-10

## Context

The requirements: "static overrides file. A generator pre-populates it from CODEOWNERS and repo permissions; hand
edits win." gh-tamis keeps `owned`/`not_owned` patterns in its config and looks CODEOWNERS up live, cached for 24 h.
One file that a generator writes and a human edits needs merge logic to keep the hand edits.

## Decision

- The generator owns `owners.toml` and rewrites it whole (spec §2.5, §7.3).
- Hand overrides stay where gh-tamis has them: `owned` and `not_owned` in `triage.toml`, checked first (spec §7.1).
- Repositories in neither get the live lookup with the 24 h cache, as in gh-tamis, so new repositories need no
  generator run.
- The verdict: the primary CODEOWNERS team (first team on the last `*` line) is one of mine; without such a team,
  my permission is `admin` (spec §7.2). The live lookup and the generator share this function.

## Consequences

- "Hand edits win" holds without merging; the generated file shows every verdict and its reason for review.
- The `admin` fallback is new: gh-tamis calls such repositories not owned. Personal repositories are usually covered
  by an `owned` pattern anyway; a difference in the live parity run points here. `not_owned` restores gh-tamis's
  verdict per repository.
- The live lookup costs up to two extra calls per new repository (CODEOWNERS locations, permission).
