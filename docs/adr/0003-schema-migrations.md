# ADR 0003: Schema migrations as embedded SQL and `PRAGMA user_version`

Status: accepted, 2026-12-10

## Context

The SQLite schema will change across milestones and releases; one user, one database file, one writer at a time for
migrations. Candidates: `refinery`, `rusqlite_migration`, `sqlx` migrations, or a few lines over `user_version`.

## Decision

- Migrations are files `crates/core/migrations/NNNN-<slug>.sql`, embedded with `include_str!` in an ordered array.
- `PRAGMA user_version` holds the number of applied migrations. On open, the store runs every later migration in
  one transaction each, setting `user_version` in the same transaction.
- A database with a higher `user_version` than the binary knows is an error ("database is newer than this pult"),
  never a downgrade.
- Migrations are append-only: a released migration is never edited.

## Consequences

- No extra crate; about twenty lines of code, tested from an empty database in every store test.
- The Nix source filter must keep `.sql` files: M0 widened it to every file under `crates/`.
- No down migrations; a bad migration is fixed by a new one.
