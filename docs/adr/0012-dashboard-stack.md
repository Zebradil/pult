# ADR 0012: Dashboard stack: axum, maud, a stored snapshot from GraphQL

Status: accepted, 2026-12-27

## Context

The dashboard shows about 70 repositories on one page. `pult adoption` scans them over REST, live, and did not finish
within 60 s for that many. ADR 0008 keeps pult blocking and names `pult serve` as the moment to look at that again.

## Decision

- **Server-rendered HTML** with `axum` and `maud`, as in sklad: one binary, no frontend build. `maud` escapes forge text
  by default. The only script is a row filter; the page works without it.
- **A stored snapshot.** A background thread refreshes it, a page request reads SQLite only.
- **GraphQL for the refresh.** One request answers for 10 repositories. GitHub ends a query after 10 s, and 20
  repositories took 8 s.
- **`tokio` only in `pult-cli`, only for `pult serve`.** The core, the forge adapter and the refresh thread stay
  blocking; handlers open the store on a blocking thread. ADR 0008 stands for everything else.
- **No login in pult.** The page is read-only and binds to loopback by default; a reverse proxy controls access.

## Consequences

- The page is up to one refresh interval old and says how old it is.
- A row is stored as JSON. A field added later needs a serde default or a migration that empties the table.
- Actions on the page (approve, merge) need access control and cross-site request protection first:
  [ADR 0015](0015-merging-from-the-dashboard.md).
- A GitHub fine-grained personal access token
  [cannot call the Checks API](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens#fine-grained-personal-access-tokens-limitations)
  and covers one owner only, so the dashboard needs a classic token or a GitHub App.
