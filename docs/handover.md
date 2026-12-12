# pult implementation handover

State of the unattended implementation of pult v1, the TUI and v1.1, for the next session and for the owner. Plan:
[roadmap.md](roadmap.md); behaviour: [spec.md](spec.md); structure: [architecture.md](architecture.md).

## Where things stand

Updated 2026-12-11 22:40 UTC.

- Integration branch `wt/261210-001316-pult-v1`, worktree `.worktrees/wt-261210-001316-pult-v1`. Landed: M0–M6 and
  M8 (M6 `1a35205`, M5 `f252809`, M8 `9246a4b` with spec amendment `c3be98f`), each reviewed, fixed and gated. Each
  landed tree equals the tree that passed the gate.
- M4 follow-ups landed (`9bb94cd`, spec `dfaea13`), reviewed and gated. Of the low review findings, `clean` now
  also drops U+200E, U+200F and U+061C. Accepted by the owner, not to be raised again: the notifier's stderr capture
  file is unbounded during the 10 s timeout (the notifier is the owner's own command, and the timeout caps it); the
  parent directory is not fsynced after the `owners.toml` rename (the file can be regenerated).
- Verified 2026-12-12: `/users/{org}/repos` returns an organisation's public repositories (it backs the `owner/*`
  scope).
- Owner review 2026-12-12: the decisions below are accepted. It added the `--full` reconciliation of threads handled
  on the website (spec §6.2), the failure notice (spec §6.10) and two consequences to ADR 0009.
- Stale remote branches from wave 3 (`wt/261210-0534*`, `wt/261211-*-rebased*`) are backups only; delete them once
  the PR is merged.
- Resumed 2026-12-11 17:20 UTC after the session-only wake-up cron `fc901dbe` never fired. Usage is read from
  `~/.cache/pult-probes/usage.sh` (OAuth usage endpoint). Wake-ups past a pause use `send_later`, which survives
  the session; the 2026-12-07 test of it fired on time.
- Memory: the VM has 7.8 GB; four parallel cargo builds ran it out. Run gates one at a time; implementers and
  reviewers build with `-j 2`.
- Paused 19:45–21:45 UTC at 73 % five-hour usage; the `send_later` wake-up fired on time. Seven-day usage 62 %,
  resets 2026-12-13 23:00 UTC.
- M7 (TUI, §11) landed (`7382cf3`, docs `6ef85e2`: ADR 0011, spec §5.6, ADR 0005 amended) after review and one fix
  round. Not tried in a real terminal against a populated store; a tmux smoke run (start, Tab, `q`) passed.
- All milestones (M0–M8) and the M4 follow-ups are on the integration branch. The run is complete: no wake-up is
  scheduled.
- Next: PR #4 merged into `main` by fast-forward on 2026-12-12. Delete the backup branches `wt/261210-0534*`,
  `wt/261211-*-rebased*`, `wt/261211-181716-m4-follow-ups`
  and `wt/261211-214536-m7-tui`.
- Disk: `/tmp` is a 3.9 GB root filesystem shared with Nix builds; probes go under `~/.cache/pult-probes/`.

## How a milestone runs

