# pult architecture

How the code is organised to deliver [spec.md](spec.md). Section numbers like `spec §6.4` point there; decisions
with alternatives are in [adr/](adr/).

## 1 Overview

pult is a Cargo workspace of three crates:

| Crate | Path | Role |
| --- | --- | --- |
| `pult-core` | `crates/core` | Forge-neutral core: domain types, the `Forge` seam, config, store, rules, sync, and the command/query API. Knows no forge. |
| `pult-forge-github` | `crates/forge-github` | `Forge` for GitHub over blocking HTTP (`ureq`). Depends on `pult-core` for the trait and types. |
| `pult-cli` | `crates/cli` | The `pult` binary: argument parsing, wiring config to forges, the line prompts, and the TUI. |

The core sits behind a command/query API (§4). v1 hosts call it in process: one-shot subcommands, with `pult sync`
run by an external scheduler. A later `pult serve` wraps the same API in a polling loop and an HTTP server; nothing
in the core assumes a terminal or a single process run.

## 2 Modules and ownership

Each file has one owning milestone ([roadmap.md](roadmap.md)). Milestones of one wave own disjoint files, except the
shared lines listed in §2.4. Files that do not exist yet are created by their owner; M0 ships no stubs.

### 2.1 `pult-core`

| File | Owner | Holds |
| --- | --- | --- |
| `src/lib.rs` | M0 | Module list. Later milestones add their `pub mod` lines. |
| `src/domain.rs` | M0 | Forge-neutral types: ids, `Thread`, `SubjectKind`, `PullFacts`, `Actor`, `PullState`, `WorkflowRun`, `Team`, `Permission`, `Tier`, `Action` (spec §3, §4.4). |
| `src/forge.rs` | M0, extended by M8 | The `Forge` trait, `PollCursor`, `Poll`, `ForgeError` (§3.1). |
| `src/config.rs` | M1 | Config and state directories (spec §2.1, §3.6), `pult.toml` and connections (spec §2.2). |
| `src/secret.rs` | M1 | Secret references and their resolution (spec §2.3). |
| `src/store/mod.rs`, `src/store/*.rs` | M1 | SQLite store: open, migrate, mirror, poll state, ownership cache, proposals, decisions, audit log, retention (spec §3, §5). |
| `migrations/NNNN-<slug>.sql` | M1 | Schema migrations ([ADR 0003](adr/0003-schema-migrations.md)). |
| `src/api.rs` | M1 | The command/query API (§4). |
| `src/testing.rs` | M1 | `FakeForge` for tests, behind the `testing` feature (§7). |
| `src/rules.rs` | M3 | `triage.toml` (spec §2.4), CEL compile and classify, the rule variables built from mirror data (spec §4), the rules fingerprint (spec §4.6). |
| `src/owners.rs` | M3 | Patterns, CODEOWNERS primary team, the ownership verdict, resolution order over given inputs, `owners.toml` read and write (spec §2.5, §7.1, §7.2). Pure functions: no store, no forge. |
| `tests/parity.rs`, `tests/fixtures/parity/*` | M3 | The gh-tamis parity test (§7). |
| `src/sync.rs` | M4 | `pult sync` orchestration (spec §6) and re-proposal (spec §5.6). |
| `src/sink.rs` | M4 | The `Sink` trait and `NotifyCommand` (§3.3, spec §6.7). |
| `src/generate.rs` | M4 | `pult owners generate` I/O: forge lookups, then `owners.rs` to write the file (spec §7.3). |
| `src/adoption.rs` | M8 | `adoption.toml`, workflow scan, report building (spec §2.6, §12). |
| `src/dashboard.rs`, `src/store/repositories.rs` | M9 | `dashboard.toml`, refresh, grouping and the stored snapshot (spec §13). |
| `src/merge.rs`, `src/store/merges.rs` | M12 | Merging from the dashboard: what is offered, the checks before a merge, its log (spec §13.5). |
| `src/deps.rs`, `src/deps/apply.rs` | M10, M11 | `deps.toml`, `uses:` references, the plan of updates and carrying it out (spec §2.7, §14). |

### 2.2 `pult-forge-github`

