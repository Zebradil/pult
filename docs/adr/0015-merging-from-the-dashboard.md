# ADR 0015: Merging from the dashboard: a proxy's user header and a second App

Status: accepted, 2026-12-30

## Context

The dashboard should approve and merge bot pull requests. It has no login (ADR 0012), and its App is read-only on purpose
(ADR 0013). A merge cannot be taken back.

## Decision

- **The proxy logs in, pult reads its header.** `--user-header` names it. A login of pult's own would mean passwords or an
  OAuth client for a page that sits behind a proxy with single sign-on anyway.
- **A second App writes.** `write_app` is used for merges only, so the refresh, which runs all the time and reads text
  written by others, never holds a token that can write.
- **`Sec-Fetch-Site` instead of a CSRF token.** Browsers set it and no page can forge it, so there is no session or secret
  to keep. sklad does the same.
- **A confirmation page instead of a script.** Selecting is a plain `GET` form, merging a plain `POST` form, so the page
  still works without JavaScript.
- **Pinned to the commit the user saw**, in the form, in the check before the merge and in GitHub's own merge call.
- **GraphQL for the writes**: its errors say which rule blocks a merge, while pult drops the body of a failed REST call.

## Consequences

- An address that can be reached around the proxy lets anyone there merge. pult cannot detect that; the deployment must
  close every other route.
- pult approves and merges at once, while pr-autopilot merges in its sweeps. Both pin the commit, so they do not
  collide.
- The log of merges lives in the store, so a container needs a volume to keep it. Each merge is on stderr too.
