# pult implementation handover

State of the unattended implementation of pult v1, the TUI and v1.1, for the next session and for the owner. Plan:
[roadmap.md](roadmap.md); behaviour: [spec.md](spec.md); structure: [architecture.md](architecture.md).

## Where things stand

Updated 2026-12-11 17:30 UTC.

- Integration branch `wt/261210-001316-pult-v1`, worktree `.worktrees/wt-261210-001316-pult-v1`. Landed: M0, M1,
  M2, M3, M4 (`feat: pult sync, notify sink, owners generate and CLI layout (M4)`), each reviewed, fixed and
  verified.
- M4 follow-ups (low, from the verification pass): drop bidi format characters (U+202A–U+202E, U+2066–U+2069) in
  `term::clean` and sync's `line()`; stop notifying for the rest of a run after the first notifier timeout;
  `owners.toml` has no fsync before the rename; a failed notifier's stderr is not shown.
- Wave 3 was built on an early M4 commit. To rebase a branch, apply only its own diff: base = `git merge-base
  <branch> 3f7e984` (M4's final tip), never `3f7e984` itself, which would revert M4's fixes.
  - M6 `pult inbox`: already rebased; branch `wt/261210-053427-m6-inbox` at `47b18b6`, worktree
    `.worktrees/wt-261210-053427-m6-inbox`. Part 2 of its fixes pending: `term::clean` for outcome lines and error
    text; unknown `--connection` exits 2 now (update its test). Its pty test needs `script` (util-linux) in the
    flake's test check, else it skips.
  - M5 `pult triage`: branch `wt/261210-053426-m5-triage` (`8de4d15`), reviewed and fixed, not rebased or gated.
  - M8 adoption: branch `wt/261210-053428-m8-adoption` (`a8ede31`, pushed as a backup), reviewed; fix list:
    1. Medium: forge/workflow text reaches the terminal raw (cmd/adoption.rs ~171 PR title, ~126 `--changelog` body, ~81 tag; tag regex `\S+` accepts ESC). Use `term::clean` for title, tag, repo; for bodies keep `\n` but drop other control chars. Also `release_prs` (core adoption.rs ~342) must require the PR head repository to be the base repository (no fork PRs).
    2. Medium: URLs built without encoding (forge-github adoption.rs ~82, ~100): percent-encode each path segment and the tag (`my ci.yml`, `<v1>`, `v1#x`). A repository that fails mid-scan becomes an error row instead of failing the whole report. Tests.
    3. Medium: `owner/*` scope only sees `/user/repos`; list `/users/{owner}/repos` for each `owner/*` pattern (covers orgs) and check `archived` for exact `owner/repo` entries too (§12.1). Tests.
    4. Low: skip workflow lines whose first non-space char is `#`; amend spec §12.2 in a separate `docs:` commit.
    5. Low: lowercase repository names in the cache key and consumer map key (core adoption.rs ~172, ~263).
    6. Low: `renovate/<lib>` must be followed by end, `-` or `/`; amend §12.4 in the same docs commit.
    7. Tests: URL encoding, annotated tag following limit, failing repository mid-scan.
  - All three edit the stub list in `crates/cli/tests/smoke.rs` and add `serde_json` to `crates/cli/Cargo.toml`.
- Resumed 2026-12-11 17:20 UTC after the session-only wake-up cron `fc901dbe` never fired. Usage is read from
  `~/.cache/pult-probes/usage.sh` (OAuth usage endpoint). Wake-ups past a pause use `send_later`, which survives
  the session; the 2026-12-07 test of it fired on time. M5, M6 and M8 branches are pushed as backups.
- Memory: the VM has 7.8 GB; four parallel cargo builds ran it out. Run gates one at a time; reviewers build with
  `-j 2`.
- Next: M6 part 2, M8 fix round, rebase M5 and M8, gate and land M5, M6, M8 one at a time; M4 follow-ups; M7.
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

- [ ] Errors: `thiserror` only where callers branch, `anyhow` elsewhere ([ADR 0001](adr/0001-error-handling.md)).
- [ ] Store: `rusqlite` with bundled SQLite ([ADR 0002](adr/0002-sqlite-with-rusqlite.md)); migrations as embedded
  SQL plus `user_version` ([ADR 0003](adr/0003-schema-migrations.md)).
- [ ] Tests: `httpmock`, since `mockito` fails the licence check ([ADR 0004](adr/0004-http-mocking-with-httpmock.md)).
- [ ] TUI: `ratatui` with its `crossterm` re-export ([ADR 0005](adr/0005-tui-with-ratatui.md)).
- [ ] Time: `jiff`; `cel` built without `chrono`, so rules lose `timestamp()`/`duration()`
  ([ADR 0006](adr/0006-time-with-jiff.md)).
- [ ] `deny.toml` will allow `CDLA-Permissive-2.0` for `webpki-roots`, as sklad does
  ([ADR 0007](adr/0007-tls-roots-and-cdla-licence.md)).
- [ ] Blocking I/O, no async runtime ([ADR 0008](adr/0008-blocking-io.md)).
- [ ] Ownership: generated `owners.toml`, overrides in `triage.toml`, and, in the generator only, an `admin` permission fallback when
  CODEOWNERS names no team ([ADR 0009](adr/0009-ownership-generated-file-and-overrides.md)).
- [ ] `triage.toml` takes a gh-tamis config unchanged ([ADR 0010](adr/0010-gh-tamis-compatible-triage-config.md)).

Spec ambiguities resolved:

- [ ] Attention item definition: unread, not done, effective action `keep` (spec §9.1).
- [ ] `x` records an `excluded` override with no write and counts as `keep` afterwards (spec §5.3).
- [ ] `auto` applies a rule's whole pending backlog, including after the seed run (spec §6.5, §6.8).
- [ ] Rule edits re-propose pending proposals at the next sync or triage (spec §5.6).
- [ ] A rule error fails the whole sync run, as in gh-tamis (spec §6.4).
- [ ] v1 has one user-token identity per connection; the GitHub App identity waits for a feature that opens PRs
  (spec §2.2).
- [ ] Rate limit: sync exits 0 and waits for the reset (spec §6.9).
- [ ] A sync lock file makes a second concurrent sync exit at once (spec §6.1).

Needs the real inbox or your machine:

- [ ] Parity run: pult and gh-tamis on the same inbox on the work MacBook; differences in `owned` point at the
  ADR 0009 generator fallback if `owners.toml` is present.
- [ ] Confirm the CheckSuite notification title format used for the failed-run lookup (spec §6.6).
- [ ] Whether a done thread returns to the GitHub inbox on new activity (spec §5.4).
- [ ] Whether fine-grained or App tokens can read notifications (spec §2.2).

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
