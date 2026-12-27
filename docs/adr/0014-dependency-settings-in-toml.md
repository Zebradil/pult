# ADR 0014: Dependency settings in TOML with `extends`

Status: accepted, 2026-12-27

## Context

The dependency bot has one central settings file. A single repository must be able to start from it and override a part.
That suggests a configuration language with imports and merging.

Tried with one case, a repository file that changes one field inside a group:

- **KCL** passes. It has no crate on crates.io, and `deny.toml` forbids git dependencies. As a separate program its Nix
  closure is 143 MB; the whole pult image is 61 MB.
- **Nickel** passes and reports a wrong type with its position. It brings LGPL-3.0 and MPL-2.0 crates that `deny.toml`
  rejects, and its `import` reads any file on the host.
- **Jsonnet** passes, with `+:` at every nested level. The last stable Rust release is from 2021.
- **TOML** has no imports, but pult's other files use it already.

## Decision

TOML. A repository's file replaces the central one, unless it says `extends = "default"`: then its tables are merged into
the central ones key by key, and other values replace theirs. Groups are named tables, not a list, so a repository can
address one of them.

## Consequences

- No new dependency, and a repository's file can only hold data.
- No functions and no computed values. A list can only be replaced whole.
- `default` is the only name `extends` accepts; shared fragments would need more names.
- Moving to a language later means converting the files.
