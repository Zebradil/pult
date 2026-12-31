# pult roadmap

Milestones for v1 (triage), the TUI and v1.1 (adoption view). Behaviour: [spec.md](spec.md); file ownership per
milestone: [architecture.md §2](architecture.md#2-modules-and-ownership); how a milestone runs:
[handover.md](handover.md#how-a-milestone-runs).

## Milestones

| Id | Scope | Spec | Depends on | Wave | Status |
| --- | --- | --- | --- | --- | --- |
| M0 | Spec, architecture, ADRs, roadmap, handover; `domain` and `forge` modules in core; flake source filter | all | — | 0 | done |
| M1 | Core: config and state directories, `pult.toml` connections, secret references, SQLite store with migrations, mirror, poll state, ownership cache, proposals, decisions, overrides, audit log, retention, command/query API, `FakeForge` | §2.1–§2.3, §3, §5.1–§5.5, §8.4, §9.1–§9.3 (API side), §10.3 (row shapes) | M0 | 1 | done |
| M2 | GitHub adapter: `Forge` impl (conditional polling, PR facts, user and teams, mark read and done, failed workflow run lookup, CODEOWNERS, permission), httpmock tests, `CDLA-Permissive-2.0` in `deny.toml` | §3.1–§3.3, §6.2, §6.6, §7.2 (forge side) | M0 | 1 | done |
| M3 | Rules: `triage.toml`, CEL engine, rule variables, `action` and `auto`, fingerprint; ownership patterns, CODEOWNERS primary team, verdict, resolution order, `owners.toml` read and write; gh-tamis parity test | §2.4, §2.5, §4, §7.1, §7.2 | M0 | 1 | done |
| M4 | `pult sync`: orchestration, classify-first, thread-update reset, re-proposal, `auto` apply, `Sink` and `NotifyCommand`, seed, CI links, output; `pult owners generate`; CLI layout with every subcommand (stubs for wave 3), `term.rs`, lazy forges; CLI smoke tests | §5.4, §5.6, §6, §7.3, §10.4 | M1, M2, M3 | 2 | done |
| M5 | `pult triage`: batches, table, line commands, snapshot apply, TTY refusal, filters, `--limit`, `--json` | §8, §10.1–§10.3, §10.5 | M4 | 3 | done |
| M6 | `pult inbox`: attention items, order, `d`/`r` commands, no-terminal output, filters, `--json` | §9, §10 | M4 | 3 | done |
| M8 | v1.1 adoption view: `adoption.toml`, `Forge` adoption methods and GitHub impl, workflow scan, versions, Renovate and release PRs, output, `--json` | §2.6, §12 | M2, M4 | 3 | done |
| M7 | TUI: inbox and triage views over the command/query API | §11 | M5, M6 | 4 | done |
| M9 | Repository dashboard: GraphQL overview, stored snapshot, `pult serve` with a read-only page | §13 | M8 | 5 | done |
| M10 | Dependency bot, plan: `deps.toml` with overrides per repository, `uses:` references, releases with a minimum age, `pult deps` (read-only) | §2.7, §14 | M8 | 6 | done |
| M11 | Dependency bot, pull requests: `pult deps --apply` opens, updates and closes them with the bot's own GitHub App | §14.6 | M10 | 7 | done |
| M12 | Dashboard actions: approve and merge green bot pull requests, with a confirmation and a log | §13.5 | M9 | 8 | done |

Waves: wave 1 runs M1, M2 and M3 in parallel on the M0 skeleton; wave 2 is M4 alone; wave 3 runs M5, M6 and M8 in
parallel; wave 4 is M7.

### Changes from the starting outline

- **`Forge` trait and domain types moved from M1/M2 to M0**, so the three wave-1 milestones compile against the same
  types from their first commit.
- **Generator I/O and `pult owners generate` moved from M3 to M4.** M3 keeps the pure ownership logic (patterns,
  primary team, verdict, resolution, file format) and needs neither the store nor a forge, which keeps it
  independent of M1 and M2 in wave 1.
- **M4 lays out the whole CLI** (every subcommand, stub files for `triage`, `inbox`, `adoption`, the shared
  `term.rs` helpers), so M5, M6 and M8 in wave 3 never edit the same file. M7 alone touches `main.rs` in wave 4.
- **Re-proposal after rule changes** (spec §5.6) is new and sits in M4: without it, editing an immature rule would
  leave its old proposals in triage.
- **M0 widened the flake source filter** to every file under `crates/`, so M1 (SQL) and M2 (JSON fixtures) don't
  both edit `flake.nix` in wave 1.
- **M8 depends on M4** as well as M2: it fills the `adoption` stub M4 creates.

## Log

- 2026-12-10: M0 started on `wt/261210-001409-m0-docs`. Decisions recorded as ADRs 0001–0010. Trial
  `cargo deny check` runs found `mockito` (MPL-2.0 via `colored`), `chrono` (RUSTSEC-2026-0543, unmaintained) and
  `webpki-roots` (CDLA-Permissive-2.0) blocking; ADRs 0004, 0006 and 0007 settle each.
- 2026-12-10: M0 landed. Wave 1 (M1, M2, M3) started.
- 2026-12-10: M3 landed (`cb05d8b`). Flake `checks.test` fixed to run the tests (`17e61aa`).
- 2026-12-10: M2 and M1 landed after review fix rounds; wave 1 complete. M4 started.
- 2026-12-10: paused 01:27–05:34 UTC at 80 % usage. Wave 3 (M5, M6, M8) started on M4's tip while M4 is reviewed.
- 2026-12-10: M4 landed after review, fix round and verification. Paused 06:20 UTC at 83 % usage.
- 2026-12-11: resumed 17:20 UTC (the session-only wake-up never fired). Wave 3 landed: M6 (`1a35205`), M5
  (`f252809`), M8 (`9246a4b`, spec amendment `c3be98f`). M4 follow-ups landed (`9bb94cd`). Paused 19:45 UTC at
  73 % usage before M7.
- 2026-12-11: M7 started 21:46 UTC after the wake-up; reviewed, one fix round (Ctrl/Alt chords, setup without
  panic, shared row cells), gated and landed (`7382cf3`, docs `6ef85e2`). All milestones done.