| File | Owner | Holds |
| --- | --- | --- |
| `src/lib.rs` | M2, extended by M8 | `GitHub` (constructors from a token and from a GitHub App) and its `Forge` impl. |
| `src/client.rs` | M2 | HTTP: auth header, API version header, conditional GET, pagination via `Link`, status to `ForgeError` mapping. |
| `src/notifications.rs` | M2 | Polling, cursor, dedupe, thread mapping, web URL derivation (spec §6.2). |
| `src/pulls.rs` | M2 | PR facts (spec §3.2). |
| `src/runs.rs` | M2 | Failed workflow run lookup (spec §6.6). |
| `src/repos.rs` | M2 | CODEOWNERS read, permission, user, teams. |
| `tests/*.rs`, `tests/fixtures/*.json` | M2 | Adapter tests against a mocked server ([ADR 0004](adr/0004-http-mocking-with-httpmock.md)). |
| `src/adoption.rs` | M8, extended by M10 | Files, releases, tag commits, open PRs (spec §12, §14). |
| `src/bot.rs` | M11 | Branches, commits and pull requests of the dependency bot (spec §14.6). |
| `src/overview.rs` | M9 | The GraphQL query behind the dashboard (spec §13.1). |
| `src/merge.rs` | M12 | State, approval and merge of a pull request (spec §13.5). |
| `src/app.rs` | M9 | GitHub App identity: the signed JWT and the installations (spec §2.2). |

### 2.3 `pult-cli`

| File | Owner | Holds |
| --- | --- | --- |
| `src/main.rs` | M4, extended by M7 | Clap tree with every v1 and v1.1 subcommand and the global flags (spec §10.4); dispatch to `cmd/*`. |
| `src/forges.rs` | M4 | Builds a lazy `ForgeProvider` (§4) from `pult.toml`: a forge is constructed, and its secret resolved, on first use. |
| `src/term.rs` | M4 | Shared terminal helpers for M5 and M6: TTY check, OSC 8 links (spec §10.1), selection parsing (spec §10.2), table rendering with width cut, ages (spec §10.5). |
| `src/cmd/sync.rs`, `src/cmd/owners.rs` | M4 | `pult sync`, `pult owners generate`. |
| `src/cmd/triage.rs`, `src/cmd/inbox.rs`, `src/cmd/adoption.rs` | M4 stub, then M5, M6, M8 | M4 creates each with a "not implemented yet" error so wave 3 never edits `main.rs`. |
| `tests/smoke.rs`, `tests/fixtures/config/*` | M4 | CLI smoke runs (§7). |
| `tests/triage.rs` | M5 | Prompt tests. |
| `tests/inbox.rs` | M6 | Prompt tests. |
| `src/tui/*.rs` | M7 | The TUI (spec §11). M7 adds `pult tui` to `main.rs`. |
| `src/cmd/deps.rs` | M10 | `pult deps` (spec §14). |
| `src/cmd/serve.rs`, `src/web/*` | M9 | `pult serve`: refresh thread, HTTP server and page (spec §13, [ADR 0012](adr/0012-dashboard-stack.md)). |

### 2.4 Shared lines

Wave 1 runs M1, M2 and M3 in parallel. They share only:

- `crates/core/src/lib.rs` (M1 and M3 add `pub mod` lines) and `crates/core/Cargo.toml` (both add dependencies):
  resolve by keeping both sides.
- Root `Cargo.toml` `[workspace.dependencies]`: each milestone adds the pinned entries it uses, from the versions
  verified in the ADRs. Pre-seeding them in M0 is not possible: cargo warns on unused workspace dependencies.
- `Cargo.lock`: take the integration branch's version, then run `cargo check --workspace` to add the merged
  milestone's packages.
- `deny.toml`: only M2 changes it ([ADR 0007](adr/0007-tls-roots-and-cdla-licence.md)).

The flake's source filter already keeps every file under `crates/`, so no milestone needs to touch `flake.nix` for
fixtures or migrations.

## 3 Seams

### 3.1 `Forge`

Every forge call goes through `pult_core::forge::Forge`, a blocking, `Send + Sync` trait
([ADR 0008](adr/0008-blocking-io.md)). One value is one connection authenticated as one identity.

| Method | Used by | Spec |
| --- | --- | --- |
| `poll_notifications(&PollCursor) -> Poll` | sync | §6.2 |
| `current_user() -> String` | sync | §6.3 |
| `current_teams() -> Vec<Team>` | sync, generator | §7.2 |
| `pull(&RepoName, u64) -> Option<PullFacts>` | sync | §3.2, §6.3 |
| `mark_read(&ThreadId)` | command API | §4.4 |
| `mark_done(&ThreadId)` | command API | §4.4 |
| `failed_workflow_run(&Thread) -> Option<WorkflowRun>` | sync | §6.6 |
| `codeowners(&RepoName) -> Option<String>` | sync, generator | §7.2 |
| `permission(&RepoName) -> Option<Permission>` | generator | §7.2 |

