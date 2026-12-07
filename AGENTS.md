# Agent guide

Instructions for AI coding agents working on Lithium, and a reference for
the people directing them. Human contributors should also read
`CONTRIBUTING.md`.

## Orientation

Lithium is a GPU ray traced micro-voxel engine in Rust. `ARCHITECTURE.md` is
the design authority; read it before making structural changes. `README.md` is
the user-facing overview: keep its controls table in sync with
`crates/lithium-app/src/controls.rs`, and the CLI tables in `docs/CLI.md` in
sync with `crates/lithium-app/src/cli.rs` (both verified by
`crates/lithium-app/src/readme_cli.rs`). If a change deviates from
the architecture, update `ARCHITECTURE.md` in the same commit and explain why
in the commit message.

Start with `docs/README.md` for the documentation index, `docs/CODEMAP.md` to
locate modules and GPU layouts, `docs/systems/README.md` for per-system
high-level and maths documentation, and `docs/STANDARDS.md` for the definition
of done per kind of change. `scripts/check.sh` runs the local verification
checks.

## Working on this repo

- Read the docs named above before changing a system, and check claims
  against the code rather than assuming.
- Keep each change small and focused on what was asked. Do not refactor,
  rename or reformat unrelated code.
- Do not invent facts in code comments, docs or commit messages. Comments
  describe what the code does and why; no change history, no notes to the
  reader about the conversation, no references to documents that are not in
  this repo.
- Run the checks in "Building and running" and report their real
  results. A change is not done while `scripts/check.sh` fails.
- Do not commit generated output (screenshots, benchmark JSON, `target/`,
  `saves/`).

## Content packs

`crates/lithium-content/pack` is the engine's built-in default content pack: its
materials, world generation, rules, tools, audio, sky and look are what a plain
run, screenshot or benchmark uses.

- Run the engine with `cargo run --release -p lithium-app`; no `--content`
  flag is needed. The example pack (`--content content/example`) is for
  explicit engine-only checks.
- Keep reusable engine code in the crates. Treat `crates/lithium-content/pack` as the
  source of truth for default pack settings and edit it there; do not copy
  those settings into the example pack or hardcode them in engine code.

## Building and running

