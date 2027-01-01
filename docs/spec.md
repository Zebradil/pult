# pult specification

Behaviour of pult v1 (notification triage), the TUI and v1.1 (adoption view). Later milestones cite sections as
`spec §N.M`. Design and module ownership: [architecture.md](architecture.md); choices with alternatives:
[adr/](adr/); milestones: [roadmap.md](roadmap.md).

Statements marked _(unverified)_ rest on assumptions about forge behaviour that nobody has checked yet.

## 1 Scope and terms

### 1.1 What pult does

pult replaces gh-tamis. It polls a forge's notification inbox, classifies every thread with ordered CEL rules into a
tier and an action, and stores the result as a **proposal**. The user confirms or corrects proposals in batches, one
rule per batch, and only then does pult write to the forge. Rules marked `auto` skip the review. Threads that need the
user show up as **attention items** in `pult inbox`. `notify_command` pushes new `notify` proposals to the desktop.

- v1: `pult sync`, `pult triage`, `pult inbox`, `pult owners generate`, one GitHub connection in practice.
- TUI: `pult tui`, an inbox view and a triage view over the same command/query API (§11).
- v1.1: `pult adoption`, a read-only library adoption and release status view (§12).
- Dashboard: `pult serve`, a web page over all repositories (§13), read-only unless merging is set up (§13.5).
- Dependency bot: `pult deps`, which plans, opens and updates pull requests for GitHub Actions (§14).

### 1.2 Out of scope