`PollCursor` is opaque to the core: the adapter fills it in, the store keeps it as JSON. `ForgeError` has variants
only for what callers act on: `Unauthorized` (exit 1 with a hint about the secret), `Forbidden` (one resource
denied while the credentials work; per-repository lookups degrade instead of failing, spec §7.4),
`RateLimited { reset_at }` (sync stores `next_poll_at`, spec §6.9), and `Other`.

M8 adds the adoption methods (repositories in scope with their `archived` flag, workflow files, latest release, tag
commit, open PRs with head branch, author and body) with
default bodies returning `ForgeError::Other("not supported")`, so `FakeForge` and future adapters compile untouched.

A Forgejo adapter later implements the same trait in its own crate behind a Cargo feature of `pult-cli`.

### 3.2 `Source`

A named seam only, not code: a `Source` will feed attention items from signals other than notifications (failing CI
on default branches, pending release PRs, drift). v1 has one source, the notifications poll inside `Forge`, so a
trait now would have a single caller and no second implementation to shape it. It gets defined when the first
non-notification signal enters the inbox.

### 3.3 `Sink`

`pult_core::sink::Sink` delivers a new `notify` proposal outward: `fn notify(&self, n: &Notice) -> anyhow::Result<()>`,
where `Notice` carries the placeholders of spec §6.7 (repo, url, rule, reason, title). v1 has one implementation,
`NotifyCommand`, which runs the argv template. Slack and the digest are later sinks. A sink failure is logged by the
caller and never fails a sync.

## 4 Command/query API

`pult_core::api` (M1) is the only way hosts read triage state or change it; the prompts, the TUI and later
`pult serve` use the same calls. It is built from the store, the ordered rule names (from M3's `triage.toml`, passed
in so M1 does not depend on M3) and a `ForgeProvider`, which hands out the `Forge` of a connection on first use so
read-only calls never resolve a secret.

Queries:

- `pending(&ProposalFilter) -> Vec<ProposalRow>`: pending proposals after filters, in batch order (spec §8.1,
  §8.6).
- `batches(&ProposalFilter) -> Vec<Batch>`: the same grouped into batches, `--limit` applied (spec §8.1).
- `attention(&InboxFilter) -> Vec<AttentionItem>`: attention items in order (spec §9.1, §9.2).

Commands:

- `apply_batch(&BatchSnapshot, Origin) -> ApplyReport`: spec §8.4. The snapshot carries proposal ids, per-row
  actions and exclusions; nothing outside it is touched. Ids suffice: a newer thread version supersedes the pending
  proposal in the same transaction that mirrors it.
- `act(&[ThreadVersion], Action, Origin) -> ActReport`: inbox actions (spec §9.3), also used by sync for `auto`
  rules (spec §6.5). Each thread carries the `updated_at` shown; a thread whose mirror holds another version is
  skipped.

Every command writes through `Forge`, then records the audit entry and the decision in one transaction per row. Rows
are independent: one failure does not roll back the others.

## 5 Data flow

### 5.1 `pult sync`

1. CLI: load `pult.toml` and `triage.toml`, open the store (migrating), take `sync.lock`.
2. Core `sync`: re-propose stale pending proposals (spec §5.6).
3. Per connection, unless gated (spec §6.1): `Forge::poll_notifications` with the stored cursor.
4. `NotModified`: store `next_poll_at`, next connection; no side effects.
5. `Modified`: diff against the mirror; enrich the changed threads (user, PR facts in parallel, ownership).
6. Build rule variables and classify every changed thread. An error ends this connection here with nothing
   stored; the other connections go on and the run fails at the end (spec §6.4).
7. Look up failed workflow runs for kept `CheckSuite` threads.
8. One transaction: mirror upserts, superseded and new proposals, cursor, `next_poll_at`, `seeded_at`, and the
   user's login (`PollState.login`, read by re-proposal).
9. Side effects: first `Sink::notify` for this run's new `notify` proposals on unread threads (not in a seed run),
   then the log lines, then `api.act` for pending proposals of `auto` rules, then the summary.
10. After all connections: prune (spec §3.7).

### 5.2 `pult triage`