```sh
cargo build --release                     # always profile and play in release; debug is far too slow
cargo run --release -p lithium-app        # interactive (binary name: lithium)
cargo run --release -p lithium-app -- --offscreen --frames 32 --screenshot /tmp/shot.png
cargo run --release -p lithium-app -- --size 1920x1080 --fly 0,0,-50 --exit-after 20 --bench
cargo run --release -p lithium-app -- --offscreen --size 1920x1080 --frames 248 --bench [--bench-json out.json]
cargo test --workspace                    # headless workspace tests (no GPU required)
cargo test --release -p lithium-render -- --ignored   # GPU-vs-CPU trace test, after every trace.wgsl change
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

Shader hot reload is the `hot-reload` cargo feature, on by default in the
`lithium` binary (debug and release): edits to `crates/lithium-render/shaders/*.wgsl`
rebuild the pipelines while the engine runs from a checkout. Set `RUST_LOG=lithium=debug`
for streaming and upload logs.

Use `--trace-report` and `--debug-view iterations` to inspect traversal step
counts. For streaming checks without a display, use `--offscreen --lod-report`
(per-level hit distances) and `--offscreen --fly 0,0,-50 --frames 600 --bench`
(flight with per-frame streaming). With a display, `--fly 0,0,-50 --exit-after
20 --bench` prints a flight summary.

## Code rules

- **Toolchain & lints**: Rust edition 2024, `cargo clippy --workspace
  --all-targets -- -D warnings` clean, `cargo fmt --all` clean. Fix warnings
  rather than silencing them; any `#[allow(...)]` requires a comment stating
  why.
- **Safety**: No `unsafe` outside `bytemuck` derives and clearly justified hot
  paths with a `// SAFETY:` comment.
- **Error handling**: No `unwrap()` or `expect()` on runtime-variable data in
  library crates; use `anyhow::Result` at the app boundary and `thiserror`
  enums in library crates. `expect()` is acceptable for programmer invariants
  with a message naming the invariant.
- **Documentation**: Public items get doc comments explaining what and why.
- **Rust↔WGSL mirroring**: Every GPU-visible struct requires `#[repr(C)]`,
  `bytemuck::Pod`, a compile-time size assertion, and a comment naming its WGSL
  twin. Every WGSL struct needs a comment naming its Rust twin.
- **Linear index convention**: `x + y*8 + z*64` everywhere (CPU buffers, GPU
  buffers, occupancy masks).
- **Hot-path allocations**: No per-frame heap allocations in render or
  streaming hot paths; reuse `Vec`s and scratch buffers held in the owning
  struct.
- **Compute vs. storage**: Compute is the scarce resource. Prefer caching or
  storing reusable results over repeating CPU or GPU work when reuse is
  cheaper; simulate, render or rebuild only what is due or whose inputs
  changed. Define explicit invalidation and wake-up rules, keep caches bounded,
  and verify that reuse preserves determinism and visual quality.
- **Modularity**: Prefer small files with one clear responsibility over large
  ones; treat modules over ~600 lines as candidates for splitting.
- **Testing**: Core logic (bricks, pools, levels, edits, downsampling, raycast)
  must have unit tests. Raycast is tested against a brute-force voxel stepper
  on random worlds. `cargo test --workspace` must run without a GPU.
- **Shaders & Metal compatibility**: Keep `trace.wgsl` free of lighting logic
  and `lighting.wgsl` free of world-structure knowledge. Constants shared with
  Rust live in `common.wgsl` with the Rust constant named in a comment. Never
  `bitcast` a `vec3` struct member directly; bind it to a `let` first (naga's
  Metal backend emits `packed_int3` for `vec3` members and `as_type` on it
  fails on Apple Silicon). Run `scripts/metal_check.py` after shader changes
  (requires `naga-cli`). Maintain Apple Silicon / Metal compatibility: no
  64-bit atomics, no texture atomics, no workgroup memory above 32 KB.
- **Object tracing isolation**: Object tracing code stays behind the
  `TRACE_OBJECTS` pipeline override (object pipeline variants are bound only
  while objects exist): a world without objects must render the same bytes at
  the same cost. Verify trace changes with a screenshot checksum and `--bench`,
  plus `--demo objects=32 --bench` for the object path.
- **Logging**: Use `log` macros (`info!` for lifecycle, `debug!` for per-frame
  budgets); never use `println!` in library crates.
- **Determinism and world mutations**: All world mutations go through the
  command path (`World::apply_command`); simulation time is an integer tick,
  never wall clock; never iterate `HashMap`/`HashSet` where state is produced
  or serialised; merge parallel results in key order, never completion order;
  use stable IDs (coordinates, serials, persisted material and rule names)
  outside `lithium-core`, never pool indices.
- **Extensibility**: Design every feature so games built on Lithium can
  configure or replace it. Prefer content packs, registries and traits over
  hardcoded constants, keep crate boundaries clean, and document extension
  points in `docs/systems/extending.md`.
- **Commits and docs**: Commit small, descriptive changes that build and pass
  tests; keep system docs (`docs/systems/`), `docs/CODEMAP.md` and
  `ARCHITECTURE.md` in sync with code changes (see `docs/STANDARDS.md`).

## Verifying rendering headlessly

Use `--offscreen` to render PNGs and inspect them directly:

```sh
cargo run --release -p lithium-app -- --offscreen --size 1920x1080 --frames 64 --screenshot /tmp/shot.png
```

A healthy render shows crisp voxel silhouettes, a smooth sky gradient and soft
sun shadows; `--debug-view iterations` should show mostly cool colours with hot
spots only at grazing angles.