1. Cut a branch `wt/<yymmdd-HHMMSS>-<milestone-slug>` and its worktree from the integration branch's tip.
2. An implementer subagent works only in that worktree, on the files its milestone owns
   ([architecture.md §2](architecture.md#2-modules-and-ownership)), and commits at each working step.
3. Gate, in the worktree (long commands under `timeout 40m`):
   - `nix flake check -L` (build, rustfmt, clippy `-D warnings`, tests);
   - `nix develop -c cargo deny check`;
   - for milestones that touch the CLI: a smoke run of the binary against a fixture config and an httpmock server.
4. A reviewer subagent reviews the diff against the spec sections the milestone cites and the ponytail rules
   (smallest complete change, a test for each non-trivial piece).
5. One fix round for the review findings, then the gate again.
6. Land on the integration branch as one Conventional Commit (`git merge --squash`, then for example
   `feat(core): SQLite store and proposals (M1)`). Spec or ADR changes go in separate `docs:` commits. Linear
   history, no force-push. Merge conflicts on shared lines follow
   [architecture.md §2.4](architecture.md#24-shared-lines).
7. Update the roadmap status and log and the notes below; push the integration branch; keep the draft PR body
   current.

## Notes per milestone

- **M0:** The skeleton adds `jiff`, `serde`, `thiserror`, `anyhow` to core, `serde_json` as a dev-dependency. Cargo
  warns on unused `[workspace.dependencies]`, so later milestones add their own pinned entries; versions verified
  by a trial `cargo deny check`: `rusqlite =0.43.0` (bundled), `cel =0.16.1` (no default features, `regex`),
  `ureq =3.6.0` (`json`), `httpmock =0.9.0`, `ratatui =0.30.2`, `toml =1.2.3`, `tempfile =3.27.0`.
- **M1:** `FakeForge` is shared by M1 and M4 tests; keep it behind the `testing` feature. The API takes the ordered
  rule names as input so M1 does not depend on M3.
- **M2:** Add `CDLA-Permissive-2.0` to `deny.toml` with the `ureq` dependency (ADR 0007). The CheckSuite title format
  in spec §6.6 is unverified; build the lookup to fall back cleanly. GitHub returns some threads twice across
  pages; dedupe by id.
- **M3:** Check that `cel::to_value` and `Context::add_variable_from_value` exist without `cel`'s `json` feature;
  enable `json` if not and re-run `cargo deny check`. Produce the parity expectations by running gh-tamis's own
  classifier in a throwaway harness outside the pult repository.
- **M4:** Stubs for `triage`, `inbox`, `adoption` must compile and return an error, so wave 3 only fills them.
- **M5–M8:** none yet.

## Usage-limit policy

- Before each wave, read the five-hour usage window through the OAuth usage endpoint (as in the `unattended-run`
  skill).
- From 80 % utilisation, start nothing new: let running subagents finish, record the state in "Where things stand",
  and schedule a one-shot wake-up a few minutes after `resets_at`. Record the wake-up's id here.
- Continue across resets until the scope is done.

## Cautions

- Never change `.github/workflows/`: the App token cannot push workflow changes. Describe a needed change here
  instead.
- Never call the real GitHub notifications API, or any GitHub API from tests. The real inbox lives only on the
  owner's work MacBook; tests use httpmock and synthetic fixtures.
- No employer data anywhere: no organisation, team or repository names from real configs, no real notification
  dumps. Examples use `octo-org`, `alice`, `example/repo`.
- A commit that fails on signing is never bypassed (`--no-gpg-sign`, config changes). Keep the work uncommitted,
  back it up to the scratchpad, and record it here.
- Never push `main`, never merge the draft PR.

## For the owner

Decisions made without you (each has an ADR; change any by editing the ADR and the spec):

- [x] Errors: `thiserror` only where callers branch, `anyhow` elsewhere ([ADR 0001](adr/0001-error-handling.md)).
- [x] Store: `rusqlite` with bundled SQLite ([ADR 0002](adr/0002-sqlite-with-rusqlite.md)); migrations as embedded
  SQL plus `user_version` ([ADR 0003](adr/0003-schema-migrations.md)).
- [x] Tests: `httpmock`, since `mockito` fails the licence check ([ADR 0004](adr/0004-http-mocking-with-httpmock.md)).
- [x] TUI: `ratatui` with its `crossterm` re-export ([ADR 0005](adr/0005-tui-with-ratatui.md)).
- [x] Time: `jiff`; `cel` built without `chrono`, so rules lose `timestamp()`/`duration()`
  ([ADR 0006](adr/0006-time-with-jiff.md)).
- [x] `deny.toml` will allow `CDLA-Permissive-2.0` for `webpki-roots`, as sklad does
  ([ADR 0007](adr/0007-tls-roots-and-cdla-licence.md)).
- [x] Blocking I/O, no async runtime ([ADR 0008](adr/0008-blocking-io.md)).
- [x] Ownership: generated `owners.toml`, overrides in `triage.toml`, and, in the generator only, an `admin` permission fallback when
  CODEOWNERS names no team ([ADR 0009](adr/0009-ownership-generated-file-and-overrides.md)).
- [x] `triage.toml` takes a gh-tamis config unchanged ([ADR 0010](adr/0010-gh-tamis-compatible-triage-config.md)).
- [x] TUI: re-proposal at start, snapshot kept until applied or left, `d`/`r` act on one row, `o` opens http(s)
  links only, blocking key read instead of a timeout poll ([ADR 0011](adr/0011-tui-snapshot-filters-and-keys.md)).

Spec ambiguities resolved:

- [x] Attention item definition: unread, not done, effective action `keep` (spec §9.1).
- [x] `x` records an `excluded` override with no write and counts as `keep` afterwards (spec §5.3).
- [x] `auto` applies a rule's whole pending backlog, including after the seed run (spec §6.5, §6.8).
- [x] Rule edits re-propose pending proposals at the next sync or triage (spec §5.6).
- [x] A rule error fails the whole sync run, as in gh-tamis (spec §6.4).
- [x] v1 has one user-token identity per connection; the GitHub App identity waits for a feature that opens PRs
  (spec §2.2).
- [x] Rate limit: sync exits 0 and waits for the reset (spec §6.9).
- [x] A sync lock file makes a second concurrent sync exit at once (spec §6.1).

Needs the real inbox or your machine:

- [ ] Parity run: pult and gh-tamis on the same inbox on the work MacBook; differences in `owned` point at the
  ADR 0009 generator fallback if `owners.toml` is present.
- [ ] Confirm the CheckSuite notification title format used for the failed-run lookup (spec §6.6).
- [ ] Whether reading a thread or marking it done on the website changes its `updated_at` (spec §6.2).
- [ ] Schedule `pult sync --full` hourly next to the regular sync (spec §6.2).
- [x] A done thread returns to the GitHub inbox on new activity (spec §5.4); confirmed by the owner.
- [x] Fine-grained and App tokens can't read notifications (spec §2.2); GitHub's REST docs.

## Prompt for a new session

```text
Continue the unattended implementation of pult (Zebradil/pult, Rust) on the agent VM. Nobody is at the keyboard:
never ask questions; decide, record decisions in docs/adr/, and collect questions in docs/handover.md "For the
owner".

Read first, in the integration worktree ~/code/github.com/zebradil/pult/.worktrees/wt-261210-001316-pult-v1:
docs/handover.md (state, process, cautions), docs/roadmap.md (milestones, waves, status), docs/architecture.md
(file ownership, seams, testing), docs/spec.md (behaviour; cite its section numbers).

Then follow "How a milestone runs" in docs/handover.md for the next wave in docs/roadmap.md, with the
usage-limit policy and cautions there. Keep the integration branch passing `nix flake check -L` and
`nix develop -c cargo deny check` at every commit, push it after each landed milestone, keep one draft PR against
main current, and never merge it. Update docs/handover.md "Where things stand" before stopping.
```