1. CLI: refuse without a terminal unless `--json`; load config, open the store.
2. Re-propose stale pending proposals.
3. `api.batches(filter)`; for each batch print the table and read commands from stdin.
4. `a`: build the `BatchSnapshot` from the printed rows and the edits, call `api.apply_batch`, print the report.

### 5.3 `pult inbox`

1. CLI: load config, open the store, `api.attention(filter)`, print.
2. With a terminal: read commands; `d`/`r` call `api.act` with origin `inbox`, then re-query and reprint.

## 6 Errors

[ADR 0001](adr/0001-error-handling.md): typed errors (`thiserror`) only where a caller branches on the kind:
`ForgeError` at the forge seam and `ParseError` for tier and action names. Everything else returns
`anyhow::Result` with context naming the file, thread, rule or URL involved. The CLI prints the error chain
(`{:#}`) and maps errors to exit status 1. Messages never include secret values.

## 7 Testing

- **Unit tests** next to the code, for every non-trivial function.
- **Store:** an in-memory SQLite database per test; a temp file (`tempfile`) where WAL or two connections matter.
  Migrations run in every test, so each migration is tested from an empty database.
- **`FakeForge`** (`pult_core::testing`, feature `testing`, used by core tests through a self dev-dependency with
  that feature): canned threads, PR facts, runs, CODEOWNERS and permissions; scripted errors per call; a log of
  writes for assertions. Sync and command API tests run on it.
- **GitHub adapter:** tests start an `httpmock` server and point the adapter's API URL at it. Fixtures are synthetic
  JSON in GitHub's shape (`octo-org`, `alice`, `example/repo`). Cases: `304`, pagination with an overlapping page,
  `X-Poll-Interval`, `401`, `403` with `x-ratelimit-remaining: 0`, `404` as `None`, mark read (`PATCH`), mark done
  (`DELETE`), the failed-run lookup, CODEOWNERS location order, permission.
- **Rules parity (M3):** `tests/fixtures/parity/config.toml` is gh-tamis's `config.example.toml` verbatim;
  `cases.toml` holds rule-variable sets with the rule name gh-tamis picks for each. The expected names are produced
  by running gh-tamis's own `Rules::classify` over the cases in a throwaway harness (not committed), so pult and
  gh-tamis are compared on gh-tamis's output, not on a re-derivation. The test asserts pult picks the same rule and
  tier for every case. Building the variables from domain types is covered by unit tests mirroring gh-tamis's
  `facts()`: bot suffixes, `merged` state, case-insensitive `direct`.
- **CLI smoke runs:** `crates/cli/tests/` run the built binary (`CARGO_BIN_EXE_pult`) with temp config and state
  directories and a fixture config whose `api_url` points at an `httpmock` server: a seed sync, a second sync with a
  `304`, `pult triage --json`, `pult inbox --json`, and the TTY refusal.
- **Prompts:** the prompt loops take `impl BufRead` and `impl Write`, so tests script input and read output without a
  terminal; the terminal check sits outside the loop.
- **Never in tests:** the real GitHub API, real tokens, real notification data.

## 8 Build

The crane flake builds and checks the workspace (`nix flake check`: build, rustfmt, clippy `-D warnings`, tests);
`cargo deny check` audits dependencies. The source filter keeps every file under `crates/`, since crates embed SQL
and read fixtures. Dependencies are pinned with `=` in `[workspace.dependencies]` and opted into per crate, as in
sklad; Renovate bumps them. release-please bumps the workspace version and the three crates' entries in
`Cargo.lock`.

## 9 The M0 skeleton

M0 ships `pult_core::domain` and `pult_core::forge` so that M1 (store and API), M2 (adapter) and M3 (rules) compile
against the same types from the start:

- `domain`: `ConnectionId`, `ThreadId`, `RepoName` (newtypes, transparent serde); `SubjectKind` (GitHub subject
  type names, unknown names kept verbatim); `Thread`; `Actor`; `PullState`; `PullFacts`; `WorkflowRun`; `Team`;
  `Permission`; `Tier` with `default_action()`; `Action`; `ParseError`. Timestamps are `jiff::Timestamp`
  ([ADR 0006](adr/0006-time-with-jiff.md)).
- `forge`: `PollCursor`, `Poll`, `ForgeError`, `Result`, and the `Forge` trait of §3.1.

Store records (proposals, decisions, audit entries) are not in `domain`: their shape follows the schema, which M1
owns.