Digest delivery, Slack, forge writes from the web page other than merges (§13.5), launchd or home-manager wiring, the autopilot port, and
Forgejo or Codeberg adapters. The `Forge`, `Source` and `Sink` seams stay so they can plug in later
([architecture.md §3](architecture.md#3-seams)).

### 1.3 Terms

| Term | Meaning |
| --- | --- |
| connection | One forge instance plus the identity pult uses there (§2.2). |
| thread | One notification thread on the forge, mirrored in the store (§3.1). |
| thread version | A thread at one `updated_at`. New activity makes a new version. |
| rule | A named CEL condition with a tier, an action and an `auto` flag (§4.1). |
| proposal | The verdict of the first matching rule for one thread version (§5.1). |
| batch | The pending proposals of one rule, as shown by `pult triage` (§8.1). |
| decision | What the user (or an `auto` rule) did with a proposal (§5.2). |
| override | A decision that differs from the proposal (§5.3). |
| attention item | A thread that needs the user (§9.1). |
| audit log | The append-only record of every forge write (§5.5). |

## 2 Configuration

### 2.1 Directory layout

The config directory is the first of: `--config-dir`, `$PULT_CONFIG_DIR`, `$XDG_CONFIG_HOME/pult`,
`$HOME/.config/pult` (also on macOS, as gh-tamis does). It holds TOML files that can live in git; none of them holds a
secret.

| File | Required | Written by | Holds |
| --- | --- | --- | --- |
| `pult.toml` | yes | user | connections (§2.2) |
| `triage.toml` | for `sync`, `triage`, `inbox`, `tui` | user | rules and triage settings (§2.4) |
| `owners.toml` | no | `pult owners generate` | generated repository ownership (§2.5) |
| `adoption.toml` | for `adoption` | user | tracked libraries (§2.6) |
| `dashboard.toml` | no | user | which repositories count as quiet (§13.3) |
| `deps.toml` | no | user | groups and minimum ages of dependency updates (§2.7) |

Unknown keys are errors, so a typo never silently disables a setting. Errors name the file and the key.

### 2.2 Connections

```toml
# pult.toml
[connections.github]
forge = "github"                    # the only forge in v1
api_url = "https://api.github.com"  # optional; this is the default
token = { command = ["gh", "auth", "token", "--user", "alice"] }
scope = ["alice/*", "octo-org/*"]   # repositories for `adoption` and `serve`
```

- The table key (`github` above) is the connection id. It appears in the store, in `--connection` and in `--json`.
- A connection has exactly one of `token` and `app` (below).
- `token` is a secret reference (§2.3). The notifications API needs a user token; a gh OAuth token works.
  Fine-grained and GitHub App tokens can't read notifications: GitHub documents these endpoints for classic
  personal access tokens only.
- `scope` lists `owner/*` and `owner/repo` patterns, matched case-insensitively. Notifications are not filtered by
  scope: the inbox is the user's.
- Several connections are allowed; `pult sync` handles them in turn. v1 is tested with one.

A connection can be a GitHub App instead ([ADR 0013](adr/0013-github-app-identity.md)):

```toml
[connections.dashboard]
forge = "github"
app = { id = "Iv23abc", private_key = { file = "/run/secrets/pult-app.pem" } }
scope = ["alice/*", "octo-org/*"]
```

- `id` is the App's client ID or App ID; `private_key` is a secret reference to the PEM file GitHub hands out.
- The App must be installed on every owner in `scope`. Each request uses the installation of the owner it asks about.
  For an owner without one, or with a suspended one, another installation reads the public data, and the dashboard warns
  that private data is missing. It also warns about an `owner/*` entry when that owner installed the App on selected
  repositories only.
- Without any active installation the App has no token at all, not even for public data: the refresh fails, the rows of
  the last one stay, and the dashboard names this reason.
- `pult serve` needs these repository permissions, all read-only: Checks, Commit statuses, Contents, Metadata and
  Pull requests.
- `write_app`, next to `token` or `app`, names a second App in the same form. Only `pult serve --user-header` uses it, to
  merge (§13.5). It needs Checks, Commit statuses and Metadata, read-only, and Contents, Pull requests and Workflows, read
  and write. Without Workflows, GitHub should refuse to merge updates of GitHub Actions (not verified). It must not be an
  App that opens the pull requests, such as the one of `pult deps --apply`: GitHub lets no author approve their own.
- `pult deps` needs Contents and Metadata, read-only. `pult deps --apply` needs Contents, Pull requests and Workflows, read
  and write. Give it an App of its own, so that the dashboard's key can write nothing.
- An App has no inbox and no user, so `sync` and `owners generate` need a connection with a token. They fail with an error
  that says so.
- For an App, the `owner/*` entries of `adoption` and `deps` mean the owner's repositories it is installed on.

### 2.3 Secret references

A secret is an inline table with exactly one key. A plain string where a secret belongs is a config error.

| Form | Resolves to |
| --- | --- |
| `{ env = "GH_TOKEN" }` | The variable's value; unset or empty is an error. |
| `{ file = "~/.config/pult/token" }` | The file's content, surrounding whitespace trimmed; `~/` expands to `$HOME`; empty is an error. |
| `{ command = ["gh", "auth", "token", "--user", "alice"] }` | The command's stdout, trimmed. Run without a shell, 30 s timeout, which also covers reading its output: a background process the command leaves holding stdout open makes it an error. stderr is discarded, because it can hold the secret. An error names the program and its exit status, never its arguments or output. |

A secret is resolved at most once per process (`pult serve`: per refresh and per merge request) and only when a forge call needs it: `pult triage --json` and
`pult inbox --json` never resolve one. Secret values never reach stdout, stderr, logs, the store or `--json`.
Pinning the login in the `command` form matters: with two gh accounts, a switched active account would make pult
read another inbox and see every thread as new.

### 2.4 Triage settings

`triage.toml` accepts a gh-tamis `config.toml` unchanged ([ADR 0010](adr/0010-gh-tamis-compatible-triage-config.md)).
pult adds two optional keys per rule.

```toml
bot_suffixes = ["[bot]", "-bot"]  # default ["[bot]"]
owned = ["alice/*"]               # ownership overrides (§7.1)
not_owned = []
notify_command = ["terminal-notifier", "-title", "{repo}", "-message", "{title}", "-open", "{url}", "-group", "{url}"]

[[rule]]
name = "mention"
when = 'reason == "mention"'
tier = "notify"

[[rule]]
name = "bot-foreign"
when = 'bot'
tier = "on-demand"
action = "read"   # optional; default from the tier (§4.4)
auto = true       # optional; default false (§4.5)
```

Validation at load: at least one rule; names non-empty and unique (batches and the audit log key on them); `when`
compiles; `tier` and `action` are known names. Unknown keys and patterns other than `owner/repo` or `owner/*` load
with a warning on stderr, as gh-tamis loads them silently; such a pattern is compared as gh-tamis does and may match
no repository.

### 2.5 Generated ownership

`owners.toml` is written by `pult owners generate` (§7.3) and read by ownership resolution (§7.1). The whole file is
rewritten on every run, so hand edits belong in `triage.toml` `owned`/`not_owned`, which win
([ADR 0009](adr/0009-ownership-generated-file-and-overrides.md)).

```toml
# Generated by `pult owners generate` at 2026-12-10T09:00:00Z. Do not edit: rerun the generator, and put
# overrides into triage.toml `owned` / `not_owned`.
[github]
"alice/dotfiles" = { owned = true, why = "permission admin, no CODEOWNERS team" }
"octo-org/api" = { owned = true, why = "CODEOWNERS primary team octo-org/platform" }
"octo-org/web" = { owned = false, why = "CODEOWNERS primary team octo-org/frontend" }
```

One table per connection id; keys are repositories, sorted.

### 2.6 Tracked libraries (v1.1)

```toml
# adoption.toml
[[library]]
repo = "alice/ci-kit"        # owner/name of the library
connection = "github"        # optional when there is one connection
exclude = ["alice/sandbox"]  # optional: repositories never reported as consumers
include = ["example/repo"]   # optional: repositories scanned although outside the connection's scope
```

### 2.7 Dependency updates

```toml
# deps.toml
minimum_age_days = 7         # default
ignore = ["alice/docs-kit"]  # never updated; `owner/*` or `owner/repo`

[groups.actions]             # one pull request for all of its packages
packages = ["*"]             # `*`, `owner/*` or `owner/repo`

[groups.own]
packages = ["alice/*"]
minimum_age_days = 0         # instead of the general one
```

A package belongs to the group with the most precise pattern: `owner/repo`, then `owner/*`, then `*`. The same pattern
in two groups is an error. A package in no group gets a pull request of its own.

`ignore` wins over the groups. It is for packages that something else updates, or that have to stay at a version. pult
reads nothing about them, gives no note, and closes its open pull requests for them.

A repository can hold the same settings in `.pult/deps.toml`. That file replaces `deps.toml` for the repository, unless it
starts from it:

```toml
extends = "default"

[groups.own]
minimum_age_days = 3         # `packages` stays as in deps.toml
```

Tables merge key by key; any other value, lists included, replaces the default one
([ADR 0014](adr/0014-dependency-settings-in-toml.md)). The file is read from the default branch, so a pull request cannot
change how pult treats it.

## 3 Store and domain mirror

The store is one SQLite file holding the mirror of forge entities the rules need, the proposals and decisions, and
the audit log ([ADR 0002](adr/0002-sqlite-with-rusqlite.md), [ADR 0003](adr/0003-schema-migrations.md)). The
mirror is not a full sync: it holds what the rules and views need. Domain types live in `pult_core::domain`.

### 3.1 Threads

Per connection and thread id: repository, subject kind, title, number (PR or issue), reason, unread, `updated_at`,
web URL, first seen, last synced, and a `done` flag. `done` is set when pult marks the thread done; it clears when a
newer version arrives (§5.4). GitHub does not list done threads, so the flag is how pult knows.

### 3.2 Pull request facts

Per connection, repository and number: author login, author bot flag (forge-side), state (`open`, `merged`,
`closed`), draft, pending requested reviewers, pending requested team slugs, web URL, fetched at. Refetched whenever a
thread about that PR gets a new version. Issues get no extra facts in v1 (gh-tamis parity).

### 3.3 Workflow runs

For a `CheckSuite` thread version: the failed workflow run it reports (id, workflow name, branch, web URL, updated
at), or a note that none was found (§6.6). Looked up once per thread version.

### 3.4 Ownership cache

Per connection and repository: owned, the reason (`why`), checked at. Entries older than 24 h are stale. Only live
lookups are cached; overrides and `owners.toml` are read fresh each run (§7.1).

### 3.5 Poll state

Per connection: the poll cursor (opaque, from the forge adapter), `next_poll_at`, `seeded_at` (the first
successful sync), and the user's login as of the last sync that enriched threads (migration `0002-poll-login.sql`).
Re-proposal (§5.6) needs the login for `direct` and may make no forge call, so it reads the stored one.

### 3.6 Location and concurrency

The store is `pult.db` in the first of: `--state-dir`, `$PULT_STATE_DIR`, `$XDG_STATE_HOME/pult`,
`$HOME/.local/state/pult`. The directory is created on first use. `pult sync` (from launchd), `pult triage`,
`pult inbox` and `pult tui` may run at the same time: the store uses WAL mode and a 5 s busy timeout, every write is
a short transaction, and no transaction spans a forge call or user input.

### 3.7 Retention

A thread not updated for 30 days, with no pending proposal and not an attention item, is pruned with its PR facts
and workflow run at the end of a sync. Decisions and audit entries stay: they copy repository and title so they
remain readable.

## 4 Rules

### 4.1 Rule definition

A rule has a `name` (unique), a CEL condition `when`, a `tier`, an optional `action` (default from the tier, §4.4)
and an optional `auto` flag (default `false`, §4.5). Rules are ordered as in `triage.toml`; the first whose `when`
is true decides. A thread no rule matches gets no proposal and is left as it is on the forge.

### 4.2 Variables

Rules see exactly the gh-tamis variables, so gh-tamis rules work unchanged. All are always defined.

| Variable | Type | Value |
| --- | --- | --- |
| `reason` | string | The thread's reason (`review_requested`, `mention`, `ci_activity`, `subscribed`, …). |
| `kind` | string | Subject type: `PullRequest`, `Issue`, `Release`, `CheckSuite`, `Discussion`, `Commit`, or the forge's own name for others. |
| `repo` | string | `owner/name`. |
| `owner` | string | The part of `repo` before `/`. |
| `title` | string | Subject title. |
| `unread` | bool | Unread on the forge. |
| `author` | string | PR author login; `""` for non-PR threads and PRs that were not found. |
| `bot` | bool | The PR author is a bot: the forge says so, or the login ends with one of `bot_suffixes`. `false` without a PR. |
| `state` | string | `open`, `merged` or `closed` for PRs; `""` otherwise. |
| `draft` | bool | The PR is a draft. |
| `direct` | bool | The current user is a pending requested reviewer by name (login compared case-insensitively). |
| `owned` | bool | The repository is owned (§7). |
| `requested_teams` | list of string | Slugs of teams whose review is still pending. |

New variables may be added later; existing ones keep their meaning.

### 4.3 Evaluation

Rules compile once per process with the CEL standard library and regex `matches()`. pult builds `cel` without its
`chrono` feature ([ADR 0006](adr/0006-time-with-jiff.md)), so `timestamp()` and `duration()` are unavailable;
no gh-tamis rule uses them. A compile error, or a rule calling either, is a config error at load. A rule that fails at
evaluation or returns a non-bool is an error naming the rule and the thread; in `pult sync` it fails the run before
any side effect (§6.4).

### 4.4 Tiers and actions

| Tier | Meaning | Default action |
| --- | --- | --- |
| `notify` | Needs me now; pushed through `notify_command` | `keep` |
| `digest` | Worth a look later | `keep` |
| `list` | Seen at a glance | `read` |
| `on-demand` | Only when I go looking | `done` |
| `clear` | Resolved without me | `done` |

| Action | Forge write |
| --- | --- |
| `keep` | None. |
| `read` | Mark the thread read; skipped when it is already read. It stays in the forge inbox. |
| `done` | Mark the thread done; it leaves the forge inbox until new activity. |

A rule's `action` replaces the tier's default. `digest` keeps threads untouched because no digest exists yet
(gh-tamis parity); the KB requirements table says "mark done" for it, which applies once a digest collects them.

### 4.5 Automatic rules

A rule with `auto = true` has its proposals applied by `pult sync` without review (§6.5). Every rule starts
without it; the user turns it on once the rule's batches are confirmed without corrections.

### 4.6 Rules fingerprint

A hash over the ordered rules (name, `when`, tier, action), `bot_suffixes`, `owned` and `not_owned`. Each proposal
records the fingerprint it was made with (§5.6).

## 5 Proposals, decisions and the audit log

### 5.1 Proposals

`pult sync` makes a proposal for every new thread version a rule matches: thread, `updated_at`, rule name, tier,
action, the rule's `auto` flag, rules fingerprint, created at. A thread has at most one open proposal. A proposal is
`pending` until it is `decided` (§5.2) or `superseded` (§5.4, §5.6).

### 5.2 Decisions

A decision closes a pending proposal: final action, origin (`triage`, `inbox`, `tui` or `auto`), decided at, and
the proposal's rule, tier and action. A decision whose final action needs a forge write is recorded only after the
write succeeded. Inbox actions on a thread with a pending proposal decide that proposal too (§9.3).

### 5.3 Overrides

A decision is an override when its final action differs from the proposed one (`s 5=keep`), or when the user
excluded the thread (`x 3,7`): an exclusion has no forge write, records the override kind `excluded`, and counts as
`keep` from then on (§9.1). Every decision carries its rule name, so the override rate per rule is a query
(overrides ÷ decisions per rule). v1 has no command for it.

### 5.4 Thread updates reset decisions

When `pult sync` sees a thread with a newer `updated_at` than the mirror's, the thread's open proposal becomes
`superseded`, any decision on the previous version stops governing it, its `done` flag clears, and the rules propose
again. Decision history and the audit log keep the earlier versions. GitHub brings a done thread back to the inbox on new
activity, so it reaches pult as such an update.

### 5.5 Audit log

Every forge write gets one append-only entry: time, connection, thread id, repository, title, action, origin, rule
(when a proposal was involved), and the result (`ok` or the error). Failed writes are logged too. Reads are not.

`pult audit` lists the entries in append order, even after the corresponding threads have been pruned.
`--since <timestamp>` keeps entries at or after the given RFC 3339 timestamp. It reads the store without forge
calls or config. `--json` prints the full entries (§10.3).

Merges from the dashboard (§13.5) are not about a thread, so they have a log of their own: `pult audit --merges` lists
time, connection, repository, number, title, commit, user and result. `--since` and `--json` work the same.

### 5.6 Re-proposal after rule changes

At the start of `pult sync`, `pult triage` and `pult tui`, pending proposals whose fingerprint differs from the current rules are
re-evaluated from the mirror, without forge calls (ownership from overrides, `owners.toml` or the cache even when
stale). A proposal whose rule, tier or action changed is superseded by a new one; otherwise only its fingerprint is
updated. Decided proposals are never re-evaluated, and re-proposal never runs `notify_command`. A rule error during
re-proposal aborts the command before anything is written, as in §6.4, naming the rule and the thread.

## 6 `pult sync`

One run per invocation; an external scheduler (launchd every 60 s) repeats it. Flags: `--connection <id>`
(repeatable, default all), `--full`.

### 6.1 Run gate

- A run holds an exclusive lock on `sync.lock` in the state directory. If another sync holds it, the run prints a
  note to stderr and exits 0.
- Per connection, a run before `next_poll_at` minus 5 s skips that connection (launchd's interval and
  `X-Poll-Interval` are equal in practice; without slack, jitter would skip every other run). `--full` ignores the
  gate.

### 6.2 Polling

The adapter asks for notifications updated since the cursor as a conditional request:
`GET /notifications?all=true&since=<t>` with `If-Modified-Since: <Last-Modified of the last 200>`. It follows every
page and deduplicates threads by id (pages can overlap). A `304 Not Modified` costs no rate limit and ends the
connection's run. The new cursor asks again 10 minutes before the request time, because GitHub files some
notifications late; threads whose `updated_at` equals the mirror's are unchanged and skipped. `next_poll_at` becomes
now plus `X-Poll-Interval` (60 s when absent). `--full` starts from an empty cursor: every thread in the inbox is
re-enriched and re-mirrored, but only threads with a new `updated_at` get new proposals.

Reading a thread or marking it done on the forge's website leaves its `updated_at` alone, so incremental polls
never see it _(unverified)_. A `--full` poll lists the whole inbox: it refreshes `unread`, and marks done every
mirrored thread missing from the listing, without a forge write or audit entry. Schedule `pult sync --full` next to
the regular sync (hourly, say) so `pult inbox` drops threads handled on the website.

### 6.3 Enrichment

Only for changed threads: the current user's login (once per run); PR facts for each `PullRequest` thread with a
number (up to 8 requests in parallel); ownership of each repository (§7.1), fetching the user's teams only when a
live lookup is needed.

### 6.4 Classify everything before any side effect

The run builds the rule variables and evaluates the rules for every changed thread first. Any rule error, or any
enrichment error except a denied repository (§7.4), fails the run: nothing is stored, the cursor stays, and the next
run retries after the rule or the forge error is fixed. Without this order, a failure halfway would leave earlier notifications sent and unrecorded, and the next run
would send them again (gh-tamis 7488207). Then the failed-run lookups of §6.6 run, and one transaction stores the
mirror, the superseded and new proposals, the cursor and `next_poll_at`. Side effects (§6.5, §6.7) start only after
that commit. The notifications of §6.7 go first, straight after the commit, so no later failure (a closed
stdout, an `auto` write) can lose them; failing to write the log never fails the run.

All of this holds per connection: each connection commits on its own. When a connection fails, its changes are not
stored, the remaining connections still sync, retention (§3.7) still runs, and the run exits 1 at the end with the
first error, naming the rule and the thread for a rule error.

### 6.5 Automatic rules

After the commit of a poll that returned changes, every pending proposal of a rule that now has `auto = true` is
applied through the command API with origin `auto`: not only this run's, so turning `auto` on also clears that rule's
backlog at the next sync with changes. A `304` ends the connection's run (§6.2) without `auto` writes, so a failing
write is not retried every minute. A `keep` action records the decision without a write. A failed write is logged to
stderr and the audit log, and the proposal stays pending for the next sync with changes.

### 6.6 Links

A thread's link is the PR's web page from its facts, else the web URL the adapter derived (issue page, repository
page). For a `CheckSuite` thread whose proposal keeps it (action `keep`), the run looks up the failed workflow run it
reports and links to that run's page. The lookup reads the workflow name and branch from the title
(`<workflow> workflow run[, Attempt #<n>] <verb phrase> for <branch> branch`; observed variants include
`failed`, `failed at startup`, `queued`, and `, Attempt #2 failed`), lists the repository's failed runs for
that branch, and picks the latest one of that workflow not newer than the thread. Without a title match it picks the
latest failed run not newer than the thread. If nothing is found or the lookup fails, the link falls back to the
repository's `/actions` page; a lookup failure is logged and never fails the run.

### 6.7 `notify_command`

For each proposal made in this run with tier `notify` on an unread thread, outside a seed run, pult runs
`notify_command` through the `Sink` seam: an argv template, no shell, placeholders `{repo}`, `{url}` (§6.6),
`{rule}`, `{reason}` and `{title}`, with `{title}` substituted last since only it might contain a placeholder. An
empty or absent `notify_command` disables it. The command runs with stdin and stdout closed and stderr captured, and is
killed after 10 s, since it would otherwise hold `sync.lock`. A failure is logged with the first 2 KiB of its stderr, a timeout is logged and ends notifying for the rest of the run; neither is retried until
the thread's next update.

### 6.8 Seed run

The first sync of a connection (no `seeded_at`) classifies and stores the whole inbox and runs no
`notify_command`: on a real inbox that would be a burst of about a hundred notifications. Its proposals are pending
like any other, so the first `pult triage` walks the backlog. `auto` rules apply as in §6.5.

### 6.9 Output and exit status

- stdout: one line per changed thread, fields separated by single spaces: tier, action, rule, repository, kind,
  reason, `*` when unread or `-` when read, title; `-` for tier, action and rule when none matched. Control
  characters in forge text are dropped. Under launchd this log doubles as the record of proposals. Example:
  `notify keep mention alice/dotfiles Issue mention * Can you check this?`
- stderr: one summary line per connection that had changes or `auto` applications: time (UTC, whole seconds),
  connection id, thread count, counts per tier (`none` for no match, zero counts left out), proposals applied by
  `auto` rules, notifications sent. Example:
  `2026-12-10T09:00:00Z github: 3 threads (notify 1, list 1, none 1), 0 auto, 1 notified`
- Exit 0 on success, including `304`, a gated connection and a held lock. A rate limit stores `next_poll_at` at the
  reset time, prints a note and exits 0. Any other error exits 1. A `--connection` that is not in `pult.toml` is a
  usage error (exit 2).

### 6.10 Failure notice

Under launchd a failing sync only writes to a log. When a run fails (exit 1) and the state directory has no
`sync.failed`, pult writes the error there and runs `notify_command` once with `{title}` `pult sync is failing:
<error>`, `{repo}` `pult`, `{rule}` `sync-failed`, `{reason}` `error` and an empty `{url}`. Later failing runs stay
quiet while the file exists; the next successful run removes it. Errors before the store opens, such as an invalid
`triage.toml`, come before `notify_command` is known and send nothing.

## 7 Ownership

### 7.1 Resolution

`owned` for a repository of a connection is the first of:

1. `not_owned` in `triage.toml` matches: not owned.
2. `owned` in `triage.toml` matches: owned.
3. `owners.toml` has the repository: its value.
4. The ownership cache has a fresh entry (§3.4): its value.
5. A live lookup (§7.2), stored in the cache.

Patterns are `owner/repo` or `owner/*`, case-insensitive (`octo-org/*` does not match `octo-organisation/x`).

### 7.2 Ownership verdict

The live lookup and the generator share steps 1 to 3; step 4 differs:

1. Read CODEOWNERS (on GitHub the first of `.github/CODEOWNERS`, `CODEOWNERS`, `docs/CODEOWNERS`).
2. Take the last line whose pattern is `*` (GitHub applies the last match) and the first `@org/team` on it, ignoring
   comments: the primary team. Later teams on the line are backups. Path-specific lines are ignored.
3. If there is a primary team: owned exactly when it is one of the user's teams (`org/slug`, case-insensitive).
4. If there is none: the live lookup says not owned, as gh-tamis does; the generator says owned exactly when the
   user's permission on the repository is `admin`.

Step 4 is pult's reading of "CODEOWNERS and repo permissions". It is limited to the generator, whose output the user
reviews, so live classification keeps gh-tamis parity
([ADR 0009](adr/0009-ownership-generated-file-and-overrides.md)).

### 7.3 `pult owners generate`

Computes the verdict (§7.2) for every repository of the connection in the mirror plus any `--repo owner/name`, and
rewrites `owners.toml` atomically (temp file, fsync, rename) with the header of §2.5. Prints counts of added, changed and
removed entries. Flags: `--connection <id>`, `--repo` (repeatable). Overrides in `triage.toml` keep winning.

### 7.4 Denied repositories

A forge can deny one repository while the credentials work: on GitHub, an HTTP 403 that is not a rate limit, as for
an organisation behind SSO the token was not authorised for, or a fine-grained token without access to that
repository. A retry would fail the same way, so such a denial never fails a run:

- `pult sync` counts the repository as not owned (`why = "unreadable: <error>"`), caches that verdict like any
  live lookup (§3.4), and classifies a denied pull request without its facts. Each denial logs one line to stderr.
- `pult owners generate` writes the same not-owned verdict for the repository and goes on with the others.

Rejected credentials (HTTP 401), a rate limit and any other error still fail the run. A 403 on a call that is not
per repository, such as the notifications themselves, fails it too.

## 8 `pult triage`

### 8.1 Batches

A batch is the pending proposals of one rule. Batches come in rule order of `triage.toml`; proposals of a rule that
no longer exists (§5.6 could not move them) come last, by rule name. Rows in a batch are ordered by `updated_at`,
newest first. Filters narrow the proposals before batching:

| Flag | Keeps |
| --- | --- |
| `--rule <name>` (repeatable) | proposals of these rules |
| `--tier <tier>` (repeatable) | proposals with these tiers |
| `--repo <pattern>` (repeatable) | threads whose repository matches `owner/repo` or `owner/*` |
| `--connection <id>` (repeatable) | threads of these connections |
| `--limit <n>` | at most `n` rows per batch; the rule's remaining proposals form its next batch |

Before showing batches, triage runs re-proposal (§5.6). It never polls the forge.

### 8.2 Batch table

A header line names the rule, its tier and action, its `when` expression, the number of pending proposals, and
`auto` when set; the user is checking the rule as much as the threads. Then a numbered table: `#`, action, repository,
kind, reason, age (§10.5), title. The title is an OSC 8 link to the thread's link (§6.6, §10.1). Excluded rows show
`x` in the action column; changed actions show the new action.

### 8.3 Commands

One command per line; surrounding whitespace is ignored. Selections use §10.2.

| Command | Effect |
| --- | --- |
| `a` | Apply the batch as shown (§8.4), then show the next batch. |
| `x <sel>` | Exclude the rows. |
| `s <sel>=<action>` | Set the rows' action (`keep`, `read`, `done`); also un-excludes them. |
| `n` | Next batch; this batch's proposals stay pending. |
| `q` | Quit; nothing not yet applied is recorded. End of input does the same. |
| `?` | Show the commands. |

After `x` and `s` the table is printed again. An unknown command or a selection outside the table prints an error,
changes nothing and prompts again. When no batch is left, triage prints a summary and exits.

### 8.4 Applying a batch

`a` applies the in-memory snapshot: exactly the rows printed, with their actions and exclusions. A thread that
arrived after the table was printed never slips in. For each row, in table order:

1. If the proposal is no longer pending (a concurrent sync superseded it), skip the row and report it.
2. Excluded: record the override (§5.3); no write.
3. Otherwise perform the action through the command API: write when needed, audit entry, decision (confirmed, or an
   override when the action was changed).
4. A failed write leaves the proposal pending, is reported, and does not stop the batch.

Afterwards one line reports applied, overridden, excluded, skipped and failed counts.

### 8.5 Terminal

The prompt needs a terminal: when stdin or stdout is not one, `pult triage` without `--json` prints
`pult triage needs a terminal; use --json to list proposals` to stderr and exits 2. Input is plain line reading from
stdin; no prompt or line-editing library.

### 8.6 `--json`

`pult triage --json` prints the pending proposals after filters (§8.1) as JSON (§10.3) and exits; it needs no
terminal and no secret.

## 9 Attention items and `pult inbox`

### 9.1 Attention items

A mirrored thread is an attention item exactly when all of these hold:

1. it is unread, as last mirrored;
2. pult has not marked it done since its latest update;
3. its effective action is `keep`. The effective action is the final action of the decision on its current version
   (an exclusion counts as `keep`); without a decision, the action of its pending proposal; without a proposal (no
   rule matched), `keep`.

Threads with a pending `read` or `done` proposal are not attention items: triage deals with them. An attention
item's tier is its proposal's tier, or none when no rule matched.

### 9.2 Order

By tier (`notify`, `digest`, `list`, `on-demand`, `clear`, then none), then by `updated_at`, newest first.

### 9.3 Listing and commands

`pult inbox` prints a numbered table: `#`, tier, repository, kind, reason, PR state, unread marker (`*` unread,
`-` read), age, title as an OSC 8 link (§6.6). The state is empty when there are no pull request facts. When
stdin and stdout are terminals, a prompt follows:

| Command | Effect |
| --- | --- |
| `d <sel>` | Mark the threads done. |
| `r <sel>` | Mark the threads read. |
| `q` | Quit. End of input does the same. |
| `?` | Show the commands. |

Each action goes through the command API with origin `inbox`: forge write, audit entry, mirror update (unread
cleared or `done` set), and a decision on the thread's pending proposal if it has one (confirmed when the action
equals the proposed one, an override otherwise). Both actions remove the item from the list. After each command the
list is read again from the store and printed with new numbers.

Without a terminal, `pult inbox` prints the table without OSC 8 links, adds a URL column, and exits.

### 9.4 Flags

`--tier <tier>` (repeatable; `none` selects threads no rule matched), `--repo <pattern>` (repeatable),
`--connection <id>` (repeatable), `--filter <text>` (§11.1), `--limit <n>`, `--json` (§10.3; no prompt, no secret).
The filter expression and flags narrow the list before `--limit`.

## 10 Output conventions

### 10.1 Links

In a terminal, a linked title is written as OSC 8: `ESC ] 8 ; ; <url> ESC \ <title> ESC ] 8 ; ; ESC \`. Titles are
cut with `…` so rows fit `$COLUMNS` (120 when unset).

### 10.2 Selections

Comma-separated row numbers and inclusive ranges: `3`, `3,7`, `2-5`, `1,4-6`. Duplicates are ignored. Any number
outside the table makes the whole command an error.

### 10.3 JSON

`--json` prints one JSON array to stdout; timestamps are RFC 3339 in UTC; `null` marks absent values; fields may be
added later but not renamed.

- `pult triage --json`: one object per pending proposal, in batch order: `proposal_id`, `connection`, `thread_id`,
  `repo`, `kind`, `state`, `reason`, `title`, `url`, `unread`, `updated_at`, `rule`, `tier`, `action`, `auto`.
- `pult inbox --json`: one object per attention item, in §9.2 order: `connection`, `thread_id`, `repo`, `kind`,
  `state`, `reason`, `title`, `url`, `unread`, `updated_at`, `tier`, `rule`, `proposal_id`.
- `pult audit --json`: one object per recorded forge write, in append order: `id`, `at`, `connection`, `thread_id`,
  `thread_updated_at`, `repo`, `title`, `action`, `origin`, `rule`, `result`.

### 10.4 Global flags and exit status

Global flags: `--config-dir`, `--state-dir` (§2.1, §3.6). Exit 0 on success, 1 on errors, 2 on usage errors
(including `pult triage` without a terminal).

### 10.5 Ages

Time since `updated_at`, largest unit only: `45s`, `12m`, `3h`, `5d`, `7w`.

## 11 TUI

`pult tui` opens a full-screen terminal UI (ratatui, [ADR 0005](adr/0005-tui-with-ratatui.md)) with two views over
the same command/query API as the prompts. It reads the store and never polls the forge: `pult sync` keeps running
from the scheduler. Like `pult triage` it exits 2 without a terminal.

- **Inbox view:** attention items (§9.1) in §9.2 order, with tier, staged action, repository, kind, reason,
  PR state, unread marker, age, title. Keys: `d` toggle mark done, `r` toggle mark read, `a` show the staged
  counts by action and apply after a `y` confirmation, `o` open the link (`open` on macOS, `xdg-open` elsewhere).
  Staged actions belong to the thread versions shown. Switching views, reloading or quitting with staged actions
  asks for confirmation (`y` discards them, any other key cancels).
- **Triage view:** one batch at a time (§8.1), header as in §8.2, with action, tier, repository, kind, reason,
  PR state, unread marker, age, title. Keys: `x` toggle exclusion of the current row, `s` cycle its action
  (`keep`, `read`, `done`), `a` apply the visible rows after a `y` confirmation (§8.4), `n` next batch, `p` previous
  batch, `o` open the link. The view keeps its snapshot until the batch is applied or left.
- **Common keys:** `Tab` switches views, `j`/`k` or arrows move, `R` reloads from the store, `?` help, `q` quits.
  `/` edits the filter, `Esc` clears it, `S` cycles the sort column, `I` inverts the sort direction (§11.1).
- Both views display PR state (`open`, `merged`, `closed`, empty without PR facts) and mark unread rows with `*`,
  read rows with `-`.
- Rows use tier and PR state colours, bold for unread, dim for staged, edited or excluded, and reverse video for the
  selected row. A non-empty `NO_COLOR` disables colours. The status line shows key hints or action results (counts,
  failed writes). Decisions record origin `tui`.

### 11.1 Interactive filter and sort

`/` opens the filter line. The list narrows as valid terms are typed. An invalid expression shows an error on the
line and leaves the last valid list in place. Enter keeps a valid expression, and Esc clears it. The active
expression shows in the view title and applies to both views. `pult tui --filter '<text>'` starts with that
expression. The command-line flags of §8.1 and §9.4 still constrain the snapshots, with `--tier`, `--repo` and
`--connection` using the same predicates. `--limit` caps the matching inbox rows and splits triage batches.

Example: `tier:notify|digest repo:octo-org/* is:unread state:open age<3d !release`.

| Term | Matches |
| --- | --- |
| `word`, `"api server"` | Case-insensitive substring of title or repository. Quotes preserve spaces. |
| `tier:`, `kind:`, `reason:`, `rule:` | Exact value, case-insensitive. `tier:none` matches an item with no tier. |
| `repo:` | `owner/repo` or `owner/*`, as `--repo`. |
| `connection:` | Exact connection id. |
| `state:` | PR state `open`, `merged`, `closed`. |
| `is:unread`, `is:read` | The unread flag. |
| `age<2h`, `age>=1w` | Time since the update, compared with `<`, `<=`, `>` or `>=`. Units `s`, `m`, `h`, `d`, `w` combine, e.g. `1d12h`. |
| `a\|b` | Either value within a term. |
| `!term` | Negation. |

Terms combine with AND. Age predicates use the current time when filtering or sorting the snapshot, or reloading it.
`S` cycles tier, repository, kind, reason, state, age, title and the default order (§9.2 for inbox, newest first
within a triage batch). `I` inverts the order. The column header marks the direction.

Filtering and sorting preserve the thread versions and proposal edits. Triage `a` confirms “N of M rows” and
applies only the visible rows of the current batch, in their displayed order. Inbox `a` confirms the counts of all
staged actions, including stages currently hidden by the filter.

## 12 Adoption view (v1.1)

`pult adoption` reports, read-only, which consumers of the tracked libraries (§2.6) are on the latest release, the
Renovate PRs that would update them, and pending release PRs. It reads the forge live on each run and stores
nothing. Flags: `--json`, `--changelog`.

### 12.1 Repositories

The scanned repositories are those matching the connection's `scope`, minus archived ones, minus a library's
`exclude`, plus its `include`. An `owner/*` scope entry covers every repository of that owner the identity can read,
organisations included; an `owner/repo` entry is looked up on its own and also dropped when archived. The tracked
repositories are the libraries and every consumer found.

### 12.2 Consumers and versions

For each scanned repository, pult reads every `*.yml` and `*.yaml` file in `.github/workflows/` and matches, per
library `<owner>/<lib>`:

```text
(?i)uses:\s*["']?<owner>/<lib>(/[^@\s"']*)?@([0-9a-f]{40})["']?\s*#\s*(\S+)
```

Owner and name match case-insensitively (both `zebradil/` and `Zebradil/` occur). A repository with a match is a
consumer; its version is the tag from the trailing comment. Different tags in one consumer are all reported. When
the SHA is not the commit the tag points to, the version is flagged as mismatched. Lines whose first non-blank
character is `#` are YAML comments and never match.

### 12.3 Latest release and status

A library's latest release is the forge's latest published, non-prerelease release. A consumer is current when its
tag equals that tag, behind otherwise. A library without releases shows no status.

### 12.4 Renovate PRs

Open PRs in a consumer whose head branch is `renovate/<lib>` or starts with `renovate/<lib>-` or
`renovate/<lib>/` (case-insensitive), so `renovate/lib` does not catch `renovate/library`. Matching is by branch
only, since hosted and self-hosted Renovate open PRs under different accounts.

### 12.5 Release PRs

For every tracked repository, open PRs whose head branch starts with `release-please--branches--` and lives in
that repository (PRs from forks are ignored). The PR body is the changelog. The branch convention is GitHub- and
release-please-specific; a forge-neutral definition waits for the Forgejo adapter.

### 12.6 Output

A table with one row per consumer and one column per library: `v0.11.1 → v0.12.0` when behind, the tag when
current, `-` when not a consumer, `!` after a mismatched tag; then a column with linked Renovate PR numbers and one
with the linked release PR. A second table lists the libraries' own release PRs. `--changelog` prints each release
PR's body under its row. `--json` prints an object with `libraries` (repo, latest tag, release PR with body) and
`consumers` (repo, per-library tags and mismatch flags, Renovate PRs, release PR with body), and `errors`.

A repository whose scan fails (an unreadable workflow file, a server error) becomes an error row with the
repository and the message instead of failing the whole report; rejected credentials and an exhausted rate
limit still fail it. Forge text (repository names, tags, titles, changelogs) is printed without control
characters; changelogs keep their line breaks.

## 13 Repository dashboard

`pult serve` serves one web page that shows the state of every repository in the connections' `scope` and what needs the
user. It writes nothing to a forge, unless it is set up to merge (§13.5).

| Flag | Default | Meaning |
| --- | --- | --- |
| `--listen <ADDR>` | `127.0.0.1:8080` | Address to listen on |
| `--refresh-minutes <N>` | `10` | Minutes between two refreshes |
| `--user-header <HEADER>` | none | Request header that names the logged-in user; turns on merging (§13.5) |

There is no login. Whatever exposes the address beyond the machine must control access, because the page names private
repositories.

The image `ghcr.io/zebradil/pult` runs `pult serve` on port 8080 as user 65532, reads the config directory from `/config`
and needs a writable `/state`. The store there holds the snapshot of §13.2, which may be lost with the container, and the
log of merges, which should not: with merging on, keep `/state` on a volume.

### 13.1 Data

Per repository: checks of the default branch's head, open pull requests with the checks of their head commit, the
latest release, the workflow files, and the latest commit on the default branch that no bot authored. An author whose
name ends in `[bot]` is a bot. An `owner/*` scope entry covers the owner's repositories without archived ones and
forks; an `owner/repo` entry always counts.

The 30 most recent commits are searched for a human's. When all are bots' and older ones are left, the last human
commit is known only to be older than the oldest one searched: the page shows `>5d`, and the repository counts as quiet
only if that is already past the limit of §13.3.

GitHub is asked through GraphQL, 10 repositories per request, because REST needs several requests per repository
([ADR 0012](adr/0012-dashboard-stack.md)). At most 50 open pull requests per repository are read. Whatever GitHub
withholds or pult cuts shows as a warning on the page, so missing data does not look like good news: repositories, pull
requests, and workflow files that are unreadable or cut.

### 13.2 Refresh

The first refresh runs at start, the next ones every `--refresh-minutes`. Each replaces a connection's rows in the
store in one transaction. When a connection fails, its rows and their age stay, and the page says so in general words:
the error itself goes only to stderr, because it can name files, commands and URLs and the page has no login. A refresh
that takes longer than the interval is followed by the next one at once. Tokens are resolved again on every refresh. A
page request reads only the store, in one transaction.

If `adoption.toml` exists, each row also has the tracked libraries (§2.6) the repository pins, with the tags of §12.2
and the latest release. Unlike `pult adoption`, a library's `include` is not read, and a tag is not checked against its
commit.

### 13.3 `dashboard.toml`

```toml
quiet_after_days = 30            # without a commit by a human
active = ["alice/ci-kit"]        # never quiet
quiet = ["octo-org/*"]           # always quiet; `active` wins
```

### 13.4 Page

Pull requests are of one kind each, told by the head branch: **release** (`release-please--branches--…`), **update**
(`renovate/…`, `dependabot/…`, `pult/…`, `automation/flake-update`) or **other**. A pull request from a fork is always other.

Rows are in three groups; drafts never count as waiting:

- **Needs you:** the default branch's checks fail, or an other pull request is open. In a repository that is not quiet,
  an open release or update pull request counts too. Failing default branches come first.
- **Active:** nothing waits.
- **Quiet:** no recent commit by a human, and at most bot updates and releases wait. Folded.

A text filter hides rows that do not contain the typed text. `GET /healthz` answers `ok` while the process serves.

### 13.5 Merging

The page can approve and merge bot pull requests. That takes two settings, and without either one the page is read-only:

- a connection with a `write_app` (§2.2). The identity that reads never writes;
- `--user-header`, the header in which a proxy names the user it logged in, such as Authelia's `Remote-User`.

**pult trusts that header.** Whoever reaches the address without passing the proxy can send it and merge, so every route to
the address must log in and set the header, or remove it. A request with the header missing, empty or sent twice sees the
read-only page.

A pull request can be selected when it is an update or a release (§13.4), not a draft, and its checks pass; no checks at all
is not a pass. Where the branch rules require branches to be up to date, one that lacks commits of its base shows `behind`
and cannot be selected: GitHub would refuse the merge after the approval. The selection leads to a page that lists it again with the commits, and only its button merges. That
`POST` must come from pult's own page: `Sec-Fetch-Site: same-origin`, or an `Origin` that matches `Host` in a browser that
does not send the former. Anything else gets 403.

The pull requests are merged one after another. For each, pult:

1. checks that the stored snapshot still offers it at the confirmed commit, so nothing outside the `scope` can be merged;
2. asks GitHub again: it must be open, at that commit, opened by a bot, without a conflict, and still selectable. While
   GitHub works out whether it can be merged, as after another merge in the repository, pult looks again after 1 and 2
   seconds, and then goes on;
3. approves that commit as the `write_app`;
4. merges by squash, or by rebase or a merge commit where the repository does not allow squash. GitHub refuses when the
   head is no longer that commit. A refused merge is tried once more after 3 seconds, because GitHub may not count the
   approval yet;
5. records the attempt (§5.5), prints it to stderr and drops a merged pull request from the snapshot.

Branch rules stay GitHub's to enforce, and its reason for a refusal shows on the page. pult never turns on auto-merge. When
only the merge fails, the approval stays, and it outlives a later push unless the repository dismisses stale approvals.

## 14 Dependency updates

`pult deps [REPO…]` prints the pull requests that would update the GitHub Actions of each repository in the connections'
`scope`. With `--apply` it also opens and updates them (§14.6). Archived repositories are left out; an `owner/*` scope entry also leaves out forks.

| Flag | Meaning |
| --- | --- |
| `REPO` | Only this repository of the scope, `owner/name`; repeatable |
| `--connection <ID>` | Only this connection; repeatable |
| `--apply` | Open, update and close the pull requests; needs a connection with a GitHub App |
| `--json` | Print the plan as JSON |

### 14.1 References

pult reads `uses:` lines in `.github/workflows/*.yml`, in the repository's own `action.yml` and in every `action.yml` below
`.github/actions/`; `.yaml` works too. A reference is `owner/repo[/path]@<commit> # <tag>` or `owner/repo[/path]@<tag>`.
The package is `owner/repo`, whatever the path. Local actions (`./…`), `docker://` images, comment lines and the text of a
script (`run: |`) are not references.

### 14.2 Versions

A version is `1.2.3` or `v1.2.3`. `v1` and `v1.2` are moving tags, or branches when there is no such tag: pult looks for
the release whose commit is the pinned one, or the one the tag points at now, among the releases with the same first
number. A commit of `v1.3.0` with the comment `# v1.2` therefore counts as `v1.3.0`, with a note. If the commit is no
release, only a higher first number counts as newer.

New versions come from the published releases that are not prereleases, the 100 most recent ones. A release counts once
it is `minimum_age_days` old by the forge's publish time, which its author cannot set. Without releases there is nothing
newer, but tags are still checked and a missing commit is still added.

A tag that was moved to another commit after its release is not recognised as young: its release keeps the old date.

### 14.3 Updates

A reference gets up to two updates: the newest version with the same first number, and the newest one with a higher first
number (`major`). The first is `minor` or `patch`, by the number that changes, or `pin` when the version stays and only
its commit is added.

A note says why something is not updated: a branch instead of a version, a commit without a version, no published
releases, a commit behind a moving tag that is no release, a newest release that is too young, also when an older one is
offered. A note also appears when a commit pinned with a full version is not the one that version's tag names. A moving
tag goes ahead of its pin by design, so there the difference is an update and no note.

### 14.4 Pull requests

Updates of one group share a pull request, major ones apart from the rest:

- `pult/group/<group>/major` and `pult/group/<group>/non-major`
- `pult/package/<owner>/<repo>/major` and `…/non-major` for a package in no group

### 14.5 Output

Per repository its pull requests with their updates, then the notes. Repositories without references are left out, unless
`--apply` did something there. A
repository or scope entry that cannot be read, or a wrong `.pult/deps.toml`, shows the error, the others go on, and the
exit code is 1. Rejected credentials and an exhausted rate limit end the run.

A package whose releases cannot be read, or an offered release without a tag, or a moving tag in use that is neither tag
nor branch, makes the plan of the repository incomplete: that is an error too, next to the updates that were found.

### 14.6 Applying the plan

`--apply` makes the pull requests match the plan. Branches and pull requests are the only state: a run that breaks off is
completed by the next one. A repository with an error in its plan is left as it is, because an update missing from an
incomplete plan would look finished. A repository whose last reference is gone is included.

- **Open:** a branch with one commit on top of the default branch, made through the API so that GitHub signs it, and a
  pull request.
- **Update:** when the planned versions change, the pull request has a conflict, or its branch lacks commits of the default
  branch and the branch rules require it to be up to date, the branch gets a new commit in place of the old one. Otherwise
  nothing is written. When GitHub has not worked out whether one of the last two holds, pult looks again after 1 and 2
  seconds; after that the output says so and the next run looks again.
- **Close:** when its updates are no longer planned, the branch is deleted, and GitHub closes the pull request with it. If
  that fails, the pull request is still open and the next run tries again.
- **Skip:** a version is not proposed again after a person closed a pull request for it without a merge, whatever group
  the package was in. A later version is. GitHub records who closed a pull request; those pult closed do not count.
- **Leave alone:** pult writes a branch only while its head commit is its own: the App's bot is the author, GitHub the
  committer. After anyone else's push, "Update branch" included, pult neither changes nor closes the pull request. The
  same goes for an open pull request whose branch is gone.

Creating, replacing and deleting a branch goes through GraphQL `updateRefs` with the commit pult looked at: GitHub refuses
the write when the branch has moved since. The REST calls have no such check.

Only pull requests from `pult/…` branches of the repository itself are looked at.

The description starts with the `pr-autopilot:upgrades` header that pr-autopilot reads, then a `pult:updates` comment that
pult compares with the next plan. Commit and title are `chore(deps): update …`, with `(major)` for major versions. Merging
is not pult's job.
