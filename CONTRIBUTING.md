# Contributing to Lithium

Bug reports, fixes, features, docs and content packs are all welcome.

## Before you start

- For anything larger than a small fix, open an issue first and describe
  what you want to change, so the design can be agreed before you write it.
- Read [`ARCHITECTURE.md`](ARCHITECTURE.md) before structural changes. It is
  the design authority; a change that departs from it updates it in the same
  pull request.
- [`docs/README.md`](docs/README.md) indexes the docs,
  [`docs/CODEMAP.md`](docs/CODEMAP.md) locates modules, and
  [`docs/STANDARDS.md`](docs/STANDARDS.md) defines what "done" means for
  each kind of change.

## Using a coding agent

Most contributors work with an AI coding agent, and that is fine.
[`AGENTS.md`](AGENTS.md) holds the instructions for agents: point yours at it
(many read it automatically). The same review applies to every pull request,
however it was written: a person must have read the diff, the checks must
pass, new logic needs tests, and code comments and docs must be accurate.
Pull requests that look unreviewed will be closed.

## Building and checking

Requires a stable Rust toolchain (see `rust-version` in `Cargo.toml`) and a
GPU with Vulkan, Metal or DX12. Always run the engine in release mode.

```sh
cargo run --release -p lithium-app   # run the engine
scripts/check.sh                     # fmt, clippy, tests, pack load
```

`cargo test --workspace` needs no GPU. After shader changes also run the
GPU tests and the Metal check (see `AGENTS.md`).

## Pull requests

- Keep each pull request to one change, with a description of what it does
  and why.
- `scripts/check.sh` passes: formatted, no clippy warnings, all tests green.
- New core logic comes with tests.
- Docs that describe the code you changed are updated in the same pull
  request (`docs/systems/`, `docs/CODEMAP.md`, `README.md` and `docs/CLI.md` tables).
- Rendering changes include a before/after screenshot
  (`--offscreen --screenshot`), and performance-sensitive changes a `--bench`
  comparison.

## Content packs

Packs are data (TOML, fonts, audio samples). Any sample you add needs an
entry in the pack's `sounds/LICENSES.toml` with its source, author and
licence; only CC0 and CC BY samples are accepted.

## Licence

Lithium is licensed under the [Apache License 2.0](LICENSE). By submitting a
contribution you agree that it is licensed under the same terms (section 5 of
the licence).
