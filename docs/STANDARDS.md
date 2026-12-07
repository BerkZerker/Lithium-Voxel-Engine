# Standards: what "done" means here

The bar every change is held to. `AGENTS.md` has the code rules and build
commands; this page lists what a change must show before it counts as
finished. Local checks run with `scripts/check.sh`.

## Principles

- **Root cause, not patches.** A change addresses why the problem exists.
  If the cause is a structure, change the structure; a stack of special
  cases is a defect even when it measures faster.
- **Measured.** Performance work is measured across standard benchmark cameras
  using GPU timestamps (`--offscreen --bench`), kept only if it measures
  faster, with frames byte-identical unless quality is meant to change.
- **Leaves the code smaller or clearer.** A fix that adds a flag, a mode or
  a second path to keep the old one alive needs a reason in the commit.
  Superseded paths are deleted in the same change.
- **Docs travel with it.** A change to a system updates its two pages in
  `docs/systems/` (high level and maths) in the same commit, plus
  `CODEMAP.md`, `extending.md` when an extension point moves, and
  `ARCHITECTURE.md` for design changes.
- **Every system has a budget.** A per-frame cost (CPU and GPU) and a
  memory figure, written on its systems page, so regressions show up as a
  concrete number immediately.
- **Small commits.** Each one builds and passes tests.

## Every change, whatever its kind

- `scripts/check.sh` passes: `cargo fmt`, `cargo clippy --workspace
  --all-targets -- -D warnings`, workspace tests, and loading the default
  content pack.
- After a `trace.wgsl` change: `cargo test --release -p lithium-render
  -- --ignored` (GPU against CPU trace). After any shader change:
  `scripts/metal_check.py`.
- Bugs found along the way are either fixed cleanly with a regression test
  or tracked as an issue, never silently ignored.

## Definition of done per kind

| Kind | Tests | Bench | Reference frames | Docs |
|---|---|---|---|---|
| Feature | Unit tests for the core logic; a test for each edge the design names; determinism and command-path rules respected | A budget on the systems page; `--bench` at the benchmark cameras if it touches the frame, to show the default world is not slower | Default-world frames byte-identical when the feature is off or absent (objects, water and the like stay behind their overrides); a rendered screenshot verifying the feature visually | The system's two pages, `CODEMAP.md`, `extending.md` for a new extension point, README controls table for new keys, docs/CLI.md for new flags |
| Fix | A regression test that fails before and passes after | None, unless the bug was perf | Identical unless the bug was visual; then before and after shots | Correct any page that described the broken behaviour |
| Perf | The GPU-versus-CPU trace test if traversal changed; existing tests unchanged | Benchmark cameras before and after, same build, interleaved, kept only if faster | Byte-identical, or the change is a quality change and says so | Update the budget on the systems page and record before/after numbers in the commit message |
| Removal | Tests of the deleted path go with it; the rest unchanged | Not slower at the benchmark cameras | Byte-identical, or the difference explained | Update the pages, docs/CLI.md flag tables and CODEMAP rows that named it |
| Refactor | Existing tests pass unmodified (a changed test needs a reason in the commit) | Not slower at the benchmark cameras if on a hot path | Byte-identical | CODEMAP and the pages if files or names moved; files that were over ~600 lines get smaller, not moved |

A change that fits no row (docs only, scripts) needs only `scripts/check.sh`
and the docs it touches kept true.

## Reporting

Say what was run and what it showed: the commands, the numbers (mean and
p99 for timings), the hashes or screenshot paths, and the test counts. If a
check was skipped, say so and why.
