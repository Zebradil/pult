# ADR 0013: A GitHub App as the identity of a connection

Status: accepted, 2026-12-27

## Context

The deployed dashboard needs credentials of its own. A fine-grained personal access token cannot read checks and covers
one owner (ADR 0012); a classic token can read checks, but its `repo` scope also grants write access to everything the
user can reach.

## Decision

- A connection names either a `token` or an `app` with its private key. Triage keeps the user token: GitHub serves
  notifications to users only.
- pult signs the JWT (RS256) itself with `aws-lc-rs`, reads the key with `rustls-pki-types` and encodes with `base64`.
  All three are already in the build through `ureq` and `rustls`, so this adds no crate. A JWT library would.
- pult asks GitHub for the App's installations and picks one by the owner in the request, so the config lists no
  installation ids.
- Access tokens live in memory only. They are valid for an hour and are not renewed: a command ends sooner, and
  `pult serve` starts each refresh with a new connection.

## Consequences

- A GraphQL request asks about one owner, because each owner has its own token.
- A private App can be installed only on the account that owns it, so covering a user and an organisation takes a
  public App or one App per owner, each with its own connection.
- A process that keeps one connection for over an hour has to renew its tokens first.
