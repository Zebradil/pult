# Changelog

## [0.1.7](https://github.com/Zebradil/pult/compare/v0.1.6...v0.1.7) (2027-01-01)


### Fixes

* **deps:** rebuild a pull request that is behind its base ([#43](https://github.com/Zebradil/pult/issues/43)) ([0187b12](https://github.com/Zebradil/pult/commit/0187b1295a6b65c4fb80e16c92edfe2d702377bb))
* **serve:** do not offer pull requests that are behind their base ([#42](https://github.com/Zebradil/pult/issues/42)) ([10ebd66](https://github.com/Zebradil/pult/commit/10ebd66377785d99508221d9f2b4dd321f88df15))

## [0.1.6](https://github.com/Zebradil/pult/compare/v0.1.5...v0.1.6) (2026-12-31)


### Features

* **serve:** merge green bot pull requests from the dashboard ([#40](https://github.com/Zebradil/pult/issues/40)) ([c2df1a0](https://github.com/Zebradil/pult/commit/c2df1a06c6b3f154db711dff7f65b90392a8da0a))

## [0.1.5](https://github.com/Zebradil/pult/compare/v0.1.4...v0.1.5) (2026-12-27)


### Features

* **deps:** ignore packages that something else updates ([#35](https://github.com/Zebradil/pult/issues/35)) ([af4f6ba](https://github.com/Zebradil/pult/commit/af4f6ba7ad812f242b2c5b0918cf0a2a8f4056d1))

## [0.1.4](https://github.com/Zebradil/pult/compare/v0.1.3...v0.1.4) (2026-12-27)


### Features

* **deps:** open, update and close the dependency pull requests ([#30](https://github.com/Zebradil/pult/issues/30)) ([34ef2cf](https://github.com/Zebradil/pult/commit/34ef2cf7d3c0d7b5e446fac92816548660d7e107))
* **deps:** show the GitHub Actions updates pult would propose ([#29](https://github.com/Zebradil/pult/issues/29)) ([c0b00c6](https://github.com/Zebradil/pult/commit/c0b00c609147e79b640e5a80108c9427c307c7b5))


### Fixes

* **deps:** resolve a version branch like a moving tag ([#33](https://github.com/Zebradil/pult/issues/33)) ([88161e2](https://github.com/Zebradil/pult/commit/88161e2dce677565e2d23a744b685aad32fe547e))

## [0.1.3](https://github.com/Zebradil/pult/compare/v0.1.2...v0.1.3) (2026-12-27)


### Features

* **github:** authenticate as a GitHub App ([#25](https://github.com/Zebradil/pult/issues/25)) ([67f7a00](https://github.com/Zebradil/pult/commit/67f7a008ed76b33f1136e50b2db99097963f82b3))
* **serve:** publish a container image ([#28](https://github.com/Zebradil/pult/issues/28)) ([f3b7b40](https://github.com/Zebradil/pult/commit/f3b7b400a145f2448b98e85671c544c34ea82130))
* **serve:** repository dashboard on a stored snapshot ([#24](https://github.com/Zebradil/pult/issues/24)) ([9aa9c86](https://github.com/Zebradil/pult/commit/9aa9c86a5deeae30bfcf118de578d4ad3a7960f2))

## [0.1.2](https://github.com/Zebradil/pult/compare/v0.1.1...v0.1.2) (2026-12-21)


### Features

* **tui:** stage actions, show state, filter and sort ([#19](https://github.com/Zebradil/pult/issues/19)) ([57a810c](https://github.com/Zebradil/pult/commit/57a810c29278c84a55943f929034092cf48a6570))


### Fixes

* **deps:** update rust crate rusqlite ([#8](https://github.com/Zebradil/pult/issues/8)) ([91ac413](https://github.com/Zebradil/pult/commit/91ac4137edcaa8349557d2dc61f12dab71a49f75))
* **github:** parse CheckSuite title variants ([#18](https://github.com/Zebradil/pult/issues/18)) ([be940f8](https://github.com/Zebradil/pult/commit/be940f88ec3ebb4f446755a5b2095e2e97a72c4f))

## [0.1.1](https://github.com/Zebradil/pult/compare/v0.1.0...v0.1.1) (2026-12-20)


### Features

* adoption view (M8) ([c9f92d0](https://github.com/Zebradil/pult/commit/c9f92d00ee74b85976f6f727cecef77f32199ea9))
* **cli:** pult inbox (M6) ([46b73f7](https://github.com/Zebradil/pult/commit/46b73f7dc70cf65656aabe06981244b7b8217dbc))
* **cli:** pult triage (M5) ([0a06644](https://github.com/Zebradil/pult/commit/0a06644050ff3bf0805464f4331fb59a2c7bb4f8))
* **cli:** pult tui with inbox and triage views (M7) ([3980d9c](https://github.com/Zebradil/pult/commit/3980d9c1b450f83097da0f5a61cf47ebdd287e9e))
* **core:** CEL triage rules, ownership and gh-tamis parity (M3) ([6a454b9](https://github.com/Zebradil/pult/commit/6a454b9d61629e43b9750bb91fbe2b9acbcc01fc))
* **core:** config, secrets, SQLite store and command/query API (M1) ([f323714](https://github.com/Zebradil/pult/commit/f3237147ff85b58f63ff0bee94f11805cc716d2b))
* **core:** domain model and Forge trait (M0) ([91b194a](https://github.com/Zebradil/pult/commit/91b194a3a8c444cf5e782b537fb4a105f870df75))
* **forge-github:** GitHub adapter with conditional polling (M2) ([5e05143](https://github.com/Zebradil/pult/commit/5e051436f9810b4d11fb4f03dc3fb3d2b88c3d55))
* pult sync, notify sink, owners generate and CLI layout (M4) ([83c5fe2](https://github.com/Zebradil/pult/commit/83c5fe2cfcaab8eab8c326935ead12a111c8cd4a))
* **sync:** reconcile web reads on --full, notify when sync starts failing ([309559a](https://github.com/Zebradil/pult/commit/309559aef247cba02558be22d8350de8d48956be))


### Fixes

* bidi characters, notifier timeout and stderr, owners.toml fsync (M4 follow-ups) ([4c1765a](https://github.com/Zebradil/pult/commit/4c1765a361dfeb55bf457d997cb0bb40363b30cf))
* **build:** run the test suite in the flake's test check ([dd39511](https://github.com/Zebradil/pult/commit/dd3951195dd23d6d3a16cd5b19185a71dd4bce6e))
* degrade on denied repositories, bound secret output reads ([f5f37c2](https://github.com/Zebradil/pult/commit/f5f37c28324e9d0eba847d8c3289dc64623e5987))


### Documentation

* adoption scope, comments, branch match, fork PRs and error rows ([c78dd51](https://github.com/Zebradil/pult/commit/c78dd51988d33335bfd4ee974a4412f36d4770ba))
* ADR 0011 on the TUI, spec re-proposal in tui, ADR 0005 amended ([2776e67](https://github.com/Zebradil/pult/commit/2776e6783c9632763a7edd682c4e4e5cc7c00774))
* command API snapshot ids and act versions ([0ed1b65](https://github.com/Zebradil/pult/commit/0ed1b65903720733d440db9abd24b806caba1a4b))
* denied repositories degrade, secret command output timeout ([21634cd](https://github.com/Zebradil/pult/commit/21634cd73a417839382670abc5eb55dcc22dcba1))
* fix escapes in handover M8 fix list ([7778fdc](https://github.com/Zebradil/pult/commit/7778fdc83dba475de1697e2f11c02cbfa3bf98a8))
* hand-over after M0, wave 1 started ([e8dbe60](https://github.com/Zebradil/pult/commit/e8dbe60202f3b0787a89d3232a95bd96d21ae0b1))
* hand-over after M3 ([25db259](https://github.com/Zebradil/pult/commit/25db2594c9e37b276cd2d1aff1d3f5fe7977d3ec))
* hand-over after M4, usage pause ([94c805e](https://github.com/Zebradil/pult/commit/94c805e7799d9063558676159e5466e6e0634073))
* hand-over after wave 1 ([0ef6871](https://github.com/Zebradil/pult/commit/0ef687164fefa313cac3a2a5fe33677212d8fbec))
* hand-over at the usage pause ([e877dbe](https://github.com/Zebradil/pult/commit/e877dbecc3d4f8323a12ee05d6a7645702178f00))
* hand-over, M4 awaiting review ([461b8bd](https://github.com/Zebradil/pult/commit/461b8bd66c350ab244d095bb20f90b416e7130ac))
* hand-over, M8 review done ([30a2d64](https://github.com/Zebradil/pult/commit/30a2d647ba49e6c72e23b8f9410e7a3fa7676485))
* hand-over, wave 3 in review ([ec81079](https://github.com/Zebradil/pult/commit/ec81079ec75ceb61ea2b167a70287b35138d3ed5))
* hand-over, wave 3 started ([73ca7f3](https://github.com/Zebradil/pult/commit/73ca7f3e15589107a09d34e766c26437c571bca5))
* handover after M4 follow-ups, pause before M7 ([523bdad](https://github.com/Zebradil/pult/commit/523bdadf6160ad021ef5ea6f897ee907575e2610))
* handover and roadmap, M7 landed, run complete ([0b62fa0](https://github.com/Zebradil/pult/commit/0b62fa0745a0627e25814bb1bddac4eab98461be))
* handover, M7 started ([47edc07](https://github.com/Zebradil/pult/commit/47edc07ac3416ebb14b99e807e1e1ae625a5128d))
* owner review of the v1 decisions ([4dcae71](https://github.com/Zebradil/pult/commit/4dcae7104744c2e2cc7d47a174c530329d310395))
* record resume state and M8 fix list in handover ([e658abf](https://github.com/Zebradil/pult/commit/e658abf035eb424183a74f384db509a322a2c987))
* resolve M0 review findings ([eeeaa43](https://github.com/Zebradil/pult/commit/eeeaa43978aa52117b685ff061814ab077b50dca))
* roadmap and handover after M6 landed ([49efa5a](https://github.com/Zebradil/pult/commit/49efa5a4f674fde7b937301648d00489a47711d3))
* roadmap and handover after wave 3 landed ([e492606](https://github.com/Zebradil/pult/commit/e492606b2cfc7c7fdaaf6c76d6f0f96be2af4565))
* spec notifier stderr, timeout and fsync behaviour ([a26ec0b](https://github.com/Zebradil/pult/commit/a26ec0bfe620fd7ba64a82836e77feb64408bf22))
* spec, architecture, ADRs and roadmap (M0) ([99d40fa](https://github.com/Zebradil/pult/commit/99d40fad8e5805c52d84b46cee07bc88b914f7b2))
* **spec:** rules fingerprint, time functions and odd patterns ([029c9a1](https://github.com/Zebradil/pult/commit/029c9a1177d14882c36a2d17946c398fbaba6743))
* sync log format, stored login, auto and per-connection rules ([25ae2e1](https://github.com/Zebradil/pult/commit/25ae2e12331da90f0271dec4ecb31e1637007a8d))
