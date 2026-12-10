# pult

A forge-neutral control desk over your repositories (Russian пульт, "control desk"): triage notifications by
rules, see what needs you, and act on it in batches.

Early development. Behaviour: [docs/spec.md](docs/spec.md); plan and status: [docs/roadmap.md](docs/roadmap.md).

## Layout

| Crate | What |
| --- | --- |
| `pult-core` | Forge-neutral core: store, rules, proposals, command/query API |
| `pult-forge-github` | GitHub adapter |
| `pult-cli` | The `pult` binary |

## Development

```sh
nix develop          # toolchain and cargo-deny
nix flake check      # build, rustfmt, clippy, tests
```

## License

MIT
