# Lithium code map

This is a map for finding things. `ARCHITECTURE.md` explains why the design is
the way it is; this file says where each piece lives and what calls what. It
covers every `.rs` file under `crates/` and every `.wgsl` file under
`crates/lithium-render/shaders/`. When this file and the code disagree, trust
the code and fix this file. The world seed (random per interactive session, the reference seed 1
for offscreen runs, benches and tests) is described in
[WORLD_SEED.md](WORLD_SEED.md): `lithium_gen::REFERENCE_SEED`,
`RenderArgs::world_seed` and `with_session_seed` (`lithium-app/src/cli.rs`),
`Scene::seed_note` (the overlay's world line).

Contents:

1. [Crate graph, features, profiles](#1-crate-graph-features-profiles)
2. [Module map](#2-module-map)
3. [Data flow walkthroughs](#3-data-flow-walkthroughs)
4. [GPU memory layout](#4-gpu-memory-layout)
5. [Test inventory](#5-test-inventory)
6. [CLI, keys and overlay](#6-cli-keys-and-overlay)
7. [Invariants and gotchas](#7-invariants-and-gotchas)

Quick lookup:

| I want to change... | Start in |
|---|---|
| Voxel and brick layout, refs, pools | `crates/lithium-core/src/{brick,chunk,refs,pool}.rs` |
| Clipmap windows, recentring | `crates/lithium-core/src/level.rs`, `world.rs` (`recenter_all`, `move_window`) |
| Where the simulation and physics run (the loaded level 0 window, widened past the drawn cube by the simulation margin) | `crates/lithium-sim/src/state.rs` (`loaded`, `in_window`, `window`, `region_loaded`, `SimState::in_region`), `state/freeze.rs` (frozen chunks pause), `water/core/park.rs` (moving water parks at the window's edge), `crates/lithium-core/src/object/physics/distance.rs` |
| Brush shapes, edits | `crates/lithium-core/src/edit.rs`, `crates/lithium-app/src/brush.rs` |
| Undo/redo | `crates/lithium-core/src/history.rs` (placements: `history/place.rs`) |
| Placing pieces: `Place`, `RemovePiece`, patterns, records, `patterns.toml` | `crates/lithium-core/src/place.rs` and `place/` ([systems/building.md](systems/building.md)); a pack's `patterns.toml` |
| Objects larger than 4 m | `crates/lithium-core/src/object/grid.rs`; GPU entries per chunk in `crates/lithium-render/src/gpu_world/objects.rs` ([systems/objects-physics.md](systems/objects-physics.md#objects-larger-than-4-m)) |
| A felled tall grown tree and its crown | `crates/lithium-core/src/destruct/fell.rs`, the unresolved search in `destruct/connect.rs`, `destruct/crown.rs` |
| Foliage that falls when no wood holds it | `crates/lithium-core/src/foliage.rs` and `foliage/` (search, drop, fall, shed), `history/foliage.rs`, `save/foliage.rs`; the tick's part in `crates/lithium-sim/src/foliage.rs`; leaf particles in `lithium-sim/src/particles/leaves.rs` ([systems/simulation.md](systems/simulation.md) §9 "Foliage falls") |
| Coarse level rebuild after edits | `crates/lithium-core/src/propagate.rs`, `lod.rs` |
| CPU ray tracing | `crates/lithium-core/src/raycast.rs` (twin of `crates/lithium-render/shaders/trace.wgsl`) |
| GPU traversal | `crates/lithium-render/shaders/trace.wgsl` (check it with the GPU tests, §5) |
| Lighting, GI | `crates/lithium-render/shaders/lighting.wgsl` and its parts `lighting_*.wgsl` (one module), `crates/lithium-render/src/passes/lighting.rs` and `lighting/` |
| The light pages' shared buffers and sample queue | `crates/lithium-render/shaders/cache.wgsl`, `crates/lithium-render/shaders/cache_sample.wgsl`, `crates/lithium-render/src/passes/cache.rs`, changed bricks in `crates/lithium-core/src/dirty.rs` |
| Light pages (per-brick face light: emitter light and bounce, dominant emitter, the sky a face sees; read by `baked_emitters` in `emissive.wgsl` and `baked_sky` in `lighting_sun.wgsl`) | `crates/lithium-render/shaders/light_pages.wgsl` (lookups), `light_work.wgsl`, `light_build.wgsl`, `light_queue.wgsl` (upkeep), `crates/lithium-render/src/passes/light_pages/` (layout, pools, passes, `index.rs` CPU twin), `passes/cache/pages.rs` (allocation, readback) |
| Denoiser | `crates/lithium-render/shaders/denoise.wgsl`, `passes/temporal.rs`, `passes/atrous.rs` |
| Tonemap, debug views | `crates/lithium-render/shaders/composite.wgsl`, `crates/lithium-render/shaders/tonemap.wgsl`, `crates/lithium-render/src/settings.rs` (`DebugView`), `crates/lithium-core/src/look.rs` (`Tonemap`) |
| Checks and tooling | `scripts/check.sh` (fmt, clippy, workspace tests, default pack loads); standards in [STANDARDS.md](STANDARDS.md); `scripts/metal_check.py` (shader Apple Silicon / Metal check), `scripts/ui_shots.sh` (GUI renders on the CPU) |
| The look: image defaults, bloom, AO, haze tint, fire | a pack's `look.toml`, `--look FILE` (`crates/lithium-core/src/look.rs`, `RenderSettings::from_look`); `passes/bloom.rs` with `crates/lithium-render/shaders/bloom.wgsl`, `bloom_blur.wgsl`; `passes/ao.rs` with `crates/lithium-render/shaders/ao.wgsl` and `lighting_ao.wgsl` `ao`; `shade.wgsl` `shown_indirect`; `sky.wgsl` `haze_tint`, `sky_clear`; flames `crates/lithium-render/src/flames.rs`; fire's smoke volume `crates/lithium-render/src/smoke.rs`, `passes/smoke.rs`, `crates/lithium-render/shaders/smoke_*.wgsl` (`look.toml` `[smoke]`, `lithium-core/src/look/smoke.rs`; [systems/lighting.md](systems/lighting.md)) |
| Terrain, trees, grass | `crates/lithium-gen/src/terrain/` (species and leaves in `terrain/trees/`, noise in `math/noise.rs`; [systems/generation.md](systems/generation.md)); `--gen-preview` in `crates/lithium-app/src/gen_preview.rs` |
| Water: bodies, columns, fall streams, the absorbed-water budget, the rivers' flow layer | `crates/lithium-sim/src/water/` (the core in `core/`; [systems/water.md](systems/water.md)); display levels, river flow, the moving water's per-frame height and fall pages (`MovingWater`) `crates/lithium-core/src/water.rs`; currents `flow.rs`; buoyancy `object/buoyancy.rs`; seas, lakes, outlets, rivers `crates/lithium-gen/src/terrain/{water,rivers}.rs`; moving water's walk `crates/lithium-render/shaders/water_moving.wgsl` (its grid `water_surface.wgsl`, falling water `water_falls.wgsl`, the pieces built in `lithium-sim` `water/core/sheets.rs`), still water's waves in whole voxels `crates/lithium-render/shaders/water_waves.wgsl` (the pack's wave set `look.toml` `[water.waves]`, `lithium-core/src/look/waves.rs`, `lithium-render/src/water/waves.rs`); the core's presentation events `water/core/events.rs`, GPU drops `passes/spray/water.rs` (look and spawn shares in `water/`), `crates/lithium-render/shaders/water_spray.wgsl`, `spray_water.wgsl`, white rings `water_surface.wgsl`; optics `crates/lithium-render/shaders/translucent.wgsl`; the world's sea, drawn and simulated (`World::sea`, `wind.toml` `[sea]`; read by buoyancy, the walker, the water's entries, the pick, the sound and the camera) `crates/lithium-core/src/sea.rs` and `sea/` (spectrum, modes, fft, field, settings, place; [systems/water-math.md](systems/water-math.md) §39, §39a) |
| Fluids: lava flow, cooling and quenching | `crates/lithium-sim/src/rules/lava.rs` ([systems/fluids.md](systems/fluids.md), [systems/fluids-math.md](systems/fluids-math.md)) |
| Streaming order, budgets | `crates/lithium-stream/src/{requests,streamer}.rs` |
| GPU upload of world changes | `crates/lithium-render/src/gpu_world/upload.rs` |
| Dynamic objects | `crates/lithium-core/src/object/`, `crates/lithium-render/src/gpu_world/objects.rs`, `crates/lithium-app/src/objects.rs` |
| The player entity (store, system, spawn and input commands, the entity save section, `player.toml`) | `crates/lithium-entity/src/` (`config.rs`, `store.rs`, `system.rs`, `command.rs`, `save.rs`), a pack's `player.toml` ([systems/characters.md](systems/characters.md)) |
| The player (input command, walker, swimming, flight, camera) | `crates/lithium-entity/src/player.rs`, `walker.rs`, `crates/lithium-app/src/player.rs`, `fly.rs` (the held movement actions) |
| Save format | `crates/lithium-core/src/save.rs`, `save/load.rs`, `save/deltas.rs` (level 0 chunks as deltas), `save/objects.rs`, `save/warm.rs` (contact warm starts), `save/structure.rs`, `save/placements.rs`, `save/water.rs`; the delta's save side `edited/delta/saved.rs` |
| Edited chunks as deltas from the generator, coarse chunks derived | `crates/lithium-core/src/edited.rs`, `edited/{touch,delta,stored,level0,derive}.rs`; the generator as the base `crates/lithium-gen/src/base.rs` |
| A CLI flag | `crates/lithium-app/src/cli.rs`, `edits_cli.rs`, `gen_stats.rs` |
| A key binding, an input action | `crates/lithium-app/src/actions.rs` (`Action`, the `DEFAULTS` table, `Bindings`, `ActionInput`), what each action does in `app/input.rs` (`App::start`, `App::tool_options`, `App::open_radial`), rebinding in `actions/edit.rs` and `menu/controls_page.rs`, `app/mod.rs` (`window_event`), `fly.rs`; the rows in `controls.rs` and README "Controls" ([systems/gui.md](systems/gui.md#actions-and-bindings)) |
| The overlay | `crates/lithium-app/src/overlay.rs`, `overlay/lighting.rs`, `overlay/levels.rs`, `overlay/plot.rs`, `overlay/settings.rs`, `edit_overlay.rs`; the A/B panel `overlay/ab.rs` and `ab/` |
| Machine settings, quality presets, `settings.toml` | `crates/lithium-app/src/settings/` ([systems/settings.md](systems/settings.md)) |
| Sound: ambience, acoustics, events, output | `crates/lithium-audio/src/` ([systems/audio.md](systems/audio.md)); the client side `crates/lithium-app/src/audio.rs`, `audio_offline.rs`; data: a pack's `sounds.toml` and any sample files it ships under `sounds/`; what the world did `crates/lithium-core/src/observe.rs` |
| Heat field and reactions | sim `crates/lithium-sim/src/heat/` (`mod.rs` the field and its recount, `step.rs` the due cells' step, `reach.rs` the sphere each source reaches, its wakes and `HeatRead`, `settings.rs` `[heat]` and `reach_voxels`), `crates/lithium-sim/src/rules/reactions.rs` (the `[[reaction]]` rows, the snow and ice melt among them, and the `reactions` rule), `view.rs` (`SimView::temperature_at`, `brick_temperatures`); save section `crates/lithium-core/src/save/sim.rs`; steam puffs `crates/lithium-core/src/observe.rs`, `crates/lithium-sim/src/particles/`; data: a pack's `reactions.toml` (the tests' copy `crates/lithium-sim/tests/data/reactions.toml`) ([systems/heat.md](systems/heat.md)) |
| The held view: tools and the torch drawn in the hands, their voxel models and animations (`viewmodels.toml`; presentation only) | data and poses `crates/lithium-core/src/viewmodel.rs` and `viewmodel/{model,anim,file}.rs`; the client `crates/lithium-app/src/view_model.rs` (`HeldView`, `--view-model`); the pass `crates/lithium-render/src/view_model.rs`, `passes/view_model.rs`, `crates/lithium-render/shaders/view_model.wgsl`; a pack's `viewmodels.toml` ([systems/view-model.md](systems/view-model.md)) |
| Particles: falling remnants, leaves, dust, spray | `crates/lithium-sim/src/particles/` ([systems/destruction.md](systems/destruction.md#falling-remnants-and-the-burn-out-settle)); the points `crates/lithium-core/src/particle.rs`; remnants from `destruct/post.rs` and `destruct/settle.rs` through `observe.rs`; landing `command/deposit.rs`; drawn by `crates/lithium-render/shaders/spray.wgsl`, `passes/spray.rs`; the app glue `crates/lithium-app/src/particles.rs`; data: a pack's `particles.toml` |

## 1. Crate graph, features, profiles

```
lithium-app (lib: settings, run; bin `lithium`)
 ├── lithium-render ──> lithium-core
 ├── lithium-stream ──> lithium-gen ──> lithium-core
 │                 └──> lithium-core
 ├── lithium-content ─> lithium-entity, lithium-audio, lithium-sim, lithium-gen, lithium-core
 ├── lithium-net ────> lithium-content, lithium-stream, lithium-sim, lithium-entity, lithium-gen, lithium-core   (multiplayer; renet)
 ├── lithium-entity ─> lithium-core   (the player entity)
 ├── lithium-audio ──> lithium-sim, lithium-core   (kira, fundsp, hound)
 ├── lithium-sim ────> lithium-gen, lithium-core
 ├── lithium-gen
 └── lithium-core
examples/mod-sample ──> core, gen, sim, stream, render, content
lithium-server (bin `lithium-server`) ──> lithium-net, lithium-core   (the dedicated server; no GPU)
```

Dependencies only point down: `core` knows nothing about the GPU, windows or
threads. `render` does not know about `gen` or `stream`. Only `app` sees every
crate.

**lithium-core** (`crates/lithium-core`). The world data model and everything
that edits or reads it on the CPU: `Brick`, `ChunkData`, packed
`BrickRef`/`ChunkRef`, fixed-capacity `Pool`s, toroidal `Level` windows,
`World`, materials, dirty tracking for the GPU mirror, brush `Edit`s,
propagation to coarse levels, undo (`EditHistory`), the edited-chunk store that
survives eviction, the CPU raycaster (a twin of `trace.wgsl`), dynamic voxel
objects with their physics, and the save format. It builds and tests headless.
This is the source of truth; the GPU holds a mirror.

**lithium-gen** (`crates/lithium-gen`). Procedural generation behind the
`ChunkGenerator` trait ([systems/generation.md](systems/generation.md)).
`ChunkBuilder` is a 64^3 byte scratch that packs into a core `PackedChunk`.
`GeneratorPipeline` is a list of `GeneratorStage`s built from a pack's
`generator.toml` (`GeneratorRegistry` adds a game's own kinds), on a bit-exact
noise library (`math::noise`). Every voxel is a pure function of
`(seed, lod, voxel coord)`, so chunks can be generated in any order on any
thread.

**lithium-stream** (`crates/lithium-stream`). `Streamer` keeps every level
window filled around the camera. It recentres the windows (evicting what left),
queues missing chunks ring by ring, generates them on long-lived worker
threads, and inserts results on the main thread within a per-frame budget. It
never blocks the caller. It is its own crate so it can be tested headless
(`tests/streaming.rs`).

**lithium-render** (`crates/lithium-render`). The wgpu context, the GPU world
mirror (`GpuWorld`), the G-buffer, the frame's passes (`src/passes/`: sky,
clouds, primary trace, lighting and the light pages, denoising, fog, particles,
bloom, composite), upscaling (`src/upscale/`), the camera, render settings, GPU
timestamps, shader loading with `#include`, offscreen readback and PNG writing.
The WGSL lives in `crates/lithium-render/shaders/`; `build.rs` embeds
`crates/lithium-render/shaders/*.wgsl` into the binary.

**lithium-sim** (`crates/lithium-sim`). The simulation that runs on the
integer tick: rules, fire and heat, water, particles, wind. Core never depends
on it.

**lithium-content** (`crates/lithium-content`). `ContentPack`: `load(dir)`,
`find` (`--content`, `$LITHIUM_CONTENT_DIR`, `DEFAULT_CONTENT_DIR`, else
`builtin`, the built-in pack compiled in), `pipeline(seed, registry)`,
`rules(growth)`, `install(world)`; `PackId`, `ContentError` naming the file.
The built-in pack is `crates/lithium-content/pack/`; one build-time setting,
`LITHIUM_DEFAULT_PACK` (a pack directory), replaces it, and `build.rs` embeds
whichever pack is named. Tests: the example pack equals the engine defaults,
the default pack loads, the example pack generates, broken packs are refused.

**lithium-entity** (`crates/lithium-entity`). The player entity
([systems/characters.md](systems/characters.md)): `player.toml`
(`PlayerConfig`), the input, the `Controller` registry and the `Walker`, the
spawn, despawn and input commands, the `Entities` store in serial order and the
`EntitySystem` the session runs through core's `session::EntityStep` hook. Core
never depends on it.

**lithium-net** (`crates/lithium-net`). Multiplayer
([systems/networking.md](systems/networking.md)): the protocol and its codec,
the handshake identity, the transport (renet over UDP or in memory), the
`Server` (requests, validation, the command stream, checkpoints, join
snapshots, repairs), the `Client` (the stream into a replay session,
checkpoints, prediction), and `HeadlessWorld`, a world without a window that
the dedicated server and the tests run. It starts no thread of its own (the
game loop polls it).

**lithium-server** (`crates/lithium-server`). The binary `lithium-server`: a
`HeadlessWorld` serving clients at the 120 Hz step, saving every `--save-every`
seconds and on Ctrl+C (ctrlc's thread only waits for the signal).

**lithium-audio** (`crates/lithium-audio`). The sound engine
([systems/audio.md](systems/audio.md)): the sound map, aggregation into virtual
emitters, ambience layers and procedural voices, ray-traced acoustics, events,
the `AudioBackend` outputs (kira on the device with the `playback` feature,
null, capture), `sounds.toml`, samples. No GPU; its tests need no audio device.

**lithium-app** (`crates/lithium-app`). A library (`lib.rs`: every module,
`pub mod settings`, `pub fn run`, `prelude`) and the binary `lithium`
(`main.rs` calls `run`). The winit window and event loop, fly and walk
controllers, brush tools, objects UI, egui overlay, the CLI, the offscreen
mode, reports and benchmarks, `gen-stats`. Its unit tests live in `src/`.

**examples/mod-sample**. The example mod (clay): `lib.rs` (`Clay::register`
materials, `trowel`), `pits.rs` (`ClayPits`, a `GeneratorStage`), `rule.rs`
(`ClayDries`, id 1100), `kiln.rs` (`Kiln`, a `CommandHandler`, `mod_kiln`),
`game.rs` (`Game`: pack, pipeline, commands, rules, streamer, simulation,
offscreen screenshot), `main.rs` (renders a sample screenshot),
`tests/mod_sample.rs`.

**Cargo features.**

| Crate | Feature | Default | Effect |
|---|---|---|---|
| lithium-render | `hot-reload` | off | Pulls in `notify`; `Renderer` owns a `hot_reload::ShaderWatcher` and calls `reload_shaders` at the start of `render_frame` when a `.wgsl` changed |
| lithium-render | `dlss` | off | NVIDIA DLSS Super Resolution and Ray Reconstruction through NGX on Vulkan (`upscale::dlss`); needs the DLSS SDK at `DLSS_SDK` ([systems/upscaling.md](systems/upscaling.md)) |
| lithium-render | `metalfx` | off | Apple MetalFX temporal scaler (`upscale::metalfx`, macOS only) |
| lithium-app | `hot-reload` | **on** | Enables `lithium-render/hot-reload` |
| lithium-app | `playback` | **on** | Enables `lithium-audio/playback` (without it the sound engine runs on the null output) |
| lithium-app | `dlss`, `metalfx` | off | Enable the matching `lithium-render` features |
| lithium-audio | `playback` | off | kira's `cpal` backend and cpal: `KiraBackend` opens the audio device (Linux needs `libasound2-dev` to build) |
| lithium-core | `testutil` | off | The test palette and helpers in `lithium_core::testutil`; enabled as a dev-dependency feature |
| lithium-gen | `testutil` | off | The engine test world in `lithium_gen::testutil`; enabled as a dev-dependency feature |
| lithium-core | `bench-objects` | off | Raises `object::MAX_OBJECTS` from 4,096 to 16,384 for the physics timing examples (`brick_wall`; `rubble_blast` past 4,096 bricks) and turns on the step's phase timers; no workspace crate enables it |

`lithium-render`'s `--ignored` tests do not need a feature, only a GPU.

**Content**: `crates/lithium-content/pack/` is the built-in default content
pack; it ships no sample files, so every sound plays its procedural voice.
`content/example/` is the engine's minimal placeholder pack: the test
palette's generic materials plus `crystal`; a meadow world (`relief`,
`strata`, one biome, `caves`, `flora`, `props`, one oak species, `water`,
a `scatter` of crystal spires); the engine's rules, tools and sounds plus
a trowel, an updraft and a `crystals` sound category; the player species;
empty `reactions.toml` and `viewmodels.toml` (every pack ships every required
file); and the parsers' key defaults written out (sway, wind, sky, particles,
look, music), which a golden test keeps equal (`lithium-content/src/tests.rs`,
`LITHIUM_WRITE_EXAMPLE_PACK=1` rewrites).

**Workspace settings** (`Cargo.toml`): `resolver = "3"`, `edition = "2024"`,
`rust-version = "1.95"`, license Apache-2.0 (`LICENSE`, `NOTICE`). All shared dependency
versions are pinned in `[workspace.dependencies]` (for example wgpu, winit,
egui and glam). `.cargo/config.toml`: no
`target-cpu=native`; x86-64 builds add `+sse4.1` (for inlined `f32::floor`
in the generator), aarch64 untouched.

**Profiles.**

| Profile | Settings | Consequence |
|---|---|---|
| `release` | `opt-level = 3`, `lto = "thin"`, `codegen-units = 1` | The only profile to run the app or measure anything in |
| `dev` | `opt-level = 1` for workspace crates | `cargo test` runs brute-force raycasts and chunk generation in reasonable time; `lod0_mixed_chunk_is_fast_enough_in_debug` depends on this |
| `dev.package."*"` | `opt-level = 3` | Dependencies are fully optimised even in debug |

## 2. Module map

Paths are relative to the repo root. "Key items" are exact names.

### 2.1 lithium-core (`crates/lithium-core/src/`)

| File | Responsibility | Key items |
|---|---|---|
| `lib.rs` | Module tree, re-exports, `prelude` | Re-exports `World`, `Brick`, `ChunkData`, `BrickRef`, `ChunkRef`, `Edit`, `EditHistory`, `Hit`, `Ray`, `PackedChunk`, `ChunkKind`, `ObjectId`, `ObjectSet`, `ObjectState`, `VoxelObject`, `SaveMeta`, `SaveStats`,...; `pub mod prelude` |
| `consts.rs` | Engine constants and the linear index convention | `VOXELS_PER_METER=16`, `BRICK_SIZE=8`, `BRICK_SHIFT=3`, `CHUNK_BRICKS=8`, `CHUNK_SIZE=64`, `CHUNK_SHIFT=6`, `MAX_LEVELS=8`, `brick_index`, `brick_index_v`, `brick_coord`, `chunk_voxel_index` |
| `coords.rs` | Metres, voxels, chunk/brick/voxel splits with floor semantics; the 1,024 m anchor lattice | `voxel_size_m`, `chunk_size_m`, `voxels_per_m`, `world_to_voxel`, `world_to_chunk`, `split_voxel`, `join_voxel`, `voxel_to_coarser`, `ANCHOR_LATTICE_VOXELS`, `lattice_anchor`, `lattice_anchor_voxel`, `offset_from` |
| `brick.rs` | The 8^3 brick: 64-bit occupancy words plus one material byte per voxel; the per-brick material summary; a rewrite read and diffed ahead of its store | `Brick` (576 B, align 64), `Brick::EMPTY`, `filled`, `get`, `set`, `set_index`, `is_uniform`, `fill`, `rebuild_occupancy` (branch-free, eight voxels per word), `invariant_holds`; `BrickMaterials` (up to 7 distinct non-air ids or `UNKNOWN`; `of`, `ids`); `BrickEdit` (`of`) |
| `chunk.rs` | A chunk's 512 brick refs plus brick occupancy mask | `ChunkData` (2112 B), `ChunkData::EMPTY`, `uniform_of`, `set_brick`, `uniform`, `pool_bricks` |
| `refs.rs` | Packed `u32` references and their sentinels | `BrickRef`, `BrickRefKind`, `ChunkRef` (`EMPTY`, `UNLOADED`, `UNIFORM_FLAG`, `uniform`, `pool`, `kind`, `index`), `ChunkRefKind` |
| `residency.rs` | The load track: a recording keeps every change of the loaded level 0 set and every move of level 0's window by step, a replay answers `World::level0_resident` and the simulation's level 0 reads from it (moves the window at the recorded steps), so the player, objects and the tick simulation hold still where the original had not streamed in | `Residency` (`record`, `take_recording`, `replay`, `unmet`), `LoadTrack { changes, windows }`, `ResidencyEvent { step, coord, loaded }`, `World::residency_step`, `level0_ref`, `level0_voxel` |
| `pool.rs` | Pools with a free list and a fixed capacity (address space reserved for it, memory for the high-water mark until committed), lowest free index first; index == GPU index; the brick pool keeps each slot's `BrickMaterials` beside it, `holds` asks it for one material; the reserved pages can be committed ahead of use | `Pool<T>`, `PoolFull`, `alloc`, `alloc_with`, `has_room`, `commit`, `free`, `get_mut`, `len` (high-water mark), `capacity`, `used`, `as_slice`; `BrickPool` (derefs to `Pool<Brick>`; `alloc_with_materials`, `materials`; `get_mut` marks the slot `UNKNOWN`) |
| `pool/free_set.rs` | A pool's free slots: a bit set with a summary level, lowest first | crate-private `FreeSet` (`insert`, `pop_lowest`, `contains`) |
| `attr.rs` | Sparse per-voxel attribute layers keyed by global level 0 brick coordinate | `AttributeLayer<T>` (`get`, `page`, `page_mut`, `set`, `remove`, `chunk_pages`, `remove_chunk`, `iter` in key order), `BrickKey`, `ATTR_NONE`, `MAX_GPU_ATTRIBUTE_LAYERS=4`, `ATTR_PAGE_WORDS=2048` |
| `attr/set.rs` | The world's `u32` layers and their shared GPU page table: page lifecycle, materialising uniform bricks, the validated slot index | `AttributeSet` (`layer`, `id_of`, `page_of`, `page_words`, `dirty_pages`), `AttrLayerId`, `AttrError`, `World::register_attribute_layer`, `set_attribute`, `set_attribute_brick` (one brick's writes at once), `attribute`, `attr_page_of_slot`; crate-private `materialise_brick` |
| `attr/structure.rs` | The CPU-only structure layer: one byte per level 0 voxel (grain, piece colour, built), air clears it, travels with the edited store; a material rewrite keeps only built (`follow_rewrite`) | `StructureByte` (fields and constants), `StructureLayer` (`get`, `page`, `chunk_pages`, `iter`), `StructurePage`, `StructureError`, `World::structure`, `World::set_structure`; crate-private `place_built`, `clear_air`, `put_page`, `restore_structure_page` |
| `attr/structure/tests.rs` | Structure layer round trips: edits, undo/redo, streaming, saves, state hash | see §5 |
| `packed.rs` | A chunk built off the world (worker output, edited store, saves) and the tick simulation's frozen chunk record | `PackedChunk { data, mixed, sim, materials }` (`materials`: the workers' per-brick summaries, a cache outside equality), `ChunkKind { Empty, Uniform(u8), Mixed }`, `SimRecord { tick, awake, quiet, disturbed, scheduled, attributes }`, `ScheduledRecord`, `SimAttributePage` |
| `journal.rs` | The level 0 change journal `World::changes`: every `store_brick` write while a simulation records | crate-private `World::journal_record` (one write with its mask); `ChangeJournal` (`enable`, `set_source`, `entries`, `take_into`, `restore`), `BrickChange { brick, changed, water_before, step, source }`, `ChangeSource`, `diff_mask`, `water_mask` |
| `observe.rs` | What the world did, for presentation-only observers (sound; particles): brick changes even without a simulation, applied-command summaries (an edit's prior material, a destroy's broken materials), physics impacts, remnant batches; capped, never saved or hashed | `Observer` (`enable`, `take_into`, `changes`, `commands`, `impacts`, `overflowed`, `enable_particles`, `take_particle_sources`, `record_remnants`, `wants_impacts`), `ObservedCommand`, `ObservedKind`, `Impact`, `RemnantBatch`, `ParticleSources`, `MAX_CHANGES`, `MAX_REMNANT_VOXELS`; `World::observe_region_material`; `object::physics::IMPACT_SPEED` |
| `particle.rs` | What the particle pass draws: one presentation point per remnant, leaf or dust puff | `ParticlePoint`, `ParticleShape` (`Cube`, `Plate`: every point a box) |
| `place.rs` | Placement: the command types, overlap modes, refusals, the material-use report | `PlaceCommand`, `PlacePose`, `Overlap`, `RemovePiece`, `PlaceRefusal`, `MaterialUse`, `MAX_PATTERN_MATERIALS`, `MAX_EXTENT`, `MAX_PLACE_VOXELS` |
| `place/rotate.rs` | Integer yaw rotation (Taylor series in `i128`, no libm) | `sin_cos`, `Yaw` (`to_world`, `to_local`, `matrix_q20`), `TRIG_ONE`, `voxel_centre` |
| `place/pattern.rs` | The pattern trait and registry | `Pattern` (with `drag_extent`), `piece_boxes`, `Cell`, `LocalBox`, `Slot`, `SlotKind`, `PatternRegistry` (`register`, `command`, `table`, `map_recorded`), `SharedPattern` |
| `place/raster.rs` | The rotated voxelisation: voxel centres in the turned local box, by rows | crate-private `for_each_voxel`, `local_point`, `footprint` |
| `place/apply.rs` | Planning and applying a placement: overlap (foliage and water as air), colours, report, writes, the untaken mark for undo; the dry run with the objects and movers check; the load forecast of the would-be structure (`PlacePreview::falls`) | `PlacePreview`, `World::place_preview`, `World::mark_placements_taken`; crate-private `apply_place`, `check_room` |
| `foliage.rs` | Foliage never floats: checks, falling jobs, their patches and the world's queue; tests in `foliage/tests.rs` | `FoliageCheck`, `FallJob`, `FoliagePatch`, `FoliageFalls`, `FoliagePlan`, `FALL_TICKS`, `MAX_FOLIAGE_SEARCH`, `World::holds_foliage`, `foliage_detaches`, `foliage_check_for`, `plan_foliage`, `queue_foliage_checks` |
| `foliage/search.rs` | The detached-foliage search: seeds, the neighbourhood walk, the wood distance (simulation-math §9c), a layer at a time in `search/layers.rs`; `search/walk.rs` is the queue walk, the tests' reference | `Detached` |
| `foliage/search/layers.rs` | The same search a depth at a time over the touched bricks' bit masks; `None` past the cap | |
| `foliage/drop.rs` | Detached foliage by its support: the 26-connected parts that touch nothing fall as debris objects, the rest die | `MIN_FALLING_LEAVES`; crate-private `World::drop_unsupported` |
| `foliage/shed.rs` | Objects holding generated foliage burst it into leaves where they strike something | crate-private `holds_leaves`, `World::apply_shed` |
| `foliage/fall.rs` | One tick: queued checks under a search budget, the jobs' shares under a write budget, leaf particle sources | `FoliageBudget`, `FoliageStats`, `World::step_foliage` |
| `place/records.rs` | Placement records, their brick index and removal check | `PlacementRecord`, `PlacementPatch`, `Placements`, `World::allocate_placement_serial`, `placement`, `placements_near`, `placement_at`, `next_slots` |
| `place/undo.rs` | Undo of a placement that displaced water writes air once a water tick has seen it | crate-private `World::undo_displacements` |
| `object/grid.rs` | Objects as a grid of up to 4³ chunks | `packed_voxel`, `object_brick_key`, `key_origin`, `packed_chunks`, `chunk_index`, `in_grid`, `OBJECT_BRICK_KEYS` |
| `destruct/fell.rs` | Following an unresolved grown-wood component in the world, then the crowns | `World::fell_tall`, `MAX_FELL_VOXELS` |
| `destruct/crown.rs` | A felled piece takes its crown: the generated leaves nearer its wood than any wood that stays join its object | `CROWN_REACH`, `MAX_CROWN_VISITS`, `crown_reach`; crate-private `World::join_crowns` |
| `place/remove.rs` | `RemovePiece` | `World::remove_piece_preview`; crate-private `apply_remove_piece` |
| `place/file.rs` | `patterns.toml` | `patterns_from_toml`, `PatternFileError` |
| `place/families/` | Masonry (running, stack, Flemish), stone (cells), plank, pane | `Masonry`, `Bond`, `Stone`, `Plank`, `PlankLayout`, `Pane` |
| `config.rs` | World and level configuration; cube windows of one side; every pool at most `BrickRef::MAX_POOL_INDEX`; the simulation margin (level 0's window widened past its traced cube) | `WorldConfig` (`edited_store_cap_bytes`, `sim_margin`, `with_sim_margin`, `window_dims`, `validate`), `sim_margin_for`, `sim_reach_chunks`, `MAX_SIM_MARGIN=32`, `DEFAULT_SIM_REACH_M=96`, `ConfigError::SimMarginTooLarge`, `ConfigError::PoolTooLarge`, `DEFAULT_WINDOW=31`, `LevelConfig` (`cubes`), `LevelConfig::inscribed_distance` (`(d - 1) / 2` chunks), `WorldConfig::with_level_count`, `chunk_capacity_for`, `CHUNK_ROWS_PER_COLUMN=16`, `DEFAULT_BRICK_POOL_CAPACITY`, `DEFAULT_EDITED_STORE_CAP_BYTES` (1 GiB) |
| `level.rs` | One clipmap level: toroidal table, recentring (only the slabs that left and entered); the traced box (the window less level 0's simulation margin, all the tracers read) | `Level`, `Level::slot_of`, `contains`, `chunk_ref`, `window_coords`, `recenter_into`, `trace_margin`, `trace_origin`, `trace_dims`, `in_trace_box`, `trace_min_from`, `trace_max_from`, `trace_contains_m`, `RecenterDelta { invalidated, required, released }` |
| `world.rs` | The CPU world: pools, levels, palette, dirty sets, edited store, objects, player-built bricks (`built`, 13b), the wind (`wind`, 16), the sea it raises (`sea`) and the step's waves (`waves`, derived, prepared before the entities and physics) | `World`, `WorldError`, `BrickPool`, `ChunkPool`, `World::new`, `prepare_waves`, `chunk_ref`, `level0_resident` (what the simulation, physics and the walker run on; in a replay also the load track), `residency`, `chunk_data`, `brick_data`, `get_voxel`, `set_voxel`, `sample_solid`, `edit_brick`, `store_brick`, `insert_packed`, `evict_chunk`, `recenter_level`, `recenter_all`, `recenter_staggered` (coarse windows two a frame) |
| `world/store.rs` | The store funnel (moved out of `world.rs`): the bookkeeping of every brick write (edited mark, touched bricks, journal, structure bytes), then the window's pool work | `World::store_brick`; crate-private `store_brick_with`, `write_target` |
| `world/insert.rs` | Installing chunks: packed inserts (room checked first, bricks in brick order, trivial chunks write only their slot), committing the brick pool's memory | `World::insert_packed`, `commit_brick_pool`, crate-private `release_chunk` |
| `world/resize.rs` | A world taking new windows and pools (the settings' Apply): emptied and made again at the new size, the caller saving before and loading after | `World::resize` |
| `world/tests.rs` | World tests | see §5 |
| `hash.rs` | Integer hashes shared by generation, simulation and state checks | `hash_u32`, `hash2`, `hash3`, `unit`, `next`, `mix64`, `StableHasher` (fixed 64-bit content hash) |
| `clock.rs`, `clock/day.rs` | Integer simulation time: the world clock and frame-time pacing; the time of day as world state | `WorldClock { step, day }` (`hour`, `day_phase`), `tick`, `STEPS_PER_SECOND=120`, `STEPS_PER_TICK=6`, `STEP_SECONDS`, `steps_from_seconds`, `StepPacer`; `DayPhase` (2^-32 of a day, `from_hours`, `hours`), `DayCycle` (`phase_at`, `set_phase`, `set_day_length`, `DEFAULT`) |
| `sky.rs` | The sun's path and `sky.toml`: presentation directions from the integer hour, the pack's sky settings | `SunPath` (`sun_dir`, `pole`, `sky_rotation`), `SkySettings` (`from_toml`, `check`, `default_toml`) with `DaySettings` (`cycle`), `MoonSettings`, `StarSettings`, `CloudSettings` (`field`, `drift`; the voxel clouds; `base_lift_cells`), `ExposureSettings`, `SkyFileError` |
| `look.rs` | `look.toml`: the image pipeline's defaults a content pack sets (field of view, exposure, the tone curve's grade, AO, bloom, haze, colour variation, fire); the renderer starts from them (`RenderSettings::from_look`) | `LookSettings` (`from_toml`, `check`, `to_toml`, `default_toml`) with `CameraLook`, `ExposureLook`, `ToneLook`, `AoLook`, `BloomLook`, `HazeLook`, `VariationLook`, `FireLook`, `FogLook`, `EmitterLook`, `WaterLook` (with `look/waves.rs`: `WaterWavesLook`, `MAX_WAVE_HEIGHT`, how still water's waves look: whitecaps, foam light, surf, spray, trough shade; the waves themselves are the world's sea, `sea/settings.rs`), `SpecularLook`; `LookFileError` |
| `clouds.rs` | The cloud field (three-dimensional; sky.md): smoothstep integer value noise per column (base density), the per-cloud reach, a 128-bit cell mask per column (dome eroded by two 3D octaves), the drift per tick from the quantised prevailing wind; lifted bases; WGSL twin `cloud_field.wgsl` | `CloudField` (`noise`, `density`, `reach_cells`, `column`, `cell`, `with_base_lift`, `lift_cells`), `CloudColumn` (u128), `CloudDrift` (`at_tick`, `cells_at_tick`, `cloud_cell`), `lattice`, `lattice3`, `octave`, `MAX_HEIGHT_CELLS`, `MAX_PERIOD_CELLS`, `MAX_EROSION_PERIOD_CELLS` |
| `command/time.rs` | `SetTime` / `SetDayLength` applied, `SetWeather` and `SetSea` (the world's sea, checked) | `World::apply_time`, `World::apply_weather`, `World::apply_sea` |
| `command/deposit.rs` | `CommandKind::Deposit`: landed remnants stamped onto supporting voxels, bottom up | `DepositCommand` (`new`, `is_valid`), `MAX_DEPOSIT_VOXELS`; crate-private `World::apply_deposit` |
| `world/changes.rs` | The level 0 chunks real brick writes changed since the last take (networking: a server hashes only those at a checkpoint); off by default, noted by the store funnel | `ChangedChunks` (`enable`, `disable`, `is_enabled`, `is_empty`, `take_into`), `World::changed_chunks` |
| `state_hash.rs` | State hashes over non-derivable state: content per chunk, and the clock, edited level 0 chunks and objects | `World::chunk_hash(level, coord)`, `state_hash`, `edited_level0_chunks` |
| `anchor.rs` | Places that need detail or simulation; new APIs take `&[Anchor]` | `Anchor { pos, radius }`, `World::level0_loaded_around(&[Anchor])` |
| `wind.rs`, `wind/cycle.rs`, `wind/emitter.rs`, `wind/pack.rs`, `wind/weather.rs` | The world's wind field: prevailing wind, gust and turbulence value-noise octaves with the cell-and-fraction split, emitters, the quantised prevailing term fire reads; the slow cycle of strength and direction and its storms (integer, of the clock step), the weather a `SetWeather` command set (`/weather`), and the pack's `wind.toml` (its `[sea]` table is the world's sea, `WindPack::sea`) | `WindField` (`sample`, `sample_global`, `at`, `now`, `prevailing`, `octave_offsets`, `octave_offset`, `gust_noise`), `WindNow`, `step_of`, `lattice_hash`, `WindCycle` (`at`, `at_with_storm`, `storm_at`, `storm_spell`, `is_on`, `storms`), `CycleNow`, `STORM_RAMP`, `Weather` (`new`, `storm`, `is_on`, `to_pairs`, `set`, `is_name`), `WeatherCommand`, `WeatherKind`, `MAX_WEATHER_S`, `WindPack` (`from_toml`, `apply`, `default_toml`), `WindFileError`, `WindSampler`, `WindSettings` (`to_pairs`, `set`, `prevailing`, `direction`, `noise_seeds`, `calm`), `WindSettingError`, `PrevailingWind` (`dir_q16`, `speed_m_s`), `WindEmitter` (`envelope`, `end_step`, `sample`), `EmitterKind`, `OctaveOffset`, `value_noise`, `lattice_value`, `MAX_EMITTERS=64`, `DEFAULT_*` |
| `wind_tests.rs` | Field tests | see §5 |
| `sea.rs`, `sea/spectrum.rs`, `sea/modes.rs`, `sea/fft.rs`, `sea/field.rs`, `sea/settings.rs`, `sea/place.rs`, `sea/tests.rs` | The sea's waves as a function the simulation can call (water-math §39): JONSWAP parts and hashed modes, the 128² transforms of cascades 1 and 2 a hold (height, rate, velocity, and the displacement), cubic reads; the pack's `[sea]`; the sea at a place (§39a: the CPU twin of `water_columns.wgsl` `bake` and `wave_map.wgsl` `column_top`, the medium tests) | `Sea` (`prepare`, `prepare_for`, `hold_of`, `sample`, `displaced`, `depth_fade`, `is_flat`, `params`, `reach`, `surface`, `over`, `trough_over`), `SeaSample`, `SeaParams` (`parts`, `band_height_m`), `SeaPart`, `SeaSettings` (`height_m`, `params`, `check`), `SeaPlace` (`at`), `SeaSurface`, `waves_over`, `in_liquid`, `SEA_HOLD_STEPS`, `MAX_SEA_HEIGHT_M`, `SEA_CASCADES`, `SEA_TILE_COLUMNS`, `SEA_BANDS_M`, `SEA_SEED`, `SEA_PERIOD_S`, `tile_m` |
| `object/carry.rs` | Carrying: the hold drive (a velocity servo toward the target, gravity cancelled, spin damped, kept awake), the release, `World::apply_push` for every `Push`, the presentation targets `World::carried`; `[carry]` limits and throw | `CarrySettings` (`allows`, `distance_m`, `throw_speed`), `CarryRefusal`, `drive_velocity`, `World::apply_push`, `World::carry_target`, `CARRY_TAU_S`, `CARRY_MAX_SPEED_M_S`, `CARRY_MAX_ACCEL_M_S2` |
| `object/buoyancy.rs` | Buoyancy and water drag through the force hook: a 4x4x4 lattice of solid-voxel cells per shape, submerged fractions from liquid voxels and display levels (probes beside the box when its own voxels are dry), drag relative to `World::flow`; dry objects skipped by a brick-level check; on the sea's waves the drawn surface (one plane up to 2 m across, per cell wider), drag against their orbital velocity times `push`, the heave damping | `WaterForces`, `FloatCell`, `float_lattice`, `WATER_HEAVE_DAMPING`, `WATER_DRAG_COEFFICIENT`, `WATER_SPIN_DAMPING` |
| `flow.rs` | The liquid's flow where objects sample it: the trait the water simulation implements (velocity, moving liquid, whether a box may hold moving liquid), the river surface default | `FlowSampler`, `SurfaceFlow`, `surface_flow`, `decode_flow`, `FLOW_SPEED_UNIT_M_S` |
| `water.rs` | Display state of liquid voxels: settled partial levels and river flow, mirrored together to the GPU layer `water_level` (`level | flow << 8`) on bucket changes; the per-frame moving water (`MovingWater`: a grid of chunks, tables of bricks, height pages and fall pages); presentation of the water simulation (spray points moved to `particle.rs`) | `WaterLevels` (`level`, `flow`, `page`, `gpu_layer`), `World::set_water_levels`, `set_water_flow`, `MovingWater` (`height`, `surfaces`, `surface`, `fall_page`, `fall_pages`, `fall_gravity`, `cells`, `height_count`, `fall_count`, `generation`, `touch`: what a reader checks for new pages), `MOVING_MAX_*`, `WATER_LEVEL_LAYER`, `LEVEL_BUCKET`; `water/heights.rs` `HeightPage`, `water/falls.rs` `FallPage`, `FallSegment` |
| `water/walk.rs` | The CPU ray through moving water as the primary pass draws it: the grid's chunks and bricks along the ray inside `bounds`, each brick's chained height pages and fall pieces, the nearest; the heights now; what the pick stops at; a hit on still water's top moved onto the sea's waves (`on_waves`). Its part `walk/inside.rs` is the walk from inside | `MovingWater::raycast`, `is_empty`, `MovingHit` (`t`, `normal`, `face`, `voxel`, `fall`, `steps`, `hit`), `World::raycast_drawn` (`raycast_shown` and the moving water, the nearer), `WALK_MAX_CELLS` |
| `water/walk/surface.rs` | One brick's surface (`water_moving.wgsl` `moving_brick`'s steps): a cell's bilinear patch met at a quadratic's first root, or the water's side | `HeightPage::walk`, `cell_corners`, `surface_normal`; `SurfaceMet`, `patch`, `first_root`, `SURFACE_CELL`, `SURFACE_ON` |
| `water/walk/fall.rs` | One piece of falling water (`water_falls.wgsl` `fall_segment`'s steps): the slab or round rod met as a convex shape, its bent normal | `FallSegment::meet`, `frame`, `contains`; `FallFrame`, `FALL_LAP`, `FALL_EPS` |
| `water/walk/inside.rs` | A ray from inside moving water to where it leaves it (`water_moving.wgsl` `moving_leave`, `moving_held`, `water_leave`; the under-water view's walk): a page's cells walked from under the patch (held, the surface from below at a quadratic's first root, a side); a point's column of bricks looked up for the span that reaches down to it (a span has pages only where its surface can be seen); the ray brick by brick, through bricks without a page as it was, asking the column where a brick's pages stop holding it; a point on a brick's face in the brick the ray moves into | `MovingWater::leave`, `held`, `depth` (the camera's depth under the surface, metres), `HeightPage::leave`, `span_at`, `depth`; `Left`, `PageLeft` |
| `water/walk/tests.rs` | The walk against a ray marched in small steps on random rivers across a chunk boundary (chained pages, a ledge, fall chains; rays from inside and outside the box); a river's side; a fall before the surface; a pick through a river stops at its surface; without moving water the pick is `raycast_shown`'s | see §5 |
| `water/walk/tests/waves.rs` | The pick meets still water at its waves: within a quarter voxel of `waves_over`'s surface on a 0.5 m sea, `in_liquid` over and under the hit; a flat sea gives `raycast_shown`'s hit | `the_pick_meets_still_water_at_its_waves` |
| `water/walk/tests/inside.rs` | The walk from inside against a marched ray on random rivers (lower pages for every deep span, as the layout gives them); deep in a lake, through bricks without pages, out by the surface, a side or not at all; a point's depth under a river; from a brick's corner along its faces the walk still finds the surface | see §5 |
| `object/drag.rs` | Wind drag on objects; applied through the `ExternalForces` hook (`WindDrag`) | `wind_drag`, `projected_area`, `object_wind_drag`, `AIR_DENSITY`, `DRAG_COEFFICIENT` |
| `object/physics/forces.rs` | The physics' force hook: forces from the environment on awake objects, summed per step after gravity | `ExternalForces` (`name`, `wrench`), `Wrench`, `Forces` (`push`, `remove`, `none`, `wrench`), `WindDrag`; `ObjectPhysics::forces` |
| `session.rs` | The step loop, always in place on the thread that holds the world: the load track at the step's head (`World::residency_step`), replayed commands due, the tick system's tick, the players' step on the world (`step_entities`), physics (its parallel loops on the work pool), clock, physics proposals issued as commands; `update` runs the steps real time has reached, `update_while` stops between steps when asked; `session/host.rs` the simulation thread of windowed play (`Host`: the shelf the world and session lie on between the frame and the thread, `take`, `lend`, the `Beat`, `HostStats`, the `after_steps` hook; a waiting frame ends a run of steps), `session/slot.rs` `Slot<T>` (a value at home or away with the thread), `session/tests.rs` | `Session` (`new`, `replay`, `update`, `update_while`, `advance`, `simulate`, `step`, `apply_due`, `replay_errors`, `ticks`, `ticks_as`, `ticks_as_mut`, `entities`, `entities_as`, `entities_as_mut`, `last_frame_ticks`, `work`, `set_work`, `reset_pacing`, `fresh_clock`; networking: `step_limit`, `may_start`, `is_replay`, `push_replay`, `replay_pending`, `replay_unloaded`), `Host` (`start`, `take`, `lend`, `beat`, `take_stats`), `Beat` (`step`, `due`, `ahead`), `HostStats`, `Slot` (`new`, `is_home`, deref), `WorldSlot`, `SessionSlot`, `TickSystem` (`due`, `tick`, `step`), `EntityStep` (`step` on the world), `Push`, `physics`, `pacer` |
| `work/mod.rs`, `work/{sched,task,lane,os,tests}.rs` | The engine's work pool (ARCHITECTURE §3.1): every kind of CPU work off the frame at a priority class on two tiers of rayon threads (front: frame helpers, the world's steps, the tick; back at `SCHED_IDLE`: the water's step, terrain, background); a tier's scheduler (tokens that start the highest class's waiting unit first, FIFO within a class, floors, a worker handed back to rayon after a lower unit while a higher runs); one-off tasks a waiter runs itself if no worker started them; lanes of small requests with per-worker state | `WorkPool` (`new`, `with_threads`, `spawn`, `lane`, `install`, `rayon`, `threads`, `waiting`, `running`, `config`), `engine`, `configure`, `Priority`, `Tier`, `PoolConfig`, `PoolError`, `Task` (`try_take`, `wait`, `join`, `is_finished`, `is_queued`), `JobPanicked`, `Lane` (`submit`, `run_here`, `waiting`, `running`, `is_idle`), `CLASSES` |
| `viewmodel.rs`, `viewmodel/model.rs`, `viewmodel/anim.rs`, `viewmodel/file.rs` | The held view's data (presentation only): small voxel models built from boxes of palette materials, poses and keyframed animations (Catmull-Rom, once or looped), the hands, item bindings, `viewmodels.toml` | `ViewModelSet` (`from_toml`, `check`, `register_model`, `register_animation`, `bind_item`, `item`, `pose`, `grid_to_view`, `finished`), `VoxelModel` (`from_boxes`), `ModelBox`, `Animation` (`sample`, `check`), `Key`, `Pose`, `Hand`, `Action`, `HeldBinding`, `HandClock`, `Motion`, `ViewSettings`, `ViewModelFileError`, `MAX_MODEL_EDGE=64` |
| `torch.rs` | Torches: `tools.toml` `[torch]` (with `flame_core` and `flame_glow`) and the box model of a placed torch (floor or wall, leaning out; the head's skin and its core bars) | `TorchSettings` (`check`), `torch_boxes`, `TorchBox`, `TorchPart` |
| `sweep.rs` | Sweeping an axis-aligned box through level 0 voxels and objects: x, z, then y, step-up, contacts with the objects that stopped it, refuses while unloaded, `World::level0_resident` (was the app's walking sweep) | `sweep_aabb`, `aabb_free`, `Aabb` (`standing`, `feet`, `offset`, `voxels`), `SweepOptions { step_height, objects }`, `Sweep` (`aabb`, `blocked`, `stepped`, `contacts`, `landed`), `SweepContact`, `SweepError::Unloaded`, `SKIN` |
| `sweep/tests.rs` | Sweep against walls, steps, objects; unloaded, and unloaded by a replay's load track; impulses | see §5 |
| `dirty.rs` | What the GPU mirror must re-upload; the bricks whose content changed, by coordinate, for the renderer's light pages (then 41) | `DirtyTracker` (bricks and chunks as `IndexSet`: a bitset with an insertion list, phys-opt), `IndexSet`, `mark_brick`, `mark_chunk`, `mark_slot`, `level_dirty`, `sorted_bricks`, `sorted_chunks`, `clear`, `record_changed_bricks`, `note_changed_brick`, `take_changed_bricks`, `MAX_CHANGED_BRICKS` |
| `edit.rs` | Brush shapes applied at level 0, brick by brick | `Edit { Sphere, Box, Cylinder }`, `EditWrite { Fill, Replace }` (placing never deletes), `ChunkRange`, `Edit::contains_voxel`, `bounds_m`, `with_material`, `World::apply_edit` (a replace), `apply_edit_with`, `edit_region_loaded`; crate-private `Coverage`, `EditSpan`, `apply_edit_tracked`, test-only `voxels_in_edit` |
| `edited.rs` | Chunks that differ from the generator; level 0 stored deltas that survive eviction (coarse chunks are dropped and derived); the count of edited level 0 chunks under each coarse chunk; frozen simulation records (in the store's map or riding in a stored chunk); ordered by (level, z, y, x) | `EditedChunks` (`live`, `stored`, `stored_chunk`, `has_edits_under`, `sim_record`, `take_sim_record`, `put_sim_record`, `frozen`, `sim_records`, all in key order), `ChunkKey` |
| `edited/stash.rs` | The world side of the store (split from `edited.rs`): pack a live chunk, put one back, stash the edited chunks leaving a window | `World::pack_chunk`, `put_chunk`, `restore_stored`, `reset`; crate-private `stash_leaving`, `stash`, `pack_chunk_data` |
| `edited/delta.rs` | a level 0 chunk as its changes from its base (touched mask; Empty, Uniform, Sparse, Full bricks; the whole chunk's content hash, kind and mixed count; structure pages and the frozen `SimRecord`; whether every brick was encoded against a known base); the voxel part an `Arc` | `ChunkDelta` (`apply`, `touched`, `bricks`, `base`, `content_hash`, `kind`, `mixed_count`, `bytes`, `is_exact`, `hash_is_stale`, `structure`, `sim`), `DeltaBase { Generated, Air }`, `DeltaBrick`, `SPARSE_MAX`; crate-private `ChunkDelta::encode`, `DeltaVoxels` (the voxel part, also a derivation's snapshot of a live chunk), `Content`, `put_brick` |
| `edited/repair.rs` | Networking: one level 0 chunk's save record (delta and structure pages) and repairing a chunk from another machine's record (a loaded chunk's differing bricks through the store funnel, a stored chunk's delta replaced) | `World::chunk_record`, `World::read_chunk_record`, `World::repair_chunk`, `RepairOutcome` |
| `edited/tests_delta.rs` | tests (with `delta.rs`'s own: every brick form, air deltas): stash then restore byte-identical, a brick written back dropped, no-base worlds, a whole chunk compacting after one restore, saves through deltas | see §5 |
| `edited/delta/saved.rs` | the save side of a delta built from a record, payload per brick, materials renumbered (stale hash against the generator), what the delta alone says about a voxel | crate-private `ChunkDelta::from_saved`, `remap`, `entry_bytes`, `known_material` |
| `edited/derive.rs` | coarse chunks derived from the edited level 0 chunks under them (live propagation's rule as a function of the state): the snapshot, the worker's derivation, the fingerprint, insertion with propagation upwards; the upward rebuild skipped where it would write nothing (the chunk above holds its own current derivation) | `CoarseDerive` (`derive`, `level`, `coord`, `fingerprint`, `level0_count`), `World::coarse_derive`, `coarse_fingerprint`, `insert_derived`, `derived_rebuilds_skipped`, `derive_coarse_now`; crate-private `forget_derived` |
| `edited/tests_derive.rs` | tests: derived equals live propagation, independent of residency and stream order, a crater at level 3 from 400 m; coarsest-first streaming skips only rebuilds that write nothing; the ignored main-thread benchmark | see §5 |
| `edited/tests_save.rs` | tests: every delta form through a save (with and without a chunk base), live and stored saves byte-identical, the state hash before save and after load, unknown bases saved as known ones, renumbered materials rehashed | see §5 |
| `edited/touch.rs` | touched bricks of live level 0 chunks and copies of their content before the first real write (set by the store funnel; a chunk installed whole or written while unloaded is touched with unknown bases) | crate-private `Touches`, `LiveTouch`, `Base` |
| `edited/stored.rs` | What the store keeps per chunk (`StoredChunk::Delta`, level 0 only) and the generator trait deltas are restored onto and derivations generate with (`base_chunk(lod, coord, out)`) | `StoredChunk`, `ChunkBase`, `whole_chunk_bytes` |
| `edited/level0.rs` | Stash as a delta, restore as generate + patch (touched bricks' bases from the generated chunk), a chunk's delta as a save writes it (one form per content), stale hashes of renumbered loads recomputed, stored chunks restored off the world | `World::set_chunk_base`, `chunk_base_is`, `resolve_stale_hashes`, `restore_stored_with`, `stored_packed`, `touched_mask`; crate-private `save_delta`, `stash_level0` (eviction) |
| `lod.rs` | Any-rule downsampling and the edit entry point with propagation | `World::apply_edit_propagated` (a replace), `apply_edit_propagated_with` (a write mode), `downsample_region`, `propagate_edit`, `majority_material`, `downsample_brick_octant`, `coarse_material` (the liquid rule); crate-private `downsample_contents` (the rule without a world) |
| `propagate.rs` | Brick-granular propagation of level 0 changes to coarser levels, a level's coarse bricks rebuilt in parallel from 64 on; unloaded coarse chunks left to the streamer (`CoarseSource::Derived`); coarse chunks outside their windows are `Outside`; the written-brick counter | `World::propagate_changed`, `propagate_changed_in` (the caller's buffer), `propagate_changed_from`, `propagate_bricks`, `propagation_stats`, `PropagationStats`; crate-private `CoarseSource`, `coarse_brick_ranges`, `coarse_source`, `PropagationScratch` |
| `history.rs` | Undo/redo: brick snapshots into a `Restore`, strokes; undo and redo issue `Restore` commands | `EditHistory`, `DEFAULT_HISTORY_BYTES=256 MiB`, `begin_stroke`, `end_stroke`, `apply`, `apply_fixed`, `cut(&CutCommand)`, `undo`, `redo` (errors are `CommandError`) |
| `history/load.rs` | The load check after a place, remove-piece, brush or destroy step, in the same undo step | crate-private `EditHistory::with_load_check` |
| `command.rs` | The single mutation path: commands, outcomes, refusals, the log | `Command { origin, seq, kind }`, `ClientId`, `CommandKind { Edit, Cut, Spawn, Stamp, Despawn, Restore, Destroy, Gust }`, `World::apply_consequence` (unlogged, for simulation consequences), `CommandLog::position`, `CutCommand`, `SpawnCommand`, `SpawnShape`, `Restore`, `BrickPatch`, `ChunkPatch`, `ObjectRecord`, `BrickValue`, `CommandOutcome`, `CommandError`, `CommandLog`, `World::apply_command`, `issue`, `allocate_object_serial` |
| `command/fixed.rs` | Fixed-point brushes, poses, velocities | `FixedEdit` (`from_edit`, `to_edit`), `FixedShape`, `FixedPose`, `FixedState`, `FIXED_PER_METRE=4096`, `AXIS_ONE`, `QUAT_ONE`, `fixed_m`, `fixed_velocity` |
| `command/restore.rs` | Writing a `Restore` whole or not at all | `World::restore_inverse`, crate-private `apply_restore`, `restore_preflight`, `brick_value` |
| `command/codec/mod.rs` | Recordings (`--record`, `--replay`): the header, the anchors, the load track and the log; only the current version is read | `Recording { seed, generator_version, terrain_hash, pack_name, pack_version, custom_commands, patterns, level0_window, start_step, day, wind, sea, end_step, end_hash, anchors, residency, commands }`, `save`, `load`, `RECORDING_VERSION=39`; one command's bytes for the network: `encode_command`, `decode_command` |
| `command/codec/track.rs` | The load track's bytes: per step the loaded and unloaded chunks as a list or a bitmap over their box, whichever is smaller (a whole window in a bit a chunk), then the window's moves | `write_track`, `read_track` (crate-private) |
| `command/codec/kinds.rs` | One command's binary fields, by kind (retired kind numbers are never reused) | crate-private `write_command`, `read_command`, `write_day`, `read_day` |
| `command/codec/restore.rs` | A `Restore`'s binary fields (brick patches with their structure page and wear, chunk, object, placement and foliage patches) | crate-private `write_restore`, `read_restore` |
| `command/custom.rs` | Game-defined commands | `CommandHandler` (`name`, `apply`), `CustomCommand { kind, payload }`, `CommandRegistry` (`register`, `command`, `id_of`, `table`, `version`, `close`, `map_recorded`), `CommandRegistryError`, `Payload`, `PayloadReader` |
| `command/gust.rs` | `CommandKind::Gust`: a local wind emitter through the command path, deterministic ids; named gust presets | `GustCommand { kind, centre, radius, strength, attack, hold, release }`, `GustKind`, `GustPreset` (`blast`, `command`), `GustRegistry`, `GUST_ID_BASE`; crate-private `World::apply_gust` |
| `console/mod.rs` | Console commands (`/time set noon`): the registry over a client context, the parser, help, tab completion, adopting commands across contexts | `Console<C>` (`register`, `adopt`, `prepare`, `run`, `complete`, `hint`, `help`, `names`), `CommandSpec` (`form`, `usage`), `Prepared`, `Completion` (`common_prefix`), `ConsoleError`, `RegisterError`, `Handler<C>` |
| `console/args.rs` | Typed arguments and parsed values; `~` relative coordinates | `Arg` (`literal`, `int`, `float`, `bool`, `word`, `text`, `choice`, `coords`, `optional`), `ArgKind`, `Args` (`int`, `float`, `str`, `bool`, `coords`, `has`, `form`), `Value`, `Coord`, `Coords::resolve` |
| `console/parse.rs` | Words of a line (quotes), matching a form, suggestions at a word | crate-private `tokenize`, `match_form`, `suggest_at` |
| `console/world.rs` | The world built-ins `/time`, `/weather` and `/fill`, issued as `SetTime`, `SetDayLength`, `SetWeather` and `Edit` commands | `ConsoleWorld` (`world`, `origin`, `resume_day_length`), `register_world_commands`, `MAX_FILL_M3` |
| `command/tests.rs` | Command tests | see §5 |
| `history/tests.rs` | History tests | see §5 |
| `raycast.rs` | CPU hierarchical DDA, twin of `trace.wgsl`: the ray, hit and skip types, the shared DDA helpers | `Ray`, `Hit`, `TraceResult` (`transmission`), `Transmission` (`translucent_t`, `optical_depth`, `transmittance`), `TraceSkips` (`DEFAULT`: boxes; `NONE`; `translucent`, `THROUGH`); consts `MAX_LEVEL_SWITCHES=16`, `MAX_CHUNK_STEPS=96`, `MAX_BRICK_STEPS=24`, `MAX_VOXEL_STEPS=24`, `MAX_TOTAL_ITERATIONS=4096`, `LEVEL_SWITCH_EPS_VOXELS=1e-3`, `MIN_DIR_COMPONENT=1e-20` |
| `raycast/levels.rs` | The level loop (split from `raycast.rs`): the trace entry points, the coarser-level fallback over unloaded chunks, the level by distance | `World::raycast`, `trace`, `trace_from_level`, `trace_through`, `trace_skipping`, `trace_with_distances`, `raycast_with_distances` (per-level distances as rendered), `raycast_shown` (with the frame's sway; `TraceSkips::sway`), `trace_world`, `sample_level`; private `select_level_rel` (the twin of `trace.wgsl`'s `select_level`) |
| `raycast/walk.rs` | The three walks of one level (split from `raycast.rs`): chunk walk with unloaded runs and Chebyshev jumps, brick walk clipped to the tight brick box, voxel walk |
| `raycast/cross.rs` | Crossing translucent cells at the level loop: record the cell (a uniform chunk or brick, else the run of one material's voxels in a pool brick), restart the level walk past it | crate-private `World::cross_level`, `translucent_cell_exit`; `MAX_RAY_CROSSINGS`, `CROSS_RESUME`, `RUN_STEPS` (in `raycast.rs`) | crate-private `World::trace_level`, `trace_chunk` (used by object tracing), `trace_chunk_in_box`, `trace_brick`, `jump_empty_cube`, `uniform_cell_hit`, `LevelTrace` |
| `raycast/foliage.rs` | The CPU twin of the swayed mirror: the brick and voxel walks of levels 0-1 with each cell of a pool brick read as `World::swayed_voxel` shows it (fresh field: the GPU's is held) | crate-private `World::trace_chunk_foliage`, `trace_brick_foliage`; used by `TraceSkips::sway` |
| `raycast/tests_iso.rs` | with cubic windows the level a point is read from depends on its distance from the camera alone | see §5 |
| `raycast/tests_margin.rs` | a world with a simulation margin traces like one whose window is the traced box, whatever the margin holds | see §5 |
| `raycast/tests_sway.rs` | The sway walk against a brute-force stepper over `swayed_voxel` on a two-level meadow with blades and a tree; boxes on and off; off is the plain walk | see §5 |
| `sway.rs`, `sway/params.rs`, `sway/gusts.rs`, `sway/ground.rs`, `sway/noise.rs`, `sway/settings.rs`, `sway/tests.rs` | Foliage sway (every class swings, far grass shimmers: grass motion pass; level 1's own gain, jitter and profile): the integer per-frame inputs, the displacement per class from one amplitude and one ground per brick column, the ground scan, the definition of a swayed voxel, the content settings | `SwayEmitter` (32 B, `gusts.rs`: the four strongest emitters bend the foliage; `MAX_SWAY_EMITTERS`, `GUST_*`), `SwayParams` (352 B, WGSL `SwayUniform`, in `params.rs`; `new`, `OFF`, `is_on`, `amplitudes`, `swing_osc`, `displacement`, `flutter`, `flutter_axis`), `SwaySettings` / `SwayClassSettings` / `SwayCurve` (`sway.toml`: `from_toml`, `to_toml`, `default_toml`), `SwayClass` (`Blade`, `Tree`, `Flutter`, `FlutterB`, `of_flags`, `ALL`), `SwayColumn`, `pack_amplitudes`, `unpack_amplitude`, `hold_amplitudes` (the GPU field's hysteresis), `source_of`, `SOURCE_ORDER`, `SWAY_LEVELS=2`, `SWAY_FLAGS`, `GROUND_NONE_DEPTH`, `MAX_DISPLACEMENT=7`, `HOLD_Q4=4`; `World::sway_class`, `sway_ground`, `sway_column`, `sway_neighbourhood`, `swayed_voxel`, `swayed_voxel_with`; `noise::{lattice12, smooth12, noise12, octave12}` |
| `raycast/bounds.rs` | Tight brick box of a chunk | `BrickBox` (`of_mask`, `contains`, `FULL`), `pack_brick_box` (WGSL twin `unpack_box_lo/hi`) |
| `raycast/distance.rs` | Per-level chunk distance fields for the Chebyshev jumps: exact dilation over window coordinates (the rows not yet covered), cached by occupancy, rows reread only where slots changed, an emptying change kept as a lower bound | `LevelDistances` (`at`, `rebuild`, `update`, `update_slots`, `top_occupied_row`), `ChunkDistances` (`build`, `rebuild`, `level`), `WindowSlots` (`new`, `dims`, `slot`, `for_each`), `chunk_distance_field`, `distance_field_of`, `Scratch`, `MAX_CHUNK_DISTANCE=255` |
| `raycast/distance/bound.rs` | Lower-bound steps of a level's distance field: a window step shifts the old field, cut by the band the old window did not trace (its occupancy projected to a 2D field per stepped axis); `refine` makes it exact, one level a frame | `LevelDistances::{is_exact, refine, shift}` |
| `raycast/tests_translucent.rs` | Tracing through water and glass against a stepper, uniform water crossed whole, exact skips with the flag, liquids not solid | see §5 |
| `raycast/tests.rs` | Raycast vs brute-force stepper; exact skips vs the plain walk | see §5 |
| `materials.rs` | The material registry: 256 GPU palette entries plus destruction physics (toughness included); ids are the pack's (`materials.toml` order); the engine exports only `AIR`; the translucent class | `MaterialRegistry` (`register(name, GpuMaterial, MaterialPhysics)`, `register_look`, `physics`, `set_toughness`, `look`, `translucent_set`), `Look` (`translucent`), `GpuMaterial` (80 B: `tint`, `ior`, `absorption`, `reflectance`, `is_translucent`, `extinction`, `with_translucency`), `reflectance_of_ior`, `TINT_THICKNESS_M`, `TINT_FLOOR`, `AIR`, `first_solid`, `first_liquid`, `id_of`, `FLAG_*` (`FLAG_TRANSLUCENT`) |
| `materials/look.rs` | The palette's look side, split from `materials.rs` (re-exported there, paths unchanged): the `FLAG_*` bits, `GpuMaterial` (WGSL twin), `Look`, `srgb_to_linear` | `GpuMaterial`, `Look`, `FLAG_*`, `TINT_THICKNESS_M`, `TINT_FLOOR`, `reflectance_of_ior`, `srgb_to_linear` |
| `materials/data.rs` | The table as TOML data: id order, names, unknown fields refused | `MaterialRegistry::from_toml`, `MaterialFileError` |
| `materials/tests.rs` | Registry tests incl. the golden test against `crates/lithium-content/pack/materials.toml` | see §5 |
| `destruct/mod.rs` | Destruction entry points: the command, jobs, plans | `DestroyCommand` (`serial`, `with_serial`, `reach_m`, `brick_box`, `search_box`, `uses_coarse`), `DestroyJob` (`run`), `DestroyScratch`, `DestroyPlan` (`writes`, `wear`, `removed`, `debris`, `report`, `prepared`), `DestroyReport` (13b counts, `plan_ms`), `BrickWrites`, `World::destroy_job`, `destroy_plan_current`, `MAX_REACH_M`, `SEARCH_MARGIN_VOX` |
| `destruct/material.rs` | Per-material physics (CPU only) | `MaterialPhysics` (builders `solid`, `with_halo`, `with_feel`, `granular`, `with_grain`, `with_chunks`, `with_repose`, `foliage`, `liquid`, `with_fracture`, `as_mortar`), `DebrisMode`, `Grain`, `ToolClass`, `VOXEL_M` |
| `destruct/tool.rs` | Tool presets as data and the integer block a command carries (none built in: a pack's `tools.toml` names them) | `ToolPreset` (`params`, `command`), `ToolRegistry` (`empty`, `register`, `get`, `at`), `ToolParams`, `BrokenAs` (particles: what a digging tool breaks is removed and chipped; chunks: rigid rubble), `TOOL_ONE`, `quantise_dir` |
| `destruct/tools_file.rs` | `tools.toml`: `[[tool]]` presets and `[[gust]]`s | `tools_from_toml` (with `broken`), `torch_from_toml`, `carry_from_toml` (`[carry]`), `ToolFileError` |
| `destruct/fixed.rs` | Q10/Q16 fixed point; deterministic `ln`, `exp`, `pow`, `isqrt` | `Q10`, `MAX_FORCE`, `MAX_FORCE_Q10` |
| `destruct/tables.rs` | Per-event lookup tables: kinds, thresholds, costs per material and direction, decay, anisotropy, confinement, falloff | `FillTables` (`cost`, `transfer`, `mult`, `falloff`), `DIRS`, `DIR_CLASS`, `ELL_Q16`, `KIND_*` |
| `destruct/region.rs` | The level 0 bricks an event reads, copied (a destroy job, compared with the world before applying) or borrowed from the world (a burn-out settle) | `Region<'w>` (`capture`, `view_around`, `matches`, `material`, `solid_counts`; structure pages: `colour`, `structure_at`) |
| `destruct/grain.rs` | Grain axis per brick from the structure tensor, snapped to 13 axes; stored axes first (`voxel_axis`, `stored_axis`, `inferred`) | `GrainCache`, `AXES`, `snap` |
| `destruct/queue.rs` | Dial bucket queue with a two-level bitmap | `BucketQueue` |
| `destruct/fill.rs` | The exact fine fill and the per-voxel decision | `FillScratch`, `decide`, `Outcome`, `MAX_FINE_POPS` |
| `destruct/coarse.rs` | Monotone DP lower bound, interior bricks, seeding the fine fill | `CoarseScratch`, `COARSE_MIN_REACH_M` |
| `destruct/apply.rs` | Plan building and the checked write; debris objects made under the command's serials | `World::plan_destroy`, `World::allocate_object_serials`, crate-private `apply_destroy` |
| `destruct/wear.rs` | All damage is wear: points per voxel, the three stages every material shows, its fades a stage at a time, the store rule that drops it, the parked wear of a loaded save until its chunk streams in | `WearLayer` (`World::wear`), `WearEntry`, `World::step_wear`, `World::wear_of`, `World::install_wear`, `WEAR_STAGES`, `wear_stage`, `faded`, `fade_due`, `WearStats` |
| `destruct/wear_gpu.rs` | The wear's GPU copy: the `wear` attribute layer of each worn voxel's share of its toughness plus the chip bit, for the crack and chip shading (`material.wgsl` `wear_albedo`) | `WEAR_LAYER`, `WEAR_SPECKLE`, `wear_share`, `wear_value`, `World::wear_gpu_layer`; crate-private `World::mirror_wear` |
| `destruct/post.rs` | everything after the fill, in order (outcomes, connectivity, support pass, fates, chunks, throw, settle, second connectivity, hanging foliage, writes); the plan's remnants (standing foliage needs support from below) | `PostScratch`, `MAX_PLAN_REMNANTS`, `MAX_PLAN_CHIPS` (a particles tool's chip sample, `DestroyPlan::chips`), crate-private `build_plan`, `clear_hanging_foliage`, `global_remnants` |
| `destruct/settle.rs` | The burn-out settle: `CommandKind::Settle`, the connectivity search around burnt-out voxels without a fill | `SettleCommand` (`new`, `is_valid`), `MAX_SETTLE_SEEDS`; crate-private `World::apply_settle`, `settle_plan` |
| `destruct/connect.rs` | Which pieces an event cut loose: 6-connected searches with anchors | crate-private `ConnectScratch`, `Component`; `MAX_COMPONENT_VOXELS` |
| `destruct/mask.rs` | 512-bit brick masks: flood, dilation, faces, iteration | `Mask`, `FACES`, `flood`, `grow`, `across`, `on_face`, `indices` |
| `destruct/debris.rs` | Fates of pieces, brittle chunks (Rosin-Rammler, Voronoi), throw | `DebrisPiece`, `DebrisKind`, `MAX_DEBRIS_OBJECTS`, `ORPHAN_VOXELS`, `SHARD_VOXELS`, `THROW_IMPULSE`, `MAX_THROW`; crate-private `classify`, `chunks`, `draw_sizes`, `throw_of` |
| `destruct/fracture.rs` | Voronoi fracture cells for brittle rock: jittered integer grid, cell walls, a per-storage-brick cache | `CellCache` (`prepare`, `at`), `cell_at`, `cell_voxels`, `CellHit` |
| `destruct/split.rs` | Loose components split into pieces: mortar out as remnants, one-colour regions, fracture cells; fracture rubble chunks | crate-private `split_piece`, `fracture_chunks` |
| `destruct/prepare.rs` | Debris objects packed and measured by the job | `PreparedObject`; crate-private `prepare_debris` |
| `destruct/granular.rs` | Granular settle: drop and integer slope relaxation | crate-private `SettleScratch`; `DROP_DEPTH`, `MAX_SETTLE_MOVES`, `MAX_SETTLE_MARGIN` |
| `destruct/load/mod.rs` | Structural load per piece: `CommandKind::CheckLoad`, the plan (failing pieces outermost first as objects at rest, loose mortar as remnants) and its apply; the sim's checks after rule writes (`World::load_checks_near`, `removes_support`, `write_removes_support`, `brick_writes_remove_support`) and the preview's forecast (`forecast_load`) | `LoadCheck` (`spanning`, `is_valid`), `LoadPlan`, `World::load_check_for`, `World::plan_load`, `MAX_LOAD_BRICKS`, `MAX_LOAD_PIECES`, `MAX_LOAD_CHECK_BRICKS`; crate-private `Limits`, `apply_check_load`, `apply_load_plan` |
| `destruct/load/graph.rs` | The seam graph from bit masks per storage brick: the brick flood, per-colour components joined across faces, piece numbering, `kind`, `piece_voxels`; a brick's structure test eight voxels at a time | crate-private `Graph`, `Kind`, `PieceInfo`, `holds`, `may_hold_mortar` |
| `destruct/load/graph/seek.rs` | Where a load check looks: the storage bricks near a structure page (by a grid over many keys), the bricks that seed the graph, whether any does | crate-private `near_page`, `retain_near_pages`, `seed_bricks`, `any_seed` |
| `destruct/load/source.rs` | What the seam graph reads: the world, or the world under a placement's overlay (the preview's dry run) | crate-private `Source`, `Overlay` |
| `destruct/load/graph/link.rs` | Edges (axis lines through at most two joint voxels; vertical is resting) and grounding by mask shifts | `Graph::link` |
| `destruct/load/check.rs` | Supported pieces, sector hops (bucket queue), cantilever and span verdicts, take-out rounds | `failing` |
| `destruct/load/tests.rs`, `tests_graph.rs` | Cantilever, wall, bridge, pillar removal, undo, threads, replay, no pieces; the mask graph against a voxel-by-voxel reference | see §5 |
| `destruct/load/tests_sim.rs`, `tests_preview.rs`, `destruct/tests_grain.rs`, `attr/structure/tests_rewrite.rs` | sim check clustering, the preview's forecast, stored grain, material rewrites | |
| `destruct/props.rs` | Per-material tables of the post-fill steps (supports, foliage, debris, density, chunks, span losses, settle rises) | `PostTables`, `SETTLE_REACH` |
| `destruct/work.rs` | The event's working copy of the region (copy on write per brick) | crate-private `Work` |
| `destruct/aim.rs` | Where a tool's force starts (fix) | `World::destroy_aim` |
| `destruct/tests.rs`, `tests_world.rs`, `tests_debris.rs`, `tests_pieces.rs`, `tests_brute.rs`, `tests_many.rs` | Fill vs brute force, world-level destruction, connectivity, settle and support vs brute force, debris objects end to end, many debris objects (threshold, caps in key order, stamps per step, 1 and N threads) | see §5 |
| `stats.rs` | Memory and occupancy statistics | `LevelStats`, `World::level_stats`, `pool_bytes`, `MIB` |
| `save.rs` | Save files, one format (`SAVE_VERSION`; no compatibility reads): format docs, header, writing; only edited state is written (deltas, objects, the simulation's pending work, the wind settings that differ from the defaults) | `World::save`, `World::save_with(path, meta, identity, sim)`, `SaveMeta`, `SaveStats`, `SaveError` (`Identity`, `MissingName`), `SAVE_VERSION`; crate-private `Reader`, `Writer`, `read_bricks`, `write_header` |
| `save/deltas.rs` | the level 0 record (coordinate, base, touched mask, each brick's form and voxels, content hash, kind, mixed count) | crate-private `write_delta`, `read_delta`, `MIN_DELTA_RECORD_BYTES` |
| `save/load.rs` | Two-phase loading: read and check everything (materials remapped by name; deltas as they are; only `SAVE_VERSION` accepted), then install (clock, serial counter, log position, journal, records) | `World::read_save` (no world change), `World::apply_save`, `World::load_edits`, `World::load`, `LoadedSave` (`identity`, `check_identity`, `map_rules`, `sim`, `step`) |
| `save/bytes.rs` | Saves in memory (networking joins): the file's bytes, read with the layout check `Exact` (files) or `Content` (only the objects must fit) | `World::save_to_bytes`, `World::read_save_bytes`, `SaveLayout` |
| `save/columns.rs` | The v2 core's columns in a save (water core, with each face's open area and width): tiles with their bands, spans, faces and dry count, the body links, the solver's carried counters | `ColumnRecord`, `ColumnTile`, `SpanRecord`, `FaceRecord`, `ColumnLink` |
| `save/sim.rs` | Identity, name tables, the wind (changed settings only), the sea (`World::sea` by name), the change journal and simulation records in saves | `SaveIdentity`, `SimSave`, `SimSaved`; crate-private writers and readers |
| `save/water.rs` | The water's record in a save's simulation header: the core's bodies (no volume: format 45), the still water per chunk (`StillRecord`: the bodies' volumes and the water no body holds, as pieces), fall streams, objects in the water, columns, bakes (`save/bake.rs`), parked water and the absorbed budget | `WaterRecord`, `BodyRecord`, `StillRecord`, `StreamRecord`; crate-private `write_water`, `read_water` |
| `save/bake.rs` | The v2 water core's frozen still water in a save: every bake's id, step, tiles and bodies (the frozen tiles are in the columns' record) | `BakeRecord`; crate-private `write_bakes`, `read_bakes` |
| `save/structure.rs` | Structure pages in level 0 chunk records and object records (recordings' object records), checked on load | crate-private `write_structure`, `read_structure`, `read_object_structure` |
| `save/tests.rs` | Save tests: round trip, identity, byte-identical saves, a restored chunk not written, only the current version read | see §5 |
| `save/objects.rs` | The objects section of a save, with serials and still and rest steps | crate-private `write_objects`, `read_objects`, `install` |
| `save/warm.rs` | The contact warm starts of a save: `World::contact_warm` in key order | crate-private `write_warm`, `read_warm` |
| `save/wear.rs` | The wear of a save (format 46): every worn voxel, loaded then parked, in key order | crate-private `write_wear`, `read_wear` |
| `serial.rs` | Object serial counters: the authority's range and the applied range (`APPLIED_SERIAL_BASE`, 2^48) that load checks and settles take from while they apply, so replays and peers name them alike; saved from format 19 | `SerialCounter`, `APPLIED_SERIAL_BASE`, `is_applied`; `ObjectSet::applied_serial` |
| `object.rs` | Dynamic voxel objects: one chunk's brick table plus a transform | `VoxelObject`, `ObjectState`, `ObjectShape`, `ObjectId`, `ObjectSet`, `solid_sphere`, `pack_dense`, `MAX_OBJECTS=4096`, `OBJECT_GRID=64`, `MAX_SURFACE_SAMPLES=256` |
| `object/cut.rs` | Moving voxels between world and objects, with their structure bytes | `World::object_from_voxels` (13b: any voxel set), `object_from_structured_voxels`, `object_from_region`, `cut_to_object`, `stamp_object` |
| `object/structure.rs` | objects' structure pages (by object brick key, across chunks) and the stamp's grain turn | `grain_turn_table`, `turn_byte`, `World::structure_of`; crate-private `page_byte`, `object_pages`, `pages_from_bytes`, `World::drop_taken_structure` |
| `object/store.rs` | Objects in the world's pools, every chunk of a large one; impulses | `World::add_object`, `pack_object`, `remove_object`, `clear_objects`, `object_voxel`, `apply_impulse` |
| `object/far.rs` | objects parked outside the loaded level 0 window, by serial; park, restore (centre in the window, or every chunk loaded), lookups by serial over live and parked objects | `FarObjects` (`len`, `contains`, `get`, `iter`), `FarObject`, `World::far_objects`, `has_object`, `delete_object`, `pack_object_by_serial`; crate-private `park_object`, `restore_far_objects`, `in_level0_window` |
| `object/trace.rs` | CPU object tracing over the object broad phase | `World::trace_objects`, `World::hit_normal` |
| `object/cull.rs` (+ `cull_tests.rs`, `cull_trace_tests.rs`) | The object broad phase for rays: a uniform grid over object boxes whose cells list the objects in them (compressed rows), walked so each object is tested once; the GPU mirror uploads its words | `CullGrid` (`build`, `walk`, `words`, `cell`), `CULL_MAX_CELLS`, `CULL_ITEMS_PER_OBJECT`, `CULL_PAD_CELLS`, `CULL_SKIP_CELLS` |
| `object/cull_cache.rs` | The CPU tracer's grid over the world's objects, built by the first trace after they change (generation) | crate-private `ObjectCull`, `ObjectCullCache` |
| `object/physics.rs` | Deterministic rigid-body physics, one world clock step at a time: bodies in serial order, world and object-object contacts solved together, warm-started; physics runs in the loaded level 0 window (`physics/distance.rs`): outside it an object is frozen; only awake objects below `fall_limit_y` are deleted | `ObjectPhysics` (`step`, `proposals`), `Proposal { Stamp, Despawn }`, `PhysicsSettings` (`stamp_after` in steps, `warm_start`, `sleep_after`), `PhysicsReport`, `PHYSICS_DT`, `DEFAULT_WARM_START`, `DEFAULT_SLEEP_STEPS` |
| `object/physics/body.rs` | The per-step copy of an object (state, world inertia, world box, role: dynamic or static) | crate-private `Body`, `Role`, `WORLD` |
| `object/physics/broad.rs` | The broad phase: a hashed 1 m grid over the body boxes, counting-sorted, built lazily and kept while no box changed; neighbour and point queries | crate-private `BroadPhase` (`ensure`, `neighbours`, `overlapping`, `near_point`) |
| `object/physics/contacts.rs` | Surface samples against level 0 voxels and against other objects' grids; the exit-direction rule; exact box pairs; support | crate-private `Colliders` (`region_may_collide`, `solid_box`), `Contact`, `ContactKey`, `world_contacts`, `grid_contacts`, `box_pair_contacts`, `supported_by_world`, `supported_by_body` |
| `object/physics/box_box.rs` | Two solid boxes: separating axes over 15 axes, reference face clipped against the incident face, edge-edge point | crate-private `BoxShape`, `collide`, `Manifold` |
| `object/physics/reduce.rs` | A body's world contacts reduced per axis normal to the patch's four extremes along its own axes | crate-private `reduce_axis_contacts` |
| `object/physics/voxels.rs` | Level 0 reads remembering the last chunk | crate-private `Level0` |
| `object/physics/distance.rs` | Where physics runs: an object's chunks (the rotated box grown by `MARGIN_M` and a step's travel, plus the centre's chunk), inside when all are loaded in the level 0 window, parking tests; without a chunk base a chunk not loaded is past the world's edge and the centre decides | crate-private `Chunks`, `Bounds`, `object_chunks`, `body_chunks`, `all`, `inside`, `parked_inside`, `MARGIN_M` |
| `object/physics/narrow.rs` | The contact search and the struck-sleeper test on rayon, runs of bodies joined in order | crate-private `Narrow` (`find_contacts`, `find_struck`), `Scene` |
| `object/physics/islands.rs` | Contact islands (union-find), batches with their own solver bodies, solved by `rayon::join` halves | crate-private `Islands::solve` |
| `object/physics/solver.rs` | Two-body sequential impulses over a batch's contacts with compact solver bodies, the warm-start cache (world state since: `World::contact_warm`, saved and hashed), the push-out | crate-private `SolverBody`, `WarmCache`, `WarmStart`, `prepare`, `iterate`, `push_out` |
| `object/physics/profile.rs` | Time per step phase and contact counts, recorded with the bench-only `bench-objects` feature | `StepProfile`, `PHASES`; `ObjectPhysics::profile` |
| `object/physics/edit_tests.rs`, `box_box_tests.rs` | Terrain edits and sleepers, repeatability (two runs; 1 and 4 threads); the box-box test | see §5 |
| `examples/rubble_blast/` (lithium-core) | One explosive event frees 1,000 masonry bricks per block as real debris; session steps with sleeping and stamping, plan/apply/step/stamp times | `cargo run --release -p lithium-core --example rubble_blast -- <bricks> [threads] [seconds] [throw\|drop]` |
| `examples/brick_wall/` (lithium-core) | A blasted brick wall: step timing and resting quality (`bench-objects` feature) | `cargo run --release -p lithium-core --features bench-objects --example brick_wall -- <bricks> [threads]` |
| `examples/castle_load/` (lithium-core) | Piece load check on a large castle-like structure: `World::plan_load` time, then a placement and a blast with their checks | `cargo run --release -p lithium-core --example castle_load -- [units] [courses] [rings]` |
| `object/physics/tests.rs` | Warm-start jitter table, stacks, object-object contacts, slot independence, waking, parking far objects | see §5 |
| `object/physics/tests/waves.rs` | Objects on the sea's waves: a float rides the swell and is carried by it, and without the push only rides; a flat sea changes nothing to the bit | `a_float_rides_the_swells_and_is_carried_by_them`, `a_flat_sea_changes_nothing` |
| `object/physics_tests.rs` | Physics retire and freeze tests, a replay freezing with the load track | see §5 |
| `object/tests.rs` | Object tests | see §5 |
| `testutil.rs`, `testutil/palette.toml`, `testutil/palette_tail.toml`, `testutil/tools.toml` | Test support, public behind the feature `testutil` (every crate's dev-dependency): the engine test palette worlds are built from (`PALETTE_TOML`, 71 generic materials at fixed ids, frozen because test tables extend it, then `PALETTE_TAIL_TOML`, the example pack's ids 71-72: crystal, brick); the default pack's table and file reader; the test break tools: the fixture's pickaxe and shovel `tools::dig` (`testutil/tools.toml`, the example pack's values) and `tools::blast` and `tools::bore`; the crate's `#[cfg(test)]` SplitMix64 `Rng` | `palette`, `world`, `id`, `mat::STONE`.., `tools::{dig, pickaxe, blast, bore, registry}`; ; `Rng::next_u64`, `f32`, `range`, `vec3`, `unit`, `below` |

### 2.2 lithium-gen (`crates/lithium-gen/src/`)

| File | Responsibility | Key items |
|---|---|---|
| `lib.rs` | Generator trait, worker entry points, generator version, the reference seed, prelude | `ChunkGenerator::generate(lod, coord, out) -> ChunkKind`, `ChunkKind`, `generate_packed`, `generate_packed_into`, `GENERATOR_VERSION`, `REFERENCE_SEED=1` |
| `base.rs` | a generator as the world's chunk base (the chunks edited level 0 chunks are stored against; any level for a main-thread derivation) | `GeneratedBase` (`ChunkBase`) |
| `pipeline.rs`, `pipeline_tests.rs` | The generator as an ordered list of stages: four phases per chunk, fast paths, point queries, per-stage timing | `GeneratorPipeline` (`new`, `from_config`, `from_toml`, `with_seed`, `insert`, `insert_after`, `remove`, `replace`, `stable_hash`, `surface_at`, `height_at`, `water_at`, `columns_at`, `generate_box`, `generate_timed`), `GeneratorStage`, `StageCx` (`carves`, `carve_depth`, `fast_path`, `require_fill`, `scratch`), `StageTimes` |
| `testutil.rs`, `../testdata/world_*.toml` | The engine test world (feature `testutil`): every built-in stage kind on the engine test palette plus eight generic materials; `tuning_pipeline` for the ignored tuning aids (the test world, or the pack in `$LITHIUM_TEST_PACK`); `pack_*` helpers for the default pack | `world_materials`, `world_config`, `world_pipeline`, `world_biomes`, `world_generator_toml`, `tuning_pipeline`, `tuning_materials`, `pack_*` |
| `registry.rs` | Stage kinds a `generator.toml` may name, `generator.toml` parsing, the catalogue of every kind | `GeneratorRegistry` (`register`, `register_with_defaults`, `catalog`, `parse`), `GenError`, `MaterialName`, `resolve_material` (stage material names to ids) |
| `catalog.rs` | every stage kind's parameters (key, type, unit, default, range) from the stages' `serde` configs, and validation naming the stage, key and range | `StageInfo`, `ParamInfo`, `ParamType`, `RANGES`, `builtin_stages`, `builtin_defaults`, `params_of`, `validate_table`, `StageConfig::validate` |
| `preview.rs` | previews without voxels: a level's chunk column of columns (ground, water, surface material, biome, slope, the stages' layers); the pipeline cut after a stage | `PreviewTile`, `PreviewLayers`, `GeneratorPipeline::preview_tile`, `through` |
| `hash.rs` | Value noise for placement; re-exports the integer hashes from `lithium_core::hash` | `value2`; re-exported `hash_u32`, `hash2`, `hash3`, `unit`, `next` |
| `math/mod.rs`, `math/noise.rs` | Bit-exact `sin`/`cos` (pure-Rust `libm`); the noise library (generation-math §2): gradient 2D/3D, fBm, ridged, curl, Worley points, pinned values | `sin`, `cos`; `noise::{gradient2, gradient3, fbm2, ridged2, curl2, worley_point, Octaves}` |
| `builder.rs` | 64^3 byte scratch (index `x + y*64 + z*4096`) and packing | `ChunkBuilder`, `set_if_air`, `pack_into` |
| `terrain/mod.rs` | What the built-in stages share; placement salts; forest and shrub densities | `Terrain { world_seed, seed, fields, strata, biomes, trees, collapse, water, tree_cache }`, `forest_at`, `shrubs_at` |
| `terrain/config.rs` | The serde form of built-in stages | `TerrainConfig` (`new`, `set`, `build`, `stable_hash`), `StageConfig` (`Relief`, `Strata`, `Biomes`, `Caves`, `Ores`, `Grotto`, `Formations`, `Islands`, `Collapse`, `Flora`, `Props`, `Trees`, `Water`, `Scatter`, `Structures`), `CaveConfig { max_lod, max_depth_cm }`, `FloraConfig { coarse_hide_permille }`, `PropsConfig`, `ScatterConfig` |
| `terrain/relief/{mod,config,cuts,detail,coast}.rs` | The relief (generation §3): continents, hills (the region layer's when the biomes have one, levelled under plains), ridged mountains, valleys, plateaus, terraces, the optional spawn meadow and its noise origin; crags, canyons, gorges and chasms (`cuts.rs`); T0 the erosion field scaling mountains and hills by profile, the ridge fold; T4 sea cliffs by erosion and fjords along the valleys at such coasts (`coast.rs`, `sea_cliffs`, `[stage.fjords]`); generator 30's terrain detail (`detail.rs`, `[stage.detail]`: a warped billowed-to-ridged fBm by slope, mountain, erosion and biome, gullies down the fall line, outcrops; the slope on a memoised 8 m lattice) | `ReliefConfig` (`DEFAULT`, `max_height_m`, `check`; `erosion_*`, `scars`, `sea_cliffs`, `fjords`, `detail`), `FjordConfig`, `DetailConfig`, `Detail` (`at`), `DetailInput`, `Relief` (`height`, `sample`, `sample_with`, `frame_height`, `spawn_weight`, `erosion_field`, `fold`), `ReliefSample` (`erosion`, `fold`, `fjord`), `ErosionField`, `Hills` |
| `terrain/scars.rs`, `scar_props.rs`, `tests_scar.rs` | The Scar (`generation.md` §3): crater sites per cell, their level (per-thread memo), the bowl, ejecta ring and blast field pressed into `Fields::height`, the scar influence; fallen trunks with root plates and thrown boulders for the props stage | `ScarConfig`, `Scars` (`at`, `shape`, `near`), `ScarSample` (`influence`, `centre`, `radius`, `q`, `level`, `outward`); `ScarPropsParams`, `root_plate` |
| `terrain/tepuis.rs`, `tests_tepui.rs` | Tepuis (`generation.md` §3): sites per cell in host biomes, clear of craters, their level (per-thread memo), the warped and fluted outline, the wall profile and top micro relief in `Fields::height`, the top influence that picks the top biome | `TepuiConfig`, `TepuiParams` (`of`, `reach`), `Tepuis` (`at`, `shape`, `near`, `hosts`), `TepuiSample`, `TepuiEnv` |
| `terrain/surface_rules.rs` | Per-biome ordered surface rules (generation §5): slope, altitude, scar, erosion, fold, noise band, Worley cracks, near water -> top voxel, layer, blades | `SurfaceRuleConfig`, `SurfaceRule` (`resolve`, `holds`), `RuleInput`, `first` |
| `math/profile.rs` | Profile splines: content points through which a monotone cubic runs | `ProfilePoints` (serde, `Copy`), `Profile` (`of`, `at`, `min`, `max`) |
| `terrain/strata.rs` | Surface materials by height and slope, hashed rock bands on cliffs, karst (generation §4) | `StrataConfig`, `StrataParams` (`classify`, `band`, `warp_at`; the roles `rock`, `soil`, `subsoil`, `beach`, `scree` and `is_soil`..., `bare`), `ground` |
| `terrain/biomes.rs`, `biomes/mix.rs`, `biomes/coast_columns.rs`, `stages/biomes.rs` | Biomes (generation §5): climate (temperature with lapse, moisture, weirdness, T0 erosion ranges, the scar biome by the crater mask, the tepuis' top biome by their mask, T5 the coastal column fields' biome by theirs, `biomes/coast_columns.rs`), nearest two biomes blended, per-column dither (the default pack's 16 biomes are `generator.toml` data); the stage that sets each column's biome, ground, bands, patches, flora, surface rules and lava | `BiomesConfig` (`scar_biome`, `tepuis`, `coast_columns`), `CoastColumnsConfig`, `CoastColumns`, `BiomeConfig` (`bands`, `patch_ground`, `slope_ground`, `landform`, `erosion_permille`, `surface_rules`), `BiomeGrass` (`bare_floor_permille`, reeds), `BiomeTable` (`climate`, `mix`, `shares`, `at`), `Climate`, `Biome`, `BiomeMix`, `column_biome` |
| `terrain/landforms.rs`, `landforms/karst.rs`, `landforms/crevasses.rs`, `landforms/columns.rs`, `landforms/volcano.rs` | Biome-shaped ground inside `Fields::height`: dunes, mesas, volcano cones with lava craters and pools, the riverlands' flats and channels, T7's playa (a sunken, levelled floor with rare buttes; `Landforms::level`, the land's smoothed level on a 96 m lattice); T3's karst towers (`landforms/karst.rs`, `Landforms::tower`); T6's crevasses and ice fields (`landforms/crevasses.rs`, `Shape::fill`, filled in `Fields::landform_height`); T5's basalt columns (`landforms/columns.rs`, hexagons by cube rounding); volcano cones (`landforms/volcano.rs`); the biomes' blended `roughness_permille` for the terrain detail (`Shape::rough`); the shared `LandformConfig` of the region layer | `LandformConfig`, `LandformKind`, `Landforms` (`relief_height`, `relief_sample`, `region_weights`), `Shape` |
| `terrain/regions/{mod,shapes,tests}.rs` | Landform regions (generation §3, maths §3c): a Worley region per 700 m drawing plains, rolling, downs, knolls, mesas or foothills from its biome's weights, blended, on a shared shape warp; the plains' levelling and the regions' level; per-thread site cache; tuning aids `region_layer_report`, `region_layer_cost` | `RegionsConfig`, `Regions` (`weights_at`, `sample`), `RegionWeights`, `LayerSample`, `RegionInput` |
| `terrain/spawn.rs` | The seeded random spawn and its safe-landing search under a caller's ceiling | `GeneratorPipeline::{spawn_point, spawn_start, safe_landing}` |
| `terrain/field.rs`, `field_masks.rs` | Seeded noise fields in metres (patch, bands, grass, forest, species, wind, caves); `Fields::height` (relief, landforms, the terrain detail, tepuis, craters), `Fields::water_ground` (the same without the detail: what lakes and rivers are laid out on) and the crater and tepui masks (`field_masks.rs`: `scar_at`, `scar_influence`, `scars_near`, `tepui_at`, `tepui_influence`, `tepuis_near`; `relief_sample`: the relief under the landforms) | `Fields`, `feature_seed`, `smoothstep`, `cave`, `cave_region`, `Strata` |
| `terrain/columns.rs`, `height_cache.rs`, `box_cache.rs` | Per-column data on a globally aligned 4-voxel grid, bilinear; heights shared by a window column's chunks; the water, structures, props and plant cells of a column's x-z box shared by its rows | `ColumnGrid`, `Column`, `FloraFields`, `GRID=4`, `MARGIN=3`; `HeightCache`; `BoxCache`, `box_key` |
| `terrain/caves.rs`, `deep_caves.rs` | 3D cave field on a 4-voxel grid, trilinear, its slow modifiers (tunnel width, cheese chambers) on a 16-voxel lattice; per-column roof, fade and water cap (`CaveColumn`: entrances on cliffs and in entrance regions, never beside water); deep floors and shafts (`[[stage.layer]]`) with their own regions, lava below -90 m; T10 channel floors (dry underground rivers, `channel_width_cm`) | `CaveGrid` (`build`, `sample`, `region`, `build_deep`, `sample_deep`), `CaveSummary`, `CaveColumn` (`of`, `threshold`, `is_open`), `DeepCaves`, `CaveLayerConfig` |
| `terrain/ores.rs`, `grotto.rs`, `stages/underground.rs` | Underground stages: ore veins in a cave's lining; dripstone, crystal clusters, glowcaps and glow moss found along a voxel line (`DeepLine`) | `OresConfig`, `GrottoConfig`, `DeepLine`, `Ores`, `Grotto` |
| `terrain/formations.rs`, `islands.rs`, `stages/landmarks.rs` | Landmark stages after `trees`: spires, hoodoos and arches; floating islands with their own flora | `FormationsConfig`, `FormationConfig`, `IslandsConfig`, `Formations`, `Islands` |
| `terrain/structures/mod.rs`, `stages/structures.rs` | The `structures` stage (generation.md §16): placement sets resolved against layouts and materials; the stage's bounds, ground edit, fill and point query | `StructuresConfig`, `SetConfig`, `StructureSet`, `Layouts`, `builtin_layouts`, `Structures` |
| `terrain/structures/place.rs`, `site.rs` | Jittered-grid starts, site test and floors, exclusion between sets, the per-cell `StructureCache`; the ground probe (relief, sinkholes, lakes, rivers) | `Structure`, `Footprint`, `StructureCache`, `StructureSet::structures_in_box`, `Probe`, `fit` |
| `terrain/structures/layout.rs`, `sockets.rs`, `jigsaw.rs` | The layout API (footprints, members, primitives, loot hooks), pieces joined at sockets, the data `jigsaw` layout | `StructureLayout`, `LayoutCx`, `FloorRule`, `Adapt`, `LootHook`, `assemble`, `Jigsaw`, `JigsawConfig` |
| `terrain/structures/shape.rs`, `decay.rs`, `raster.rs` | Primitives and quarter-turn frames; the decay pipeline (age, skyline, fracture, chipping, material chains, rubble, moss, vines); drawing into a chunk and the columns' ground edit | `Prim`, `Shape`, `Class`, `Xf`, `Decay`, `DecayField`, `plan_rubble`, `fill`, `edit_columns` |
| `terrain/structures/layouts/` | The built-in ruins, one file each | `waystone_ring`, `farmstead`, `broken_bridge`, `shattered_cathedral` |
| `terrain/stages.rs`, `stages/{features,scatter,cave_stage}.rs` | The built-in stages; the strata fill carves the caves inline (karst under the soil); `cave_stage.rs` the `caves` stage | `Relief`, `Flat`, `Strata`, `Caves`, `Collapse`, `Water`, `Flora`, `Props`, `Trees`, `Scatter`, `BuiltinKind`, crate-private `Scratch` |
| `terrain/queries.rs` | What the default stages answer outside chunk generation | `GeneratorPipeline::fields`, `water`, `river_flows`, `sites_in_box`, `island_tops_in_box`, `formations_in_box`, `trees_in_box`, `blade_at` |
| `terrain/water.rs`, `water/cenote.rs`, `water/ice.rs`, `water_tests.rs`, `lake_biomes.rs` | Seas, lakes at the lowest of six points with outlets at the spill point, filled at every level; the biomes' lake chances and sizes (T8 tarns, `LakeBiomes`); T9 cenotes (`Lake::cenote`, `CenoteConfig`); T6 frozen lakes (`Lake::ice`, `WaterGrid::freeze` in `water/ice.rs`) | `WaterConfig`, `WaterMaterials`, `Lake` (`for_cell`, `lip_voxel`, `blocks`), `Outlet`, `lakes_in_box`, `WaterGrid` |
| `terrain/rivers/mod.rs` | Static rivers: flat still water at the level of the sea or lake they meet; the channel, bank and valley of a column (`River::hit`), the presentation flow, the cache | `RiverConfig`, `River`, `RiverHit`, `RiverCache`, `rivers_in_box` |
| `terrain/rivers/course.rs` | A river's course: the source, the look-ahead descent to the sea or a lake, the head where the channel stops cutting deeper, widths and valleys by flow | `build` (crate) |
| `terrain/collapse.rs`, `collapse_tests.rs` | Collapsed caverns: hashed sinkhole sites, pit and rubble per column | `CollapseConfig`, `PitMaterials`, `Site`, `sites_in_box`, `COLLAPSE_CELL` |
| `terrain/flora.rs`, `flora/blade.rs`, `flora/coarse.rs` | Grass blades with a colour ramp, flowers, clover, reeds, the bare forest floor, rocks, mushrooms (levels 0-1; one column's blade in `blade.rs`: its reed, else its grass); levels 2+ colour their turf by the blades over it (`coarse.rs`,: `FloraConfig::coarse_hide_permille`) and levels 2-4 stand reed stalks at the density that keeps a reed bed's cover | `Blade` (`offset`, `voxels`, `material_at`), `FloraMaterials` (the meadow, pebbles, mushrooms by name), `blade_at`, `place`, `MAX_BLADE`, `MAX_LEAN`; private `reed_at`, `grass_at`, `lod1_blade`, `place_coarse`, `place_coarse_reeds` |
| `terrain/raster.rs` | Rasterises analytic shapes at voxel centres in metres | `Raster`, `Blob`, `Limb`, `Cone`, `CanopyErosion` |
| `terrain/props.rs`, `rock.rs`, `deadwood.rs` | Boulders and outcrops with rock bands and moss (one eroded ellipsoid in `rock.rs`), fallen logs and T12 stumps by stand age (rasterised in `deadwood.rs`); the fallen trunks and thrown boulders near craters (`scar_props.rs`) | `Prop`, `PropKind` (`Trunk`, `Stump`), `PropMaterials`, `props_in_box` |
| `terrain/trees/mod.rs`, `trees/fit.rs`, `trees/cache.rs`, `trees/caps.rs` | Trees and shrubs: the stage config, species resolution and pick, a tree per grid cell, rasterising both leaf styles, vines and mushroom domes; the tree cache, box query and per-column query (`trees/cache.rs`); the plant grids' chance caps that turn empty cells away before their ground is sampled (`trees/caps.rs`); T12 species fit (altitude, slope and moisture bands, groves, the waterside strip) and clearings with flowers (`trees/fit.rs`) | `TreesConfig`, `TreeSet` (`resolve`, `with_biomes`, `pick`, `open_ground`, `clearing_flowers`), `Tree` (`grow_species`, `for_cell`, `scaled`, `rasterize`, `vines`, `domes`), `trees_in_box`, `trees_in_column`, `PlantCaps`, `TREE_REACH`, `TREE_MAX_HEIGHT` |
| `terrain/waterside.rs` | T12: whether a point lies within a distance of a lake's bank or a river, the lakes cached by cell | `Terrain::near_water`, `LakeCache` (crate) |
| `terrain/trees/species.rs` | The species table (`[[stage.species]]`; the default pack's 25 species are `generator.toml` data (palms, cacti, giant mushrooms, jungle trees, conifers, fairy trees, ferns, scrub) | `SpeciesConfig`, `Species` (`leaf_material`), `TreeKind` (`palm`, `cactus`, `mushroom`), `LeafStyle`, `LeafShape` (`frond`) |
| `terrain/trees/build.rs` | Growing a skeleton from a hash: broadleaf limbs, branches, twigs, clusters; conifer whorls and sprays; shrubs; palms, cacti and mushrooms; the bush style's blobs | `Tree::grow`, `Rng` |
| `terrain/trees/leaves.rs` | Leaf plates one voxel thick in a 32x32 outline mask, clumps, twigs | `Leaf` (`aabb`, `scaled`), `LeafMask` (`of`, `test`), `Raster::plate`, `clump`, `line` |
| `terrain/tests.rs` | Determinism, border agreement, fast paths, forest floor, speed | see §5 |
| `terrain/tests_caves.rs` | Caves: no cave beside water, entrances open and show at level 1 | see §5 |

### 2.3 lithium-stream (`crates/lithium-stream/`)

| File | Responsibility | Key items |
|---|---|---|
| `src/lib.rs` | Config and stats; re-exports `Streamer` | `StreamerConfig` (`max_in_flight=512`, `max_inserts_per_frame=32`, `max_trivial_inserts_per_frame=1024`, `worker_threads=0`), `StreamerStats` (`fully_loaded`; `restored_total`, `derived_total`, `derive_stale_total`) |
| `src/requests.rs` | Queue of required chunks, nearest ring first: a bit per window slot; a re-key only bounds each level's nearest request, pops sort one (ring, level) group at a time | `priority(camera, lod, coord)`, `RequestQueue` (`new`, `push`, `prepare`, `pop`, `clear`; private `fill_group`), `LevelBits` |
| `src/requests/shell.rs` | The ring walk: the requested chunks of one level in one ring, visiting only the rows and x spans near the shell | `collect`, `max_ring` |
| `src/requests/tests.rs` | Key order, queue behaviour, the ring walk against a full-sort model | see §5 |
| `src/workers.rs` | Chunk generation on the work pool: a `Priority::Terrain` lane (requests start nearest first, at most `worker_threads` at once; no allocation per submit), one `ChunkBuilder` per lane worker, bounded result channel, box recycling; coarse chunks over edits derived on the worker | `Workers` (`new`, `publish_windows`, `submit`, `try_recv`, `recycle`), `Outcome { Generated, Cancelled }`, `Derived`, `Finished` |
| `src/streamer.rs` | The per-frame loop | `Streamer::new` (returns `io::Result`: spawning workers can fail), `update`, `drain`, `invalidate`, `stats`, `is_idle`, `is_settled`; private `scan`, `receive` |
| `src/streamer/insert.rs` | The insert step (split): ready chunks into the windows within the budgets, derived coarse chunks checked for staleness, room made by evicting farther chunks, the full pool's mark (no timer, no retry list) | private `Full`, `insert_ready`, `make_room`, `refuse`, `held_back`, `recheck_full`, `log_pool_full`, `fill_evict_order` |
| `tests/streaming.rs` | Headless integration tests with an analytic `Steps` generator | see §5 |

### 2.3a lithium-sim (`crates/lithium-sim/`)

| File | Responsibility | Key items |
|---|---|---|
| `src/lib.rs` | The driver: a `TickSystem` with its own rayon pool, running in the loaded level 0 window | `Simulation` (`new`, `with_rules`, `attach`, `tick`, `set_anchors`, `save_data`, `reset`, `wake_bricks`, `rule_table`, `state`, `stats`, the heat accessors), `SimError` |
| `src/water_api.rs` | The `Simulation`'s water API | `Simulation::water`, `water_core_mut`, `set_water`, `load_water`, `settle_water`, `set_water_off_frame`, `water_present`, `set_water_draw_look`, `water_spray_events`, `set_absorbed_threshold`, `spend_absorbed`, `take_absorbed_crossings` |
| `src/state.rs` | Persistent state: config, active set, wheel, registry, anchors, hashes | `SimState` (`config`, `rules`, `hash`, `awake_bricks`, `active_chunks`, `pending`, `is_awake`, `scheduled`), `SimConfig`, `SimStats`, `DEFAULT_TPS`; crate-private `ActiveChunk` (fire's wind: `World::wind.prevailing`) |
| `src/state/freeze.rs` | Chunks between the active set and frozen `SimRecord`s; a frozen chunk's time stands still, its entries due at once all run at the thaw tick | crate-private `SimState::schedule` (into a frozen record), `freeze`, `thaw`, `snapshot`, `record_digest` |
| `src/tick.rs` | One tick, one job on the simulation's pool: prepare, compute, apply, hash | `GRAIN=48`; crate-private `Scratch`, `Simulation::run_tick` |
| `src/prepare.rs` | Journal to touches, touches kept in frozen records, the work list | crate-private `collect_touches` (touches merged per brick through `merge_touch` and a `TouchIndex`, a dense grid for a journal filling its box, before the sort; saturated spills skipped), `record_touches`, `build_work` |
| `src/exec.rs` | The compute phase per brick: entries, on-place, neighbour change, random, periodic, sleep probe | crate-private `run_brick`, `Work`, `BrickOut`, `Ctx`, `Voxels`, `may_hold` (a brick's material summary, else its voxels) |
| `src/rule.rs` | Rules: the trait, ids, modes and what a rule writes | `Rule`, `RuleId`, `RuleMode`, `Cause`, `Activity`, `FixedPoint`, `ChangeSink`, `MaterialSet`, `FIRST_GAME_RULE=1000` |
| `src/rule/registry.rs` | The rule registry, indexed per material | `RuleRegistry` (`register`, `remove`, `get`, `table`, `version`), `RuleError` |
| `src/rules/{mod,fire,grass}.rs` | The built-in rules; each checks its own materials | `builtins_with`, `BUILTIN_RULES`, `RuleRoles` (`rules.toml` `[roles]`), `Palette` (`resolve`, `lenient`, `check`), `FuelRow` (`[[fuel]]`), `Flammability` (`from_rows`), `Ignition`, `Fuel`, `FireRule`, `BurnRule`, `EmberPlaceRule`, `GrassSpreadRule`, `GrassDeathRule`, `BladeSproutRule`, `BladeRegrowRule` (cut blades grow back), rule id constants |
| `src/rules/lava.rs` | Lava ([systems/fluids.md](systems/fluids.md)): the flow cycle, conflict-free moves, ignition, cooling | `LavaConfig` (`[lava]`, `phase`, `due_after`), `Phase`, `LavaFlowRule` (`lava_flow`, 60), `LavaCoolRule` (`lava_cool`, 61) |
| `src/rules/data.rs` | Rules as data: `rules.toml` | `RulesFile` (`from_toml`, `check`, `build`; `[roles]` and `[[fuel]]` required), `TransformConfig`, `DataRule` |
| `src/growth.rs` | What grows where (the grass blades), and the generator's answers the water reads (the rivers' drawn flow, whether porous ground soaks; no water sources) | `GrowthSource` (`blade`, `river_flows`, `soaks`), `TerrainGrowth` |
| `src/wheel.rs` | Hashed timing wheel (256 slots + overflow) | `TimerWheel`, `Scheduled`, `WHEEL_SLOTS` |
| `src/view.rs` | The read-only view and the 14^3 neighbourhood copy | `SimView`, `Window`, `Hood` |
| `src/water/mod.rs` | The water simulation: the core, the porous rates, the absorbed budget and the rivers' flow layer around it, ledger, ripples, the public queries, digest, the save record | `WaterSim` (`core`, `core_mut`, `is_owned`, `ledger`, `absorbed`, `for_each_flow`, `for_each_foam`, `ripples`, `set_growth`, `digest`, `flow_sampler`, `record`, `restore`, `restore_bodies`), `Ledger`, `Ripple`, `FLOW_UNIT_M_S`, re-exports `WaterConfig`, `FILL`, `AbsorbedCrossing` |
| `src/water/config.rs` | The `[water]` world settings: `enabled`, the blast and object impulses, the frame budget, `fluid` (the `[water.fluid]` table of the core's `FluidParams`) | `WaterConfig`, `FILL`, `GRAVITY` |
| `src/water/reference.rs`, `src/water/reference/v2.rs` | The water's reference runs | `reference::v2` |
| `src/water/run.rs` | One water tick in order (objects as impulses, the rivers' flow pages when an anchor changed chunk, blasts as impulses, the core's tick, flow, sound, soaking to the ledger and the absorbed budget, splashes, the drawing's pages); the settle before a save, reset, the core's off-frame step | crate-private `Work`, `WaterSim::tick`, `put_page`, `settle_all`, `reset`, `launch_step`, `join_step` |
| `src/water/flows.rs` | The rivers' surface flow pages for the shader's flow scroll (presentation), written again when an anchor changes chunk; the per-column cache trimmed to the reach | crate-private `WaterSim::write_flows`, `FlowPages` |
| `src/water/absorbed.rs` | The absorbed-water budget: what porous ground soaked up, a game's threshold and its crossings, the budget's digest | crate-private `Absorbed`; `AbsorbedCrossing` |
| `src/water/core/mod.rs`, `handoff.rs`, `fluid.rs` | The water core: the ledger, stats, bodies, columns and fall streams, the tick (intake, impulses' wakes, wakes, refreshes, placed water and spills, arcs retraced, columns with landings and pours, landings into bodies, snapping, bake upkeep and broken held groups) and the save record (bodies, streams, bakes); `handoff.rs`: snapping and waking; the fluid registry with per-fluid column and settle settings and the `FluxLaw` face-update trait | `WaterCore` (`stats`, `ledger`, `fill`, `is_moving`, `is_at_rest`, `digest`, `bodies`, `body`, `body_at`, `add_fill`, `bed`, `settle`, `record`, `fluids_mut`), `CoreStats`, `StageMs`; `Fluids` (`of_mut`), `Fluid`, `FluidParams`, `FluxLaw`, `Face`, `WaterLaw` |
| `src/water/core/body/mod.rs`, `wake.rs` | Bodies (water core, water-math §22): every still water voxel in one, an index of the voxels each owns, its exact volume and derived level; the collection, its brick index, digest and save record; level-only updates (`relevel`); the wake's body side (the woken tiles' water back to the columns, a snapped group adopted as a body:, water-math §24) | `Body` (`level`, `volume`, `surface_y`, `voxels`, `balance`, `capacity`, `held_voxels`, `cap`, `excess`, `outlets`, `hypsometry`, `volume_at`), `MAX_CELLS`; crate-private `Bodies` (`adopt`, `wake`, `wake_held`, `woken_at`, `broken`), `Reach`, `Woken` |
| `src/water/core/body/index.rs`, `relevel.rs` | Split from `body/mod.rs`: the bodies' brick index and its lookups (owner, owned voxels, rows); a level moved without a refresh (`relevel`) | `Bodies::owner`, `index_body`, `relevel` |
| `src/water/core/body/flood.rs`, `shape.rs` | The bit-parallel 2D (a layer of brick columns) and 3D floods over brick masks; a body's shape: pool and held water, the layered immersion (the hypsometry, spill, contact, sealed, frontier), the level of a volume, outlets and the integer orifice flow; whether held water's intake surfaced, and the level a body with no free surface stands under | `Cap`, `Outlet`, `orifice_flow`; crate-private `Reader`, `flood2`, `flood3`, `Shape`, `analyse`, `outlets`, `surfaced`, `pressed` |
| `src/water/core/body/step.rs`, `intake.rs`, `write.rs` | A tick of the bodies: stream-in of the chunks in reach and the journal's bookkeeping (displaced, removed, placed water); refresh rounds in id order (merge, split, level, writes, held detach and surfaced held water marked for the wake, over-cap events); spill excess left at the spill point for the columns; writes through the water's change source | crate-private `Bodies::step`, `settle`, `book`, `refresh` |
| `src/water/core/body/listing.rs` | The stream-in scan's lists of the window's chunks (taken in, waiting), moved by the chunks that left and entered on a window step | crate-private `relist` |
| `src/water/core/body/nearest.rs` | The stream-in scan's nearest-first order of the waiting chunks: a stable radix sort on `distance2` over the chunks in key order, the same order as sorting by `(distance2, key)` | crate-private `nearest_first`, `Sorter` |
| `src/water/core/body/steps.rs`, `finish.rs`, `steps_tests.rs` | A large body's first refresh in steps, a tick each: the found water kept and checked again, the shape kept while the body stays found and not shaped, restarts when what a step found changed, one body at a time, a save's settle runs it whole; `finish.rs` the refresh's end (level written, held split, sill, spill, outlets, index), split from `step.rs` | crate-private `Bodies::plan`, `finish`, `touch_steps`; `STEP_MIN_BRICKS` |
| `src/water/core/body/patch.rs`, `window.rs` | Bounded refreshes of large bodies (b): the window of changed brick columns re-found, checked on its ring against the stored rows, spliced in; fallbacks to the full refresh. |
| `src/water/core/body/display.rs` | A body's partial top layer as the world's display levels: written at the end of each tick for bodies whose top layer, level byte, voxels or index changed; presentation, not saved | `Bodies::show_levels`, `top_level` |
| `src/water/core/body/layer_drop.rs` | A patch whose level fell out of the layers it cleared settles the drop without the full refresh when it can show what that refresh finds (p4): one part, no held group touched, the immersion climbed again from the lowest changed layer. |
| `src/water/core/body/sea.rs`, `sill.rs`, `discover.rs`, `dug.rs`, `partial.rs`, `join.rs`, `blocks.rs`, `sight.rs` | Seas beside moving water (outlets where the columns hold water, kept by column tile and searched again where the water, the world or the loading changed: `NearOutlets`), seas of one level that water joins folded into one (`merge_sea`); the sill rule (excess into a lower body or a merge with every body at the cap layer); discovery of water in no body (seas from generated and streamed water only; its floods bounded a tick and carried over ticks (`Partial`, `FLOOD_BRICKS_PER_TICK`), edited by writes); a body found beside a command's opening wakes there first; a flood carried over ticks and its edits (`partial.rs`); the bodies' stage costs (`cost.rs`, `BodyStats`); a list in fixed blocks that grows without moving, for a flood's masks, and its bricks' slots in a page per chunk (`Slots`) so the map never rehashes its bricks (`blocks.rs`); a sea found past a tick's take-in joins the rest of its water over ticks (`join.rs`); the first sight's order, its front found from the anchors outward without walking all the loose water (`sight.rs`). |
| `src/water/core/body/cells.rs`, `step.rs` | Voxel sets as brick bit masks (union, intersection, the fill a set holds at a level, a body's level in its own voxels); one tick of the bodies: the journal, stream-in, refresh rounds (merge, split, level, write) and discovery. |
| `src/water/core/body/still.rs`, `still_tests.rs` | Still water per chunk: pieces (seed voxel, balance beyond a full voxel each) kept with their level 0 chunk for water no body holds; a finite body's part cut off by an unloaded chunk, a body with no water in the window dissolved at the window step and a sea's bricks out of it let go over ticks, a body's volume saved as its pieces; claims as water joins; unit tests | crate-private `Still`, `Piece`, `Bodies::{keep_out, window_moved, let_go}` |
| `src/water/core/body/tests.rs` | Body unit tests: level and volume exact, U-tubes, spill, merge and split, siphon, puddle bed, displacement and the sealed case, journal bookkeeping, trapped air, seas | |
| `src/water/core/column/mod.rs`, `rebuild.rs` | Columns (water core, water-math §23): tiles over one vertical window, taking placed water and spill excess in, rebuilds on edits (water moved to the new spans; `rebuild.rs`, with the body links from the outlets), the tick (load, solve, the bodies' fill booked, store), window and tile upkeep, digest | crate-private `Columns` (`take_in`, `take_fill`, `touch`, `tick`, `fill`, `level_at`, `is_wet`, `digest`), `ColumnStats` |
| `src/water/core/column/geom.rs`, `tile.rs` | A cell's spans from its open masks (parts never joined below stay apart), `V(η)` and its inverse, face tables and `A(η)`; tiles of 8 x 8 cells built from the world, their faces, the old-to-new span map | crate-private `SpanGeom`, `spans`, `face`, `area`, `Tile`, `SLink`, `build`, `links`, `map` |
| `src/water/core/column/law.rs`, `solve.rs`, `layout.rs` | Water's `FluxLaw` in integers, Q16 out with the face's carry (q-centred local inertial, upwind advection, Manning, the coasting dead-band, reversal damping, the caps, overfalls critical); the substep: CFL count, levels, fluxes (none out of a side under the sill; pressurised mouths at most the submerged orifice, `submerged`), the three-pass limiter, the in-cell settle; the seam, the quiet clock and films after each step; the flat form (spans, a block's coarse spans and faces with their members' parts and per-face spacing, bodies, faces with their sills, adjacency; `solve::spacing`) the passes run on | `impl FluxLaw for WaterLaw`; crate-private `icbrt`, `substep`, `Flat`, `Work` |
| `src/water/core/column/work.rs`, `openings.rs`, `by_cell.rs`, `faces.rs` | Split from `solve.rs`, `layout.rs` and `geom.rs`: the solver's arrays and the per-span level cache (`Work`, `RawLevel`); how water passes an opening apart from the face law (`held`, `hole_top`, `head`, the orifice flows, `sheet_held_at_lip`); the faces by their low cell for the faces beside them (`ByCell`); the faces between spans of neighbouring cells (`face`, `face_floor`, `neck`, `area`) | `Work`, `BodyLevel`, `PRESS_HOPS`, `head`, `hole_top`, `ByCell`, `face`, `area` |
| `src/water/core/column/snap.rs`, `wake.rs` | The snap (water-math §24): flooded passages joining their body under its level (`joining`), quiet groups and parts, the collar beside moving water, the lake level by bisection on `V(η)`, the open top and film, the voxels written; the wake's column side: wake points after a tick (inflow past the wake head), the columns' room held from bodies | crate-private `Columns::take_snaps`, `wake_points`, `held_in`, `Snap` |
| `src/water/core/column/snap_group.rs` | A snapping group's pieces, split from `snap.rs`: union, lake level, joining and peeling faces, the rest split of a sheet over a hollow | `peel`, `joins`, `rest_split` |
| `src/water/core/column/tests.rs` | Column tests: rest, mass, Ritter, a thin wall, a ditch, a slot, threads | |
| `src/water/core/fall/mod.rs`, `arc.rs` | Fall streams (water core, water-math §25): one per lip voxel and direction in key order, the exit, the cached arc and the delay line by landing water step (each entry with the flight it was given when shortened to the columns' water); pour, land, retrace, touch, upkeep, digest, the save record; where an entry's water is along its arc; the arc walked through the voxels in fixed point, `g` in Q16, the fall time by `isqrt` | `WaterCore::{streams, stream_fill}`; crate-private `Streams`, `Stream` (`along`, `flight`, `delay`), `Entry`, `Landing`, `LipKey`, `arc::{trace, fall_time, gravity}` |
| `src/water/core/fall/impulse.rs`, `tests.rs` | Impacts as impulses and splashes: the impulse, the splash record, the landing speed, the water in a box (what an object displaces); the tests (a pit under a fall, placed water, a landing moved by an edit, a jet, an impact ring, a record with water in flight, threads) | `Impulse`, `Splash`, `WaterCore::{impulse, splashes, water_in}` |
| `src/water/core/present.rs`, `present/adjacent.rs`, `present/look.rs`, `present/tests.rs`, `present/falls_tests.rs` | The core's moving water for the renderer (water-math §29-30): per wet span its neighbours and foam, the smooth surface's pages (`heights.rs`), the fall streams' fall pages (`sheets.rs`, tests in `falls_tests.rs`); the drawing's choices (foam speed, foam drop) in `MovingWaterLook` (presentation only, the A/B panel's) | `MovingWaterLook`; crate-private `CorePresent` (`heights`, `falls`, `fall_gravity`, `fall_chain`, `steep`, `reset`, `again`), `build`, `span_foam`, `adjacent::Adjacent` (each span's four sides and the spans across them through a table of tiles' cells; in parallel in the tick), `FOAM_DROP`; `WaterSim::set_draw_look`, `foam_speed_m_s`, `Simulation::set_water_draw_look` |
| `src/water/core/sheets.rs`, `sheets/tests.rs` | Falling water for the renderer (water-math §29): each stream's arc record cut in time into straight pieces (chord within a quarter voxel of the parabola, at most 8 voxels; a stretch under a voxel of travel drawn a voxel long), each a slab of the stream's width and its water's thickness at both ends (a vertical stream: a round rod), placed where `stream_falls` stacks the stream's voxels, on the `FallPage`s of every brick the box of its corners reaches (a quarter voxel out), in groups of arcs (in parallel in the tick), sorted by brick, then arc and piece | crate-private `Sheets` (`build`, `pages`, `gravity`, `longest`), `cut`, `offset`, `reach`, `SAGITTA`, `PIECE`, `MARGIN` |
| `src/water/core/heights.rs`, `heights/surface.rs`, `heights/pages.rs`, `heights/lips.rs`, `heights/tests.rs`, `heights/tests/lips.rs` | The moving water's smooth surface (water-math §29): a height, slope and foam at every cell corner from the levels of the connected spans around it, now and a build before, on a `HeightPage` per brick the surface shows in; drawn down to a fall sheet's top where it pours over a cell edge; in runs of whole tiles on the tick's pool, merged in brick key order | crate-private `Heights` (`build_in`, `pages`, `reset`, `again`), `surface::{estimate, corners}`, `pages::{Paged, Patch}`, `lips::Lips` |
| `src/water/core/events.rs`, `events/tests.rs` | The v2 core's presentation events (0): arcs, landings, impacts, fast surfaces and white rings from the state a tick leaves, key order, never fed back | `WaterSim::spray_events`, `Simulation::water_spray_events`, crate-private `EventScratch`, `MAX_FAST`, `MAX_RINGS` |
| `src/water/core/column/fall.rs`, `kick.rs`, `intake.rs`, `placed.rs`, `take.rs`, `step_end.rs` | The columns' side of the streams: the step's lips (exit point and speed, jets), pours, landings (momentum on the face ahead, wakes and splashes); impulses on the solver's arrays; spill excess taken in, placed water too (`placed.rs`: falling where it stands over the least drop, its bricks sorted and its new streams' arcs traced on the pool), a woken body's fill into its spans in runs of a cell row (`take.rs`, aa); after each step the seam (nothing from under a film), the settling sheets and the quiet clock (one rest story: a film band and the reach rule's marks or slow faces) | crate-private `fall::{lips, pour, land}`, `Columns::{kick, take_placed, take_spill, add_woken}`, `step_end::{seam, after_step}` |
| `src/water/core/tests.rs` | Core tests (the mass checked every tick): a gate opened in a box snaps to one level, a dig beside a long lake wakes only the water near it, a ball in a thin-walled tank stays, a settle snaps moving water, a film evaporates, hand-offs on 1-8 threads | |
| `src/water/core/dry.rs`, `body/dry.rs`, `dry_tests.rs` | Stray water dries: small shallow bodies lose their most open voxel when their drying clock (open faces times clock steps) holds a voxel's worth, under the fluid's budget, to the air (`evaporated`) or over porous ground to the region's store; the writes go through `ChangeSource::Simulation` before the tick's booking; the tests (lone voxel, puddle from its edges, lake untouched, budget, off by default) | `WaterCore::dry_stray`, `Bodies::{dry, restart_drying}` |
| `src/water/core/settle.rs` | The settle before a save (a spill or landing goes to the body or floor under it; only frozen tiles stay); `source.rs` (springs and sinks) was deleted by | `WaterCore::settle` |
| `src/water/core/bake/mod.rs`, `check.rs`, `save.rs` | Frozen still water ([systems/water-math.md](systems/water-math.md) §27): the bakes and the checks' state, thawing on changes; `check.rs` the groups (union-find over wet tiles, streams, bodies), the still check and the lone resting tiles; `save.rs` the record | `WaterCore::{baked, bake_counts}`; crate-private `Bakes`, `Bake`, `Members` |
| `src/water/core/column/frozen.rs` | The columns' side of bakes: frozen tiles out of the solver (`Tile::frozen`), thawed in place, kept and restored by a save (built again from the world over the window) | crate-private `Columns::{set_frozen, wet_tiles, is_frozen}` |
| `src/water/core/schedule.rs`, `budget.rs` | When the core's work runs: the prepared step launched on the pool after the state hash, joined and completed by the next tick; the budget projector (whole wet groups, farthest first, past the cap per water step) and far wakes | crate-private `WaterCore::{launch, join, complete, project}`, `far_wake_waits` |
| `src/water/core/park.rs`, `column/park.rs` | Moving water outside the window's inner chunks parks (the park store, saved, hashed, booked to `Ledger::parked`) and pours back at its entry when its chunk is inside again (`pour_at`); the columns' moving chunks, parked spans and the tiles built over chunks that were not loaded | `WaterCore::parked_fill`; crate-private `Park`, `park_and_pour`, `Columns::{moving_chunks, park_spans, touch_loaded}` |
| `src/water/core/column/job.rs`, `classes.rs` | The columns' step as a job: `prepare` at the tick, `run` (never reads the world: `BodyView`, deferred pours), `finish`, `pour_deferred`; per-tile time classes and sleep | crate-private `Columns::{prepare, run, finish, pour_deferred}`, `Step`, `BodyView`, `Classes` |
| `src/water/core/still_tests.rs`, `offframe_tests.rs`, `budget_tests.rs`, `body/sea_tests.rs` | Water core tests: a still world does no work; the step off the frame changes nothing (threads, save, load); the projector is mass-exact and deterministic, the budget holds, a slower class keeps mass and levels; seas past the cap stay whole, placed water past it moves, a full basin fed every tick spills without a refresh | |
| `src/water/core/flow.rs`, `flow/arcs.rs`, `flow/tests.rs`, `column/flow.rs`, `column/report.rs` | The consumers' snapshot (water-math §28): every wet span's geometry, level and velocity, every stream's water in flight as voxels, and per flowing stream its arc for the drawing (`ArcFlow`: exit, velocity, gravity, width, the stretch its water is on, its thickness at both ends and between them by flux, whether it falls straight down, a 7-bit hash of its key; water-math §29), published at the end of each tick, settle, restore and reset; `CoreFlow`, the world's `FlowSampler` and `is_moving`; the sound's flow and foam per brick; the loud spans (what keeps the columns awake) | `CoreFlow` (`is_moving`, `velocity_at`, `counts`), `WaterCore::{flow, is_moving, loud_spans}`; crate-private `ArcFlow` (`at`, `speed`, `thickness`), `CoreFlow::read` |
| `src/water/core/column/save.rs`, `column/soak.rs` | The columns' save record and restore (spans, faces with their areas, links, counters; the LOD form: levels and blocks, built again at load; a tile that no longer matches the world is left out, `displaced`); soaking into porous ground and drying over sealed ground under one budget | crate-private `Columns::{record, restore, soak}`, `floor_soak`, `Dry` |
| `src/water/core/fluid/set.rs` | `FluidParams` by name: `--water-set fluid.NAME=VALUE`, the harness's `SCENE_FLUID`, the pack table's keys | `FluidParams::{set, get, set_value, NAMES}`, `FluidSetError`, `FluidValue` |
| `src/water/core/fluid/pack.rs` | The `[water.fluid]` table of `rules.toml`: serde `with` functions `WaterConfig::fluid` uses (keys over the defaults; written back where they differ) | `deserialize`, `serialize`, `is_default` |
| `src/water/reference/v2.rs` | The v2 core's reference dam break (`--water-report` with `core = "v2"`): the dam scene's box through the whole simulation tick, 600 ticks, the core digest pinned | `dam_break`, `CoreDamBreak` |
| `src/water/core/pressure.rs` | Flooded-passage tests (the mass checked every tick): a U-bend through a tunnel equalises, a sealed cave fills to the outside level, a siphon over a crest runs and breaks when its intake surfaces, the three on 1-8 threads; a siphon saved mid-run replays alike | |
| `src/water/scenes/mod.rs`, `reference.rs`, `feel.rs`, `behaviour.rs` | Reference water scenes for the scene harness: three reference scenes (reservoir, ledge, breach), four feel scenes (dam, merge, splash, wade), and eight behaviour scenes (pit, flood, 12 m channel, U-tube, siphon, thin-walled tank, one-voxel gap, pit under a fall), each with its checks | `WaterScene` (`all`, `named`, `mat_at`, `shifted`), `SceneEvent`, `SceneMat`, `Suite`, `Expect`, `Area`, `TICKS_PER_SECOND` |
| `src/water/objects.rs` | Objects and blasts entering the water as impulses; the flow sampler; under the sea's waves the entry test against the drawn surface, a strike needing the wake speed by itself and against the surface, an object out of the water only after `LEFT_TICKS` (half a second) | `WaterSim::{flow_sampler, object_impulses}`, `blast_impulse` |
| `src/water/present.rs` | Presentation: the core's columns' and streams' water laid out as `MovingWater` (a grid of chunks, tables of bricks, linked height pages, each brick's chain of fall pages named by its first height page, the falls' gravity) within its fixed sizes, built in the tick on its pool once a frame draws it and swapped in by the frame; the most pages a snapshot asked for, for the bench | `WaterSim::{set_draw_look, foam_speed_m_s, present_ms, present_clipped, present_peak}`, crate-private `Present` (`steep`), `WaterSim::present_in_tick`, `fill_grid`, `fill_grid_within` |
| `src/particles/mod.rs`, `remnants.rs`, `leaves.rs`, `dust.rs`, `settings.rs` | The one presentation particle system: remnants from the observer as spinning cubes that bounce, lie or ask for a deposit; leaves the wind sheds near the camera; dust from impacts and blasts; `particles.toml` | `Particles` (`new`, `attach`, `take_sources`, `step`, `points`, `take_deposit`, `stats`, `clear`), `ParticleStats`, `ParticleSettings` (`from_toml`, `default_toml`, `known`, `unknown_material`), `RemnantSettings`, `LeafSettings`, `DustSettings`, `MAX_PARTICLES` |
| `src/wind/mod.rs`, `wind/emitters.rs` | The stateful wind: emitter lifecycle | `Emitters` (`spawn`, `remove`, `expire`, `move_to`), `EmitterId` |
| `src/mask.rs`, `src/rng.rs` | 512-bit masks and dilations; counter-based randomness | `Mask`, `dilate`, `dilate_spill`, `dilate6`; `SimRng`, `threshold`, `draw_index`, `phase`, `seed32` |
| `tests/*.rs` | determinism, fixed_point, rates, save_sim, grass, fire, bench | see §5 |

### 2.4 lithium-render (`crates/lithium-render/`)

| File | Responsibility | Key items |
|---|---|---|
| `build.rs` | Embeds every `crates/lithium-render/shaders/*.wgsl` into `$OUT_DIR/embedded.rs` | `EMBEDDED_SHADERS: &[(&str, &str)]` |
| `src/lib.rs` | Modules, `RenderError` (incl. `SizeTooLarge`), re-exports (`pub use wgpu`, `GpuSample`) | `RenderError` |
| `src/present.rs` | Surface format choice and whether composite encodes sRGB | `choose_surface_format`, `SurfaceChoice`, `composite_encodes_srgb` |
| `src/context.rs` | Instance, adapter, device with the adapter's full limits, timestamps if available; one backend choice for headless and windowed contexts | `GpuContext`, `new_headless`, `new`, `instance_for`, `has_timestamps`, `render_pass_timestamps_reliable` (false on Metal), `adapter_summary` |
| `src/shader.rs` | WGSL loading with `#include` from disk or embedded copies, validated pipeline creation, the pipeline cache it builds with | `ShaderLoader` (`new`, `embedded_only`, `with_pipeline_cache`, `dir`, `load`), `ShaderError`, `DEFAULT_SHADER_DIR`, `SHADER_DIR_ENV="LITHIUM_SHADER_DIR"`, `validated`, `wgsl_module` |
| `src/pipeline_cache.rs` | The app's own pipeline cache on disk (Vulkan): one file per adapter, driver and binary in the OS cache directory, loaded at start, saved on the work pool when pipelines were built, at most 256 MiB, the four newest files kept; a save under way finished when the renderer goes | `DiskPipelineCache` (`open`, `cache`, `note_built`, `save_if_grown`, `finish_saving`), `KEEP_FILES`, `MAX_BYTES`, `FINISH_SAVE` |
| `src/hot_reload.rs` | `hot-reload` feature only: notify watcher on the shader dir | `ShaderWatcher::new`, `changed` |
| `src/renderer.rs` | Owns everything below; `renderer/frame.rs` records one frame, `renderer/sizes.rs` remakes the size-dependent targets (`ensure_sizes`: old size freed first; frames skipped while a size does not fit), `renderer/prepare.rs` its self-contained CPU side (`prepare_emitters`, `prepare_water_and_spray`, `prepare_fog`), `renderer/held.rs` frames drawn without the world while a tick off the frame holds it (`render_held`, `hold_world`), `renderer/pages.rs` the light pages' upkeep and samples (`record_light_pages`), `renderer/access.rs` holds `RendererStats` and the readbacks | `Renderer` (`new`, `new_offscreen`, `render_frame`, `render_held`, `hold_world`, `reload_shaders`, `reset_history`, `restart`, `resize`, `wait_idle`, `stats`, `poll_timings`, `drain_gpu_samples`, `read_back_png`, `read_back_rgba`, `read_gbuffer`, `read_iterations`, `read_exposure`, `set_delta_time`, `set_wind`), `RenderTarget { View, Offscreen }`, `RendererStats`, `DEFAULT_DELTA_TIME` |
| `src/gpu_world.rs` | The GPU world mirror: buffers, the GPU table encoding (the group 0 layout in `gpu_world/layout.rs`, 101 lines: `create_layout`, `layout_entries`, `bind_entries`, `LAYOUT_ENTRIES`) | `GpuWorld` (`new`, `create_layout`, `bind_group`, `render_origin`, `update_levels`, `upload_all`, `upload_dirty`, `chunk_boxes` buffer), `LevelInfo`, `WorldUniform`, `UploadStats`, `DEFAULT_UPLOAD_BUDGET`, `budget_ms` + `DEFAULT_UPLOAD_BUDGET_MS` (4 ms upload time budget), `INFINITE_DISTANCE`, `REF_EMPTY_FAR`, `gpu_table_entry`, `chunk_ref_of_gpu_entry` |
| `src/accel.rs` | Ray-query acceleration structures: per-chunk AABB BLASes pooled by size class, one shared one-box BLAS per level, one TLAS masked by level, records and brick lists, per-frame rebuild of changed cells (of chunks whose dirty bricks changed their box) within a budget | `Accel` (`new`, `create_layout`, `layout`, `bind_group`, `update`, `has_work`, `record`, `stats`, `budget`), `AccelStats`, `RqRecord`, `DEFAULT_BUILD_BUDGET` |
| `src/accel/bind.rs` | The ray-query world layout and bind group (group 0: `GpuWorld::layout_entries` plus bindings 9-12) | `Accel::create_layout`, `bind` |
| `src/accel/build.rs` | Rebuilding one cell: gather, block from the size-class pool, record, instance | `Accel::rebuild_cell`, `take_block` |
| `src/accel/cells.rs` | Which table cell each instance was built for, the rebuild queue, size classes | `Cells` (`diff_level`, `mark_chunks`, `mark_cells`, `take`, `locate`, `set`), `Cell`, `CellAs`, `CLASSES`, `class_of`, `slot_coord`, `needs_instance` |
| `src/accel/gather.rs` | A chunk's AABB primitives (bricks clamped to their solid voxels) | `chunk_prims`, `chunk_box`, `brick_box`, `Aabb` |
| `src/gpu_world/upload.rs`, `upload/runs.rs`, `upload/tables.rs` | Full and incremental upload through an `UploadSink` (GPU queue, or a CPU model in tests): merged runs within a byte budget, tables masked while chunks are pending, palette re-upload on `World::palette_generation`; tight brick boxes with every chunk run and chunk distances in every table; a time budget beside the byte budget, pending chunks as a bit set and slot maps cached per window in the table pass; an unmoved, unmasked table patched where its slots changed, distance rows reread only where dirty, only the changed span written (`tables.rs`); a moved window's table shifted, its distances a lower bound refined one level a frame | `UploadSink` (incl. `chunk_boxes`), `QueueSink`, `UploadState` (`upload_all`, `upload`, `time_budget`, private `census`, `window_slots`, `pending_bits`, `gpu_tables`, `slot_dirty`), `write_boxes`; `tables.rs`: `upload_tables`, `references_pending`, `build_gpu_table`, `rebuild_gpu_table`, `patch_gpu_table`, `shift_gpu_table`, `refine_gpu_table`, `table_top`; `runs.rs`: `Budget` (bytes and deadline; at least one run a frame), `plan_runs`, `upload_runs`, `merge_sorted` |
| `src/gpu_world/sway.rs`, `sway/receive.rs`, `sway/recv.rs`, `sway/resets.rs`, `sway/rest.rs`, `sway/table.rs`, `sway/writes.rs`, `sway/buffers.rs`, `sway/tests.rs` | The foliage sway's state in the mirror: per brick class bytes, per chunk class and receive masks (3x3 dilation across chunk borders), owners, chunk positions, rest copy indices of levels 0 and 1's sway bricks (4-bit palette, 272 B, packed on the GPU from the queued pairs; assigned at the flush once a brick's level is known; frozen when they cannot be), dirty signatures (`resets.rs`: the bricks of uploaded chunks, beside changed cells, around uploaded sway bricks; split out), written as uploads happen; the sway's GPU buffers (`flutter_sig`, the flutter class masks) | crate-private `SwayMasks` (`set_palette`, `clear`, `bricks`, `chunks`, `table` and `cells` in `table.rs` (the whole table, or the changed cells of an unmoved one), `flush`, `flush_rest`, `queue_pack`, `packs`, `packed`, `has_content`, `class_masks`), `SwaySink`, `RestPool` (`take`, `mark_frozen`, `release`), `brick_class`, `write_runs` (gap 1 = exact), `sort_dedup` (bit-set sort of the long queues), `spans`, `REST_WORDS`, `SWAY_FROZEN`, `SIG_DIRTY`, `receive`; public `ChunkSwayMasks` (128 B, WGSL `ChunkSway`), `SwayBuffers` (`set_params`, `counts`); `GpuWorld::has_sway`, `sway_packs`, `sway_packed`, `set_sway`, `sway`, `base_layout`, `base_bind_group` |
| `src/memory.rs` | The machine's memory the world is checked against: installed RAM (`sysconf`), Vulkan's largest device-local heap, unified-memory GPUs; why to lower the distances | `MemoryBudget` (`of`, `over`), `MemoryWarning` (`Vram`, `Ram`, `PoolCeiling`, `OutOfMemory`; `Display` ends in the advice), `SAFE_VRAM_SHARE`, `SAFE_RAM_SHARE` |
| `src/gpu_world/uniform.rs` | The world uniform and its writing | `LevelInfo` (80 B), `WorldUniform` (944 B: eight `LevelInfo`s, the material masks, the object and mover grids, the ray-query offset and the brick split), `GpuWorld::update_levels`, `set_rq_offset`, `INFINITE_DISTANCE` |
| `src/gpu_world/slots.rs` | The mirror's brick slots, one fixed size from the brick pool's capacity (ARCHITECTURE §6.3): the pool's slots, a quarter as many receiving bricks inside one binding, half as many rest copies; the memory watch | `Slots::for_pool`, `binding_slots`, `GpuWorld::brick_capacity`, `receiver_capacity`, `sway_slots`, `buffer_bytes`, `memory_warning`, `set_memory_budget` |
| `src/gpu_world/census.rs` | Whether the mirror holds translucent voxels: bits per brick slot, counts per chunk slot and level table, updated as uploads happen | crate-private `TranslucentCensus` (`set_palette`, `clear`, `bricks`, `chunks`, `table`, `any`); `GpuWorld::has_translucent` |
| `src/gpu_world/upload/tests.rs` | Upload tests against a CPU model of the GPU buffers | `Model` sink |
| `src/gpu_world/objects.rs` | Per-frame object list (nearest 4,096) and its object grid, previous transforms by serial for every object | `GpuObject`, `MAX_GPU_OBJECTS=4096`, `ObjectMirror::build`, `GpuWorld::update_objects`, `object_count`, `traced_objects` |
| `src/gpu_world/carried.rs` | The carried object drawn where the camera holds it (presentation shift; moved alone on a held frame) | `GpuWorld::set_carried`, `move_carried`; `Renderer::set_carried` |
| `src/gbuffer.rs` | Every per-pixel target at internal resolution (adds `gi_sample`, `emissive`, `glossy` flag, `specular*`, `taa_history`, the fog volumes; `ao`, `ao_history`, `ao_final` and the bloom chain); size check against device limits and memory; the bindings `shade.wgsl` declares, for every pass that includes it | `GBuffer` (`new`, `bytes`, `bytes_for`, `check_size`, `shade_bindings`), `MAX_GBUFFER_BYTES`, `Target`, `Volume`, `*_FORMAT` consts (`FOG_FORMAT`, `TAA_FORMAT`, `AO_FORMAT`, `AO_HISTORY_FORMAT`, `BLOOM_FORMAT`), `BLOOM_LEVELS=6`, `bloom_size`, `SKY_LEVEL`, `shade_entries`, `filtered_entry`, `storage_write_entry`, `load_entry`, `volume_entry` |
| `src/lights.rs` | The emissive light list for ReSTIR DI: emissive voxels with an open face in the light reach (the level 0 window clipped to `LIGHT_REACH_CHUNKS` 32x32x32 around the camera chunk), per chunk, rescanned on dirty slots, changed bricks and reach moves (`lights/scan.rs`); each chunk's clusters and torch cells (`lights/clusters.rs`); the held torch light, flicker and flame glow the app passes | `LightList` (`note_streaming`, `note_changed`, `update` (with a rescan budget), `reset`, `set_reach`, `take_flicker_table`, `frame_clusters`; the build's `step`, `lights`, `fire_lights`, `draw`, `draw_total`, `total_power`, `slot` in `lights/stage.rs`), `GpuLight`, `MAX_LIGHTS`, `LIGHT_REACH_CHUNKS`, `HeldLight`, `TorchLights` |
| `src/lights/clusters.rs` | Light clusters: a torch's head by its anchor (the walk to its lowest x, y, z through `flicker` voxels) and other emitters per 8-voxel cube; each torch's flicker seed and the cell table the shaders probe; the flicker's value noise (twin of `common.wgsl`); each frame's 32 clusters (torches near the camera, clusters near dynamic objects) with (cluster, object) pairs | `GpuCluster`, `FrameClusters`, `flicker_anchor`, `flicker_seed`, `flicker_wave`, `FLICKER_SLOTS`, `MAX_CLUSTERS`, `MAX_PAIRS`, `CLUSTER_FLICKER`, `CLUSTER_FLAME` |
| `src/lights/tests.rs` | The light list's tests (lamps follow edits, the reach box, the cut, each torch's own seed and the frame's clusters, faces across brick and chunk borders, a budget's rescans oldest first, the same chunks whatever the waves guess, a change on a chunk face rescanning the chunk across) | |
| `src/lights/scan.rs` | The chunks' rescans: changed chunks queued first in first out, rescanned up to a budget of lights a frame (a whole-window rescan at once) in waves on the work pool while it is idle, taken in queue order, their changed bricks kept for the light pages until then; a chunk's emissive voxels with an open face, each brick's six neighbours fetched once | `LightList::rescan`, `keep_edit`, `RESCAN_PER_FRAME`, `DIRS` |
| `src/lights/near.rs` | The list's draw weights: about half by power, half by power over squared distance from the camera (the near half's total estimated from chunk sums) | `Mix`, `REWEIGH_M` |
| `src/lights/stage.rs` | The list's staged build: up to 16,384 lights a frame into the half of the GPU buffers not live, swapped in whole; emitter edits handed to the light pages when live; the burning lights for the flames (shared with the flames' worker as an `Arc`) | `Step`, `BUILD_PER_FRAME`, `LightList::step`, `finish`, `note_edit`, `made`, `live_edits`, `generation` |
| `src/blue_noise.rs` | 64x64 void-and-cluster blue noise generated at startup | `BlueNoise`, `void_and_cluster`, `NOISE_SIZE`, `NOISE_FORMAT` |
| `src/camera.rs` | f64 camera, camera-centred reverse-Z infinite matrices; TAA jitter | `Camera` (`new`, `forward`, `view_proj_centered`, `pixel_dir`, `position_rel`), `CameraUniform` (256 bytes, `jitter`, `prev_jitter`; `for_lighting`, the half-resolution lighting camera), `taa_jitter` |
| `src/settings.rs` | Runtime knobs (what a game sets each frame); the settings a pack's `look.toml` starts a session with; `settings/uniform.rs` the frame uniform they become (304 bytes: `wind` at 96; `look` at 176; `caustic` at 272), `LookUniform`, `CausticOrigin` and the `FRAME_FLAG_*` bits | `RenderSettings` (`from_look`, `internal_size`, `lighting_size`, `fog_active`), `DebugView`, `LightingRes`, `MAX_ATROUS_ITERATIONS`, `RESOLUTION_SCALES`, `gi_interleave`, `bright_emitter`; `FrameUniform`, `LookUniform`, `FRAME_FLAG_*` |
| `src/flames.rs` | Fire's flames and sparks, presentation only: the burning lights with an open top and their cells merged per level (`flames/list.rs`), listed again only when the light list's generation, the height or the fire tables change, a big fire (`WORKER_LIGHTS` 16,384) on a worker thread taken over on the next frame; the GPU's clock (flicker step, spark life); each 16-voxel cell with fire as a smoke source (`crate::smoke`). The cubes and sparks are grown on the GPU within a screen-sized budget (`flame_list.wgsl`) | `Flames` (`build`, `clear`, `lights`, `clock`, `sources`, `generation`), `FlameLight` (16 B), `FlameClock`, `SmokeSource`, `FLAME_LEVELS=5`, `SPARK_LIFE_S` |
| `src/smoke.rs` | Fire's smoke volume plan on the CPU (`lighting.md` "Smoke"): two toroidal windows of cells round the camera (bricks of 8^3), step clock on presentation time (30 a second, one a frame at most), bricks a moved window uncovers, burning cells' emission merged by word (two f16 cells a word); forgotten long after the last fire | `Smoke` (`update`, `reset`, `levels`, `window`, `step`, `parity`, `entries`, `clears`), `SmokeInputs`, `SmokeEntry` (16 B), `cell_m`, `window_origin`, `cell_index`, `DIMS=128x64x128`, `BRICK=8`, `BRICKS_PER_LEVEL`, `CELLS_PER_LEVEL`, `MAX_LEVELS=2`, `FAR_SCALE=4`, `NEST_BRICKS=5x3x5`, `STEP_HZ`, `MAX_STEP_S`, `MAX_ENTRIES` |
| `src/flames/list.rs` | The flames' listing: the burning lights with an open top, then every cell of 2 to 16 voxels with fire merged into one light per level (radix sort by 16-voxel cell, then Morton order), and the smoke sources (a 16-voxel cell's burning lights) | `Listing` (`list`) |
| `src/wind.rs` | The wind's global term on the GPU | `WindUniform` (80 bytes; `new`, `OFF`), `WIND_TIME_WRAP_S`; `Renderer::set_wind` takes it |
| `src/sun.rs` | The frame's sky lights from the world's hour (key light sun or moon, the other body for the tables, stars); the atmosphere (Hillaire 2020) and the CPU transmittance for the sun's colour | `SkyLights::new`, `COUNTER_LIGHT_MIN_ELEVATION`, `STARS_FADE`, `Atmosphere` (`earth`, `extinction`, `haze`, `set_haze`), `sun_transmittance`, `sun_color_at` |
| `src/timing.rs` | Per-pass timestamp queries, 3-slot async readback ring, never blocks; per-pass validation, empty and untimed passes, a bounded queue of every collected frame | `GpuTimer` (`mark_empty`, `drain_samples`, `untimed_frames`), `GpuSample { pass_ms, total_ms }`, `PassRecord`, `sample_from_timestamps`, `encoded_record` (passes whose writes were not handed out read as missing), `PASS_NAMES`, `PASS_COUNT`, `pass::{SKY, BEAM, PRIMARY, LIGHTING,..., COMPOSITE, SPRAY, RENDER_PASSES}` |
| `src/readback.rs` | Offscreen target, blocking readbacks, PNG | `OffscreenTarget`, `OFFSCREEN_FORMAT=Rgba8Unorm`, `read_texture_rgba8`, `read_texture_u32`, `read_texture_raw`, `write_png` |
| `src/passes/mod.rs` | Pipeline and bind-group helpers; the tracing pipeline variants (objects x translucent,: 4); the moving water's variant of a pipeline (`WATER_VOXELS`, with a WARN fallback to the plain one) | `WORKGROUP=8`, `IMAGE_PASS_CONSTANTS`, `OBJECT_CONSTANT`, `TRANSLUCENT_CONSTANT`, `WATER_CONSTANT`, `water_variant`, `VARIANTS`, `trace_variants`, `variant`, `opaque_index`, `build_compute`, `build_compute_entry`, `texture_bind_group`, `dispatch_size` |
| `src/passes/beam.rs` | Beam pre-pass, one texel per 8x8 tile | `BeamPass`, `BEAM_TILE=8`, `tile_count` |
| `src/passes/primary.rs` | Primary rays to the G-buffer (with and without objects; the `WATER_VOXELS` variants, built with `TRACE_RUNS` for the view from under water, and the water's bindings (`water/bind.rs`), with a WARN fallback; the lighting G-buffer at bindings 10-13, 1x1 stand-ins at lighting scale 1) | `PrimaryPass` (`upload_water`), `PRIMARY_CONSTANTS` (`TRACE_RESTART`) |
| `src/water.rs` | Moving water on the GPU: the store of `MovingWater` (one buffer at binding 8: the grid and tables, the height pages and the fall pages its regions at fixed offsets; made once for its limits, written only when its generation moved), the share of a tick the surface has moved (`tick_blend`) and the water uniform (grid, liquid, waves, ripples, the ocean's place and the wave look, the falls' gravity and streak look); the camera's depth under the medium holding it, for the under-water veil, and under moving water's surface from its pages (`under_m`, `WATER_FLAG_UNDER`); the white rings' state and look (water core 0) | `WaterGpu`, `WaterUniform` (`over_m`: the world's water over a camera in a wave's trough), `camera_depth`, `WhiteRings`, `WaterSurfaceLook`, `WATER_FLAG_VOXELS`, `WATER_FLAG_WAVES`, `WATER_FLAG_RINGS`, `WATER_FLAG_UNDER`, `STORE_HEIGHTS_AT`, `STORE_FALLS_AT`, `WATER_FLAG_WHITE`, `WATER_FLAG_FALL_STREAKS`, `RING_VOXELS`, `MAX_RIPPLES`, `MAX_WHITE_RINGS`; `Renderer::water_surface_look`; in `water/waves.rs` the anchored wave clock (`wave_clock`, `WAVE_TIME_WRAP_S`) |
| `src/water/bind.rs` | The water's bindings in group 2 of a pass that reads it: the primary pass and the lighting pass bind the same numbers (7 the uniform, 8 the store, 14-18 the wave maps, the pyramids, the columns, the ocean's field and its sampler), so the water's shader files serve both | `layout_entries`, `bind_entries` |
| `src/water/ocean.rs` | Still water's ocean: the FFT sea's three cascades, the world's sea (the spectrum parts of `lithium_core::sea::SeaParams`, core's seed, tiles, bands and period), its uniform and textures (modes, rows, the field with mips; kept for `tests/gpu_ocean.rs`'s read-back) and its passes | `Ocean` (`transform`, `field_texture`), `OceanUniform`, `ocean_uniform`, `wave_bands`, `texel_m`, `level0_mip`, `OCEAN_SIZE`, `OCEAN_CASCADES`, `OCEAN_TILE_COLUMNS`, `OCEAN_BANDS_M` |
| `src/water/columns.rs` | The water columns: per column of the first five levels the open surface, the depth and the openness, baked on the GPU only for chunk columns the upload changed (table writes diffed against the last bake, changed bricks), nearest first | `WaterColumns`, `MAX_JOBS` |
| `src/water/wave_map.rs` | The wave maps (on): per level with maps the surface's height at each column's corner under the ocean and the pyramid bounding it, one compute pass with the columns' bakes and the ocean (timer slot `waves`) | `WaveMap`, `WAVE_MAP_SIZE`, `WAVE_MAP_LEVELS`, `WAVE_LEVELS`, `WAVE_MAP_NONE` |
| `src/water/walk.rs` | The CPU twin of the primary pass's walk over still water's surface (tests only): the same steps over a small map, checked against a ray marched in small steps | `walk`, `first_root`, `Field`, `Found` |
| `src/water/moving_walk.rs` | Tests of the CPU twin of the walk through one brick of moving water's surface (core's `HeightPage::walk`, `water/walk/surface.rs`), checked against a ray marched in small steps | `walk`, `corners`, `Met` (test wrappers of core's) |
| `src/water/falls_walk.rs` | Tests of the CPU twin of the primary ray's meeting with one piece of falling water (`water_falls.wgsl` `fall_segment`; core's `FallSegment::meet`, `water/walk/fall.rs`): the slab or round rod, its square-cut ends and bent normal, checked against a ray marched in small steps; consecutive pieces join without a gap or step, a sheet is as thick as its water from the arc outward | `meet` |
| `src/passes/sway.rs` | The foliage sway's passes, one timed pass "sway": the field (`sway_field.wgsl`), the check and the rewrite (`sway_rewrite.wgsl`, indirect) | `SwayPass` (`new`, `rebuild`, `wanted`, `world_changed`, `prepare`, `record`), `FIELD_SHADER`, `REWRITE_SHADER` |
| `src/passes/spray.rs` | The spray pass, the particle pass: CPU points packed in four words, lit and drawn into a u32 depth buffer as turned cubes and plates (a ray-box test per pixel), index resolve with the sun and sky shares; fire's flames (`spray/flames.rs`) and the water's drops in the same buffers | `SprayPass` (`upload`, `record`, `count`, `upload_bytes`), `SprayUniform` (64 B: foam, the flames' lights, budget, depth cull and clock), `PARTICLE_POINTS`, `FLAME_SLOT_BASE`/`FLAME_SLOTS` (the ramp's 256 colour slots), `DROP_BASE` (4,352), `SPRAY_POINTS` (45,312 < 2^16), `INDEX_BITS`/`SHARE_BITS` (16/8, the index word), `ROW_GROUPS` |
| `src/passes/spray/flames.rs` | Fire's flames in the spray pass: the lights' buffer (doubles when outgrown) and their budget steps, the depth tiles, the list's counts and big units, the unit slots (the frame's budget, one per `[fire] pixels_per_unit` internal pixels, sized again when it changes), the indirect dispatches (`flame_list.wgsl` `tiles`, `count`, `emit`, `args`), the flame ramp's colour slots (written when the look changes) | `FlameDraw` (`upload`, `resize`, `record`, `clear`, `budget`, `hides`, `is_active`, `bytes`), `BIG_CAP`, `HEAD`, `TILE` |
| `src/passes/spray/water.rs` | The water's GPU visual spray (water core 0): a ring of `WaterSprayLook::cap` GPU drops (40,960 by default and at most) spawned from the events (at most 8,192 a frame) and off the sea's white crests in a storm (`CrestSpray`, from level 0's wave map), flown and collided on the GPU, drawn as voxel cubes by the spray pass; the ring, the uniform, the stats' bookkeeping | `WaterSpray` (`prepare`, `record`, `clear`, `is_active`, `set_waves`), `SprayWaterUniform`, `CrestSpray`, `CREST_DROPS`, `CREST_SAMPLES`, `WATER_SPRAY_CAP`, `WATER_SPRAY_MAX`, `WATER_SPRAY_MIN`, `SPAWN_CAP`, `MAX_LIFE_S`, `LIVES`; `SprayPass::prepare_water`; `Renderer::water_spray_look`, `Renderer::water_spray_stats` |
| `src/passes/spray/water/look.rs` | GPU water spray look tuning (densities, size, snapping, drag, run-up, ring cap) and spawn stats (`--bench`); re-exported from `passes::spray::water` | `WaterSprayLook`, `WaterSprayStats` |
| `src/passes/spray/water/spawn.rs` | From the water's presentation events to the frame's spawn groups: each event's share of drops and its group measured from the anchor (the CPU half of `spawn`) | `SpawnGroup` (WGSL twin, re-exported), crate-private `share`, `group`, `life_class` |
| `src/passes/lighting.rs` | Sun shadow (`main`, queued sun rays in `main_sun`) then GI bounce (`bounce`) in one pass: layout, bind groups, pipelines and their variants (`GI_RAYS`, `TRANSMISSION`; `TRACE_LIQUID_ENTRY` on all; `specular_water`, the `specular` entry with the moving water's walk, run while there is moving water); the water's bindings (`water/bind.rs`) | `LightingPass` (`set_moving_water`), `LIGHTING_CONSTANTS` |
| `src/passes/lighting/record.rs` | The frame's dispatches (direct, the sun queue, bounce, deferred; split timing) and the other entries' (`cache_update`, `specular`, `ao`); the moving water's variants chosen while there is moving water | `LightingPass::record` (`record_cache_update`, `record_specular`, `record_ao`), `SplitWrites` |
| `src/passes/lighting/defer.rs` | Deferred translucency and the sun queue: the queues and the `DEFER_TRANSLUCENT` and `deferred` pipelines (on Metal `deferred_direct` and `deferred_bounce`; refused variants take the superset variant; `deferred_water`, the deferred translucent entry with the moving water's walk); the queues at bindings 20-22 | `DeferQueue`, `DeferPipelines` |
| `src/passes/cache.rs` | The light pages' shared buffers (bindings 48 words, 49 `cache_data`, 53 params for every user) and their sample queue, parameters and upkeep recording ; `cache/changed.rs` the changed-brick set, `cache/bricks.rs` `BrickBits`, a frame's changed bricks and neighbours as a bitmap per level and their chunks (the light store's invalidation), `cache/readback.rs` the blocking readback, `cache/pages.rs` the light pages' allocation (`ensure_light`: tried once under one out-of-memory scope; a pool that does not fit leaves the pages off) and stats readback, `cache/buffers.rs` the word, data, parameter and argument buffers | `RadianceCache` (`new`, `layout_entries`, `bind_entries`, `dispatch_args`, `ensure_light`, `prepare`, `light_on`, `record_clear`, `record_light_resolve`, `record_compact`, `record_update`, `record_apply`, `read_light_stats`), `CacheParams` (144 bytes), `CACHE_FLAG_PAGES`, `CHANGED_LIST`, `DIRTY_SET_SIZE` |
| `src/passes/light_pages/park.rs` | Baked light kept in RAM: `PageKey`, `Stamp`, `LightPark` (the byte-budgeted store, oldest out first, `invalidate` of a brick and its 26 neighbours, `invalidate_chunk` of a chunk's picked bricks as one range), `records` (a park slot's readback), `slot_pages` (its pages, built on a worker), `RestoreTable` (mirror of the GPU restore table and its arena ring, `remove_chunk`); tests (budget never passed, ring eviction) | `PARK_VEC4`, `MASK_WORDS`, `RESTORE_SLOTS`, `ARENA_VEC4`, `PARK_LAG`, `PARK_EVERY` |
| `src/passes/cache/fill.rs` | How full the light store is for the F6 overlay: a ring of small readbacks of the pages' work counters, read when landed, never waited for; `LightFill`; test | `RadianceCache::record_fill_copy`, `fill_after_submit`, `light_fill` |
| `src/passes/cache/park.rs` | The RAM store frame by frame: `park_windows` (park frames, chunks back in their window), `park_begin` (read back at a fixed lag, invalidate: the last `PARK_LAG` frames' changes after a readback, else the frame's own, by chunk range over their bitmap; upload restores), `record_park_copy`, `park_after_submit` (its map's callback hands the slot's pages to a worker), `ParkStats`; test that the own list removes what every recent list removes | `RadianceCache::park_*` |
| `src/passes/light_pages/mod.rs` | The light pages: parameters (`light_rate`/`light_near` refresh by screen size, `epoch`, `direct_near`, `page_flags`), pool sizes from the settings and the binding limit, the regions of the word and data buffers, the upkeep pipelines of `light_build.wgsl` and `light_queue.wgsl`, stats | `LightParams`, `LightConfig`, `LightLayout`, `LightStats`, `LightPipelines` (`record_resolve`, `record_build_and_queue`: indirect dispatches sized on the GPU, `ARGS_*`), `REFRESH_NEAR=8`, `HEADER_BYTES`, `BLOCK_BYTES`, `ENTRY_BYTES=16`, `MAX_REFRESH=2^18`, `MAX_BUILDS=4096`, `CD_BUILDS=256`, `AUTO_POOL_BYTES=1 GiB`, `DIR_*`, `ITEM`, `bake_flags`, `MAX_BATCH` |
| `src/passes/light_pages/index.rs` | CPU twin of the pages' index maths with tests: exposure masks and prefixes, entry index and inverse, RGB9E5 and dithered rounding, k-th free bit | `Exposure`, `VoxelClass`, `exposed`, `pack_rgb9e5`, `unpack_rgb9e5`, `quantize`, `free_prefix`, `kth_free`, `HEADER_WORDS=176` |
| `src/passes/binding_budget.rs` | Test only: every heavy pipeline's buffer bindings on both world layouts against Metal's 29 | `every_layout_fits_metals_buffer_budget` |
| `src/passes/history_mip.rs` | History mip chain of the raw indirect, dispatched inside the temporal timed pass | `HistoryMipPass` (`dispatch`), `PIXELS_PER_GROUP=16` |
| `src/passes/sky.rs`, `passes/sky/uniforms.rs` | Sky lookup tables: transmittance and multiple scattering when the air changes, sky view, ambient cube and aerial perspective every frame; the group 3 layout and bind group every sky reader uses, with the sky frame uniform, the voxel clouds' cell window and their shadow map, and fire's smoke's two light fields (b10, b11) | `SkyPass` (`update`, `record`, `read_layout`, `read_group`, `sky_frame_buffer`, `cloud_cells`, `cloud_shadow`, `smoke_light`), `AtmosphereUniform` (144 B, `counter_illuminance`), `SkyFrameUniform` (688 B: stars, `CloudFrame`, `CloudLevels`, `SmokeFrame`), `camera_in_unknown_space`, `SKY_FLAG_STARS`, `SKY_FLAG_CLOUDS`, `SKY_FLAG_UNKNOWN`, `SKY_FLAG_SMOKE`, `TRANSMITTANCE_SIZE`, `MULTISCATTER_SIZE`, `SKY_VIEW_SIZE`, `AERIAL_SIZE`, `AERIAL_MAX_KM`, `LUT_FORMAT` |
| `src/passes/clouds.rs`, `passes/clouds/uniform.rs`, `passes/clouds/view.rs` | The voxel cloud volume (D, sky.md): the toroidal column window's new strips, the block tops and the shadow map in pass "clouds"; the eighth-rate walk and the reprojecting resolve in pass "cloud_view" after the fog (`view.rs`: its targets, 4x2 tiles); off by `RenderSettings::clouds` | `CloudPass` (`new`, `rebuild`, `resize`, `prepare`, `record_field`, `record_view`, `active`, `history`, `history_parity`: the smoke view composites over the resolved clouds), `CloudFrame` (144 B, in `SkyFrameUniform`), `CloudInputs`, `cloud_frame`, `refresh_rects`, `field_of`, `WINDOW_CELLS`, `BLOCK_CELLS`, `SUPER_BLOCKS`, `WINDOW_BYTES` |
| `src/passes/temporal.rs` | History mip dispatch then temporal accumulation, one bind group per parity | `TemporalPass` |
| `src/passes/atrous.rs` | À-trous iterations, bind groups `[parity][iteration][last]` | `AtrousPass`, `AtrousParams` |
| `src/passes/exposure.rs` | Auto exposure histogram and adaptation, the exposure uniform and state the composite binds; key and reference luminance come from `look.toml` and the uniform carries the look grade | `ExposurePass` (`write`, `record`, `read_state`, `uniform`, `state`), `ExposureUniform` (`key`, `reference_log2`, `grade`), `ExposureReading`, `EXPOSURE_FLAG_*`, `HISTOGRAM_BINS=128`, `METER_STEP=4`, `METER_LOW_FRACTION`, `METER_HIGH_FRACTION` |
| `src/passes/composite.rs` | Fullscreen triangle render pass; rebuilt per output format; draws the spray (bindings 14-15) | `CompositePass` |
| `src/view_model.rs`, `src/passes/view_model.rs`, `src/renderer/view_models.rs` | The held view's pass after the composite: shapes uploaded once, per frame one uniform of up to two posed draws (screen rectangles, grid transforms), a render pass walking each grid in view space, lit, exposed and tone mapped, blended over the frame; the pipeline built on the first frame that draws, no pass while nothing is held (timed as `view_model`) | `ViewModelShape`, `ViewModelColour`, `ViewModelDraw`, `ViewModelLight`, `ViewModelFrame`, `ViewModelInstance`, `ViewModelUniform`, `ViewModelColourGpu`, `MAX_VIEW_MODEL_DRAWS=2`, `ViewModelPass` (`set_shapes`, `set_frame`, `prepare`, `record`, `invalidate`), `Renderer::set_view_models`, `Renderer::set_view_model_frame` |
| `src/passes/emissive.rs` | ReSTIR DI for emissive voxels: presampled subsets, resampling, one shadow ray; buffers made with the first lights; the held torch light as light index `count` and the flicker; `cache_emissive` for the light pages' samples | `EmissivePass` (`upload`, `prepare`, `record`, `record_cache`, `active`), `LightParams` (64 B), `DiReservoir`, `SUBSETS=64`, `SUBSET_SIZE=256`, `CANDIDATES=8` |
| `src/passes/specular.rs` | GGX specular: lighting's `specular` entry and the resolve as indirect dispatches sized from the glossy flag | `SpecularPass` (`record`) |
| `src/passes/fog.rs` | Froxel fog: `fog_light` and `fog_integrate`; emitters and the sky probe; fire's smoke left the medium for its own volume (`passes/smoke.rs`) | `FogPass` (`write`, `set_emitters`, `record_emitters`, `record`), `FogSettings`, `FogUniform`, `FOG_FLAG_EMITTERS`, `FOG_FLAG_SKY`, `COVERED_SHADOW_DISTANCE`, `camera_covered`, `FOG_SIZE=160x90x64`, `FOG_NEAR`, `FOG_FAR` |
| `src/passes/smoke.rs`, `passes/smoke/view.rs` | Fire's smoke volume on the GPU (lighting.md "Smoke"): pass "smoke" (the step: clear, list, advect and spread, inject, the light fields, `smoke_step.wgsl`) on frames with a step, pass "smoke_view" (the half-resolution walk and the depth-aware resolve over the clouds into `GBuffer::clouds`, `smoke_view.wgsl`; `view.rs` holds its layouts, groups and half-resolution targets) after the cloud view; nothing encoded without smoke | `SmokePass` (`new`, `rebuild`, `resize`, `prepare`, `stepping`, `active`, `record_step`, `record_view`, `restart`), `SmokeFrame` (96 B, in `SkyFrameUniform`), `SmokeLevel` (32 B), `SmokeFrameInputs`, `light_field`, `light_read_entry`, `LIGHT_FORMAT` (rgba8unorm, a value per 2x2x2 cells, four a texel), `LIGHT_SIZE` |
| `src/passes/fog/defer.rs` | Deferred translucency of `fog_light`: the froxel queue, `fog_light_deferred` | `FogQueue`, `FogDeferPipelines` |
| `src/passes/fog/emitters.rs` | `fog_emissive`'s pipelines (the sky grid's), volume (1x1x1 dummy while off) and group; timer slot "fog_emissive" | `FogEmitters` (`configure`, `record`, `prepare_grid`), `LightBuffers` |
| `src/passes/fog/sky_grid.rs` | The fog's cached sky visibility: a 128x64x128 window of 1 m cells round the camera, traced on request, forgotten round changed bricks | `SkyGrid`, `SkyGridParams`, `GRID`, `CELLS`, `SWEEP`, `MAX_CHANGES` |
| `src/passes/taa.rs` | TAA after the exposure pass; adds the bloom's glow (binding 24); below resolution scale 1 the upscaling pair `taa_current` + `taau` into the output-size history (b16/b17) | `TaaPass` (`record`, `internal_groups`, `record_internal`: FSR 1's internal-size TAA) |
| `src/upscale/mod.rs` | The upscaler registry (docs/systems/upscaling.md): which upscaler, quality modes, availability, jitter sequences, the backend trait | `Upscaler` (`BUILTIN`, `parse`, `jitter`, `compiled`), `UpscaleQuality`, `Availability`, `UpscaleFrame`, `UpscaleContext` (`record_raw` for raw API backends), `UpscaleBackend`, `halton_jitter`, `jitter_phases`, `unavailable_reason`, `quick_availability` |
| `src/upscale/stage.rs` | The stage the frame runs after the exposure when the upscaler is not TAAU: lazy backends, fallback, the inputs pass, timing; `select` frees the previous upscaler's resources on a switch | `Upscaling`, `StageFrame` |
| `src/upscale/inputs.rs` | The inputs pass (`upscale_inputs.wgsl`): colour, depth, motion, masks, RR guides | `UpscaleInputs`, `UpscaleInputsPass`, `UpscaleMasks`, `UpscaleUniform` |
| `src/upscale/fsr1.rs` | AMD FSR 1 (EASU + RCAS) | `Fsr1`, `Fsr1Uniform` |
| `src/upscale/fsr3/` | The FSR 3.1 port: constants and passes (`mod.rs`), bind groups (`bindings.rs`), resources (`resources.rs`) | `Fsr3`, `Fsr3Constants` |
| `src/upscale/dlss/` | Feature `dlss`: NGX FFI (`ngx.rs`), the Vulkan instance and device with NGX's extensions (`vk.rs`), the backend (`mod.rs`) | `Dlss`, `vk::create_instance`, `vk::request_device` |
| `src/upscale/metalfx.rs` | Feature `metalfx` (macOS): MetalFX's temporal scaler | `MetalFx` |
| `src/renderer/upscale.rs` | The renderer's upscaler API | `Renderer::register_upscaler`, `upscaler_availability` |
| `src/passes/light_res.rs` | Half-resolution lighting (`lighting_scale` 0.5): the lighting G-buffer (filled by the primary pass) and frame group, timed pass "upsample" (after specular) | `LightRes` (`resize`, `gbuffer`, `frame_group`, `write_uniforms`, `record_upsample`) |
| `src/passes/face_light.rs` | One light per voxel face of a dynamic object for each `FaceTerm`: timed pass "face_light" (the denoised indirect light, internal size, after the upsample) and "face_emitters" (ReSTIR DI's emitter light, lighting size, before the temporal pass), recorded only while objects exist; only the 8x8 tiles the objects' screen boxes touch work | `FaceLightPass` (`prepare`: the tile mask, `resize`, `record`), `FaceTerm`, `SLOTS` |
| `src/passes/ao.rs` | Short-range ambient occlusion, timed pass "ao" after the lighting pass: lighting's `ao` entry traces the rays, `ao.wgsl`'s `ao_resolve` filters them on the pixel's plane and accumulates them; `shade.wgsl` multiplies the result into the indirect light | `AoPass` (`new`, `rebuild`, `resize`, `record`), `SHADER` |
| `src/passes/bloom.rs` | Bloom, timed pass "bloom" after the exposure pass: soft-knee bright-pass of the exposed scene (spray and flame points included) at a quarter resolution, a 13-tap down chain of `BLOOM_LEVELS` and tent upsampling; TAA and the composite add `GBuffer::bloom_up[0]` | `BloomPass` (`new`, `rebuild`, `resize`, `record`), `chain_weight`, `SHADER`, `BLUR_SHADER` |
| `tests/gpu_trace.rs` | GPU-vs-CPU traversal, objects, beam, offscreen frame, exact skips | see §5 |
| `tests/gpu_sway.rs` | The foliage sway on the GPU: a meadow with blades and trees; GPU and CPU traces exact after the sway passes, the rewritten pool equals `World::swayed_voxel`, also while windows move and bricks change | `gpu_trace_matches_cpu_raycast_with_sway`, `rewritten_pool_is_the_swayed_world`, `moved_windows_and_edits_keep_the_rewrite_exact` |
| `tests/gpu_attr.rs` | Attribute pages read back through `attr_lookup` | see §5 |
| `tests/gpu_clouds.rs` | The GPU cloud field equals `lithium_core::clouds::CloudField` at 8,192 cells over five fields | `the_gpu_cloud_field_equals_the_core_field` |
| `tests/gpu_ocean.rs` | The drawn sea is the simulated one: the ocean's transforms of cascades 1 and 2 against `lithium_core::sea::Sea::sample` at the texels the grids share (millimetres), the height free of displacement, and `ocean_sample` against `Sea::sample` at points of the world | `the_drawn_sea_is_the_simulated_sea`, `the_wave_maps_read_the_sea_where_it_is` |
| `tests/gpu_light_pages.rs` | Light pages end to end: the same bytes every run, the baked sky lights the sunlit room as live rays do, the baked emitters match traced ones, a lamp-lit wall as steady, the baked room follows a new sun at once | `light_pages_render_the_same_bytes_every_run`, `the_baked_sky_lights_the_sunlit_room_as_live_rays_do`, `baked_emitters_match_traced_ones`, `a_lamp_lit_wall_is_as_steady_with_pages`, `the_baked_room_follows_a_new_sun_at_once` |

### 2.4a lithium-content (`crates/lithium-content/src/`)

| File | Responsibility | Key items |
|---|---|---|
| `lib.rs`, `../build.rs` | Content packs: load (every file required), find, the built-in pack (`build.rs` embeds the pack named by `LITHIUM_DEFAULT_PACK`, `crates/lithium-content/pack` when unset: every TOML file, its sample files and its `fonts/`), building the generator and rules for a session | `ContentPack` (`builtin`, `load`, `find`, `sample_source`, `font_bytes`, `pipeline`, `rules`, `install`; fields `id`, `source`, `materials`, `generator`, `rules`, `tools`, `gusts`, `look` (`look.toml`), `items` (`items.toml`), `ui` (`ui.toml`), `view_models` (`viewmodels.toml`, the held view)), `PackId`, `PackSource`, `ContentError` (`Missing` names a missing file), `files` (`ALL`), `DEFAULT_CONTENT_DIR`, `CONTENT_DIR_ENV`, `prelude` |
| `ui.rs` | `ui.toml`: the menus' and HUD's theme as data: colours, the drawing style, corners, spacing, text sizes, font paths; unknown keys and bad values refused | `UiTheme` (`from_toml`, `validate`), `UiColors`, `UiShape`, `UiStyle` (`ALL`, `name`), `UiSpacing`, `UiText`, `Rgba` (`parse`, `to_hex`), `UiThemeError` |
| `items.rs` | `items.toml`: the hotbar and inventory items and the default hotbar, checked against the pack's materials, tools and gusts | `ItemRegistry` (`from_toml`, `check`, `known`, `items`, `get`, `index_of`, `push`, `hotbar`, `set_hotbar`, `categories`), `Item`, `ItemUse`, `ItemFileError`, `HOTBAR_SLOTS=9` |
| `tests.rs` | The example pack equals the engine defaults (`LITHIUM_WRITE_EXAMPLE_PACK=1` rewrites it), the default pack loads, optional files default, broken files are named, the example pack generates | see §5 |

### 2.4c lithium-entity (`crates/lithium-entity/src/`)

| File | Responsibility | Key items |
|---|---|---|
| `lib.rs` | Crate docs, modules, re-exports | |
| `config.rs` | `player.toml`: the controller's name, the walking box, the walker's numbers | `PlayerConfig` (`from_toml`, `validate`), `PlayerConfigError` |
| `command.rs` | `lithium.spawn_entity` / `lithium.despawn_entity` / `lithium.teleport_entity` / `lithium.player_input`: payloads, handlers, the state shared with the system | `SpawnEntity` (`encode`, `decode`), `SpawnEntityHandler`, `DespawnEntityHandler`, `TeleportEntityHandler`, `PlayerInputHandler`, `Shared`, `SharedState`, `despawn_payload`, `teleport_payload`, `SPAWN_ENTITY`, `DESPAWN_ENTITY`, `TELEPORT_ENTITY` |
| `correct.rs` | `lithium.player_state` (networking): the authority's correction of one player's transform and movement state, the input kept | `PLAYER_STATE`, `state_payload`, `read_state_payload`, `PlayerStateHandler`; `EntitySystem::correction`, `EntitySystem::step_detached` (prediction) |
| `store.rs` | Players' transforms and movement states in vectors sorted by serial | `Entities` (`insert`, `remove`, `set_transform`, `transform`, `player`, `players`, `iter`), `EntityId`, `Transform` |
| `system.rs` | The per-step work: take in queued spawns, despawns and inputs, run the controller, the entity hash, CPU stats (the session's `EntityStep`); the save section's read and write | `EntitySystem` (`new`, `with_controllers`, `register_commands`, `spawn_player`, `send_input`, `queue`, `despawn`, `save_section`, `check_section`, `load_section`, `update`, `config`, `stats`), `EntityStats`, `EntitySystemError` |
| `player.rs` (+ `player/tests.rs`) | The player as an entity: its input and command payload, its state, the `Controller` trait and registry, the walker's numbers | `PlayerInput` (`encode`, `decode`, `quantised`, `look`; the glider's `steering` and `stick`), `PlayerState` (`glider`, `water`: the water carrying it), `MoveMode`, `Controller`, `Control`, `ControllerRegistry`, `WalkerParams` (`water_carry`), `PLAYER_INPUT` |
| `walker.rs` | The default controller, `Walker` (walk, swim, glide, fly; sweep, step, snap down, pushes and weight on objects); the chest in the water by the sea's drawn surface and the swimmer carried by the water's velocity | `Walker`, `player_box`; crate-private `start`, `weigh`, `in_liquid`, `chest`, `waves_at`, `wet_at`, `water_velocity` |
| `carry.rs` | `lithium.carry_object`: pick up by serial, throw, drop; the player's `Holding` (saved, hashed); its `Push::Hold` / `Push::Release` after each controller step | `CARRY_OBJECT`, `CarryOrder`, `Holding`, `carry_payload`, `decode_carry`, `hold_target`, `hold_look`, `CarryObjectHandler` |
| `glider.rs` (+ `glider/tests.rs`) | The glider: wings opened by Space while falling, a wing with lift, drag and a stall in the world's wind, an attitude the three steerings turn, the boost, slides and crashes | `Steering`, `GliderParams` (`[glider]`), `GliderState`; crate-private `Wing`, `fly`, `glide`, `open`, `close`, `presses`, `fade_carry` |
| `save.rs` | The entity save section `lithium.entities` (version 7: the carried water): every float as its bits, the transform and the player state | `ENTITY_SECTION`, `EntitySaveError` |
| `testutil.rs` | Test worlds (flat, steps and bumps) | |

### 2.4d lithium-net (`crates/lithium-net/src/`)

| File | Responsibility | Key items |
|---|---|---|
| `lib.rs` | Crate docs, modules, re-exports, constants, errors | `DEFAULT_PORT` (7700), `CHECKPOINT_STEPS` (120), `NetError` |
| `codec.rs` | The byte writer and checked reader | `Out`, `In`, `DecodeError` |
| `protocol.rs` | The messages, their tags and bytes; round-trip and junk tests | `ServerMsg` (`Info`, `Reject`, `Welcome`, `SnapshotPart`, `Commands`, `Frontier`, `Checkpoint`, `Refused`), `ClientMsg` (`Hello`, `Request`, `NeedRepair`), `Request`, `PROTOCOL_VERSION`, `NO_PLAYER`, `MAX_REPAIR_REQUEST` |
| `identity.rs` | What peers must agree on; the handshake's comparison | `NetIdentity` (`of`, `mismatch`, `save_identity`) |
| `transport.rs` | renet's channels over UDP (netcode, unsecured) or an in-memory network | `ServerLink` (`udp`, `Local`), `ClientLink` (`udp`, `local`), `LocalNet`, `connection_config`, `protocol_id`, `RELIABLE`, `UNRELIABLE` |
| `host.rs` | The traits the game around a server or client implements | `NetWorld` (`parts`), `NetHost` (`identity`, `seed`, `spawn_point`, `at_checkpoint`), `NetPeer` (`identity_for`, `load_snapshot`) |
| `server.rs` | The server: connections, handshake, the outbox per client, broadcasting the log and the frontier, checkpoints (joiners' players, corrections, settle, repairs, hashes, snapshots) | `Server` (`new`, `with_policy`, `poll`, `step_limit`, `at_checkpoint`, `capture`, `send`, `shutdown`, `clients`, `playing`, `take_events`), `ServerConfig`, `ServerEventKind` |
| `server/requests.rs` | Applying requests: rate limit, policy, the authority's serials, per-client undo histories, log tags; a cut and hold (the hold built from `ServerConfig::carry`) | crate-private `Server::apply_requests` |
| `policy.rs` | What a client may do; carry orders within the pack's `[carry]` | `CommandPolicy` (`check`, `may_undo`), `DefaultPolicy`, `Sender` (with `carry`), `command_point` |
| `client.rs`, `client/checkpoints.rs`, `client/requests.rs` | The client: handshake, snapshot, messages and catch-up; the stream into the replay session and the checkpoints (settle, repairs, comparison); requests and inputs, and the server's serials for its cuts (`ClientEvent::Cut`) | `Client` (`connect`, `local`, `poll`, `catch_up`, `request`, `command`, `send_input`, `flush`, `prediction_target`, `disconnect`), `ClientConfig`, `ClientState`, `ClientEvent`, `ClientStats` |
| `predict.rs` | The local player's prediction from the confirmed state | `Predictor` (`sent`, `acked`, `refused`, `predict`, `last`), `MAX_PREDICT_STEPS` |
| `digest.rs` | Chunk hashes at checkpoints: the server's changed chunks, the client's comparison, stale chunks, pending repairs | `ServerHashes`, `ClientHashes` (`from_snapshot`, `compare`, `repaired`, `stale`) |
| `snapshot.rs` | A join snapshot (a save in memory) and the checkpoint's water settle | `write_snapshot`, `settle` |
| `headless.rs` | A world without a window: pack, generator, world, streamer, session with the simulation and players; serving and playing frames; saves and loads | `HeadlessWorld` (`new`, `stream_in`, `stream`, `follow_players`, `serve`, `play`, `save_to`, `load_bytes`, `load_file`, `players`), `HeadlessConfig`, `into_replay` |

### 2.4b lithium-audio (`crates/lithium-audio/src/`)

| File | Responsibility | Key items |
|---|---|---|
| `lib.rs` | Crate docs, modules, re-exports, `prelude` | |
| `engine.rs`, `engine/{content,music,step}.rs` | `AudioEngine`: construction from an `AudioContent` (table, sample source, samples on or off, tools, music; the sample library loaded once), `collect` (swap the observer's lists), `update` (map, water gather, aggregation, acoustics every 0.1 s, events, parameter push, pausing silent tracks); the acoustics step and sends | `AudioEngine` (`new`, `with_registry`, `collect`, `update`, `settle`, `emit`, `reset`, `set_muted`, `set_acoustics`, `capture_output`, `report`), `AudioInputs`, `AudioContent` |
| `soundmap.rs`, `soundmap/{slots,chunk,worker}.rs` | The sound map: slots and the material table, per-brick counts with surfaces, chunk records with centroid sums, the counting thread, the scan of the level 0 table, journal patches, slot deltas for rule events | `SoundMap` (`update`, `watch`, `chunk_map`, `reset`, `deltas`, `stats`), `SlotTable` (`build`, `slot`), `count_brick`, `BrickData`, `ChunkSound`, `SlotDelta`, `MAX_SLOTS=24`, `CHUNK_M`, `BRICK_M`, `with_brick` |
| `aggregate.rs` | Quadrant emitters with cos² shares, heroes with hysteresis, smoothing, layer drive | `Aggregator` (`update`, `emitters`, `plans`, `emitter_name`, `flow`, `foam`), `VirtualEmitter`, `CategoryPlan`, `quadrant_shares`, `attenuation`, `D0_M`, `HERO` |
| `category.rs`, `layers.rs` | Categories (`[category.*]`), the `AmbienceRegistry` (game ids from 1000) and `AmbienceLayer` trait; the twelve built-in layers | `CategoryDef`, `Special`, `AmbienceRegistry` (`with_builtin_layers`, `register`, `register_layer`, `remove`, `get`), `AmbienceLayer` (`chunk_weight`, `drive`), `DriveContext` (`rush`: the glider's airspeed), `EmitterInput`, `Drive`; `OpenAir`, `GlideRush`, `WindRustle`, `GustRustle`, `Fire`, `Flow`, `WhiteWater`, `Shore`, `Birds`, `Insects`, `Cave`, `Count`, `bird_activity`, `energy_level` |
| `acoustics.rs`, `acoustics/ray.rs` | The `Acoustics` trait, the room estimate and occlusion types, Maekawa; `RayAcoustics` (listener rays, occlusion with transmission, detours, on the calling thread) | `Acoustics`, `RayAcoustics`, `AcousticMaterials`, `RoomEstimate`, `OcclusionQuery`, `Occlusion`, `AcousticResult`, `maekawa_db`, `cutoff`, `golden_directions` |
| `footsteps.rs`, `engine_events/ground.rs` | The walker's steps: the `[footsteps]` table, the cadence state machine (phase from the body's own speed, landings after real falls), level and tone by speed; the material under five points of the foot | `FootstepConfig`, `Cadence`, `Gait`, `Footfall`, `AudioEngine::ground_under` |
| `music/{mod,config,playlist,environment,drift}.rs` | The music service: `music.toml`, the track picker and fades, the cave, water and wind colouring from the acoustic state, the swell and balance; the engine steps it each frame (`engine/music.rs`) | `MusicService`, `MusicConfig`, `Track`, `Playlist`, `Cue`, `Processor`, `MusicEnv`, `Processing`, `MusicDrift`, `AudioEngine::{music, music_status, set_music_muted}` |
| `frame.rs` | The engine's frame: positions in `f32` metres from the listener's lattice point | `AudioFrame` (`at`, `to_frame`, `to_world`, `voxel`, `chunk`, `ray`, `shift_to`), `AudioEngine::frame` |
| `events.rs`, `engine_events.rs`, `engine_events/play.rs` | `SoundEvent`, compiled event specs (`Copy`) per material, rule, tool and name; events from the observer, impacts, rule slots, water entry, the walker, drips; playing them on the event voice pool with the set's pick, gain and pitch jitter, and the sample log | `SoundEvent`, `EventSpec`, `EventTable`, `MaterialEvent`, `Walker`, `AudioEngine::recent_samples`, `sample_plays`, `SAMPLE_LOG`, `IMPACT_INTERVAL_S`, `STARTLE_*` |
| `table.rs`, `sound_ref.rs` | `sounds.toml`: schema, parse, check and write, registry in dependency order, material lookup with defaults, every reference by key, stripping and laying over samples (no built-in table: every pack ships the file); sound references (procedural voice plus optional sample set) | `SoundTable` (`from_toml`, `check`, `to_toml`, `to_pack_toml`, `registry`, `material_sound`, `sample_files`, `referenced_sets`, `for_each_ref`, `without_samples`), `MaterialSound`, `RuleSound`, `ToolSound`, `EventSound`, `SoundRef` |
| `samples.rs`, `sample_set.rs` | Sample decoding (16-bit mono, parallel, failures remembered and logged once) from a pack directory or embedded files, and the licence check; sample sets: picks, variation, loops, the library resolved against the bank | `SampleBank` (`load`, `load_many`, `insert`, `get`, `find`, `failed`, `bytes`), `Sample` (`at`, `seconds`), `SampleSource`, `check_licences`, `check_licence_text`, `licence_accepted`, `LICENCE_FILE`; `SampleSet`, `Pick`, `LoadedSet`, `SampleLibrary` (`load`, `find`, `pick`), `MAX_LAYERS` |
| `voice.rs`, `voices/` | The `Voice` trait and lock-free `VoiceControls`; the `VoiceRegistry` and the procedural voices; the event synth (sample playback); the looping sample voice (crossfades, layers); fundsp building blocks | `Voice`, `VoiceControls`, `Smooth`, `VoiceRng`, `VoiceRegistry` (`with_builtins`, `register`, `build`), `EventVoice`, `EventKind` |
| `mixer.rs`, `mixer/{kira_mixer,capture,reverb,limiter}.rs` | The `AudioBackend` trait and `NullBackend`; the kira mixer (spatial tracks, filters, sends, pausing), the device and capture outputs, WAV writing, the `ReverbBank` and the limiter | `AudioBackend`, `NullBackend`, `KiraMixer`, `KiraBackend` (`open_device`), `CaptureBackend` (`capture`, `output`), `CaptureOutput` (`render`, `render_into`), `write_wav`, `ReverbBank`, `slot_weights`, `Limiter`, `ListenerPose`, `EmitterState`, `RoomState`, `Volumes` |
| `report.rs`, `timing.rs`, `settings.rs` | `--audio-report` text; timing rings; machine settings | `AudioEngine::report`, `timing_report`, `Timings`, `Samples`, `AudioSettings` |

### 2.5 lithium-app (`crates/lithium-app/src/`)

| File | Responsibility | Key items |
|---|---|---|
| `lib.rs` | The library: every module, logger, clap, dispatch to `gen_stats::run`, `offscreen::run` or `app::run`; `pub mod settings`, `prelude` | `run`, `Cli`, `Command::GenStats`, `prelude` |
| `main.rs` | The `lithium` binary | `main` calls `lithium_app::run` |
| `cli.rs` | Rendering flags and parsers (`--settings`, `--preset`, `--no-settings`; `--levels`, `--resolution-scale`, `--stream-threads` are optional preset overrides); every float flag is finite and range-checked at parse time; exposure, haze, `--live-sim`; `--no-light-pages` | `RenderArgs`, `LightingArgs` (`apply`), `CameraArg`, `parse_camera`, `parse_finite` |
| `edits_cli.rs` | `--edits`, `--edits-from`, `--edits-at`, `--save`, `--load`, `--edit-bench`, `--record`, `--replay`, `--sim-checksum` (flags) | `EditArgs`, `EditList`, `apply_edits`, `parse_edits`, `bench` |
| `timed_edits.rs` | `--edits-at T:LIST`: edits applied as commands at a simulation time, mid-`--simulate` or mid-`--live-sim`, with the ticks until water moves there | `TimedEdits`, `TimedRunner`, `parse_timed_edits` |
| `destroy_cli.rs` | `--destroy`, `--destroy-from`, `--destroy-bench` | `DestroyArgs`, `run` |
| `destroying.rs` | Pending destroy events: every one computed on the work pool (a `Priority::Physics` lane, one plan at a time) and applied through the undo history at the first frame its plan is back; the frame that sends one waits `APPLY_WAIT` for it | `Destroyer` (`issue`, `update`, `pending`, `pending_origins`, `next_seed`, `clear`), `LastEvent`, `APPLY_WAIT` |
| `view_model.rs`, `view_model/tests.rs` | The held view in play: what each hand shows (the selected item's binding, the torch while the held light is on), the swing on the primary press (the edit tool's held mode), the equip on a change, idle and walk clocks, the draws and the torch's light handed to the renderer; off offscreen and in benches unless `--view-model` | `ViewModelArgs` (`--view-model`, `--view-model-item`, `--view-model-pose`), `HeldView` (`new`, `upload`, `frame`), `HeldInputs`, `OffscreenHeld`, `shapes` |
| `torch.rs` | Torches in the app: the torch item places one through the edit history (one stroke), Q with it held toggles the held light, `--place-torch`, `--held-torch` | `TorchArgs`, `TorchTool` (`new`, `toggle_held`, `lights`), `place`, `place_offscreen` |
| `sim.rs` | The tick simulation in the app: install, anchors, overlay line, ignite (the ignite item), save data | `SimArgs` (`--no-sim`, `--sim-tps`, `--sim-threads`), `install`, `simulation`, `set_anchors`, `ANCHOR_RADIUS_M`, `overlay_line`, `save_data`, `rule_table`, `after_load`, `key`, `ignite` |
| `particles.rs` | The particle system in the app: `--particles`, the per-frame glue (observer, spray throws, step, points, the landed remnants' `Deposit`) | `ParticleArgs`, `SceneParticles`, `present` |
| `record.rs` | `--record`, `--replay`, `--sim-checksum`: recordings with an anchor track and a load track, offscreen replay answering "loaded?" from the load track with a final hash check; an older recording format is refused by name | `Recorder` (`start`, `note_anchor`, `finish`), `replay`, `print_step_hashes` |
| `gen_stats.rs`, `gen_stats/find.rs`, `gen_stats/structures.rs` | The `gen-stats` subcommand: windows around the origin or `--at`, `--lod-window`, `--breakdown`, `--stages` (time per generator stage); `--find scar|tepui|salt-flat|karst|sea-cliff|fjord|glacier|frozen-lake|coast-columns|basalt|moor|channel|cenote` lists the craters, tepuis, salt flat, tower karst, sea cliff and fjord, glacier, basalt column, moor, channel or cenote points near a point with a camera for each; `--structures` lists the ruins (set, place, floor, size, age, a camera) | `GenStatsArgs`, `run`, `run_stages`, `print_breakdown` |
| `gen_preview.rs` | `--gen-preview PATH` (on the preview tiles): height, biome, surface material and cave maps from above, no GPU; `--gen-preview-stage` | `run` |
| `gen_stages.rs` | The `gen-stages` subcommand: the generator's catalogue as TOML, and a check of the pack's `generator.toml` | `GenStagesArgs`, `run` |
| `worldgen.rs` | Synchronous parallel generation of a level window (gen-stats only) | `generate_level`, `LevelGenReport` |
| `app/mod.rs` | Interactive app: winit `ApplicationHandler`, per-frame loop (a menu pauses the player's input, the steps and painting), the GUI's actions; after `--bench`, the simulated against the real time | `run`, `App` (`frame`, `hud_actions`, `toggle_walk`, `set_grab`) |
| `app/files.rs` | Save (F5), load (F9), a slot, a new world, and what follows replacing the world | `App` (`save`, `load`, `load_slot`, `new_world`) |
| `app/console.rs` | The console in the window: `App` as the commands' `Host` and `ConsoleWorld`, opening (`/`, T) and closing it (the mouse freed and grabbed again), running a line, the `--command` lines once the view has streamed in | `App` (`open_console`, `close_console`, `run_command`, `run_pending_commands`, `console_action`) |
| `console/mod.rs` | The reference client's console (docs/systems/console.md): its registry (own commands, the engine's `/time`, `/weather` and `/fill`, the game's), the input line's state (history, Tab, the fading log), offscreen `--command` | `Host`, `Dyn`, `registry`, `run`, `ConsoleState` (`open`, `close`, `take_line`, `history_up`, `history_down`, `tab`, `hint`, `report`, `visible`), `LogLine`, `LineKind`, `OffscreenHost`, `run_offscreen` |
| `console/commands.rs` | `/tp` (the teleport command), `/fly`, `/walk`, `/give`, `/seed`, `/save`, `/load`, `/host`, `/join`, `/leave`, `/players` | crate-private `register` |
| `console/ui.rs` | Painting the console in the pack's theme, taking Enter, Esc, Tab, Up and Down | `paint`, `ConsoleAction` |
| `actions.rs` | Named input actions and their bindings (step 1): the default table (key, mouse button, wheel direction or mouse motion with required modifiers, to an action), lookups where the chord needing the most modifiers wins, contexts (play while grabbed, global), conflicts, the held inputs; serde for the rebinding page | `Action` (`ALL`, `context`, `is_held`, `hotbar_slot`), `Input`, `Mods`, `Binding`, `Bindings` (`lookup`, `bound`, `conflicts`), `ActionInput` (`press`, `release`, `release_all`), `Context` |
| `app/input.rs` | What each action does: keys, mouse buttons and wheel directions are looked up in the bindings; 1-9 and the wheel select hotbar slots, Alt+wheel the radius, Q the held item's options (held: the radial menu; tapped: the next of brush shape and flatten, building snap, the held torch),. the building turn, E the inventory, Esc the pause menu (closes the inventory first, never quits); primary digs or removes a piece, secondary uses the held item | `App` (`key`, `mouse_button`, `wheel`, `start`, `end`, `step`, `open_radial`, `choose`, `tool_options`, `reselect`, `set_inventory`) |
| `hud/mod.rs` | The in-game GUI's state ([systems/gui.md](systems/gui.md)): the hotbar of item indices, selection to edit tool set-up, toasts, the flags | `Hud` (`new`, `save`, `note_status`), `Hotbar` (`from_names`, `names`, `select`, `scroll`, `item`, `set`), `apply_selection`, `HudInputs`, `HudActions`, `GuiArgs` (`--no-hud`, `--perf-overlay`, `--inventory`, `--screenshot-gui`), `ui` |
| `hud/hotbar.rs` | The hotbar strip on the layout grid, slots, swatches, the keys under it and the held item's fading line | `slot_rects`, `paint_keys`, `name_rect`, `paint_slot`, `swatch`, `item_line`, `paint`, `SLOT_PT` |
| `hud/top.rs` | The top line (time, sun or moon, walking, biome every 4 m) and the toast, in the theme's HUD colours | `TopInputs`, `ui`, `PANEL`, `TEXT` (the unthemed defaults, the perf overlay's) |
| `menu/mod.rs` | The game menus: the menus' state, what a screen asks for, the per-frame inputs | `Menu` (`new`, `open`), `MenuAction`, `MenuInputs`, `DevToggles`, `ui` |
| `menu/state.rs` | Which screen is open: a stack, Esc, back, play, quit to title; pure logic | `MenuState` (`new`, `top`, `is_open`, `pauses_sim`, `open`, `back`, `escape`, `play`, `back_to_title`), `Screen`, `SettingsTab`, `Transition` |
| `menu/screens.rs` | The title, pause, settings, world, new world, multiplayer, save, load and dev screens, built from `menu/layout.rs` | `backdrop`, `show` |
| `menu/saves.rs` | Save slots: the `*.lith` files of the saves directory, newest first; names, UTC dates, delete, a fresh name | `SaveList` (`of`, `refresh`, `path_for`, `get`, `newest`, `fresh_path`, `delete`), `SaveSlot`, `valid_name`, `format_utc` |
| `menu/world_form.rs` | The New world form: seed text (number, hashed word, random) and options | `WorldForm` (`world`), `parse_seed`, `random_seed` |
| `menu/settings_pages.rs` | The settings' Video, Audio and Camera tabs (the player options from A/B and F1; Video: preset, view distance, detail distance, upscaler (every built-in one and off, those that cannot run greyed with the reason), resolution, lighting quality, full-resolution sun, sharpness, god rays, fog slices, brightness, torch flicker, clouds, foliage animation, vsync, field of view) | `video`, `view_distance`, `upscaler`, `audio`, `camera` |
| `menu/controls_page.rs` | The settings' Controls tab: rebinding, conflicts, reset; the rebind capture | `ui`, `Menu::capture_input` |
| `ui_shots/mod.rs` | (test) Renders of the GUI without the game: the shots (screens, HUD, inventory, radial, console; hover and press), the fixture that draws them as `App::frame` does, the painted backdrop, the contact sheet; run by `scripts/ui_shots.sh` ([systems/gui.md](systems/gui.md#rendering-the-gui-without-the-game)) | `SHOTS`, `Shot`, `View`, `Pointer`, `Fixture` (`run`), `find_text`, `backdrop`, `ui_shots` |
| `ui_shots/raster.rs` | (test) A CPU rasteriser for egui's tessellated meshes: textures and their patches, top-left fill rule, bilinear reads, premultiplied blending | `Canvas` (`textures`, `draw`, `image`) |
| `ui_shots/rules.rs` | (test) The layout rules checked on every shot in both styles and two window sizes: overlaps, nesting, gaps, control heights, text on outlines, leaving the window ([systems/gui.md](systems/gui.md#layout-rules)) | `every_screen_keeps_the_layout_rules` |
| `actions/edit.rs` | Editing a bindings table and naming actions and inputs | `Bindings::{rebind, remove, of, merge_defaults}`, `Action::label`, `key_label`, `input_label`, `is_modifier` |
| `settings/prefs.rs` | `prefs.toml` beside `settings.toml`: look choices (fog slices, torch flicker, brightness, clouds, foliage animation), vsync, field of view, mouse, step smoothing, mute, music, bindings | `Prefs` (`load`, `save`, `bindings`, `apply_at_start`, `apply_fov`, `apply_mouse`), `VideoPrefs`, `CameraPrefs`, `AudioPrefs`, `path_beside`, `PREFS_FILE_NAME` |
| `app/gui.rs` | The frame's GUI pass: menus, F1 overlay and panels, A/B panel, edit previews, HUD | `App::paint_gui` |
| `new_world.rs` | A new world in the running session: reset in place, new generator and streamer, clock, day, wind, simulation, players, spawn camera | `NewWorld` (`args`), `Scene::new_world` |
| `app/menu.rs` | The app's side of the menus: who starts at the title, mouse and pause on transitions, doing a `MenuAction` | `starts_at_title`, `App::{transition, escape, menu_action}` |
| `net/mod.rs` | Multiplayer in the reference client (networking.md §3): the `--host`, `--join`, `--name`, `--allow-time`, `--allow-weather` flags, what the game is on the network, the address resolution | `NetArgs`, `Net` (`Off`, `Host`, `Client`; `is_on`, `client`, `line`), `resolve` |
| `net/authority.rs` | The tools' way to the world: the local edit history, or while joined an outbox of requests to the server (the tools call one API either way) | `Authority` (`local`, `set_remote`, `is_remote`, `apply`, `destroy`, `place`, `remove_piece`, `undo`, `redo`, `issue`), `Outbox` |
| `net/scene.rs` | `Scene` as the server's and the client's world (`lithium_net::NetWorld`, `NetHost`, `NetPeer`): its identity, saves at checkpoints, the join snapshot loaded into a replaying session | `Scene::net_identity` |
| `net/avatars.rs` | Remote players' figures: 23 cubes as particle points at each other player's feet, coloured from the serial; presentation only | `FIGURE`, `draw` |
| `app/net.rs` | The frame's network hooks: start, leave, poll, after the steps (server capture and frontier, client catch-up and checks), the local player's prediction, input, end of frame, events as toasts | `App::{start_net, leave_net, net_poll, net_after_steps, net_predict, net_send_input, net_end_frame}` |
| `menu/theme.rs` | The pack's `ui.toml` as egui values: the menus' `Style` (no state grows a widget), the layout grid (unit, gap, outline, inset, control height, label and value columns), the box colours and sizes, the HUD colours, the pack fonts as the `theme` and `logo` families | `Theme` (`new`, `font`), `Fonts`, `install_fonts`, `color`, `UNIT_PT`, `THEME_FAMILY`, `LOGO_FAMILY` |
| `menu/voxel.rs` | The boxes menus and HUD are drawn with, in the theme's style (flat, or sharp: a solid fill in a two-band groove lit from the top right, snapped to whole pixels); widget helpers that draw egui's widget frameless with the box behind, so states never change sizes; the test-only record of every box drawn | `paint`, `draw`, `block`, `Look`, `Part`, `State`, `button`, `button_sized`, `text_edit`, `panel`, `SHADE`, `DRAWN` |
| `menu/layout.rs` | The layout rules as the helpers every screen builds with: buttons in whole units, equal-width groups, form rows with a label column, toggles, sliders with value boxes, section lines ([systems/gui.md](systems/gui.md#layout-rules)) | `units`, `fit`, `button`, `wide`, `choice`, `choice_if`, `width_of`, `row`, `toggle`, `check`, `check_if`, `slider`, `heading`, `section`, `note` |
| `hud/perf.rs` | The F6 performance overlay: fps, p99, CPU, GPU, five slowest passes, sim, water, bricks, stream, sparkline | `PerfInputs`, `text`, `ui` |
| `hud/inventory.rs` | The E inventory: category tabs, search, item grid, drag and drop, brush row, buttons to F3/F6/F1, the hotbar as widgets | `ui` |
| `hud/radial.rs` | The hold-Q radial menu: hold, open, aim, pick or tap; the ring painted in the theme | `Radial` (`press`, `due`, `open_with`, `aim`, `hovered`, `release`, `cancel`), `RadialChoice`, `Release`, `pick`, `direction`, `paint`, `HOLD`, `DEADZONE`, `REACH` |
| `hud/use_item.rs` | Right click with the held item (torch, ignite, gust; the build and objects items take both buttons in `App`) | `right_click` |
| `hud/store.rs` | `hud.toml` beside `settings.toml`: the hotbar per pack | `HudFile` (`load`, `save`), `path_beside`, `HUD_FILE_NAME` |
| `hud/tests.rs` | Hotbar names, wheel and wrap; selection set-up; the file per pack; toasts; the perf text; every part drawn headless; `hud_cost` (ignored, timing) | |
| `audio.rs` | The sound engine in the client: flags, the device or null output, the per-frame update after `Session::update` with the camera and the walker, mute, overlay line, timings | `AudioArgs` (`--no-audio`, `--audio-render`, `--audio-seconds`, `--audio-report`, `--audio-samples`), `AudioView` (`interactive`, `offscreen`, `with_backend`, `update`, `toggle_mute`, `print_timings`) |
| `audio_offline.rs` | `--audio-render` / `--audio-report`: the scene on a fixed clock through the capture output, no GPU; `--fly` for the flight cost | `run` |
| `gfx.rs` | Window, surface, renderer and egui glue; F12 screenshots | `Gfx` (`create`, `reconfigure`), `Egui`, `paint_egui`, `present_mode`, `save_screenshot` |
| `scene.rs` | World, content pack, generator, streamer, camera, settings, physics and simulation of a session; built from a `MachineSettings`; the spawn under the clouds | `Scene` (`build(args, &MachineSettings)`, `pack`, `fly`, `stream_in`), `world_config` (gen-stats), `default_camera`, `spawn_xz`, `spawn_ceiling`, `FLY_CLEARANCE` |
| `settings/mod.rs` | Machine settings: what a machine draws and keeps resident | `MachineSettings` (`world_config`, `streamer_config`, `upload_budget_bytes`, `upload_budget_ms` (`streaming.upload_budget_ms`), `apply_render`, `capture_render`), `ViewSettings` (`window`, `with_level_count`, `with_levels`), `LevelView`, `RenderQuality` (`apply`, `capture`), `StreamingSettings`, `detect_preset` |
| `settings/presets.rs` | The preset registry and GPU detection | `PresetTable` (`builtin`, `new`, `push`, `add_rule`, `get`, `lower`, `detect`, `presets`), `Preset`, `PresetId`, `DetectRule`, `AdapterFacts`, `DEFAULT_PRESET = "high"`, `describe_levels` |
| `settings/file.rs` | `settings.toml` in the OS config directory | `SettingsFile` (`load`, `save`), `default_settings_path`, `SETTINGS_VERSION`, `SETTINGS_FILE_NAME` |
| `settings/calibrate.rs` | First-run calibration: 30 warm-up + 120 measured frames, step down at most twice | `Calibrator` (`new`, `frame`, `restart`, `progress`, `budget_ms`), `Calibration`, `CALIBRATION_FRAMES`, `MAX_STEP_DOWNS`, `BUDGET_TOLERANCE` |
| `settings/startup.rs` | A session's settings: probe, file, `--preset`, flag overrides; overlay and calibration actions | `LiveSettings` (`fixed`, `interactive`, `save`, `select_preset` (the upscaler kept), `set_upscaler`, `drop_unrunnable_upscaler`, `save_from`, `reset_to_detected`, `on_frame`, `preset_budget`), `CliOverrides`, `SettingsOrigin` |
| `settings/upscaler.rs` | The machine's upscaler: a built-in one or off, its own machine field that presets leave alone | `UpscalerChoice` (`ALL`, `upscaler`, `of`, `label`, `unavailable`, `apply`) |
| `settings/tests.rs` | Preset, detection, file, override and calibration tests | see §5 |
| `apply.rs` | The settings' Apply: the knobs taken at once, whether a change needs the world reloaded at another size (`App::reload_world`, `Scene::resize_world`, `Gfx::remake_renderer`), and the resolution and upscaler put back to the last that fitted when a frame runs out of GPU memory | `apply_live`, `needs_reload`, `Targets`, `check_targets` |
| `persist.rs` | F5/F9 save and load as `impl Scene` (identity check, rule mapping, simulation restart) | `Scene::save_to`, `Scene::load_from`, `DEFAULT_SAVE_PATH` |
| `controls.rs` | The one list of every action and its default input, drawn as the "Controls" window shown with the F1 overlay (same rows and order as README "Controls"; `readme_controls_match_the_controls_pane`) | `CONTROLS`, `ui` |
| `fly.rs` | The held movement actions and the mouse look (the player's input) | `FlyController` (`set`, `axes`, `look`, `release_all`) |
| `glider.rs` | The glider in the app: the A/B panel's steering and live numbers, the mouse as an aim or a stick while gliding, the camera on the attitude (roll), its field of view by airspeed and the wind's shake | `GliderLive`, `GliderView` (`mouse`, `stick_input`, `place`) |
| `player.rs` (+ `player/tests.rs`) | The player in the app: the entity system installed for the pack's `player.toml`, spawn or take over the player entity, send its input (`lithium.player_input`) when it changes, place the camera at its eye (interpolated between steps, eased over steps: `eye_smoothing`, `DEFAULT_EYE_SMOOTHING`), `--demo-player` | `install`, `PlayerView` (`attach`, `send`, `place_camera`, `feet`, `state`), `demo_player`, `ground_below` |
| `brush.rs` | Brush settings, crosshair pick, brush to `Edit` | `Brush` (`edit`, `scroll`, `next_option`), `BrushShape`, `EditMode`, `Pick`, `pick`, `pick_as_rendered` (GPU level distances; stops at moving water through `World::raycast_drawn`), `PICK_DISTANCE=64` |
| `editing.rs` | Per-frame pick, held-button painting, the held break tool's swings (`swing_s`, wall clock), undo/redo; the pack's tools and gusts | `EditTool` (`with_tools`, `press`, `release`, `update`, `undo`, `redo`, `preset`, `swings`, `tools`, `gusts`), `next_swing`, `edit_center` |
| `edit_overlay.rs` | "Editing" window and the painter brush preview | `panel`, `preview`, `PanelActions`, `PanelInputs`, `Projector`, `polyline` |
| `building.rs` | The building tool (X): poses (free, snap), drag extents, dry run, place and remove | `BuildTool`, `Planned`, `PoseSource`, `camera_yaw`, `movers`, `refusal` |
| `build_overlay.rs` | Building preview outlines and text, the panel section, the structure inspector and the piece-colour tint | `preview`, `panel_section`, `inspector_line`, `tint`, `describe` |
| `objects.rs` | The engine demos `objects` (`--demo objects=N`), `stack` (`--demo stack=N`), `drop` (`--demo drop=D`), `flotsam` (`--demo flotsam=N`: half-metre and metre boxes, a 3 m raft and a beam of wood set on the water 4-20 m ahead, on the sea's waves, and simulated: the wave forces' look and bench scene); `demo_material` (a demo's material by name); the windowed bench's box drops (`--bench-objects`) | `demo_objects`, `demo_stack`, `demo_drop`, `demo_flotsam`, `FLOTSAM`, `bench_drop`, `demo_material`, `DEMO_SECONDS` |
| `water_core.rs`, `water_trace.rs` | The water flags on the core: `--water-steps` and `--water-set fluid.NAME=VALUE` over the pack's `[water.fluid]` table in the world's `WaterConfig` (`check_core` refuses them without a liquid), `--water-report`'s reference dam break; `--water-trace` (tiles, spans, moving voxels, streams, bodies, substeps a second; the slowest ticks by stage; rest) | `WaterArgs::fluid_params`, `report`, `run` |
| `water.rs`, `water_bench.rs` | The water flags (`--water-steps`, `--water-set NAME=VALUE`, `--water-report`, `--water-trace`, `--water-spray`, `--water-spray-cap`), the per-frame hand-off of the moving water's voxels, spray events, the particles (through `particles.rs`) and waves to the renderer, the walker's ripple rings, the world's sea at the frame's hold and the camera tested against it (`Sea::trough_over`, `WaterWaves::over_m`); the water's bench table (the core's stages) | `WaterArgs`, `report`, `present`, `PlayerRings`; `WaterBench` |
| `overlay.rs` | The F1 "Lithium" window | `ui`, `OverlayState`, `OverlayInputs` |
| `overlay/levels.rs` | "level distances" section: per-level trace distance overrides | `ui` |
| `overlay/lighting.rs` | "Lighting" section; sliders never overwrite values outside their range (`SliderClamping::Edits`); returns the reset click | `ui`, `sun`, `ELEVATION_RANGE_DEG` |
| `overlay/plot.rs` | Frame time plot | `ui` |
| `overlay/settings.rs` | "machine settings" section (dev view): the preset's numbers, detected preset, calibration progress, save, reset to detected (the preset and quality knobs are the settings menu's) | `ui` |
| `overlay/ab.rs` | The "A/B" window (F3): every A/B field with its control and its measured cost; freeze camera, copy as look.toml, save to pack | `ui` |
| `ab/mod.rs` | The A/B registry: setting descriptors a game extends, each live | `AbRegistry` (`push`, `remove`, `fields`, `index_of`), `AbField` (`live`, `help`, `flag`, `pack`, `accepting`, `get`, `set`, `accepts`, `format`), `PackKey`, `AbKind`, `AbValue`, `AbGetter`, `AbSetter`, `AbTarget` |
| `ab/builtin.rs` | The reference client's A/B fields (resolution scale, upscaler, LOD hand-over blend, caustics, cloud coverage and reach, flame density, spark share, leaf transmission, water, glider and smoke tuning) | `builtin` |
| `ab/looks.rs` | "Copy as look.toml": the image's look read back from the render settings and camera, written to `looks/ab-look-N.toml` beside the pack | `capture_render_look`, `copy_dir`, `write_copy` |
| `ab/meter.rs` | The per-value cost: median GPU and CPU ms of 60 frames after 30 settle frames | `Meter` (`changed`, `on_frame`, `progress`, `samples`, `sample`), `AbSample`, `SETTLE_FRAMES`, `WINDOW` |
| `ab/panel.rs` | The panel's state in the client: values, the requested change, the F4 flip, freeze, copy, save to pack | `AbPanel` (`new`, `refresh`, `apply_request`, `flip`, `toggle_freeze`, `copy_look`, `save_to_pack`) |
| `ab/pack_save.rs` | "Save to pack": the pack fields' values written into the pack's TOML files in place, only those keys changed (`toml_edit`); round-trip tests | `PackValue` (`of`), `set_keys`, `save` |
| `ab/water.rs` | The water's live look the panel tweaks (spray, white rings, falls, the moving water's drawing), owned by the scene and copied into the renderer and the simulation each frame | `WaterLive` (`spray_look`, `surface_look`, `draw_look`) |
| `ab/glider_fields.rs` | The "Glider" A/B fields: the steering and every `[glider]` number, sent as `lithium.glider_tune` | `push` |
| `ab/water_fields.rs` | The "Water" A/B fields: the world's sea (through `SetSea`, saved to `wind.toml` `[sea]`) and its look, clarity, depth cutoff, spray, white rings, the falls' streaks (on, streak time, clear streaks) and foam (live) | `push_look` |
| `ab/smoke_fields.rs` | The "Smoke" A/B fields: `look.toml` `[smoke]` live and saved to the pack (cell size, density, emission, rise, lifetime, spread, wind, cutoff, albedo, far level, ground shadow) | `push` |
| `ab/tests.rs` | Capture round trips, every built-in field set and read back, F4, the water look's defaults and fields, the upscaler options, the pack keys | |
| `profile.rs` | CPU stage timings and frame history ring | `CpuStages`, `FrameRecord`, `FrameHistory` (`p50_last`) |
| `bench.rs` | Interactive `--bench` flight summary; drains every GPU sample each frame and reports untimed frames and the adapter; the world's steps since the last frame and how late they started, held frames, the ticks' ms, the world's steps per second and the eye's uneven steps | `FlightBench` (`record(&FrameSample, &mut Renderer)`), `FrameSample` |
| `offscreen.rs` | Windowless runner (`--screenshot-frames` writes listed frames; `--live-sim` advances the clock per frame; logs exposure and the light pages' state) | `run`, `BENCH_WARMUP=8`, `BENCH_CLOCK_WARMUP=1 s`, `FLY_DT=1/60` |
| `upscale_bench/` | `--upscale-bench`: every upscaler at its quality modes against a supersampled TAA reference (`mod.rs`), the scenes (`scenes.rs`), PSNR, SSIM and FLIP (`metrics.rs`), JSON and table (`report.rs`) | `run`, `BenchOptions`, `parse_options` |
| `offscreen_bench.rs` | Offscreen `--bench` collector (one drained GPU sample per frame; names the adapter; per-frame upload MiB, live bricks and, with `--fly`, the stream backlog; the moving water's clipped layouts and the most height pages, fall pages and fall pages of one brick asked for: `water_draw_clipped`, `water_height_pages_peak`, `water_fall_pages_peak`, `water_fall_chain_peak`) | `OffscreenBench` |
| `report.rs` | Shared table and JSON report format with percentiles; the one nearest-rank percentile rule every report uses | `Report`, `Series` (`summary`, `percentile`), `Summary` |
| `readme_cli.rs` | Test only: README.md's CLI tables against the clap definitions (`AGENTS.md` sync rule) | `UNDOCUMENTED` (flags left out on purpose, with a reason) |
| `beam_check.rs` | `--beam-check`: beam on vs off must be byte-identical | `run` |
| `carry.rs` | The objects item: right picks up an object or cuts the brush region into one (`CutCommand::at_rest`, undoable) and carries it, left throws, right drops, switching items drops; a client sends one cut and hold and waits for the server's serial; the renderer's shift | `CarryTool` (`shift`), `Held`, `press`, `drop_held`, `answer`, `adopt`, `update` |
| `carve.rs` | `--carve` and the upload bench's carve | `carve_at_look` (picks up to 2000 m) |
| `demos/mod.rs`, `demos/glow.rs`, `demos/tests.rs` | The demo registry (public): `--demo NAME[=ARG]` and the engine demo flags become requests run in registration order after streaming; the engine's demos `glow` (`--demo glow`), `stack`, `drop`, `objects`, `flotsam`; a game's through `Game::demos` | `Demo` (`name`, `about`, `at_origin`, `run`), `DemoScene` (`world`, `camera`, `session`, `pack`), `DemoRegistry` (`engine`, `reference`, `register`, `get`, `names`, `check`, `at_origin`, `run`), `DemoCtx` (`arg`, `camera_given`, `seconds`, `parse`), `DemoRequest`, `requests`, `place_glow_sphere` |
| `lod_report.rs` | `--lod-report` (hit distances per level, ring-rule violations, early hand-overs) | `print` |
| `trace_report.rs` | `--trace-report` | `print` |
| `trace_report/secondary.rs` | `--trace-report`'s lighting rays (sun, bounce, the bounce hit's sun, a light page sample's bounce), | `print` |

### 2.5a examples/mod-sample

| File | Responsibility | Key items |
|---|---|---|
| `src/lib.rs` | The mod's materials and tool | `Clay` (`register`), `trowel` |
| `src/pits.rs` | A generator stage: discs of wet clay in grass (columns phase, after `strata`) | `ClayPits` (`pit`, `pits_in`), `Pit` |
| `src/rule.rs` | A tick rule: disturbed wet clay dries unless water touches it | `ClayDries`, `CLAY_DRIES` (id 1100) |
| `src/kiln.rs` | A custom command: fire the wet clay within a radius | `Kiln` (`command`), `KILN` (`mod_kiln`) |
| `src/game.rs` | A session with the mod: pack, pipeline, commands, rules, streamer, simulation, offscreen screenshot | `Game` (`new`, `nearest_pit`, `stream_in`, `pit_voxel`, `play`, `screenshot`) |
| `src/main.rs` | `cargo run --release -p mod-sample [PATH [WxH]]` | `main` |
| `tests/mod_sample.rs` | Generate, simulate and replay; the trowel; the screenshot (`--ignored`) | see §5 |

### 2.6 Shaders (`crates/lithium-render/shaders/`)

Shaders are assembled by `ShaderLoader::load` (`crates/lithium-render/src/shader.rs`).
A line starting with `#include "file.wgsl"` is replaced by that file, recursively,
and each file is emitted once per module (at its first include), so cycles are
harmless. Each file is read from the shader directory if it exists there,
otherwise from the embedded copy (`build.rs`). Bind groups: 0 = world
(`world.wgsl`), 1 = frame (`frame.wgsl`), 2 = the pass's own targets.

| File | Declares | Includes | Included by / used by |
|---|---|---|---|
| `common.wgsl` | Constants mirrored from core and render (`REF_*`, traversal limits, `FLAG_*`, `SKY_LEVEL`, `INF`, `DEBUG_*`, `OBJECT_NONE`, `FRAME_FLAG_*`); structs `Brick`, `ChunkData`, `GpuMaterial` (80 B, translucent optics), `LevelInfo`, `WorldUniform` (928 B, `MAX_LEVELS` = 8 levels), `GpuObject`, `CameraUniform`, `WindUniform`, `FrameUniform`; `FLAG_TRANSLUCENT`, `FLAG_LIQUID`, `TINT_FLOOR`, `MAX_RAY_CROSSINGS`, `CROSS_RESUME`; `SPRAY_INDEX_BITS`, `SPRAY_SHARE_BITS`, `spray_word`, `spray_word_shares` (the spray index word); `material_extinction`, `luminance`, `pcg_hash`, `hash3i`, `oct_encode`, `oct_decode`, `gbuffer_normal_decode`, `basis` | none | every other shader |
| `world.wgsl` | Group 0: b0 `bricks`, b1 `chunks`, b2 `level_tables`, b3 `u_world` (uniform), b4 `materials`, b5 `attr_index`, b6 `objects`, b7 `attr_pages`, b8 `chunk_boxes`; `attr_lookup`, `attr_value`, `table_entry_is_empty`; `toroidal_slot`, `brick_ref_at`, `material_at` (moved from trace.wgsl for the head glow); `flicker_anchor` (a torch head's anchor, mover-light) | common | trace, material, composite, attr_test |
| `attr_test.wgsl` | Reads attribute values for the GPU readback test (`tests/gpu_attr.rs`) | common, world | the test |
| `frame.wgsl` | Group 1: b0 `u_camera`, b1 `u_frame`; `camera_ray_dir`, `clip_to_uv`; the lighting checker: `checker_space`, `view_pixel`, `view_ray_dir`, `pixel_uv`, `uv_pixel`, `history_tap`, `checker_traced`; wind noise: `wind_lattice`, `wind_noise`, `wind_octave`, `wind_gust` | common | sky, material, primary, beam, lighting, denoise, composite |
| `atmosphere.wgsl` | `AtmosphereUniform`; Hillaire's medium, phases, transmittance and sky view parametrisations, `integrate_scattered_luminance`, aerial slice mapping; tables passed as arguments | common | sky_luts, sky |
| `sky_luts.wgsl` | Entries `transmittance_lut` (b0-1), `multiscatter_lut` (b10-13), `sky_view_lut` (b20-24), `ambient_cube` (b30-33), `aerial_lut` (b40-44) (adds the counter light to the sky view and aerial tables) | atmosphere, frame | `passes/sky.rs` |
| `clouds.wgsl` | The voxel clouds' window and shadow map (D): `cloud_cells_update` (refresh rectangles), `cloud_tops_update`, `cloud_tops2_update`, `cloud_shadow_update`, `cloud_shadow_all` (group 0: b0 `SkyFrame`, b1 the window, b2 the shadow map `r32float`; group 1 frame) | frame, sky_frame, cloud_window | `passes/clouds.rs` |
| `cloud_view.wgsl` | The voxel clouds seen from the camera (D): `cloud_walk` (one pixel per 4x2 tile; group 2 b0 depth, b1 integrated fog, b2/b3 walked clouds and distances) and `cloud_resolve` (b4-b7 walked and last frame's, b8 `GBuffer::clouds`, b9 history, b10 depth, b11/b12 last and this frame's first-cloud and clip distances for the moving-camera depth test); a run's light blends across short gaps | common, frame, sky | `passes/clouds.rs`, `clouds/view.rs` |
| `smoke_frame.wgsl`, `smoke_step.wgsl` (with `smoke_light.wgsl`), `smoke_view.wgsl` | Fire's smoke volume: the header (`SmokeLevel`, `SmokeFrame`, toroidal slots and brick-major cell indices, twin of `lithium_render::smoke`); the step's entries `smoke_begin`, `smoke_clear`, `smoke_list`, `smoke_step`, `smoke_inject`, `smoke_nest`, and in `smoke_light.wgsl` `smoke_shadow_list1`, `smoke_light1`, `smoke_shadow_list0`, `smoke_light0` (group 0: b0 `SmokeStep`, b1 cells, b2 bricks, b3 meta with the indirect counts and occupied boxes, b4 lists, b5 entries, b6 clears, b7/b8 the light fields written, b9 level 1's read); `smoke_view`, the half-resolution walk (group 2: b0 depth, b1 integrated fog, b4-b6 cells, bricks, meta, b7/b8 the half-resolution smoke and depth written), and `smoke_resolve` (b0 depth, b2 resolved clouds, b3 `GBuffer::clouds`, b9/b10 the half-resolution smoke and depth read) | smoke_frame; common, frame, sky (view) | `passes/smoke.rs` |
| `cloud_field.wgsl`, `cloud_window.wgsl`, `sky_frame.wgsl` | Headers: the integer cloud field and `CloudFrame` (twin of `lithium_core::clouds`, `cloud_column`, `cloud_base_lift`); the toroidal window lookups, square tops, bit ranges, `cloud_height_span`, the 2D DDA, `cloud_next_block` (steps past walls already behind the ray), `cloud_walk_inside`; the `SkyFrame` struct | - | clouds, cloud_view, sky, cloud_field_test |
| `cloud_field_test.wgsl` | The cloud field's column masks at query columns for `tests/gpu_clouds.rs` | cloud_field | the test |
| `ocean_sample_test.wgsl` | `ocean_sample` of cascades 1 and 2 at query points for `tests/gpu_ocean.rs` | `main` | the test |
| `sky.wgsl` | Group 3: b0 transmittance, b1 multiscatter, b2 sky view, b3 aerial volume, b4 sampler, b5 `u_atmosphere`, b6 ambient cube, b7 `u_sky` (`SkyFrame`: stars; `CloudFrame`), b8 the voxel clouds' cell window, b9 cloud shadow map, b10 and b11 fire's smoke's light fields (`smoke_light_cell`, `smoke_shadow`, `SKY_FLAG_SMOKE`); `sky_clear`, `sky_without_sun` (clouds via `cloud_flat`), `sky_radiance` (stars), `sky_radiance_clouded`, `star_field`, `cloud_shadow`, `cloud_scatter`, `cloud_light_depth`, `cloud_shade`, `cloud_flat`, `sky_ambient`, `aerial_perspective`; `haze_tint`, `warm_horizon`, the horizon blend in `sky_clear`, the `sky_view` gain in `sky_radiance` and on `cloud_shade`'s sky from above, `CLOUD_INSIDE_UP` | atmosphere, frame, sky_frame, cloud_window | primary, lighting, fog, cloud_view, shade (composite, exposure, taa) |
| `material.wgsl` | `surface_albedo` (per-voxel hash variation of the level 0 voxel, amounts from `LookUniform`, per-cluster hue on foliage and `hue_shift` materials); shading wind: `wind_shades`, `wind_weight`, `wind_albedo`, `wind_normal`, `wind_search_steps` | world, frame | primary, lighting |
| `trace.wgsl` | The traversal: `Hit`, `LevelRay`, `Jump`, `var<private> trace_skip_t`, overrides `TRACE_RESTART`, `TRACE_OBJECTS`, `TRACE_BOXES`, `TRACE_JUMPS`, `TRACE_TRANSLUCENT` with `var<private> trace_skip_translucent`, `trace_translucent_t`, `trace_optical_depth`, `trace_translucent_begin`, `trace_transmittance`, `is_translucent`, `cross_translucent`, the overrides `TRACE_LIQUID_ENTRY` (the first liquid a crossing ray entered from the air: `trace_liquid_t`, `trace_liquid_at`, `trace_liquid_before`, `LIQUID_ENTRY_MIN`; the lighting's pipelines) and `TRACE_RUNS` (the first two runs of translucent voxels crossed: `trace_runs`, `trace_run_count`; the moving water's primary pipelines), `liquid_attribute` and `level0_voxel_at` (water levels and foam), `translucent_cell_exit`, `trace_level_crossing`; `trace_brick`, `trace_chunk`, `jump_empty_cube`, `trace_level`, `trace_world_dda` (`trace_world` comes from the backend file), `trace_objects`, `trace`, `hit_world_normal`, `hit_prev_point`, `toroidal_slot`, `select_level`, `unpack_box_lo/hi`; point queries for the wind weight: `brick_ref_at`, `material_at` (round B), `foliage_clearance` | common, world | primary, beam, lighting, trace_test |
| `foliage.wgsl` | Included by `trace.wgsl` and `light_build.wgsl`: the sway's displacement at a voxel (`sway_brick`, `sway_brick_prev`, `sway_motion`, `sway_moves`, `sway_disp`, `sway_class`, `sway_source_class`, `sway_shifts`), where a rest voxel is shown (`sway_shown`, `sway_shown_voxel`; light pages); the sway's integer noise (`sway_lattice`, `sway_smooth`, `sway_noise`, `sway_axis`, `sway_octave`, `sway_swing`) and the far grass shimmer (`sway_shimmer`, called from `primary.wgsl`; grass motion pass) | common, world | trace, light_build |
| `trace_backend.wgsl` | The compute backend's `trace_world` (replaced by `trace_rq.wgsl` in ray-query pipelines) | (in trace) | every trace user |
| `trace_rq.wgsl` | The ray-query backend: `RqRecord`, `RqCell`, bindings 9-12 of group 0, `rq_resolve`, `rq_span`, `rq_brick` (crossing walk), `rq_candidate`, `rq_level_ray`, `rq_query` (one level segment, two passes for crossing rays), `trace_world` | common, world, trace | lighting, fog, emissive, trace_test (ray-query variants) |
| `beam.wgsl` | Entry `main` (`@workgroup_size(8, 8)` hard-coded); group 2 b0 `out_beam`; `beam_march`, `beam_blocked`, `beam_level_blocked`,... | common, trace, frame | `passes/beam.rs` |
| `primary.wgsl` | Entry `main` (the surface seen from under water and its face normal, `camera_medium`, `exit_normal`; from inside moving water `under_exit`, the way out through the pages and the world's runs in turn; a camera in a wave's trough looks through the world's water over it as through air (`u_water.over_m`), and in the object pipelines what floats in a trough is traced over the trough's span and marked with the water over it; checkerboard: `store_gbuffer`, `store_debug` copy to the pair partner; applies the shading wind to foliage hits; translucent surfaces get a white albedo, a camera inside a translucent voxel sees through it; the moving water's walk with its foam in the albedo's alpha (a smooth surface and the falls' pieces), still water's drawn top in `liquid_top` and `liquid_drawn` and its waves); group 2 b0 depth, b1 normal_material, b2 motion, b3 albedo, b4 debug (written only by the heat map's pipelines, override `ITERATIONS`: the heat-map view, `Renderer::keep_iterations`), b5 `beam_tiles` (read), b7 water uniform, b8 the moving water's store, b10-b13 the lighting G-buffer at half-resolution lighting (`FRAME_FLAG_LIGHT_HALF`), b14-b18 the wave maps, the columns and the ocean | common, trace, frame, sky, material, ggx, water_surface, water_waves, water_falls, water_moving | `passes/primary.rs` |
| `water_surface.wgsl` | Moving water's store (binding 8: the grid and tables, `water_table`; the height and fall pages from `WATER_HEIGHTS_AT` and `WATER_FALLS_AT`), `water_world_voxel`, white rings (`water_white`); the `WATER_VOXELS` override | (included by primary and lighting) | `water.rs`, `passes/primary.rs` |
| `water_falls.wgsl` | Falling water (water-math §29): the fall pages (a region of the store); `fall_segment` (one piece met as a convex slab or round rod: the last plane the ray comes in by before the first it goes out by; its ends square to the arc, its wide faces shaded by the arc's own normal), `fall_brick` (the nearest piece of a brick's first `FALL_CHAIN` pages), `fall_foam` (streaks riding with the water: flight time less the clock, in lanes two voxels wide) | (included by primary and lighting) | `water.rs`, core `water/falls.rs`, sim `water/core/sheets.rs`; CPU twin core `water/walk/fall.rs` (tests in `water/falls_walk.rs`) |
| `water_moving.wgsl` | Moving water's smooth surface: `water_moving` (the primary ray through the grid's bricks, each brick's chained height pages by `moving_brick`: a cell's bilinear patch between its two snapshots, met at a quadratic's first root, or the water's side; before that hit the brick's falling water by `fall_brick`; the sheet over the ground's bumps), `moving_look` (slope and foam between the corners); the walk from inside: `water_leave` (where a ray in the moving water leaves it: brick by brick, a brick's pages by `moving_leave`, bricks without a page passed, `moving_full`, the column asked by `moving_held`, `MOVING_COLUMN`) | (included by primary and lighting) | `water.rs`, core `water/heights.rs`; CPU twins core `water/walk.rs`, `walk/surface.rs`, `walk/inside.rs` (tests there and in `water/moving_walk.rs`) |
| `water_view.wgsl` | Water as a view ray of the lighting module meets it (water-math §15d): `view_water` (the hit of a reflection ray or of the ray through glass as the primary ray would have drawn it: still water's up face under the waves' normal and foam, and with `WATER_VOXELS` the moving water's surface or falling piece before it), `view_water_light` (a water hit shaded without a further ray), `liquid_entry` and `view_through` (still water a crossing ray went through shows its surface) | (included by lighting, after the water's files) | `passes/lighting.rs`, `passes/lighting/defer.rs`, `water/bind.rs` |
| `water_common.wgsl` | `WaterUniform` (binding 7) and what the waves and the moving water read: the flags (`WATER_FLAG_UNDER`: the camera is in moving water), `over_m` (the camera in a wave's trough), the ripple rings' shape, the ocean's place and the wave look, the falls' `fall_streak_s`, `fall_gravity` and `fall_clear`, `water_flow`, `water_voxel_liquid` | (included by `water_surface.wgsl`, `wave_map.wgsl`, `water_columns.wgsl`) | `water.rs` |
| `water_waves.wgsl` | Still water's surface under the waves, a height with a smooth normal: `wave_hit` (every primary ray's walk over the levels with wave maps, down each pyramid to the columns whose bilinear patches it may meet, the crossing a quadratic's first root; `WaveHit` with the surface's normal, a trough's depth for the albedo alpha and the foam), `wave_gradient` (the corners' slopes), `wave_surface_at` (the waves' normal and foam at a point of the rest surface: what a second ray and the view from below see), `wave_far` (flat water past the maps shaded as the waves there would be), bindings 14-18 | (included by primary and lighting) | `water/wave_map.rs`, `water/walk.rs` (the walk's CPU twin), `passes/primary.rs` |
| `wave_texels.wgsl` | The encodings of the water columns, the wave maps (a corner's height in 1/1024 voxel, wet, foam) and their pyramid's keys (`columns_*`, `wave_*`, `wave_key*`), the toroidal texel of a column | (included by `water_columns.wgsl`, `wave_map.wgsl`, `water_waves.wgsl`, `water_spray.wgsl`, lighting) | `water/wave_map.rs` |
| `ocean.wgsl` | The FFT ocean: `spectrum` (the modes at the anchored clock, running downwind as `lithium_core::sea`'s do), `fft_rows`, `fft_cols` (radix-2 in workgroup memory), `assemble` (height, choppy displacement, Jacobian), `mip` | `spectrum`, `fft_rows`, `fft_cols`, `assemble`, `mip` | `water/ocean.rs` |
| `water_columns.wgsl` | The water columns' bake: per chunk column job each column's open surface (top-down scan skipping empty chunks and bricks), depth and openness probes; a tile's wet bits, told to the tiles after it too (their low corners follow its columns) | `bake` | `water/columns.rs` |
| `wave_map.wgsl` | The wave maps (on): `field` (per 32² tile, drawn when its water columns changed or its level has waves: the surface's height at each column's low corner under the ocean's cascades the level shows, at its mip, shoaled by depth, a part-full top voxel's level, rings and flow at level 0, foam from the Jacobian, the shoaling cap and the surf; the pyramid's levels 0-2 in workgroup memory, bounding each square's highest and lowest surface), `reduce` (its further levels) | `field`, `reduce` | `water/wave_map.rs` |
| `ocean_sample.wgsl` | `ocean_sample`: the ocean's cascades at a point of the world, weighted, at a mip, half a texel in (where the texels are) | (included by `wave_map.wgsl`, `water_waves.wgsl`) | `water/ocean.rs` |
| `sway_field.wgsl` | The sway field: `ground` scans the corner columns of levels 0-1, `field` writes per brick column the highest corner ground and the integer amplitudes (gusts, turbulence and each class's swing) | common, trace | `passes/sway.rs` |
| `sway_rewrite.wgsl` | The sway rewrite: `pack` builds the queued rest copies from the bricks just uploaded, `check` queues brick slots whose row signature or leaf flutter (b16 `flutter_sig`) changed (passing over the slots at rest that do not sway, b23 `sway_live`), `rewrite` rebuilds them from rest copies, testing the four sway classes in the CPU's order (standalone group 0, the pool written) | common | `passes/sway.rs` |
| `spray.wgsl` | Particles (spray; remnants, leaves, dust): `light` lights each CPU point, `splat` draws it as a turned cube or plate (`box_hit` per pixel) into a u32 depth buffer with `atomicMax`, `resolve` writes the winner's index word with the face's sun and sky shares; rows of `ROW_GROUPS` workgroups (`num_workgroups`); binds the listed flame units (b7) and the list's counts and big units (b8) | common, trace, frame, sky, flame_column, spray_flames, spray_water | `passes/spray.rs` |
| `water_spray.wgsl` | The water's GPU drops (water core 0): `fly` (gravity, drag, brick collisions, the wall run-up, the in-view list with a 32-bit atomic), `draw_args` (indirect sizes), `spawn` (the spawn groups into the ring); twin `passes::spray::water` |
| `spray_water.wgsl` | Included by `spray.wgsl`: the GPU drops drawn as voxel cubes (`water_light`, `water_splat`, `water_resolve`, indirect), colours from `DROP_BASE` (4,352, `WATER_DROP_BASE`) |
| `spray_box.wgsl` | Header for the spray pass's kernels: `SprayUniform` (twin of `passes::spray::SprayUniform`), `Splat`, `BOX_MAX_PIXELS`, `quat_rotate`, `ray_box`, `box_rect` (a box's pixel rectangle), `rect_pixels`, `rect_pixel`, `box_hit` | common, frame | spray, flame_list (through flame_column) |
| `flame_column.wgsl` | Header: fire's flames on the GPU: `FlameLight` (its level), `FlameBox` and `flame_unit_box` (a listed unit's box), `flame_cubes`, `flame_lod` (the level a budget step draws at a distance), `flame_cell_distance`, `flame_sphere`, `flame_in_view`, `flame_rect`, `flame_hit`, `flame_spark_word`; `FLAME_LEVELS`, `FLAME_BIASES`, `FLAME_LOD_PIXELS`, `FLAME_TILE`, `FLAME_HEAD` and the list's words, `FLAME_SLOT_BASE`, `FLAME_SMALL_PIXELS`, `FLAME_BIG_CAP`, `SPARK_RISE`, `SPARK_TURNS`; the includer declares `u_spray` | world, spray_box | spray, flame_list |
| `flame_list.wgsl` | Entries `tiles` (each 16-pixel tile's farthest G-buffer depth, for a fire over `HIDE_UNITS`), `count` (one thread a light: frustum and depth culls, the units of each budget step), `emit` (the first step within the budget or an even thinning past the last; walks each drawn light's column once and lists its units and the big ones) and `args` (the small and big kernels' indirect dispatches) | flame_column | `passes/spray/flames.rs` |
| `spray_flames.wgsl` | Included by `spray.wgsl`: `flame_splat`/`flame_resolve` (one thread per small listed unit over its pixels) and `flame_splat_big`/`flame_resolve_big` (a workgroup per big unit, indirect); the index word names the ramp's colour slot with the whole emission |
| `lighting.wgsl` | Root of the lighting module (seven files, one module; the parts are included where their code stood before the split, so naga compiles the same module): group 2 b0 depth, b1 normal_material, b2 out_direct, b3 out_indirect, b4 `t_noise`, b5 `out_specular`, b7 and b8 the water's uniform and store and b14-b18 its wave maps (the primary pass's numbers), b20-b22 the queues, b10 `g_albedo` (foam of moving water), b11 `out_ao`, b48, b49 and b53 the cache; overrides `DEFER_TRANSLUCENT`, `GI_RAYS`, `TRANSMISSION`; `NOISE_SIZE`, `SECONDARY_AMBIENT`, `MAX_BOUNCE_LUMINANCE`, `CACHE_BOUNCE_DISTANCE`, `BOUNCE_SHADOW_*`; `sample2`, `unknown_openness`, `bounce_emission`, `sun_sample`, `cosine_sample`, `Surface`, `load_surface` (an object floating in a trough lights from the flat surface over it), `store_direct`, `skip_lighting`, `store_indirect` (checkerboard partner) | common, trace, secondary, frame, sky, material, cache, cache_sample, light_sway, voxel_face, caustics, wave_texels, water_surface, water_waves, water_falls, water_moving, water_view, translucent, ggx, reflect; its parts | `passes/lighting.rs`, `passes/cache.rs` |
| `lighting_defer.wgsl` | The deferral and sun queues' layout (`DEFER_*`), `defer_push`, `defer_pixel`, `trace_lighting` (`lighting_deferred`; `lighting_world_only` for page samples) | part of the lighting module | `passes/lighting/defer.rs` |
| `lighting_sun.wgsl` | Sun light: `sun_light` (jittered, bounce hits and cache samples), `sun_path`, the live per-face sun `face_sun_light` and `face_sees_sun`, leaf transmission behind the `TRANSMISSION` override (`transmits`, round B), the six-face sky cube (`sky_cube_update`, `sky_ambient_clouded`), `lpage_sky` and `baked_sky` (indirect mode C); the sun through the cloud layer and fire's smoke (`cloud_shadow`, `smoke_shadow`) | part of the lighting module | `passes/lighting.rs` |
| `lighting_direct.wgsl` | Entries `main` (sun; translucent pixels shaded whole; sparse workgroups queue their sun rays; threads 0-5 update the sky cube), `main_sun`, `main_full` (the internal-resolution sun under half-resolution lighting), `deferred` (`deferred_direct`, `deferred_bounce` on Metal); `light_direct`, `light_direct_start`, `light_direct_sun` | part of the lighting module | `passes/lighting.rs` |
| `lighting_bounce.wgsl` | Entry `bounce` (GI,: the face's baked sky and the hit's sun; the live sky where the face has no baked sky; tinted through translucent voxels, the ReSTIR GI sample, the pages debug view): `bounce_pixel`, `light_bounce`, `hit_openness` | part of the lighting module | `passes/lighting.rs` |
| `lighting_cache.wgsl` | Entry `cache_update` (light page samples, one thread each: `LPAGE_BOUNCE_RAYS` bounces, `page_bounce_sample`), `cache_origin_openness` | part of the lighting module | `passes/lighting.rs`, `passes/cache.rs` |
| `lighting_ao.wgsl` | Entry `ao` (short-range AO rays) | part of the lighting module | `passes/ao.rs` |
| `translucent.wgsl` | Translucent surfaces: Schlick Fresnel, one reflection and one transmitted ray (refracted for liquids), Beer-Lambert over absorption and scattering, scattering in the body colour, foam on moving water voxels from the G-buffer albedo with its own sun shadow ray; a fall's own tint and the sun dimmed on a bed under moving water; the reflection ray and a pane's ray meet water as the view does (`water_view.wgsl`) | `shade_translucent`, `translucent_hit_light`, `fresnel_schlick`, `face_normal`, `MAX_REFLECTION_LUMINANCE`, `TRANSMIT_DISTANCE`, `REFLECT_DISTANCE` | (included by lighting) | `passes/lighting.rs` |
| `caustics.wgsl` | Caustics (water-math §15c): a procedural network of two animated cell layers sampled where the refracted sun ray met the surface, per level 0 voxel, formed below 0.25 m and blurred out with depth; look.toml `[water]` `caustics`, `caustic_size_m`, `caustic_speed`, `--caustics` | `caustic_gain`, `caustic_network`, `caustic_cells` (included by translucent.wgsl and shade.wgsl; needs `u_frame`) |
| `cache.wgsl` | The light pages' shared bindings (named for the radiance cache): `CacheParams`, group 2 b48 `cache_words` (the sample queue, pending samples, changed bricks, and the light pages' words), b49 `cache_data` (the light pages' data), b53 `u_cache`; `cache_pending_get`/`_set`, `brick_changed`, `cache_voxel_at`, `cache_point`; includes `light_pages.wgsl` | (needs common, world, frame) | lighting, emissive, light_build, light_queue |
| `light_pages.wgsl` | The light pages (entry layout of the static bake): directory lookup `lpage_find` (requests chunk directories and pages), `lpage_entry`, `lpage_mark` (refresh classes, rate by screen size), `lpage_ready`, the entry accessors (`lpage_emitted`, `lpage_emit_bounce`, `lpage_openness`, `lpage_sky_bounce`, dominant-emitter offset and flags), inverse index `lpage_entry_face`, RGB9E5 and dithered rounding, `lpage_apply` (running means, the dominant emitter's reservoir) and `lpage_apply_run`, `lpage_reopen` | (included by cache.wgsl) | every cache user |
| `cache_sample.wgsl` | Where a queued light page sample traces from (`cache_sample_origin`, `lpage_sample_origin`, `lpage_run_index`; a swaying face from where it is shown) | (needs common, world, frame, secondary, cache) | lighting, emissive |
| `light_sway.wgsl` | Light page lookups of swaying voxels at their rest place (`lpage_find_shown`) | (needs common, world, foliage, cache) | lighting, emissive |
| `light_work.wgsl` | The light pages' work words (`LW_*`, staging), the dispatch arguments (group 3 `lpage_args`, `LA_*`) and shared helpers (`wg_prefix`, chunk directory owners) | common, world, frame, cache | light_build, light_queue |
| `light_build.wgsl` | Entries `lpage_resolve` (start of frame; kept neighbours ask for a re-exposure `lpage_keeps`, `lpage_unmark_empty`, `lpage_free_page`, lists the pages events reopen `lpage_list_reopen`), `lpage_lines_args` and `lpage_reopen_lines` (their entries, a workgroup per listed page), `lpage_cd_alloc`, `lpage_req_count`/`_scan`/`_scatter`, `lpage_alloc`; includes `light_expose.wgsl` and `light_fill.wgsl` | common, world, frame, cache, light_work | `passes/light_pages` |
| `light_expose.wgsl` | Entry `lpage_expose`: a brick's face masks and prefixes of the world at rest (`lpage_rest_material`), a rebuild's comparison with its old page (f2) | (included by light_build) | `passes/light_pages` |
| `light_park.wgsl` | unit 5: `lpark_page` (the resolve parks a page), `lpark_find`, `lpark_mask_equal`, `lpark_entry`, `lpark_consume` (the seed pass restores one) | (included by light_build) | `passes/light_pages/park.rs`, `passes/cache/park.rs` |
| `light_fill.wgsl` | Entries `lpage_place`, `lpage_fill` (header, entries; a rebuild copies the surviving faces' entries `lpage_carry` and frees the old page), `lpage_seed` (new entries start from the next coarser level's light, `lpage_seed_source`), `kth_free` | (included by light_build) | `passes/light_pages` |
| `light_queue.wgsl` | Entries `lpage_queue_count`, `_scan` (also the queue's length and the samples' dispatch arguments), `_scatter`: page entries due for a refresh, three classes; f1: each entry queued k = min(light_batch, budget / queued) times; `lpage_apply_queue` folds the samples in | common, world, frame, cache, light_work | `passes/light_pages` |
| `history_mip.wgsl` | Entry `main` (`@workgroup_size(8, 8)` hard-coded, 16x16 pixels per group); group 2 b0 depth, b1 normal_material, b2 raw indirect, b3-b5 mip levels 1-3, b6 level 2 luminance moment | common, frame | `passes/history_mip.rs` |
| `denoise.wgsl` | Entries `temporal` (the checkerboard resolve; group 2 b0-b17: G-buffer, raw light, history, mip chain, emissive) and `atrous` (b32 `u_atrous: AtrousParams`, b33-b39 incl. `at_feedback`); `GEOMETRY_FOLIAGE_BIT`, `history_tap_valid`, `mip_sample`, `reconstruct`, `spatial_variance`; `TRACE_TRANSLUCENT` (temporal), `temporal_translucent`, `TRANSLUCENT_GEOMETRY`, `TRANSLUCENT_ALPHA_MIN` | common, world, frame | `passes/temporal.rs`, `passes/atrous.rs` |
| `shade.wgsl` | Group 2 b0-b4, b20 fog, b21 specular, b22 the voxel clouds with fire's smoke over them (`GBuffer::clouds`; smoke), b23 the resolved AO (layout `gbuffer::shade_entries`); `scene_hdr` (with the exposure the caller applies), `shown_indirect` (shadow tint and AO), `emission_seen` (emitters on screen), `apply_fog`, `behind_clouds` | common, world, frame, sky | composite, exposure, taa, bloom |
| `tonemap.wgsl` | `ExposureUniform` (with look grade), `ExposureState`, `EXPOSURE_FLAG_*`, histogram range; graded AgX display transform (`agx`, `tonemap_graded`, `exposure_grade`) | none | composite, exposure, taa, bloom |
| `exposure.wgsl` | Entries `histogram_main` (16x16), `scene_main` (16x16: the scene colour `GBuffer::scene` and the histogram, while the bloom or the TAA reads it) and `adapt` (128); group 2 b5 uniform, b6 histogram, b7 state, b8 scene colour | shade, tonemap | `passes/exposure.rs` |
| `view_model.wgsl` | Entries `vs_main` (a draw's screen rectangle), `fs_main` (four samples: Amanatides-Woo walk of each posed grid, sun, sky, bounce and held torch light, exposure and the AgX grade, premultiplied blend); group 1 frame, group 2 b0 uniform, b1 voxels, b2 palette, b3 exposure uniform, b4 exposure state, group 3 sky | sky, tonemap | `passes/view_model.rs` |
| `composite.wgsl` | Entries `vs_main`, `fs_main`; group 2 b0-b3 (shade.wgsl), b4-b10 (depth, debug, raw direct/indirect, moments, motion, indirect history), b11 exposure uniform, b12 exposure state, b13 TAA output, b20/b21 (shade.wgsl: fog, specular), b24 the bloom's glow (`bloom_glow`); sRGB, debug views (`ao`) | shade, tonemap | `passes/composite.rs` |
| `emissive.wgsl` | ReSTIR DI: entries `emissive_presample` and `emissive_di`; `DiReservoir`, `DI_*`, `contribution`; `flame` lights as glowing volumes and entry `cache_emissive` | common, trace, secondary, frame, cache, cache_sample, light_list | `passes/emissive.rs` |
| `light_list.wgsl` | The light list's structures and samples (split out): `GpuLight`, `LightCluster`, `LightParams`, `HELD_VOXEL`, `rand`, `LightSample`, `LightPoint`, `light_point`, `is_flame`, `flame_local`, `flicker_seed_of_cell` (the CPU's cell table), `flicker`, `flicker_cell`, `light_blocked`; the includer declares `u_lights` and `lights` | (none; includer's bindings) | emissive, fog_emissive |
| `secondary.wgsl` | Secondary rays (split out of lighting): `trace_secondary`, `trace_secondary_world`, `trace_escapes`, `trace_to_point`, `SPAWN_OFFSET_VOXELS`, `SUN_SEGMENT_VOXELS`, `BOUNCE_SEGMENT_VOXELS`, `POINT_SEGMENT_VOXELS` | (needs trace) | lighting, emissive, fog |
| `ggx.wgsl` | GGX: `is_glossy` (`[specular] max_roughness`, round B), `ggx_d`, `smith_g1`, `sample_vndf`, `env_brdf` | (needs common) | lighting, specular, shade, primary |
| `reflect.wgsl` | Lighting's entry `specular` (moved here in round B): the glossy pixels' reflection ray, `SPEC_LOBE_CORE`, glass crossing, water met as the view sees it (`view_water`, `view_through`) | part of the lighting module (lighting's bindings and helpers) | `passes/lighting.rs` |
| `specular.wgsl` | Entries `specular_resolve` (b0-b7, b10) and `specular_args` (b8, b9) | common, world, frame, ggx | `passes/specular.rs` |
| `fog.wgsl` | Entries `fog_light` (b0-b2, b5, b6; b12 `fog_emissive`'s volume; the sun through fire's smoke, `smoke_shadow`), `fog_light_deferred` and `fog_integrate` (b0, b3, b4) | common, trace, secondary, frame, sky, fog_medium | `passes/fog.rs` |
| `fog_medium.wgsl` | The fog's medium (split): `FogUniform` (b0, 64 B, `FOG_FLAG_*`), `fog_density`, `hg_phase`, `uv_ray_dir` | (includer's) | fog, fog_emissive |
| `fog_emissive.wgsl` | Entries `fog_emissive` (b8 lights, b9 subsets (index and draw probability), b10 `LightParams`, b11 output, b13 sky grid, b14 its params): emitters in the fog (`fog_emitters_at`, RIS over 4 candidates, one `trace_to_point`) and the sky probe (`fog_sky_visible`, cached by `fog_sky_cached`); `fog_sky_update`, `fog_sky_clear`, `fog_sky_invalidate` keep the sky grid | common, trace, secondary, frame, fog_medium, light_list | `passes/fog/emitters.rs` |
| `taa.wgsl` | Entries `taa`: shade bindings plus b11-b15, b24 the bloom's glow; `taa_current` (b16) and `taau` (b17), the upscaling TAA below resolution scale 1 | shade, tonemap | `passes/taa.rs` |
| `upscale_inputs.wgsl` | Entries `upscale_inputs`, `upscale_guides`: the upscalers' inputs and masks (Rust twin `upscale::inputs`) | shade, tonemap, ggx | `upscale/inputs.rs` |
| `fsr1.wgsl`, `fsr_rcas.wgsl` | AMD FSR 1 EASU and RCAS (MIT) | none | `upscale/fsr1.rs` |
| `fsr3_*.wgsl` | The FSR 3.1 port (MIT): common, prepare inputs, farthest depth, shading pyramid, shading change, reactivity, instability, accumulate, RCAS | fsr3_common, fsr_rcas | `upscale/fsr3/` |
| `upscale_copy.wgsl` | MetalFX's output into the engine's | none | `upscale/metalfx.rs` |
| `upsample.wgsl` | Entry `upsample` (b0-b1 internal G-buffer, b2-b7 lighting G-buffer and finals, b8-b11 internal finals, b12 the internal raw direct: the full-resolution sun): joint bilateral upsample of the lighting finals on an 8x8 tile with the 6x6 lighting pixels in workgroup memory, for half-resolution lighting; override `UP_EDGE` (the edge upsample and checker fill) | common, world, frame, ggx | `passes/light_res.rs` |
| `voxel_face.wgsl` | The voxel face a G-buffer pixel shows (`voxel_face`): its centre and a face seed, so live light on dynamic things is one value per face | object_face (needs world, trace, cache) | lighting, emissive |
| `object_face.wgsl` | A dynamic object's voxel face (`object_face`, `object_face_seed`, `motion_object`: the object index the primary pass writes into the motion texel's w), shared by `voxel_face.wgsl` and `face_light.wgsl` | (needs common, world) | lighting, emissive, face_light |
| `face_light.wgsl` | Entries `face_sum` and `face_mean`: every object pixel's light (the denoised indirect light, or ReSTIR DI's emitter light) summed per voxel face in a cleared hash table (b4; 64-bit fixed point sums, so the mean does not depend on order), then each object pixel takes its face's mean; b0-b2 internal depth, normal_material, motion, b3 the indirect final read, b5 written, b6 the tile mask | common, world, frame, object_face | `passes/face_light.rs` |
| `ao.wgsl` | Entry `ao_resolve`: the raw AO of lighting's `ao` entry averaged over the pixel's plane in its 3x3, blended with its reprojected history; group 2 b0 depth, b1 normal_material, b2 motion, b3 raw AO, b4 previous history, b5 history out, b6 resolved AO | common, frame | `passes/ao.rs` |
| `bloom.wgsl` | Entry `bloom_prefilter`: exposed scene of each 4x4 pixels (spray and flame points where they won), Karis-weighted, through the soft knee; 16x16 threads shade one pixel each into workgroup memory, 16 sum; shade bindings plus b11 exposure uniform, b12 state, b14-b15 spray index and colour, b30 output | shade, tonemap | `passes/bloom.rs` |
| `bloom_blur.wgsl` | Entries `bloom_down` (13-tap downsample) and `bloom_up` (3x3 tent upsample plus the level's own light, weighted by `LookUniform.bloom_spread`); b0 source, b1 sampler, b2 the level's down texture, b3 output | common, frame | `passes/bloom.rs` |
| `trace_test.wgsl` | Entry `main` (`@workgroup_size(64)`); `TestRay`, `TestHit`; group 1 b0 `rays`, b1 `hits` | common, trace | `tests/gpu_trace.rs` |

## 3. Data flow walkthroughs

### 3a. One interactive frame

Before the first frame, `app::run` resolves the machine settings
(`LiveSettings::interactive`, `settings/startup.rs`): a window-less adapter
probe, `detect_preset`, `SettingsFile::load` (kept only if it names this
GPU), `--preset`, flag overrides (`CliOverrides`), and a `Calibrator` on
a first run; then `Scene::build(args, &live.effective)`. When the window
exists, `App::resumed` sets the upload budget from the settings.

1. `App::about_to_wait` (`crates/lithium-app/src/app/mod.rs`) calls `window.request_redraw`.
2. `App::window_event(RedrawRequested)` handles `--screenshot-at`, then calls `App::frame`.
3. `App::frame`:
   1. `PlayerView::send` (`player.rs`): the held keys and the camera's look as a `lithium.player_input` command when they changed; `Scene::fly` (`scene.rs`) for `--fly`.
   2. `Streamer::update(&mut world, camera.position)` (`lithium-stream/src/streamer.rs`; see 3c). It mutates the world and its dirty sets.
   3. The world's steps do not run in the frame: the simulation thread (`lithium-core/src/session/host.rs`) calls `Session::update_while` when steps fall due; each `Session::step` applies a replay's commands due, runs the `TickSystem` (`lithium_sim::Simulation::run_tick`: journal, compute on the sim pool, apply) at steps that start a tick, the `EntityStep` (`lithium_entity::EntitySystem`: the player's controller, `Walker` in `walker.rs`, sweeps and pushes), `ObjectPhysics::step`, advances `World::clock`, then carries out the physics proposals (stamps resting objects back, deletes fallen ones). `App::frame` acquires the swapchain image, takes the world and session off the shelf (`Host::take`, waiting `WORLD_WAIT`; a frame without them is held: `Renderer::render_held`, `gfx::repaint_egui`, actions kept in `App::waiting`, the camera along `PlayerView::follow_held`), reads the beat (`Scene::ahead`), and lends them back at its end (`Host::lend`). Then `PlayerView::place_camera` (the camera from the player's last steps half a step behind the beat, the eye eased over steps) and `Scene::note_anchor` (the anchor track, the simulation's anchors).
   3a. The wind's CPU side (`wind.rs` `WindView::update`): `Emitters::expire`. Then `WindView::present`: this frame's `SwayParams`, used by the pick (`EditTool::update` → `pick_as_rendered` → `World::raycast_drawn`: `raycast_shown` and the renderer's `WaterInput::moving`) and by the renderer (`Renderer::set_sway`).
   3b. The sound (`audio.rs` `AudioView::update`): `AudioEngine::collect(&mut world.observe)` then `AudioEngine::update` (`lithium-audio/src/engine.rs`): sound map patches and scan (`soundmap.rs`, counting thread), every 0.1 s the water's flux and foam and the acoustic rays (`acoustics/ray.rs`), aggregation and layers (`aggregate.rs`, `layers.rs`), events (`engine_events.rs`), levels to the voices' atomics and placements to kira (`mixer/kira_mixer.rs`). Reads the world only.
   4. `carve_at_look` (`carve.rs`) once for `--carve`, after `StreamerStats::fully_loaded`.
   5. `EditTool::update` (`editing.rs`): pick and paint (see 3b).
   6. `Gfx::reconfigure` (`gfx.rs`) if vsync changed; `surface.get_current_texture`.
   7. `Renderer::render_frame(&mut world, &camera, &settings, RenderTarget::View {.. })` (`lithium-render/src/renderer.rs`):
      1. `hot-reload` only: `ShaderWatcher::changed` → `Renderer::reload_shaders`.
      2. `GpuTimer::begin_frame` (`timing.rs`): collects finished timestamp readbacks without blocking into the sample queue, picks a free readback slot (counts the frame as untimed) and marks render passes untimed on Metal; `mark_empty(BEAM)` when the beam pre-pass is off.
      3. `RenderSettings::internal_size` → `ensure_sizes` (`renderer/sizes.rs`: recreates the `GBuffer` and every pass's bind groups on a size change; resets history).
      4. `CompositePass::rebuild` if the target format changed.
      5. `GpuWorld::render_origin(world)`: level 0 window min corner in metres (f64).
      6. `GpuWorld::upload_dirty` → `UploadState::upload` (`gpu_world/upload.rs`): re-uploads the palette if `World::palette_generation` moved, merges `world.dirty` into pending lists, clears it, writes brick runs, then chunk runs (only once no brick is pending) within `budget_bytes`, with each chunk run its tight brick boxes (`write_boxes`), then the changed level tables from a scratch copy that masks references to still-pending chunks as `UNLOADED` and stores each `EMPTY` chunk's Chebyshev distance (`upload_tables`, `build_gpu_table`, `LevelDistances::update`).
      7. `GpuWorld::update_objects` (`gpu_world/objects.rs`): rewrites the `objects` buffer (nothing if there are no objects).
      7a. The foliage sway: `GpuWorld::set_sway` writes `u_sway` (off while not drawn); the uploads above kept the sway state (`SwayMasks::flush`: receive masks, rest copies, owners, positions, signature resets); `SwayPass::record` (while drawn, and once after) copies the field to last frame's, runs `ground` (only after an upload), `field`, `check` and the indirect `rewrite`, so the passes below trace the swayed mirror.
      8. `GpuWorld::update_levels` (`gpu_world.rs`): builds `WorldUniform` with `RenderSettings::trace_distance`, writes it only if it changed.
      9. `CameraUniform::new` (`camera.rs`) and `FrameUniform::new` (`settings.rs`) with `wind` set from `Renderer::set_wind` (the app builds `WindUniform::new(&world.wind, presentation_time, shading, tilt)` just before `render_frame`), each with one `write_buffer`.
      10. Encode (`renderer/frame.rs`), `parity = frame & 1`: the acceleration structure builds when queued (`Accel::record`), the sky, clouds and smoke fields, the sway pass, `BeamPass::record` → `PrimaryPass::record` (object pipeline variant if `object_count > 0`) → spray → `LightingPass::record` (`main`, then `bounce` if GI is on) → emissive and light pages → AO → `TemporalPass::record` → `AtrousPass::record` (always at least one dispatch) → specular, upsample, fog, cloud and smoke views → exposure → bloom → the upscaler or `TaaPass::record` → `CompositePass::record` (render pass into the swapchain view) → the held view. Each pass is named in `timing::PASS_NAMES`.
      11. `GpuTimer::resolve`, `queue.submit`, `GpuTimer::after_submit` (`map_async`, never waits).
      12. `prev_camera = camera`, `frame += 1`.
   8. `Renderer::stats` → CPU stage times; `save_screenshot` (`gfx.rs`) if F12 was pressed (before egui draws).
   9. `paint_egui` (`gfx.rs`) with `overlay::ui`, `edit_overlay::panel`, `edit_overlay::preview`: a second command buffer that loads the swapchain image and draws egui on top.
   10. `queue.present(frame)`.
   11. `FrameHistory::push` (`profile.rs`); `LiveSettings::on_frame` (first-run calibration once `StreamerStats::fully_loaded`: may step the preset down, applying its draw-time knobs to `scene.settings`, and saves `settings.toml` when done); `FlightBench::record` (`bench.rs`, drains `Renderer::drain_gpu_samples`).
   12. `PanelActions` from the overlay (undo, redo, save, load) run last, so their effects show next frame.

### 3b. A brush edit, from click to pixels

1. `App::window_event(MouseInput)` while grabbed → `EditTool::press(EditMode::Remove | Place)` (`editing.rs`) → `EditHistory::begin_stroke` (`lithium-core/src/history.rs`).
2. Next `App::frame` → `EditTool::update`:
   1. `brush::pick` (`brush.rs`): `Ray::new(camera.position, camera.forward)` → `World::raycast(ray, 64.0)` (`raycast.rs`) → `World::hit_normal` (`object/trace.rs`). Picks on objects are refused.
   2. `Brush::edit(&pick, mode)` → an `Edit::Sphere | Box | Cylinder` (flatten is a face-aligned `Box`; Place centres one voxel out along the normal).
   3. Rate limit: at most one dab per 50 ms and only after the centre moved `max(0.25 r, 1/16 m)` (`edit_center`).
   4. `EditTool::apply` → `EditHistory::apply` (a `CommandError::Unloaded` refusal becomes the "terrain not loaded" status).
3. `EditHistory::apply` → `FixedEdit::from_edit` (`command/fixed.rs`, 1/4096 m) → `apply_fixed` → `snapshot(to_edit)`: `World::edit_region_loaded` (the whole brush, else `Unloaded`, nothing recorded) → `Edit::span(&levels[0])` → snapshot every level 0 brick whose `Edit::coverage` is not `Outside` (`brick_value`, into the stroke's `Restore`) → for each coarse level from `coarse_brick_ranges`, `World::coarse_source` decides `Brick` (snapshot it), `WholeChunk` (record an "unloaded" `ChunkPatch`) or `Skip` → clears redo → `World::issue(CommandKind::Edit)` → `World::apply_command` (`command.rs`: checks the step, refuses unloaded terrain, appends to `World::log` while recording).
4. `World::apply_edit_propagated` (`lod.rs`):
   1. `World::apply_edit_tracked` (`edit.rs`): for each brick in the span, `Inside` → `edit_brick(.., Brick::fill)` (a replace or remove) or per voxel, `Partial` → `edit_brick(.., per-voxel set_index)`; the command's `FixedEdit::write` is `Fill` from `from_edit`, so a placed solid goes only into air, ground cover or liquid and placed water only into air. Changed brick coords are collected.
   2. `World::edit_brick` → `World::store_brick` (`world/store.rs`): picks empty, uniform or pooled storage, allocates or frees pool entries, materialises or collapses uniform chunks, marks `edited`, and calls `DirtyTracker::mark_brick`, `mark_chunk`, `mark_slot`.
   3. `World::propagate_changed` (`propagate.rs`): per coarser level, `g >> 1` of every changed brick, sorted and deduplicated; `CoarseSource::Brick` → `coarse_brick` (any-rule) → `edit_brick` at that level; `Derived` (unloaded coarse chunk, world with a chunk base) → nothing, the streamer derives it; `WholeChunk` (no chunk base) → `downsample_region` (`lod.rs`) → `insert_packed`. Continues only from coarse bricks that changed.
5. Mouse up → `EditTool::release` → `EditHistory::end_stroke` (snapshots sorted finest level first, entry pushed, 256 MiB cap enforced).
6. Same frame, later: `Renderer::render_frame` → `GpuWorld::upload_dirty` writes the dirty bricks, chunks and tables. The next primary pass traces the new data. The temporal pass drops history where depth/normal changed; no explicit reset is needed.
7. Undo: Ctrl+Z → `EditTool::undo` → `EditHistory::undo` → `swap`: `World::restore_inverse` (reads the redo entry) → `apply_command(Command::Restore)` → `World::apply_restore` (`command/restore.rs`: level 0 chunks loaded, else `CommandError::Unloaded`; `restore_preflight`) → `store_brick` / `put_chunk` / `downsample_region`, objects removed and recreated by serial → dirty → uploaded next frame.

### 3c. Streaming a chunk in

1. `Streamer::update` (`lithium-stream/src/streamer.rs`) → `World::recenter_staggered(cam, &mut deltas,..)` (`lithium-core/src/world.rs`). Per level: `world_to_chunk` → `move_window` → `World::stash_leaving` (`edited.rs`: edited chunks leaving the window are packed into the edited store) → `Level::recenter_into` (`level.rs`: `RecenterDelta` with `invalidated`, `required`, `released`; vacated slots set to `UNLOADED`) → `release_chunk` for each released ref → `DirtyTracker::mark_slot` for each vacated slot.
2. The streamer pushes each `delta.required` coord to `RequestQueue` (`requests.rs`), calls `Workers::publish_windows` if anything moved (window origins as atomics), and runs `scan` after `invalidate` or on the first update. After a pool-full back-off ends, `retry` goes back into the queue.
3. `Workers::try_recv` → `Streamer::receive`: `Outcome::Generated(Box<PackedChunk>, ChunkKind)` goes to `ready`; `Cancelled` is re-queued if still wanted.
4. `insert_ready` (`streamer/insert.rs`): drops stale entries (left the window or already filled); budgets mixed inserts (`max_inserts_per_frame`, 32) and trivial ones (1024); then `World::restore_stored_with(level, coord, Some(&mut packed))` (a stored level 0 delta patched onto the generated chunk: an edited copy always wins), `World::insert_derived` (a derived coarse chunk whose fingerprint is current) or `World::insert_packed` (`world/insert.rs`: allocates the mixed bricks, rewrites refs, installs the chunk, marks bricks, chunk and slot dirty). `BrickPoolFull`/`ChunkPoolFull` → back to the queue and the pool marked full (`refuse`).
5. `RequestQueue::prepare`: takes the camera as the key camera only if something was pushed; `pop` walks the windows ring by ring (`requests/shell.rs`). `priority = (ring << 35) | (lod << 32) | dist bits`, where ring = distance to the chunk box divided by the level's chunk size, so the order is ring, then finer level, then distance.
6. Submit while `in_flight + ready < min(max_in_flight, channel capacity)`: `pop`, re-validate, `pending.insert`; `World::coarse_derive` (a snapshot when edited level 0 chunks lie under a coarse chunk); `Workers::submit(level, lod, coord, derive)` (`workers.rs`); at insertion a stored level 0 delta is patched onto the generated chunk and a derived coarse chunk's fingerprint is checked, then `World::insert_derived`.
7. The work pool's terrain lane (`Priority::Terrain` on the back tier, `cores - 2` threads; requests start nearest first): skips (`Cancelled`) if the chunk already left its window; takes a recycled `Box<PackedChunk>` and the worker's own `ChunkBuilder`; `lithium_gen::generate_packed_into` (`lithium-gen/src/lib.rs`) → `GeneratorPipeline::generate` → `generate_box` → `generate_inner` (`pipeline.rs`: every stage's `bounds` (height grid, cave flag, `PitGrid::find`, `WaterGrid::find`, flora's reach), every stage's `features` (props and trees found and filtered), `StageCx::fast_path` (`Empty` / `Uniform(STONE)`), every stage's `columns` (strata, cave field, pits and water applied), then `fill` (strata with the caves carved inline, pits painted, `flora::place`, props, trees, `WaterGrid::fill`); stages in `terrain/stages.rs` and `stages/`) → `ChunkBuilder::pack_into` (`builder.rs`); sends `Finished` on the bounded `sync_channel`.
8. That frame's `Renderer::render_frame` → `GpuWorld::upload_dirty`: bricks first, chunks once no brick is pending, then the changed tables (with `solid_top_row`), masking references to still-pending chunks as `UNLOADED`; `update_levels` uses `table_origins` (the origin each GPU table was uploaded).
9. The tracer sees the chunk. While it was `UNLOADED`, `trace_level` (`trace.wgsl` and `raycast.rs`) traced the unloaded run at the next coarser level.

### 3d. An offscreen screenshot

1. `main` (`crates/lithium-app/src/main.rs`) → `offscreen::run(&RenderArgs)` (`offscreen.rs`).
2. `LiveSettings::fixed` (`settings/startup.rs`: the `high` preset or `--preset`, plus flag overrides; no file, no detection, no calibration), then `Scene::build(args, &machine)` (`scene.rs`): `World::new(MachineSettings::world_config)`, `ContentPack::find(--content)` and `install` (the material table), `ContentPack::pipeline(seed)` (minus the `water` stage with `--no-water`), camera (`--camera` or `default_camera`), `Streamer::new(machine.streamer_config(..))`, `RenderSettings` + `apply_render` + `LightingArgs::apply`. The renderer's upload budget is set from the settings after step 6.
3. Optional pre-steps in order: `Scene::load_from` (`--load`); `record::replay` (`--replay`: anchor track, `Session::replay` step by step, final hash check); `Scene::start_recording` (`--record`); `--carve` (`stream_in` at `--carve-from`, `carve_at_look`); `--edits`/`--edit-bench`/`--save` (`stream_in` at `--edits-from`, `edits_cli::apply_edits`, `edits_cli::bench`, `Scene::save_to`).
4. `Scene::stream_in(timeout)` → `Streamer::drain` (unlimited insert budgets, loops `update` until idle, timeout, or a full pool that lets nothing more load). Skipped with `--fly` unless `--preload`.
5. `demos::place_glow_sphere`, `objects::demo_objects` (cuts balls, `ObjectPhysics::simulate(world, 3.0)`; objects are then frozen), `lod_report::print`, `trace_report::print`.
6. `GpuContext::new_headless` (`context.rs`) → `ShaderLoader::new(--shader-dir)` → `Renderer::new_offscreen` (`Renderer::new` with `OFFSCREEN_FORMAT`: `GpuWorld::new` + `upload_all`, all passes, then `OffscreenTarget::new`).
7. `beam_check::run` (`--beam-check`, returns from `run`).
8. With `--bench`: 1 s of uncounted frames, then `BENCH_WARMUP` frames, then `reset_timings`.
9. For each of `--frames` frames: `--fly` → `Scene::fly(v, 1/60)` + `Streamer::update`; `--spin`; `Renderer::render_frame(.., RenderTarget::Offscreen)` (3a step 3.7); with `--bench`, `wait_idle` + `poll_timings` + `OffscreenBench::end_frame`.
10. `wait_idle`, `poll_timings`, `OffscreenBench::report` → `Report::print` / `write_json`.
11. `Renderer::read_back_png(path)` → `OffscreenTarget::save_png` → `read_rgba` → `read_texture_rgba8` → `read_texture_bytes` (copy to a `MAP_READ` buffer, blocking `poll`) → `write_png` (`image::save_buffer`, creates parent dirs).

### 3e. Object cut, physics step and trace

1. Right click with the objects item: `App::start(Secondary)` → `App::button` (`app/input.rs`) → `carry::press` → `pick_up` (`carry.rs`): an object under the crosshair is picked up as it is; on terrain `Brush::edit(&pick, EditMode::Remove)`, `World::edit_region_loaded`.
2. `carry::pick_up` builds `CutCommand::at_rest` (region, `World::allocate_object_serial`) → `EditHistory::cut` (`history.rs`): snapshot the region as for an edit (3b step 3) → `World::issue(CommandKind::Cut)` → `World::apply_cut` (`command.rs`):
   1. `World::object_from_region(edit, serial)` (`object/cut.rs`): copies the solid level 0 voxels inside the brush into a `PackedChunk` (64^3 grid, `ObjectTooLarge` past 64 voxels), `voxel_origin` = region min.
   2. `World::add_object_measured` (`object/store.rs`): `measure` (count, bounds, centre of mass, up to 256 surface samples), allocates the bricks and one `ChunkData` in the world pools, marks them dirty, `ObjectSet::insert` (the serial counter moves past the carried serial).
   3. `World::apply_edit_propagated(&edit.with_material(0))` removes the voxels (3b step 4); the object gets the command's velocities. The history entry records the serial in `Restore::remove`. A cut of air (`Cut(None)`) records nothing.
   On a client the pick-up is one request (`Authority::send_cut_and_hold`, `Request::CutAndHold`): the server cuts and issues the hold within `ServerConfig::carry` (`server/requests.rs`); `CarryTool` waits (`Waiting::Asked`) until `ClientEvent::Cut` (`lithium-net/src/client/requests.rs`, the cut back in the stream under the server's serial) → `carry::answer` (`app/net.rs`), then `carry::update` carries what the player holds once the world passed the cut's step.
3. Then `CarrySettings::allows` (`[carry]`), and `player::issue_entity(lithium.carry_object, Hold)`: the entity system takes it into `PlayerState::holding`; each player step puts `Push::Hold` (`lithium-entity/src/carry.rs`), the session applies it before physics (`World::apply_push`, `object/carry.rs`). Left click: `Release` at the throw speed; right click: `Release` at 0. The renderer draws the object shifted to the camera's hold (`CarryTool::shift`, `Renderer::set_carried`).
4. Every frame: `Session::update(world, interval)` (`session.rs`) → `StepPacer::steps_for` (at most 12) → per step `ObjectPhysics::step` (`object/physics.rs`) → `park_and_restore` (`object/far.rs`: parked objects whose centre the level 0 window holds or whose chunks are all loaded come back; objects outside the window, not all on loaded chunks, asleep or frozen are parked) → `Colliders::of(palette)` (foliage and air do not collide) → `gather`: one `Body` per object, sorted by serial, role dynamic when awake with its chunks loaded, static when asleep or frozen → `BroadPhase::ensure` (`physics/broad.rs`, when a body is dynamic; kept while no box changed) → `rest_and_support`: sleeping bodies count rest steps and re-check support (`supported_by_world`, then `supported_by_body` through the grid; a box on a box by the box test) when step + serial is a multiple of 30 → gravity → `wake_struck` (`Narrow::find_struck` on rayon: a sleeping body a moving one strikes joins the step) → `Surfaces::of` (per-material friction and restitution, settings for unset materials) → `Narrow::find_contacts` (`physics/narrow.rs`, runs of dynamic bodies on rayon, joined in order): per dynamic body `world_contacts` unless its box is in open air (surface samples through `Level0`, `exit_direction` within 3 voxels, `reduce_axis_contacts`), then per overlapping pair `box_pair_contacts` for two solid boxes (`physics/box_box.rs`) or `grid_contacts` both ways (`physics/contacts.rs`) → `Islands::solve` (`physics/islands.rs`: union-find islands, contacts counting-sorted by island, batches with their own solver bodies, `rayon::join` halves; per batch `solver::prepare` (effective masses, the contact's restitution above 0.6 m/s, warm start from `WarmCache` by `ContactKey`) and `solver::iterate` (8 rounds, the contact's friction)) → `solver::push_out` → damping → integrate → sleep test → `WarmCache::store` → `write_back`. Then the clock advances and `ObjectPhysics::proposals` lists awake objects below `fall_limit_y` and objects asleep for `stamp_after` (600 steps); the session issues `CommandKind::Despawn { serial }` and `CommandKind::Stamp { serial, pose }` for them (a replaying session skips this: the log has them). A stamp sets the quantised pose, then `World::stamp_object` (`object/cut.rs`: nearest-voxel resampling into air voxels, `edit_brick`, `propagate_changed`, `remove_object`); refused while unloaded, proposed again next step.
5. GPU: `Renderer::render_frame` → `upload_dirty` uploads the object's bricks and brick table like any chunk → `GpuWorld::update_objects`: one `GpuObject` per object whose table is not pending, nearest 4,096 to the camera, matrices relative to the render origin, previous transform kept by serial, the object grid over their boxes (`gpu_world::object_grid`) → `update_levels` publishes `object_count`.
6. Primary and lighting passes use their `TRACE_OBJECTS` pipeline variant while `object_count > 0`, and their `TRACE_TRANSLUCENT` variant (the temporal pass its own) while `GpuWorld::has_translucent` (`passes::variant`). `trace` (`trace.wgsl`) = `trace_world` then `trace_objects(.., t_max = world hit t)`: box cull, ray into object voxel space (`world_to_local`), slab test, `trace_chunk` over the object's table. Secondary rays: `trace_secondary` in `secondary.wgsl` (world with LOD stepping, then objects at full detail). Motion vectors: `hit_prev_point` with `prev_local_to_world`.
7. CPU twin: `World::raycast` → `trace` → `trace_from_level` → `trace_world` then `World::trace_objects` (`object/trace.rs`, walking `object::cull`'s grid as `trace_object_grid` does), nearer hit wins (world on a tie). `gpu_traces_objects_like_the_cpu` and `gpu_traces_a_brick_pile_like_the_cpu` check the two agree.

### 3f. Save and load

Save (F5, the panel's save button, or offscreen `--save`):

1. `App::save` (`app/mod.rs`) → `Scene::save_to(path)` (`persist.rs`) builds `SaveMeta { seed, camera_position, yaw, pitch }`, the `SaveIdentity` (generator version, terrain hash, pack) and `Simulation::save_data` (rule table, hash, active chunks' records).
2. `World::save_with(path, &meta, &identity, sim)` (`lithium-core/src/save.rs`): writes `path.with_extension("tmp")` via `write_save` (`write_header`, then `write_chunks`: every edited level 0 chunk, live and stored, in key order, as its delta (`World::save_delta` in `edited/level0.rs`, one form per content; `save/deltas.rs` `write_delta`) + the built mask + its structure pages, no coarse chunks, then `save::objects::write_objects`, the change journal, the simulation records, then the end magic), and renames it over `path`.

Load (F9, the panel's load button, or `--load` before the window opens):

1. `App::load` → `EditTool::release` → `Scene::load_from(path, keep_camera)` (`persist.rs`).
2. `World::read_save(path)` (`save/load.rs`), which changes nothing: reads and validates magic, version (only `SAVE_VERSION` is accepted), voxels per metre, level count and dims, `SaveMeta`, identity, clock and counters, the material table (a remap by name), the simulation header, every chunk (`read_delta`, the delta remapped, its hash marked stale if the table moved), objects (`read_objects`, measured), end magic, and that the objects fit the emptied pools.
2a. `LoadedSave::check_identity` (generator, terrain config for the save's seed, pack) and `LoadedSave::map_rules` (rule ids by name) refuse a mismatch before anything changes.
3. If the save's seed differs, `Scene::load_from` builds `GeneratorPipeline::with_seed` (the same stages) and a new `Streamer` for it before touching the world; a failure here leaves everything as it was. The identity check compares the generator version, the pipeline hash and the content pack.
4. `World::apply_save` (`save/load.rs`): `World::reset` (`edited.rs`: every slot released to `UNLOADED` and marked dirty, edited store cleared, `clear_objects`), `EditedChunks::store` for each chunk, the records (`put_sim_record`), the journal, clock, log position and serial counter, `save::objects::install` (`add_object` with the saved serials, cannot fail after the checks). Then `crate::sim::after_load` restarts the simulation on the save's hash (`Simulation::reset`). Then the new generator and streamer replace the old ones; `Streamer::invalidate`; camera from the save unless `keep_camera` (`--camera` given).
5. Back in `App::load`: `EditHistory::clear`, `Renderer::reset_history`.
6. Later frames: `Streamer::update` → `World::resolve_stale_hashes` (renumbered loads) → `scan` queues every unloaded slot → a stored level 0 chunk is generated on a worker like any chunk and its delta patched on at insertion (`World::restore_stored_with`, 3c step 4); coarse chunks over edits are derived. Unedited chunks are regenerated.

## 4. GPU memory layout

Every Rust struct mirrored in WGSL has a `const _: () = assert!(size_of::<T>() == N)`
next to it; `grep -rn "size_of::<" crates` lists them. The world-level ones:

| Struct | Size (bytes) | File |
|---|---|---|
| `Brick` (align 64) | 576 | `crates/lithium-core/src/brick.rs` |
| `ChunkData` | 2112 | `crates/lithium-core/src/chunk.rs` |
| `BrickRef`, `ChunkRef` | 4 | `crates/lithium-core/src/refs.rs` |
| `GpuMaterial` | 128 | `crates/lithium-core/src/materials/look.rs` |
| `LevelInfo` | 80 | `crates/lithium-render/src/gpu_world/uniform.rs` |
| `WorldUniform` | 960 | `crates/lithium-render/src/gpu_world/uniform.rs` |
| `GpuObject` | 272 | `crates/lithium-render/src/gpu_world/objects.rs` |
| `CameraUniform` | 256 | `crates/lithium-render/src/camera.rs` |
| `FrameUniform` | 320 | `crates/lithium-render/src/settings/uniform.rs` |
| `LookUniform` | 112 | `crates/lithium-render/src/settings/uniform.rs` |

`gpu_world::tests::uniform_layouts` also pins field offsets
(`LevelInfo.base_rel_m` 32, `origin_mod` 64; `WorldUniform.level_count` 640,
`object_count` 652, `object_grid` 832, `mover_grid` 880, `rq_offset` 928;
`GpuObject.aabb_min` 192, `voxel_origin` 256).

### 4.1 Buffers

All world buffers have `COPY_DST`. `slots` is the brick pool capacity plus the
receiving slots (`gpu_world/slots.rs`).

| Label | Usage | Rust struct | WGSL twin and binding | Size | Written by |
|---|---|---|---|---|---|
| `bricks` | storage, read | `lithium_core::Brick` | `Brick`, g0 b0 `bricks` | `slots * 576` | `GpuWorld::upload_all`, `upload_dirty` |
| `chunks` | storage, read | `ChunkData` | `ChunkData`, g0 b1 `chunks` | `chunk_capacity * 2112` | `upload_all`, `upload_dirty` |
| `level_tables` | storage, read | `ChunkRef` (u32) | `array<u32>`, g0 b2 | `sum(dims products) * 4` | `upload_all`, `upload_tables` (one write spanning the first to last pending level) |
| `levels` | uniform | `WorldUniform` (8 x `LevelInfo`) | `WorldUniform`, g0 b3 `u_world` | 960 B | `update_levels`, only when the bytes changed |
| `materials` | storage, read | `GpuMaterial` x 256 | `GpuMaterial`, g0 b4 | 32 KiB | the palette upload in `upload_dirty` when `World::palette_generation` moved |
| `attr_index` | storage, read | u32 per brick pool slot | `array<u32>`, g0 b5 | `slots * 4` | Filled with `0xFF` (`ATTR_NONE`) at creation; every uploaded brick run rewrites its entries |
| `objects` | storage, read | `GpuObject` x `MAX_GPU_OBJECTS` (4096) | `GpuObject`, g0 b6 | `4096 * 272` | `update_objects`, every frame the world has objects |
| `attr_pages` | storage, read | `ATTR_PAGE_WORDS` u32 per page (4 layers x 512 voxels) | `array<u32>`, g0 b7 | `attribute_page_capacity * 8192` | Dirty pages (`AttributeSet::dirty_pages`) are written before bricks, within the upload budget |
| `chunk_boxes` | storage, read | u32 per chunk slot, then the object grid's cells | `array<u32>`, g0 b8 | `chunk_capacity * 4 + OBJECT_GRID_BYTES` | `upload_dirty`; `update_objects` for the grid |
| sway field, previous field, uniform | storage, uniform | the foliage sway state (`gpu_world/sway/`) | g0 b14, b15, b16 | by pool size | `SwayPass`, `GpuWorld::set_sway` |
| `camera` | uniform | `CameraUniform` | `CameraUniform`, g1 b0 `u_camera` | 256 B | `render_frame` |
| `frame` | uniform | `FrameUniform` | `FrameUniform`, g1 b1 `u_frame` | 320 B | `render_frame` |
| `atrous params` x 4 | uniform | `AtrousParams` | `AtrousParams`, g2 b16 `u_atrous` (`denoise.wgsl`) | 16 B each | `AtrousPass::new` only |
| `timestamp resolve` | query resolve, copy src | - | - | one u64 per timed pass | `GpuTimer::resolve` |
| `timestamp readback {0,1,2}` | map read | - | - | same | `GpuTimer::resolve`, mapped in `after_submit` |
| query set `pass timestamps` | one timestamp pair per pass | - | - | - | only with `TIMESTAMP_QUERY` |
| `texture readback` | map read | - | - | row-padded image | `read_texture_bytes` (a new buffer per blocking readback) |
| `test rays`, `test hits` | storage | `TestRay`, `TestHit` | `trace_test.wgsl` g1 b0, b1 | n x 48 B, n x 64 B | `tests/gpu_trace.rs` only |

`GpuWorld::new` refuses any buffer larger than
`min(max_storage_buffer_binding_size, max_buffer_size)` with
`RenderError::BufferTooLarge`; `GpuContext` requests the adapter's maximum
limits.

### 4.2 Textures

All G-buffer targets are created by `GBuffer::new` (`gbuffer.rs`) at the
internal resolution with `STORAGE_BINDING | TEXTURE_BINDING`; pairs are indexed
by frame parity `p = frame & 1` (written `[p]`, previous frame read from
`[1 - p]`). `GBuffer::bytes` reports the total.

| Label | Format | Written by | Read by |
|---|---|---|---|
| `gbuffer.depth` | R32Float (+COPY_SRC) | primary: hit `t`, `3e38` for sky | lighting, temporal, composite, `read_gbuffer` |
| `gbuffer.normal_material` | Rgba16Uint (+COPY_SRC) | primary: octahedral normal rg, material b, level a (`0xFFFF` = sky) | lighting, temporal, composite, `read_gbuffer` |
| `gbuffer.motion` | Rgba32Float | primary: xy current uv minus previous uv; z previous-frame distance of object points (0 for world pixels) | temporal, composite |
| `gbuffer.albedo` | Rgba16Float | primary (`surface_albedo`, sky colour for sky) | composite |
| `gbuffer.debug` | R32Uint (+COPY_SRC) | primary: DDA iterations | composite heat map, `read_iterations` |
| `beam` | R32Float, one texel per beam tile | beam | primary |
| `light.direct`, `light.indirect` | Rgba16Float | lighting `main` / `bounce` (indirect alpha: hit distance) | temporal, composite raw views |
| `light.emissive` | Rgba16Float | emissive | temporal |
| `history.direct[2]` | Rgba16Float | temporal | temporal (previous), a-trous |
| `history.indirect` | Rgba16Float | temporal (alpha: variance of the accumulated light) | a-trous, composite variance view |
| `history.indirect_feedback` | Rgba16Float | a-trous iteration 0 (filtered for young foliage, else a copy) | temporal (next frame) |
| `history.mip1..3`, `history.mip2_moment` | Rgba16Float (rgb mean, mean t), R32Float | history mip pass | temporal |
| `history.moments[2]` | Rgba16Float | temporal (history length, moments) | temporal, a-trous, composite |
| `history.geometry[2]` | Rg32Uint | temporal (depth bits with the foliage flag in bit 31, packed normal) | temporal, a-trous |
| `filter[2]` | Rgba16Float | a-trous intermediate iterations | a-trous |
| `final.direct`, `final.indirect` | Rgba16Float | a-trous (iteration 0 / last iteration; a copy with 0 iterations) | composite |
| `light.specular`, `history.specular[2]`, `final.specular` | Rgba16Float | the specular pass | composite, the light upsample |
| `light.ao` | R32Float | lighting `ao`: this frame's raw AO | `ao_resolve` |
| `history.ao[2]` | Rgba16Float | `ao_resolve` (AO, distance, history length) | `ao_resolve` (previous) |
| `final.ao` | R32Float | `ao_resolve` (1 where AO is off) | shade, composite `ao` view |
| `fog.scatter[2]`, `fog.integrated` | Rgba16Float 3D (`fog::FOG_SIZE`) | fog | composite |
| `clouds.view` | Rgba16Float | the cloud view | composite |
| `scene` | Rgba16Float | exposure's `scene` entry (scene colour before exposure, emission peak in alpha) | exposure, bloom |
| `bloom.down0..5`, `bloom.up0..5`, `bloom.history[i]` | Rgba16Float, a quarter of the internal resolution halved per level (`bloom_size`) | bloom prefilter, `bloom_down`, `bloom_up` | bloom; `bloom.up0` TAA and composite |
| `history.taa[2]`, `taa.current` | Rgba16Float at output size (`taa.current` at internal size when upscaling) | TAA | TAA, composite |
| `blue noise` | Float 64x64 | `BlueNoise::new` (`write_texture` once) | lighting |
| `offscreen` | Rgba8Unorm, RENDER_ATTACHMENT + COPY_SRC | composite (offscreen renderers only) | `read_back_png`, `read_back_rgba` |
| swapchain | surface format (8-bit UNORM preferred, `present::choose_surface_format`) | composite, then egui | F12 `save_screenshot` (8-bit formats only; needs COPY_SRC, added when supported) |

## 5. Test inventory

`cargo test --workspace` runs headless: no GPU, no display, no audio device.
The tests marked `#[ignore]` are the GPU tests (the `lithium-render` ones and
the example mod's screenshot) and release benchmarks, timings and printers.
The per-crate tables below list the main guards; `cargo test --workspace --
--list` is complete.

**Primary guardrail for any traversal change** (anything in `crates/lithium-render/shaders/trace.wgsl`,
`lithium-core/src/raycast.rs`, the level/chunk/brick layouts, `gpu_world`
uploads or `LevelInfo`): the CPU-vs-GPU tests in
`crates/lithium-render/tests/gpu_trace.rs` together with the CPU-vs-brute-force
tests in `crates/lithium-core/src/raycast/tests.rs`. Run both:

```sh
cargo test -p lithium-core raycast                      # CPU tracer vs brute force
cargo test --release -p lithium-render -- --ignored     # GPU tracer vs CPU tracer (needs a GPU)
```

Then confirm the image with `--beam-check` and a screenshot checksum
(`AGENTS.md`).

**Commands.**

| Group | Command |
|---|---|
| Everything headless | `cargo test --workspace` |
| One crate | `cargo test -p lithium-core` (`-gen`, `-stream`, `-sim`, `-content`, `-render`, `-app`, `mod-sample`) |
| One module or test | `cargo test -p lithium-core history::tests` / `cargo test -p lithium-core -- raycast_matches_brute_force_two_levels` |
| Streaming integration | `cargo test -p lithium-stream --test streaming` |
| GPU tests | `cargo test --release -p lithium-render -- --ignored` |
| Example mod screenshot (GPU) | `cargo test --release -p mod-sample -- --ignored` |
| Generation benchmark | `cargo test --release -p lithium-gen -- --ignored --nocapture bench_surface_chunks` |
| List every test | `cargo test --workspace -- --list` |
| Lints | `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all` |

### lithium-core
| File | Test | Guards |
|---|---|---|
| `command/tests.rs` | `custom_commands_apply_log_and_replay_by_name` | a handler applies through the command path, refuses whole, is logged, replays by name into another registration order; the first step closes the material and command registries |
| `destruct/tools_file.rs` | `bad_entries_are_refused` | `tools.toml` reads back the built-in tools and gusts; unknown fields, classes and kinds are refused |
| `consts.rs` | `index_roundtrip` | `brick_index`/`brick_coord` are inverses; shift and size constants agree |
| `coords.rs` | `floor_semantics_for_negatives` | Voxel splits floor for negative coords |
| `coords.rs` | `world_voxel_conversions` | Metre/voxel conversions at boundaries, `voxel_to_coarser` |
| `coords.rs` | `voxel_lattice_anchor_is_zero_near_the_origin_and_whole_blocks` | The voxel anchor lattice: zero near the origin, whole water blocks, nearest point at the edge |
| `brick.rs` | `get_set_and_mask` | Occupancy word = z, bit = y*8 + x |
| `brick.rs` | `uniform_detection` | `filled`, `is_uniform`, `is_full` |
| `brick.rs` | `rebuild_matches_incremental` | `rebuild_occupancy` equals incremental sets |
| `chunk.rs` | `occupancy_tracks_refs` | Brick occupancy mask follows `set_brick` |
| `refs.rs` | `encodings` | Every sentinel; `uniform(0) == EMPTY` |
| `hash.rs` | `roughly_uniform_and_distinct` | Hash distribution and seed dependence |
| `hash.rs` | `values_are_pinned` | `hash_u32`, `hash2`, `hash3` values and `StableHasher` length folding never change |
| `pool.rs` | `alloc_free_reuse` | Capacity error, reuse, lowest free index first |
| `pool.rs` | `holds_matches_a_voxel_scan` | `BrickPool::holds` equals a voxel scan for every id, known or unknown materials, after edits |
| `pool.rs` | `committing_the_reserve_changes_nothing_visible` | `commit_reserved` keeps length, contents, liveness and order |
| `session/tests.rs` | `a_step_limit_holds_steps_and_keeps_their_time`, `a_replay_fed_behind_a_frontier_matches_the_authority`, `the_players_step_with_the_world_and_read_it`, `the_simulation_thread_steps_a_lent_world_in_real_time`, `a_frame_does_not_wait_for_a_long_step`, `a_frame_gets_the_world_between_the_steps_of_a_run`, `time_the_frames_held_the_world_for_a_pause_is_not_stepped`, `a_host_stops_with_the_world_on_its_shelf` | Step limits and fed replays; the players read the world at their step; the simulation thread steps a lent world at the step rate with the in-place step hashes, a frame gives up on a long step and gets the world between the steps of a run, a pause is not stepped afterwards |
| `work/tests.rs` | 16 tests | The work pool: results, a waiter running a job no worker started, a job waiting on another on one thread, the class order, floors, lanes at 1 and 4 threads, a one-runner lane's order, installs counted and served before a long lane, panics, config checks, CPU lists and the reserved cores by sibling list, back threads taking a changed reserve on themselves |
| `pool/free_set.rs` | `pops_in_the_order_of_a_min_heap` | The bit-set free list against a `BinaryHeap` on 200k random steps |
| `attr.rs` | `sparse_pages_keyed_by_coordinate` | Lazy pages, key order, chunk ranges |
| `attr/set.rs` | `pages_follow_coordinates_through_reallocation` | Materialising uniform bricks; pages follow `store_brick` reallocation; recycled slots show no page |
| `attr/set.rs` | `pages_drop_when_bricks_empty_or_chunks_leave` | Empty bricks refuse data and drop pages; eviction; page capacity; reset |
| `attr/structure/tests.rs` | `fields_pack_into_one_byte`, `set_needs_a_loaded_solid_voxel_and_marks_the_chunk`, `air_drops_bytes_and_empty_pages_are_freed`, `a_brick_collapsing_to_uniform_keeps_its_page`, `edit_commands_build_what_they_place_and_removing_clears`, `undo_and_redo_restore_pages_exactly`, `bytes_follow_their_chunk_out_of_the_window_and_back`, `an_empty_layer_adds_nothing_to_the_state_hash`, `bytes_round_trip_through_saves`, | The structure layer's rules and every path it travels |
| `wind_tests.rs` | `field_is_pure_and_seeded`, `gusts_scroll_downwind`, `precision_split_holds_after_long_runs`, `noise_is_continuous_and_bounded`, `emitter_falloff_and_envelope`, `quantised_prevailing_matches_the_sector_table`, `settings_round_trip_by_name` | The wind field |
| `object/drag.rs` | `drag_magnitudes`, `projected_area_follows_the_box` | Wind drag table |
| `config.rs` | `defaults_match_architecture` | 6 levels, the 5.96M-brick ceiling, inscribed trace distances |
| `config.rs` | `cube_levels` | Cube distances 60..1920 m; every level count valid at the default side; odd and even sides hand over alike; a 33-wide cube is refused |
| `raycast/tests_iso.rs` | `cube_levels_depend_on_distance_only`, `the_coarsest_cube_reaches_as_far_up_as_sideways` | The distance rule of |
| `raycast/tests_margin.rs` | `the_margin_is_loaded_but_never_traced` | the same hits and iterations with and without a simulation margin full of junk, with and without the distance jumps |
| `level.rs` | `toroidal_slots_are_a_bijection` | Every window coord has its own slot |
| `level.rs` | `center_is_in_the_middle` | `origin = center - dims/2` |
| `level.rs` | `moving_one_chunk_invalidates_one_slab` | Recentre deltas and released refs, diagonal moves, teleports |
| `level.rs` | `recenter_across_negative_coordinates` | Slots independent of the origin |
| `world/tests.rs` | `set_get_and_free_on_empty` | Allocate on write, free on empty, `OutOfWindow` |
| `world/tests.rs` | `uniform_brick_materialises_and_collapses` | Uniform brick ↔ pool brick |
| `world/tests.rs` | `uniform_chunk_is_a_sentinel_and_materialises_on_edit` | Uniform chunk ↔ `ChunkData` |
| `world/tests.rs` | `insert_packed_and_evict_return_pool_usage` | No pool leaks on insert/evict |
| `world/tests.rs` | `insert_packed_takes_the_lowest_free_slots_in_brick_order` | brick-order allocation, upload marks, a failed insert allocates nothing |
| `world/tests.rs` | `pool_exhaustion_is_an_error_not_a_leak` | `BrickPoolFull` leaves no partial state |
| `world/tests.rs` | `recenter_frees_chunks_that_leave` | Eviction frees pools |
| `world/tests.rs` | `recenter_all_floors_negative_positions` | Floor at −1 cm; edited chunk stashed; slot dirty |
| `dirty.rs` | `mark_and_clear` | Dirty sets |
| `edit.rs` | `sphere_affects_exactly_the_voxels_inside` | Voxel-centre test; full removal frees the pool |
| `edit.rs` | `box_edit_and_clipping` | Window clipping; miss returns `None` |
| `edit.rs` | `cylinder_matches_brute_force_and_coverage_is_sound` | `Coverage` never wrongly `Inside`/`Outside` |
| `edit.rs` | `region_loaded_check` | `edit_region_loaded` |
| `edit/tests_fill.rs` | `replace_and_remove_overwrite_everything` | |
| `edited/tests.rs` | `pack_round_trips` | `pack_chunk` → `insert_packed` |
| `edited/tests.rs` | `edited_chunks_survive_leaving_the_window` | Stash and restore give identical pools |
| `edited/tests.rs` | `put_chunk_outside_the_window_stores_it` | `put_chunk`, `reset` |
| `lod.rs` | `majority_rule` | Most frequent material, ties to the first child |
| `lod.rs` | `the_word_rule_is_the_voxel_rule` | The coarse rule on a packed word equals the rule by the voxel (random children, ties and liquids) |
| `lod.rs` | `any_rule_downsample` | Exhaustive any-rule |
| `lod.rs` | `edits_propagate_to_every_coarser_level` | `apply_edit_propagated` reaches L1/L2, marks dirty |
| `lod.rs` | `uniform_and_empty_fast_paths` | Fast paths; unloaded children block a rebuild |
| `propagate.rs` | `brick_propagation_matches_whole_chunk_rebuild` | Brick-granular propagation equals whole-chunk rebuild |
| `edited/tests_derive.rs` | `a_derived_coarse_chunk_equals_live_propagation` | a coarse chunk derived from level 0 equals live propagation's with everything loaded (with a level 2 seam and an edit live propagation stops) |
| `edited/tests_derive.rs` | `derivation_is_independent_of_residency_and_stream_order` | the same coarse chunks with level 0 live or stored, streamed forwards or backwards |
| `edited/tests_derive.rs` | `a_crater_stays_visible_from_400_m` | after every level left it, a crater shows at level 3 from 400 m |
| `edited/tests_derive.rs` | `coarsest_first_streaming_skips_only_rebuilds_that_write_nothing`; ignored `main_thread_derive_ms` | coarse chunks streamed coarsest first equal live propagation's with rebuilds skipped; an edit made while a level 1 chunk was away reaches level 2 |
| `edited/delta.rs`, `edited/tests_delta.rs` | `every_form_round_trips`, `air_deltas_restore_onto_air`; `stash_then_restore_gives_the_same_chunks`, `a_brick_written_back_to_its_base_is_dropped`, `without_a_base_chunks_are_stored_against_air`, `a_whole_chunk_compacts_after_one_restore`, `saves_round_trip_through_deltas` | every brick form; stash and restore byte-identical with touched masks kept; no-base worlds |
| `history/tests.rs` | `undo_restores_voxels_and_pools_and_redo_reapplies` | Undo/redo at all levels, pool counts |
| `history/tests.rs` | `memory_cap_drops_oldest` | The byte cap drops the oldest entries first |
| `history/tests.rs` | `undo_needs_the_level0_chunks_loaded` | `OutOfWindow`, entry kept |
| `history/tests.rs` | `empty_strokes_and_missed_edits_record_nothing` | No empty entries |
| `history/tests.rs` | `a_stroke_snapshots_each_brick_once_and_undoes_as_one_step` | Strokes |
| `history/tests.rs` | `the_newest_entry_survives_a_tiny_cap` | Cap never drops the newest |
| `history/tests.rs` | `undo_skips_coarse_chunks_that_left_their_window` | Coarse chunks out of window are skipped |
| `raycast/tests.rs` | `raycast_matches_brute_force_single_level` | 2,000 rays vs a 0.01-voxel stepper |
| `raycast/tests.rs` | `raycast_matches_brute_force_two_levels` | Level transitions |
| `raycast/tests.rs` | `unloaded_chunks_fall_back_to_the_coarser_level` | Unloaded fallback |
| `raycast/tests.rs` | `ray_starting_inside_solid_hits_at_t_min` | Start-inside normals; `t_max` cutoff |
| `raycast/tests.rs` | `min_level_skips_finer_levels` | `trace_from_level` |
| `raycast/tests.rs` | `iterations_are_reported_and_misses_are_cheap` | Iteration counts |
| `raycast/tests.rs` | `exact_skips_keep_hits_bit_identical`, `chebyshev_jumps_keep_hits_bit_identical`, `surface_chunks_skip_the_air_above_their_box` | boxes, jumps and both give the plain walk's hits bit for bit, with no more iterations |
| `raycast/bounds.rs` | `box_matches_brute_force_on_random_masks` | Tight brick box and its packing |
| `raycast/distance.rs` | `distance_field_matches_brute_force`, `level_rows_match_the_generic_rows`, `window_slots_match_slot_of`, `level_field_reads_the_toroidal_table`; ignored `field_timing` | Chebyshev field against the definition; window order; timing |
| `raycast/distance/bound.rs` | `shifted_fields_bound_the_exact_ones`, `emptied_slots_keep_a_bound` | Lower-bound fields at most the exact ones, exact once refined |
| `stats.rs` | `counts_match_contents` | `level_stats` |
| `save/tests.rs` | `save_load_round_trip` | Round trip; `ConfigMismatch`, `BadMagic`, `Io` |
| `save/tests.rs` | `uniform_and_empty_edited_chunks_load_as_sentinels` | Sentinels; no `.tmp` left behind |
| `save/tests.rs` | `corrupt_brick_refs_are_rejected_or_normalised` | Ref validation and canonicalisation |
| `save/tests.rs` | `object_failure_leaves_world_unchanged`, `mixed_brick_of_air_is_rejected`, `bogus_chunk_count_is_rejected`, `objects_that_do_not_fit_are_refused_up_front`, `objects_round_trip` | |
| `save/tests_rest.rs` | `rest_counters_round_trip_live_and_parked`, `warm_starts_round_trip_and_move_the_hash` | (format 29): rest counters in saves and the state hash; format 28 loads with them 0; the contact warm starts round trip and move the hash per object, a gone object's entries never |
| `object/physics_tests.rs` | `resting_object_survives_the_camera_rising`, `object_below_every_window_freezes`, `an_awake_object_past_the_window_freezes_until_the_window_reaches_it`, `a_body_at_the_edge_of_a_world_without_a_base_lands_and_sleeps`, `object_over_unloaded_ground_freezes`, `a_replay_freezes_where_the_recording_had_not_loaded` (the load track) | |
| `object/tests.rs` | `cut_object_holds_exactly_the_removed_voxels` | Cut, `ObjectTooLarge`, freeing |
| `object/tests.rs` | `stamping_an_unmoved_object_restores_the_world` | Stamp is the inverse of cut |
| `object/tests.rs` | `stamping_a_turned_object_keeps_its_volume` | Within ±3 % |
| `object/tests.rs` | `a_dropped_object_comes_to_rest_on_the_ground` | Physics settles |
| `object/tests.rs` | `physics_is_deterministic` | Same input, same result |
| `object/tests.rs` | `resting_objects_are_stamped_back` | `stamp_after` |
| `object/physics_tests.rs` | `physics_step_counts_do_not_depend_on_frame_rate` | Timers count steps: 30, 60 and 144 fps give the same world after 600 steps |
| `command/tests.rs` | `command_quantisation` | Fixed-point rounding, idempotence, on-grid brushes keep their voxels |
| `command/tests.rs` | `commands_on_unloaded_terrain_are_refused_not_treated_as_air`, `a_restore_needing_level0_terrain_is_refused_whole` | Refusal of the whole brush, nothing changes, `NotDue` |
| `command/tests.rs` | `applied_commands_are_logged_while_recording` | Only applied commands, only while recording |
| `command/tests.rs` | `serials_are_assigned_by_the_authority_and_carried_by_commands`, `a_cut_carries_its_serial_and_launch_velocity` | Serials, spawn, despawn, stamp of a missing object, launch velocity |
| `command/tests.rs` | `undo_is_a_command` | Undo and redo are logged as `Restore` and replay to the same voxels and objects |
| `command/tests.rs` | `record_replay_matches_every_step` | A recorded session (edits, a launched cut, a spawned ball the authority stamps, undo) replays with the same state hash at every step |
| `save/tests.rs` | `save_byte_identical` | Same world, same bytes: chunks in key order, objects by serial, live and stored merged |
| `edited/tests_save.rs` | `every_delta_form_round_trips_through_a_save`, `unknown_bases_save_as_known_ones`, `renumbered_materials_rehash_on_the_generator` | delta saves, one form per content, stale hashes |
| `state_hash.rs` | `hashes_follow_content_not_storage` | Hashes see voxels and the clock, not refs, pools or the edited store |
| `anchor.rs` | `anchors_need_their_level0_chunks` | `level0_loaded_around` |
| `command/codec/tests.rs` | `recordings_round_trip` | Every command kind and the recording header survive a file round trip; truncation is an error |
| `clock.rs` | `ticks_are_whole_steps`, `pacer_keeps_fractions_and_caps_the_backlog` | Tick = step / 6; the pacer drops no fraction and caps the backlog at one second |
| `object/tests.rs` | `undoing_a_cut_deletes_the_object_and_redo_recreates_it` | `EditHistory::cut` |
| `object/tests.rs` | `an_unmoved_object_traces_like_the_world_it_was_cut_from` | Object trace vs world trace |
| `object/tests.rs` | `a_turned_object_traces_like_a_brute_force_march` | Rotated object trace |
| `object/tests.rs` | `objects_survive_a_save_round_trip` | Save version 2 objects |
| `object/tests.rs` | `a_cut_object_hops_out_of_its_crater_and_lands` | Cut + physics end to end |
| `object/physics/tests.rs` | `warm_starting_reduces_resting_jitter` | Warm starting cuts resting jitter (box, stacks of 2 and 3; the table in objects-physics-math.md) |
| `object/physics/tests.rs` | `resting_contacts_are_cached_until_sleep`, `a_stack_of_boxes_stands_and_sleeps`, `objects_collide_with_each_other` | Warm-start cache, stacking, object-object contacts |
| `object/physics/tests.rs` | `pair_contacts_do_not_depend_on_slots`, `sleeping_objects_wake_when_hit_or_unsupported` | Serial order, waking on a blow or lost support |
| `object/physics/tests.rs` | `far_frozen_objects_release_their_slots` | 300 parked objects, a cut succeeds, saves keep them, returning restores them; commands by serial |
| `object/physics/tests/waves.rs` | `a_float_rides_the_swells_and_is_carried_by_them`, `a_flat_sea_changes_nothing` | a 0.5 m wood cube on a 0.6 m swell rides within a quarter of the surface's rms of it and is carried; with `push` 0 it only rides; a flat sea is the bits of no sea |
| `sea/place.rs` | `the_open_sea_is_deep_and_open`, `a_point_in_a_trough_is_over_the_waves`, `a_pond_keeps_no_swell_and_a_roofed_one_no_waves`, `the_surface_is_the_seas_in_deep_water_and_capped_in_shallow` | The sea at a place: the column's rest, depth and openness; `trough_over` and `in_liquid` in a trough and a crest; a pond's openness, a roof; the shoaling caps |
| `water/walk/tests/waves.rs` | `the_pick_meets_still_water_at_its_waves` | The pick on the waves |
| `object/physics/edit_tests.rs` | `terrain_edits_wake_objects`, `far_terrain_edits_leave_sleepers_asleep`, `two_runs_give_identical_states`, `one_and_many_threads_give_identical_states` | Edits and sleepers; same-machine repeatability, also across thread counts |
| `object/physics/box_box_tests.rs` | `stacked_boxes_touch_at_four_corners`, `separated_boxes_do_not_touch`, `crossed_edges_touch_at_one_point`, `a_tilted_box_keeps_at_most_four_points` | The exact box-box contacts |
| `destruct/tests.rs` | `fine_fill_matches_brute_force_relaxation`, `coarse_pass_is_a_large_subset_of_the_exact_fill`, `step_maps_never_add_force_and_are_monotone`, `plans_are_pure_functions_of_the_job` | The force fill against brute force (13a) |
| `destruct/tests_world.rs` | `undo_and_redo_of_a_destroy_restore_the_voxels`, `saves_keep_the_voxels_and_the_wear`, `a_stale_plan_is_recomputed`, `replays_match_with_1_and_8_threads` (with debris since 13b) | World-level destruction (13a) |
| `destruct/tests_settle.rs` | `a_tree_whose_foot_burnt_away_falls_as_one_object`, `a_small_piece_left_without_support_falls_as_remnants`, `a_settle_of_held_voxels_changes_nothing`, `deposits_land_on_support_only`, `deposits_and_settles_round_trip_through_recordings` | The burn-out settle and the deposit |
| `destruct/tests_debris.rs` | `connectivity_matches_brute_force_labelling`, `granular_settle_reaches_the_angle_of_repose`, `a_tower_of_sand_falls_whole_when_its_base_goes`, `the_settle_leaves_slopes_it_does_not_reach`, `rosin_rammler_sizes_follow_the_cdf` | 13b steps against brute force and hand cases |
| `destruct/tests_brute.rs` | `the_settle_meets_the_slope_rule_on_random_terrain`, `brittle_chunks_keep_their_contract` | 13b steps on random worlds |
| `destruct/tests_pieces.rs` | `a_cut_loose_piece_becomes_an_object_and_undo_takes_it_back`, `without_serials_pieces_are_deleted_not_kept`, `explosives_throw_chunks_outward`, `nothing_small_is_left_floating` | Debris objects and collapse end to end |
| `destruct/mask.rs` | `bitmask_dilation_equals_a_scalar_search`, `grow_never_wraps_rows`, `faces_hand_over_the_touching_plane` | 512-bit masks |

### lithium-gen
| File | Test | Guards |
|---|---|---|
| `pipeline_tests.rs` | `a_game_stage_inserts_writes_and_hashes`, `generator_toml_names_builtin_and_registered_kinds`, `packs_that_renumber_builtin_materials_are_refused`, `with_seed_keeps_the_stages` | Rust stages, `generator.toml` with built-in and registered kinds and every refusal, `check_materials`, the flat and scatter stages (fast paths, border agreement), reseeding |
| `tests/golden.rs` | `config_hash_is_stable` | The config hash is the pipeline hash, and the test world's `generator.toml` builds the same pipeline |
| `hash.rs` | `value_noise_is_continuous_and_bounded` | `value2` |
| `math/mod.rs` | `values_are_pinned_and_close_to_std` | libm `sin`/`cos` bits pinned; within 1e-6 of std |
| `tests/golden.rs` | `golden_chunk_hashes` | 25 chunks of the engine test world, seed 1 (surface at L0-L3, cave, a tree across a border, shore, collapse, sea, lake, outlet, river, cliff, snow, deep floor, grotto, volcano, island, formation) hash to checked-in values |
| `terrain/collapse_tests.rs` | `the_default_world_has_sinkholes_and_off_has_none`, `a_pit_is_open_to_the_sky_with_rubble_on_its_floor`, `the_rubble_cone_keeps_its_slope`, `pits_agree_across_unaligned_boxes`, `levels_agree_on_the_pit`, `no_tree_or_prop_stands_in_a_pit`, `config_round_trips_through_toml_and_hashes_every_field` | Collapsed caverns |
| `tests/golden.rs` | `the_golden_set_covers_what_it_claims`, `config_hash_is_stable` | The set has caves, trunks and sand; `TerrainConfig::stable_hash` |
| `builder.rs` | `pack_detects_empty_uniform_and_mixed` | `pack` classification; `finish` round trip |
| `builder.rs` | `scratch_roundtrip` | `take_scratch`/`put_scratch` |
| `terrain/flora/coarse.rs` | `coarse_reeds_keep_the_bed_cover`, `a_shore_without_reeds_stands_none` | Levels 2-4 reed stalks keep level 0's side area per column |
| `terrain/tests_scar.rs` | `props_occur_and_respect_reach`, `craters_are_common_and_shaped_like_craters`, `the_scar_biome_and_its_surface_rules_hold_in_a_crater`, `fallen_trunks_lie_away_from_the_centre`, `a_root_plate_and_the_ejecta_ring_agree_across_chunk_borders`, `a_biome_with_an_erosion_range_wins_only_inside_it`, `stumps_stand_in_forests` | Prop bounds within `PROP_REACH`; the Scar and the erosion axis; T12 stumps |
| `terrain/tests_tepui.rs` | `tepuis_stand_in_their_hosts_with_sheer_walls_and_flat_tops`, `a_tepui_wall_agrees_across_chunk_borders` | Tepuis: host biome, clear of craters, flat top, sheer wall, top biome; chunk borders |
| `terrain/tests_forms.rs` | `a_salt_flat_is_level_and_cracked`, `karst_towers_are_steep_round_and_agree_across_chunk_borders`, `glaciers_have_crevasses`, `basalt_columns_are_flat_topped_and_agree_across_chunk_borders`, `a_fjord_is_drowned_and_holds_no_cave_beside_its_water`, `glaciers_fill_their_hollows_with_ice`, `coastal_columns_stand_on_the_coast` | Coastal column fields: on the coast, agreeing across borders; ice fields: the fill stands at the smoothed level plus its height; fjords: drowned well inland, no cave air beside the water; Salt flats: a level floor and crack lines in its crust; karst towers; crevasses; basalt columns |
| `terrain/surface_rules.rs`, `math/profile.rs` | `conditions_are_inclusive_ranges_and_water_is_asked_last`, `a_noise_band_covers_its_share_and_the_first_rule_wins`, `cracks_are_thin_lines_between_polygons`; `passes_through_its_points_and_never_overshoots`, `rising_points_give_a_rising_curve`, `serde_round_trips_and_refuses_bad_points` | Surface rules, profile splines |
| `terrain/water_tests.rs` | `frozen_lakes_wear_ice_at_every_level` | T6: a frozen lake has ice at its surface at levels 0-3, water only under it |
| `terrain/trees/fit.rs` | `clearings_tree_line_and_groves`, `waterside_strip_slope_and_moisture_bands` | T12: clearings' share, the oak's tree line and groves, the waterside strip's trees and riparian share, slope and moisture bands |
| `terrain/trees/mod.rs` | `bounds_respect_reach_and_height_and_every_species_grows` | Tree bounds within `TREE_REACH`/`TREE_MAX_HEIGHT`; every species of the default table grows |
| `terrain/relief/coast.rs` | `fjords_drown_valleys_inland` | Fjords: drowned points well inland with them, none without, the depth bound |
| `math/noise.rs` | `values_are_pinned`, `gradient_noise_is_bounded_continuous_and_zero_on_the_lattice`, `fractals_stay_in_range`, `curl_is_divergence_free` | The noise library |
| `terrain/tests_caves.rs` | `caves_never_open_beside_water`, `entrances_open_and_show_at_level_1` | Water near opening ground never touches cave air at level 0; an entrance found on level 2 previews has cave air under it at levels 0 and 1 |
| `terrain/tests.rs` | `determinism` | Same seed → identical chunk; stale builder contents do not leak |
| `terrain/tests.rs` | `fast_paths_are_exact` | `Empty`/`Uniform` early exits (kinds only) |
| `terrain/tests.rs` | `neighbouring_chunks_agree_on_trees` | Unaligned boxes match chunks voxel for voxel |
| `terrain/tests.rs` | `branches_crossing_chunk_borders_agree` | Oak limbs across borders |
| `terrain/tests.rs` | `conifer_canopies_agree_across_borders` | Pines across borders |
| `terrain/tests.rs` | `boulders_and_logs_agree_across_borders` | Props across borders |
| `terrain/tests.rs` | `forest_floor_has_mushrooms` | Mushrooms occur |
| `terrain/tests.rs` | `lod1_is_a_plausible_downsample_of_lod0` | LOD 1 vs LOD 0 agreement thresholds |
| `terrain/tests.rs` | `lod0_mixed_chunk_is_fast_enough_in_debug` | < 50 ms per mixed chunk in the dev profile (wall clock) |
| `terrain/tests.rs` | `bench_surface_chunks` | **`#[ignore]`**: release timing benchmark that only prints (`cargo test --release -p lithium-gen -- --ignored --nocapture`) |
| `terrain/tests.rs` | `every_seed_bit_matters` | seeds differing above bit 32 generate different chunks |
| `terrain/tests.rs` | `caves_agree_across_unaligned_boxes` | unaligned boxes sample caves on the chunk grid |
| `tests/packed_kind.rs` | `reported_kind_is_the_packed_kind` | the reported kind is the packed result's kind |

### lithium-sim
| File | Test | Guards |
|---|---|---|
| `tests/data_rules.rs` | `the_example_file_is_every_builtin`, `missing_materials_name_the_rule`, `a_transform_rule_runs_from_data` | `rules.toml`; built-ins selected by name and checked for their own materials; a transform rule with `away` and `disturbed`; bad files refused |
| `src/mask.rs` | `dilation_matches_brute_force`, `face_dilation_matches_brute_force` | 26- and 6-neighbour dilations and spills |
| `src/rng.rs` | `thresholds_are_exact`, `draws_are_pure_and_distinct` | Counter-based randomness |
| `src/wheel.rs` | `wheel_order` | Due order, overflow migration, removal, digest |
| `src/view.rs` | `hood_copies_neighbours_and_dilates` | The 14^3 copy and near masks |
| `src/rules/fire.rs` | `hazard_weights_follow_slope_and_wind` | Fire's direction table |
| `src/rules/lava.rs` | `cooling_falls_due_on_rest_steps`, `every_direction_comes_round` | The lava cycle and cooling's rest step |
| `tests/lava.rs` | `a_pour_spreads_keeps_its_volume_and_stops`, `lava_runs_downhill`, `lava_cools_to_basalt`, `lava_sets_fuel_alight`, `generated_lava_lies_still`, `lava_is_thread_count_independent` | Lava conserves volume, comes to rest, cools, ignites, leaves generated lava alone, is deterministic |
| `tests/determinism.rs` | `thread_count_independent`, `replay_from_save` | 1 vs 8 threads; a save plus the log tail replays to equal hashes |
| `tests/destroy_bench.rs` | `destroy_cost` (ignored) | CPU time of a pickaxe break, two blasts and the fade of their wear, with world hashes: `cargo test --release -p lithium-sim --test destroy_bench -- --ignored --nocapture` |
| `tests/fixed_point.rs` | `fixed_point_rules`, `generated_region_is_bit_identical_after_10000_ticks` | Generated terrain never changes |
| `tests/rates.rs` | `random_tick_rate`, `stagger_flat` | E[T] = 1/(q p); flat periodic load |
| `tests/save_sim.rs` | `save_v3_round_trip`, `save_identity_and_names`, `a_chunk_outside_the_window_pauses_and_resumes` | Save format 3, eviction records, frozen chunks pause |
| `tests/water_park.rs` | `water_parks_at_the_window_edge_and_pours_back`, `a_simulation_margin_runs_the_water_like_a_drawn_window` | moving water parks in the window's outer ring with the mass exact and pours back when the window moves on; a simulation margin simulates like a drawn window of its size (equal hashes every tick) and parks the water later than the cube alone |
| `tests/grass.rs` | `grass_front_speed`, `a_crater_greens_over_in_five_to_ten_minutes`, `ash_waits_while_a_fire_burns_nearby`, `cut_blades_grow_back_slowly`, `nothing_but_grass_grows` | Grass regrowth rates, cut blades growing back, nothing else growing |
| `tests/deltas.rs` | `fire_and_water_write_back_round_trip_on_one_and_four_threads` | fire and the water's write-back stored as deltas restore byte-identical, records and the state hash equal live, stored and restored |
| `tests/window_fire_bench.rs` | ignored `window_fire_tick_cost`, `window_propagation_cost`, `ember_bed_tick_cost` | the window fire's tick and propagation cost; the ember bed's tick by phase and the burning oak's foliage rounds (`BED_TRACE=1` per tick), CPU, release: `cargo test --release -p lithium-sim --test window_fire_bench -- --ignored --nocapture` |
| `tests/fire.rs` | `a_meadow_fire_spreads_downwind_and_burns_out` | Spread shape, burn-out, scorch, regrowth (wind from `World::wind`) |
| `tests/fire.rs` | `burnt_out_leaves_drop_the_branch_they_held` | the burn-out's settle drops a branch held only by leaves as one object; the trunk stands |
| `tests/particles.rs` | `blast_remnants_fly_up_land_and_stamp_gravel`, `wood_remnants_lie_then_vanish`, `leaves_fall_in_wind_and_not_in_calm`, `the_cap_recycles_the_oldest`, `an_unknown_deposit_material_is_refused` | The particle system |
| `src/wind/emitters.rs` | `emitters_spawn_decay_and_cap` | Emitter ids, expiry, cap |
| `tests/bench.rs` | `burning_copse_cost` (ignored) | CPU table: `cargo test --release -p lithium-sim --test bench -- --ignored --nocapture` |
| `tests/water.rs` | `mass_is_conserved_exactly_in_a_closed_box`, `moving_water_feeds_the_sound`, `threads_do_not_change_the_water`, `placed_water_moves_next_tick`, `a_trench_dug_beside_a_pool_fills_and_settles`, `still_water_stays_asleep_and_a_disturbance_stays_local`, `a_breached_lake_drains_to_the_trench_floor`, `water_poured_on_sand_soaks_into_the_ground`, `soaked_water_fills_the_absorbed_budget_and_crosses_a_threshold_once`, `basins_survive_a_save`, `water_poured_onto_a_pool_settles_level`, `a_basin_whose_floor_opens_draws_no_more_than_it_holds` | Water on the core: exact mass plus ledger, sound, 1 vs 8 threads, placed water, settling, a breach, porous ground, the absorbed budget, saves |
| `tests/water_far.rs` | `a_dam_break_far_out_matches_the_one_at_the_origin` | a dam break 1,000 km out is bit for bit the one at the origin |
| `tests/water_objects.rs` | `a_log_drifts_down_a_river`, `moving_water_carries_a_log`, `a_crate_dropped_into_a_pool_splashes`, `a_float_on_the_waves_does_not_strike_the_sea`, `a_blast_under_water_strikes_it_as_an_impulse`, `objects_and_blasts_do_not_depend_on_threads` | Objects and blasts in the water (impulses since; a float riding the sea's waves wakes nothing) |
| `tests/water_scenes.rs`, `tests/scene_harness/mod.rs` | `every_scene_runs_on_the_v2_core`, `feel_scenes_do_not_depend_on_threads`, `a_stamped_stone_raises_the_pool_on_the_v2_core`, `bodies_do_not_depend_on_threads`, `a_shifted_flood_rests_without_stranding_its_terrace_fringes`, `the_neck_scene_drains_to_its_openings_and_rests`; ignored: `water_core_table`, `reference_table`, `a_tank_off_the_column_grid_holds_its_water`, `reference_scenes_do_not_depend_on_threads` | The scene harness (`water-math.md` §21): every reference scene on the water core, cost, rest, mass drift, hashes, scene checks and bodies |
| `tests/water_bodies.rs` | `bodies_survive_a_save`, `bodies_do_not_depend_on_threads`, `a_block_dropped_into_a_pool_strikes_it` | The v2 core's bodies through the simulation: save format 25 round trip, a format 11-24 water record rebuilt, thread invariance (water core); a block dropped into a pool strikes it: woken, a splash, the mass exact every step, one body again |
| `tests/water_lakes.rs` | `a_lake_with_an_outlet_drains_to_its_lip_and_the_fall_stops` | Lake outlets on the v2 core: a lake draining to its notch; the river-flow cache asking only for the new row of columns. |

### lithium-stream
| File | Test | Guards |
|---|---|---|
| `src/requests/tests.rs` | `rings_then_finer_levels_then_distance` | Priority order |
| `src/requests/tests.rs` | `queue_pops_nearest_and_ignores_chunks_outside_the_window` | `pop` order, pushes outside the window dropped, one request per slot |
| `src/requests/tests.rs` | `adding_requests_rekeys_the_queue_for_the_current_camera` | Re-key only on push |
| `src/requests/tests.rs` | `the_ring_walk_pops_in_full_sort_order` | the ring walk pops exactly a full sort's order (random windows, moves, exact key ties) |
| `tests/streaming.rs` | `streams_every_level_and_follows_the_camera` | `drain` loads every level correctly; flying evicts and re-streams |
| `tests/streaming.rs` | `a_window_move_evicts_before_anything_new_is_inserted` | Eviction happens in the same update, before inserts |
| `tests/streaming.rs` | `mixed_inserts_respect_the_frame_budget` | `max_inserts_per_frame` |
| `tests/streaming.rs` | `a_full_pool_stops_streaming_and_never_leaks` | The full pool's mark |
| `tests/streaming.rs` | `edits_survive_eviction_and_save_load` | Edited store, restore as generate + patch, save/load + streaming (coarse chunks derived) |
| `tests/streaming.rs` | `derived_coarse_chunks_do_not_depend_on_stream_order` | two flight paths, 3 and 1 workers, every coarse chunk equal to live propagation's |
| `tests/streaming.rs` | `chunks_are_budgeted_by_their_packed_kind`, `restores_are_budgeted_by_the_stored_kind` | insert budgets |
| `tests/streaming.rs` | `a_full_pool_evicts_the_farthest_chunks_for_nearer_ones`, `a_descent_with_a_full_pool_keeps_the_camera_in_loaded_chunks` | the near world stays loaded under a full pool |
| `tests/determinism.rs` | `generation_is_thread_count_independent` | The real generator streamed with 1 and 8 workers gives identical chunk hashes at every slot |
| `tests/determinism.rs` | `replay_matches_with_1_and_8_threads` | A recorded session on real terrain replays into worlds streamed with 1 and 8 workers with the same state hash at every step |

### lithium-render
| File | Test | Guards |
|---|---|---|
| `src/shader.rs` | `includes_resolve_once_and_cycles_terminate` | `#include` semantics, `BadInclude`, `NotFound` |
| `src/pipeline_cache.rs` | `pruning_keeps_the_newest_files_and_ours` | The cache directory keeps the newest files and the run's own, and drops other runs' temporary files |
| `src/shader.rs` | `embedded_shaders_parse_with_naga` | Every entry shader expands and passes naga validation (no GPU) |
| `src/camera.rs` | `orientation_conventions` | Yaw/pitch conventions |
| `src/camera.rs` | `reverse_z_and_ray_reconstruction` | Reverse-Z; inverse matrix ray == `pixel_dir` |
| `src/settings.rs` | `names_roundtrip_and_sun_angles` | `DebugView` names, sun angles, `internal_size` |
| `src/settings/uniform.rs` | `frame_uniform_flags`, `taau_flag_only_below_the_output_size`, `caustic_cells_are_fixed_to_the_world` | `FRAME_FLAG_*` bits, the TAAU flag, the caustics' anchor |
| `src/wind.rs` | `uniform_carries_the_split_offsets` | `WindUniform` carries the octave offsets; calm and off are zero |
| `src/gpu_world/tests.rs` | `uniform_layouts` | Field offsets of GPU structs |
| `src/gpu_world/tests.rs` | `solid_top_row_scans_the_window_toroidally` | Solid-top clip input |
| `src/gpu_world/upload/tests.rs` | `runs_merge_gaps_and_respect_budget` | Upload run planning |
| `src/gpu_world/upload/tests.rs` | `recycled_bricks_never_show_through_stale_tables` | no GPU table reaches stale chunk or brick contents under a tiny budget |
| `src/gpu_world/upload/tests.rs` | `runtime_palette_changes_reach_the_gpu` | palette re-upload on registration |
| `src/gpu_world/upload/tests.rs` | `full_upload_slices_land_at_their_indices` | `upload_all` slice offsets |
| `src/gpu_world/upload/tests.rs` | `attribute_pages_follow_bricks_through_recycling` | Attribute pages and `attr_index` match the CPU through writes, eviction, slot recycling and reallocation under a one-page budget |
| `src/gpu_world/upload/tests.rs` | `gpu_tables_carry_exact_chunk_distances` | `EMPTY` table entries carry the exact Chebyshev distance; tight boxes checked in `assert_consistent` |
| `tests/gpu_attr.rs` | `gpu_reads_attribute_pages_through_attr_lookup` | **`#[ignore = "needs a GPU"]`**. Values written on the CPU read back through `attr_value` before and after evicting, recycling slots and reallocating bricks |
| `src/gpu_world/objects.rs` | `objects_outside_the_traced_set_keep_their_previous_transform` | 65 objects |
| `src/timing.rs` | `metal_composite_backwards_invalidates_only_composite`, `empty_and_untimed_passes`, `zero_begin_is_invalid_and_no_valid_pass_means_no_total`, `stale_pass_is_missing_not_counted` | per-pass validation; stale Metal query slots |
| `src/blue_noise.rs` | `ranks_are_a_permutation_with_blue_spectrum` | Blue noise quality |
| `src/sun.rs` | `the_moon_takes_over_at_night`, `zenith_transmittance_matches_the_optical_depth`, `sun_warms_and_fades_towards_the_horizon` | Key light, sun model |
| `tests/gpu_trace.rs` | `gpu_trace_matches_cpu_raycast` | **`#[ignore = "needs a GPU"]`**. 50k random rays on a random world and an open-sky world, at two render origins: GPU `trace` == `World::trace_from_level` in voxel, level, normal, material, object; `t` within 1e-3 voxel |
| `tests/gpu_trace.rs` | `gpu_traces_objects_like_the_cpu` | **ignored, GPU**. Three rotated objects, 50k rays, same comparison |
| `tests/gpu_trace.rs` | `offscreen_frame_renders_sky_and_ground` | **ignored, GPU**. A small offscreen frame has blue sky and lit ground |
| `tests/gpu_trace.rs` | `restarted_traces_are_bit_identical` | **ignored, GPU**. `TRACE_RESTART` with a skip distance gives bit-identical hits |
| `tests/gpu_trace.rs` | `beam_prepass_keeps_frames_identical` | **ignored, GPU**. Beam on/off: identical depth, normal/material and final image |
| `tests/gpu_trace.rs` | `exact_skips_keep_traces_bit_identical` | **ignored, GPU**.: `TRACE_BOXES`, `TRACE_JUMPS` and both against the plain walk, bit for bit, accumulating and `TRACE_RESTART`, on random, open-sky, object and sparse worlds |

The GPU tests call `GpuContext::new_headless.expect(..)`: without an adapter
they panic rather than skip, which is why they are ignored by default.

### lithium-content
| File | Test | Guards |
|---|---|---|
| `src/tests.rs` | `the_example_pack_is_the_engine_defaults`, `the_example_pack_loads_and_generates` | `content/example`'s sway, wind, sky, particles, look and music files are their parsers' key defaults written out; it loads and generates |
| `src/tests.rs` | `the_builtin_samples_are_the_packs_and_licensed` | the embedded sample files are exactly the sets' files, each CC0 |
| `src/tests.rs` | `find_and_missing_files`, `missing_and_broken_files_are_named` | Pack lookup; every file required: a missing one and a broken one are refused with the file named |
| `src/tests.rs` | `the_example_pack_loads_and_generates` | `content/example`: the test palette (the same name at every id), the meadow world with grass and spires, its tools and rules, its licensed crystal hum sample decoding |

| `src/tests.rs`, `src/ui.rs` | `ui_themes_load_and_refuse`, `colours_parse_and_print`, `an_empty_file_is_the_default_and_a_full_one_round_trips`, `unknown_keys_bad_colours_sizes_and_fonts_are_refused` | `ui.toml`: the example pack's is the default, the built-in pack's parses, broken files refused with the file named |
| `src/tests.rs` | `items_load_and_refuse_unknown_names` | `items.toml`: the default hotbar and categories, the example pack's items, unknown materials, tools, hotbar names and kinds refused with the file named |
| `src/tests.rs` | `the_builtin_player` | The built-in pack's `player.toml`: the walker, its box and numbers |

### lithium-entity
| File | Test | Guards |
|---|---|---|
| `src/config.rs` | `parses_and_checks` | `player.toml` fields, defaults and refusals |
| `src/store.rs` | `serial_order` | Serial-ordered iteration |
| `src/command.rs` | `payload_round_trip` | The spawn payload round-trips quantised and refuses truncation |
| `src/system/save_tests.rs` | `a_saved_walk_continues_bit_identically`, `empty_and_corrupt_sections` | a save with a walking and a standing player (a queued spawn) loads to the same state hash and agrees at every later step, also replaying the log tail; truncated, padded and old-version sections are refused without change |
| `src/system/player_tests.rs` | `a_recorded_player_replays_bit_identically`, `a_saved_player_walks_on`, `cost_of_one_and_33_players` (ignored) | the spawn and seven inputs replay to the same hash at every step; a save mid-walk walks on; CPU per step |
| `src/player/tests.rs` | `input_codec`, `falls_lands_steps_up_and_stops_at_walls`, `sprinting_never_passes_a_thin_wall`, `walking_diagonally_up_and_down_a_slope_never_stalls`, `a_far_walk_equals_the_walk_at_the_origin`, `unloaded_terrain_below_holds_the_player_still`, `grass_blades_do_not_lift_the_player`, `start_inside_terrain_pushes_up`, `walking_into_an_object_pushes_it_and_standing_on_one_holds`, `flies_through_everything_and_lands_on_switching_back`, `swims_rises_and_dives`; `player/tests/water.rs`: `a_current_carries_a_swimmer`, `a_swimmer_rides_the_swell` | The walker (the app's old tests at the fixed step), flight, swimming, the input payload |

### lithium-net
| File | Test | Guards |
|---|---|---|
| `src/protocol.rs` | `every_message_round_trips`, `junk_is_an_error_never_a_panic` | Every message's bytes; truncated, padded, unknown and over-long input is an error |
| `src/identity.rs` | `identity_mismatch_names_the_field`, `identity_round_trips` | Each identity field's difference is named |
| `src/predict.rs` | `prediction_corrects_a_misprediction` | The prediction equals the server's result on time, follows a late application, drops confirmed and refused inputs |
| `tests/loopback.rs` | `handshake_rejects_a_mismatch`, `edits_replicate_in_server_order`, `late_join_reaches_the_same_state`, `forced_desync_is_detected_and_repaired`, `refused_requests`, `udp_join_on_localhost`, `a_client_cuts_and_carries_what_the_server_names` | A server and clients in one process over renet's in-memory link (one over UDP on localhost): refusal by pack version, two clients' overlapping edits and an undo applied in one order everywhere, a late joiner at the server's state hash, a local change found and repaired, authority-only kinds, out-of-reach and oversized brushes refused, a client's cut carried under the server's serial |

### examples/mod-sample
| File | Test | Guards |
|---|---|---|
| `tests/mod_sample.rs` | `the_mod_generates_simulates_and_replays` | The clay pits generate; kiln, trowel and a mound in a minute of simulation; the mound dries; the recorded session replays (custom command by name) to the same state hash |
| `tests/mod_sample.rs` | `the_trowel_is_for_soil` | The trowel digs wet clay ten times deeper than fired clay |
| `tests/mod_sample.rs` | `screenshot` (ignored, GPU) | Renders a sample offscreen screenshot of the mod |

### lithium-audio
| File | Test | Guards |
|---|---|---|
| `tests/aggregation.rs` | four tests | a leaf block is one emitter in its quadrant, energy falls with distance, two clusters, smooth motion of a walking listener, edits patch the map |
| `tests/acoustics.rs` | seven tests | cube mean free path and Eyring, open meadow, enclosed tunnel with drip points, wall transmission, gap, Maekawa within 1 dB, 1 vs 8 threads |
| `tests/far.rs` | `a_thousand_km_out_the_emitters_are_placed_as_at_the_origin`, `emitters_glide_across_a_lattice_cell_edge` | the audio frame |
| `tests/events.rs` | six tests | dig, place, silence digging air; footsteps by cadence; a wall push and a stair are silent and a fall lands; the ground under the foot; a falling stone's impact and splash; a tool's own sound |
| `tests/shaping.rs` | three tests | an event's tone low-pass, attack and tail cap |
| `tests/music.rs` | five tests | the backend plays a file once and pans it; the service's silence, track, fades, gap and next track; a broken track; mute; no tracks, no service |
| `tests/presentation.rs` | `state_hashes_are_equal_with_audio_on_and_off` | 600 ticks of a burning copse, hashes and save bytes |
| `tests/no_alloc.rs` | `rendering_the_mix_does_not_allocate` | the audio thread under `assert_no_alloc`'s allocator, with events and the default pack's sample sets |
| `tests/samples.rs` | six tests | every default set decodes; each demo-world event plays a file of its set through the capture output; a played file correlates with the capture; a missing file and samples off fall back to the procedural voice; a looping set is placed like any emitter |
| `tests/extension.rs` | `a_game_category_with_its_own_layer_and_voice_sounds` | id 1000, a game layer and voice, removing a built-in |
| `src/` | 14 unit tests | quadrant shares, attenuation, layers by hour, reverb slot weights and decay, limiter, table round trip and dependency order, voices bounded, licences |
| `tests/device.rs` | `the_default_device_opens_and_runs_the_mix` (ignored) | the kira device output opens and runs the muted mix (`--features playback -- --ignored`; passes on the Linux box) |

### lithium-app
| File | Test | Guards |
|---|---|---|
| `cli.rs` | `parsers` | Size, camera, vec3, debug-view parsers |
| `cli.rs` | `non_finite_and_out_of_range_flags_are_refused` | NaN, infinity and out-of-range values fail at parse time |
| `readme_cli.rs` | `readme_cli_tables_match_clap`, `table_parsing` | README.md's renderer and `gen-stats` tables name exactly the long flags clap accepts (missing and stale flags listed on failure) |
| `readme_cli.rs` | `readme_controls_match_the_controls_pane` | README "Controls" lists the keys of `controls::CONTROLS` in the same order |
| `hud/tests.rs`, `hud/store.rs` | `hotbar_names_select_and_wheel`, `selection_sets_the_edit_tool_up`, `hud_starts_from_the_pack_or_its_file`, `toasts_follow_the_status_and_fade`, `perf_text_lists_the_slowest_passes`, `every_part_draws_headless`, `round_trips_and_ignores_broken_files`; `hud_cost` (ignored, timing) | The GUI |
| `overlay/lighting.rs` | `showing_the_section_keeps_values_outside_slider_ranges` | (egui run headless) |
| `edits_cli.rs` | `parses_edit_lists` | `--edits` syntax and errors; unregistered material ids |
| `scene.rs` | `fly_keeps_clear_of_the_terrain` | `--fly` clearance (builds a real `Scene`) |
| `settings/tests.rs` | `the_default_preset_is_the_engine_defaults`, `builtin_presets_are_ordered_and_valid`, `detection_classifies_reference_gpus`, `a_game_builds_its_own_table`, `settings_files_round_trip_and_fill_missing_fields`, `flags_override_the_preset_without_touching_the_base`, `level_window_flags`, `calibration_steps_down_at_most_twice`, `calibration_steps_the_session_down_and_saves`, `selecting_a_preset_applies_render_knobs_now_and_the_rest_later` | machine settings: `high` is exactly the old defaults (offscreen frames unchanged), detection of the reference GPUs, TOML round trip with defaults for missing fields, flags never saved, calibration steps and saving |
| `brush.rs` | `radius_scroll_is_geometric_and_clamped` | Wheel radius |
| `brush.rs` | `options_cycle_shapes_then_flatten` | Q with a material: sphere, box, cylinder, flatten |
| `actions/tests.rs` | `every_action_has_a_default_binding`, `every_binding_names_a_listed_action`, `defaults_have_no_conflicts`, `a_conflict_is_found`, `the_most_specific_binding_wins`, `play_actions_need_the_mouse_grabbed`, `escape_is_pause_and_nothing_quits`, `hotbar_slots`, `ctrl_z_ends_the_descend`, `a_release_ends_what_the_press_started`, `bindings_round_trip_through_toml`, `a_hand_written_binding_parses` | The action table (step 1): every action reachable, no conflicts, chords, held inputs, serde |
| `brush.rs` | `place_sits_on_the_surface_and_flatten_is_face_aligned` | Brush geometry |
| `lithium-core/src/sweep/tests.rs` | `a_box_slides_steps_up_and_stops_at_walls`, `objects_block_the_box_and_are_reported`, `a_box_lands_on_an_object_and_steps_onto_a_low_one`, `unloaded_terrain_refuses_the_sweep`, `a_replayed_load_track_refuses_the_sweep`, `impulses_move_and_wake_objects` | `sweep_aabb`, `World::apply_impulse` |
| `player/tests.rs` | `the_eye_eases_over_a_step_and_settles`, `flying_moves_the_entity`, `a_players_walk_replays_exactly`, `a_player_turning_every_frame_replays_exactly`, `the_camera_trail_runs_straight_between_the_steps_noted` | The camera from the player entity: eased over a step (at most one step behind, snaps at 0); flight moves the entity; a walk with a pushed ball and teleports replays exactly; the camera's trail of the last steps |
| `persist.rs` | `players_ride_the_save` | through F5/F9 |
| `persist.rs` | `load_switches_the_generator_to_the_saved_seed` | a load under another seed switches the generator and the fracture seed |
| `net/mod.rs` | `addresses_take_the_default_port` | `--join` addresses without a port get 7700 |
| `net/avatars.rs` | `the_figure_fits_the_particle_pass_and_stands_on_its_feet` | Figure cubes at most the particle pass's half metre, feet on the ground |
| `menu/state.rs`, `menu/saves.rs`, `menu/world_form.rs`, `menu/theme.rs`, `app/menu.rs`, `new_world.rs` | `esc_pauses_and_resumes_and_backs_out_of_sub_screens`, `the_title_screen_is_the_floor`, `quit_to_title_and_play_again`, `names`, `dates`, `lists_newest_first_and_deletes_only_slots`, `seeds_from_numbers_words_and_nothing`, `the_theme_reaches_the_style_and_the_hud`, `no_state_changes_a_widgets_size`, `the_default_packs_fonts_are_built_in`; `menu/voxel.rs` `a_box_stays_inside_its_rectangle_in_every_state`; `ui_shots` `hover_and_press_move_nothing`, `shared_edges_are_filled_once`; `automation_bypasses_the_title_screen`, `a_new_world_replaces_the_old_one`, `a_capture_rebinds_and_esc_cancels`; `hud/radial.rs` `the_aim_picks_the_sector_clockwise_from_up`, `hold_opens_tap_cycles_release_picks`; `actions/edit.rs` `rebind_replace_add_and_remove`, `a_rebind_onto_a_used_key_is_a_conflict`, `old_tables_get_new_actions_defaults`, `labels`; `settings/prefs.rs` `round_trips_with_bindings_and_ignores_broken_files`, `flags_win_over_prefs` | The menus: screen transitions, save slots, seeds, the theme, the title bypass, a new world in place, rebinding, preferences |
| `brush.rs` | `the_pick_uses_the_rendered_level_distances` | |
| `brush.rs` | `the_pick_stops_at_moving_water_as_drawn` | the pick meets a river's surface, places on it as on still water's face |
| `editing.rs` | `repeating_a_status_does_not_reallocate`, `a_held_tool_swings_on_its_cadence_and_hits_as_soon_as_it_aims` | Hold to hit |
| `edit_overlay.rs` | `preview_projects_the_look_point_to_the_screen_centre` | Preview projection |
| `profile.rs` | `history_ring_keeps_the_last_frames_in_order` | Frame history ring |
| `report.rs` | `summary_percentiles` | Nearest-rank percentiles |
| `report.rs` | `json_shape` | JSON report shape |
| `worldgen.rs` | `generation_with_1_and_8_rayon_threads_is_identical` | Parallel batch generation merges in key order |

The window loop, renderer glue and objects UI have no unit tests; check them
with the offscreen mode (`--demo objects=N`, `--edits... --save`, `--load`,
`--screenshot`).

## 6. CLI, keys and overlay

The complete CLI reference is [CLI.md](CLI.md) and the controls table is in
[README.md](../README.md#controls). A test
(`crates/lithium-app/src/readme_cli.rs`) keeps the CLI tables in step with
`cli.rs` and the controls table with `controls.rs`. Where each flag lands in code:

| Flag group | Parsed in | Consumed by |
|---|---|---|
| World, window, streaming (`--seed`, `--no-water`, `--levels`, `--brick-capacity`, `--camera`, `--size`, `--max-inserts`, `--in-flight`, `--stream-threads`) | `cli.rs` `RenderArgs` | `Scene::build`, `scene::world_config`, `Gfx::create` |
| Render (`--debug-view`, `--heatmap-max`, `--resolution-scale`, `--shader-dir`) | `RenderArgs` | `Scene::build` → `RenderSettings`; `ShaderLoader::new` |
| Trace backend (`--trace-backend`, `--rq-build-budget`) | `RenderArgs` | `GpuContext::new` / `new_headless_with` (`TraceBackends`), `Renderer::accel_mut.budget` in `app/mod.rs` and `offscreen.rs` |
| Lighting (`--sun`, `--time-of-day`, `--sun-intensity`, `--sun-radius`, `--exposure`, `--no-gi`, `--gi-rays`, `--gi-interleave`, `--gi-distance`, `--no-denoise`, `--atrous`, `--color-variation`; `--emissive-di`, `--fog`, `--fog-density`, `--fog-height`, `--fog-falloff`, `--fog-anisotropy`, `--specular`, `--taa`, `--temporal-alpha-min`) | `cli.rs` `LightingArgs` | `LightingArgs::apply` (`--sun` is applied after `--time-of-day`, so it wins) |
| Offscreen (`--offscreen`, `--frames`, `--screenshot`, `--bench`, `--bench-json`, `--spin`, `--lod-report`, `--trace-report`, `--split-timing`, `--beam-check`, `--demo glow`, `--demo objects=N`, `--demo stack=N`) | `RenderArgs` | `offscreen::run` and the report modules |
| Interactive (`--screenshot-at`, `--exit-after`, `--overlay`, `--vsync`, `--preload`, `--fly`, `--bench`) | `RenderArgs` | `app::run`, `App::frame`, `App::window_event` |
| GUI (`--no-hud`, `--perf-overlay`, `--inventory`, `--screenshot-gui`) | `hud/mod.rs` `GuiArgs` | `app::run` (`Hud::new`), `App::frame` |
| Edits and saves (`--carve`, `--carve-from`, `--carve-radius`, `--edits`, `--edits-from`, `--edits-at`, `--edit-bench`, `--save`, `--load`) | `RenderArgs`, `edits_cli.rs` `EditArgs` | `offscreen::run` (`--edits-at`: `timed_edits::TimedRunner`), `app::run`, `App::save`/`load` |
| Commands (`--record`, `--replay`, `--sim-checksum`) | `edits_cli.rs` `EditArgs` | `Scene::start_recording` / `finish_recording` (`app::run`, `offscreen::run`), `record::replay`, `Session::hash_steps` |
| Destruction and content (`--destroy`, `--destroy-from`, `--destroy-bench`, `--content`) | `destroy_cli.rs` `DestroyArgs`, `RenderArgs` | `destroy_cli::run` (`offscreen::run`, with the pack's tools), `Scene::build` (`lithium_content::ContentPack::find`: materials, generator stages, rules, tools and gusts) |
| Tick simulation (`--no-sim`, `--sim-tps`, `--sim-threads`) | `sim.rs` `SimArgs` | `Scene::build` → `sim::install` |
| Wind (`--wind-dir`, `--wind-speed`, `--wind-gust`, `--wind`, `--sway`, `--wind-time`, `--wind-animate`, `--wind-shading`) | `wind.rs` `WindArgs` | `Scene::build` (`World::wind.settings` from `GeneratorPipeline::default_wind` plus flags; `WindView::new`), `App::frame` and `offscreen::run` (`WindView::update`, `WindView::uniform` → `Renderer::set_wind`; `WindView::present` → `SwayParams::new(&world.wind, &pack.sway, t)` → `Renderer::set_sway` and the pick's `World::raycast_shown`) |
| Sound (`--no-audio`, `--audio-render`, `--audio-seconds`, `--audio-report`, `--audio-samples`) | `audio.rs` `AudioArgs` | `AudioView::interactive` (`app::run`), `AudioView::offscreen` and `audio_offline::run` (`offscreen::run`) |
| `gen-stats` (`--seed`, `--levels`, `--lod-window`, `--brick-capacity`, `--content`, `--breakdown`) | `gen_stats.rs` `GenStatsArgs` | `gen_stats::run` (the pack's pipeline) → `worldgen::generate_level` |

Offscreen-only flags are ignored silently by the interactive app (vice
versa); `--beam-check` returns before `--bench` and `--screenshot` run.

Input routing (`App::window_event`, `App::key`, `actions.rs`):

- egui sees window events only while the cursor is not grabbed and the overlay
  is visible.
- Every key, mouse button and wheel direction is looked up in the action
  table (`Bindings::lookup` with the held modifiers; the chord needing the
  most modifiers wins) and `App::start` does the action; key repeats do
  nothing. Movement and the mouse buttons (`Context::Play`) apply only
  while the cursor is grabbed; every other action (Esc, E, Q,., M, 1-9,
  Ctrl+Z, Ctrl+Y, the F keys) also while it is free (unless egui took the
  event).
- Held actions (movement, primary, secondary) end on the release of the
  input that started them. Movement goes to `FlyController::set`;
  `PlayerView::send` turns it and the look into the player's input
  (walking: Space jumps, Shift doubles the speed; swimming: Space rises,
  Ctrl dives; flying: Space and Ctrl up and down, sprint ×6). A chord
  (Ctrl+Z) ends the held actions its modifier keys started, so undo does
  not also sink the camera.
- Mouse buttons edit only while grabbed (`EditTool::press`/`release`, or
  the building tool while the build item is held); an ungrabbed left
  click outside egui grabs the cursor; the wheel selects hotbar slots,
  with Alt it scales the brush radius ×1.2 per step (the break tool's
  force while it is active); mouse motion (`DeviceEvent::MouseMotion`,
  the `look` action) looks while grabbed.

Overlay panels (F1):

| Panel | File | Contents |
|---|---|---|
| "Lithium" window | `overlay.rs` | fps and worst interval, CPU stages + swapchain wait, GPU per pass, frame plot, output vs traced size, brick and chunk pool use, objects (awake, traced, physics ms), the simulation line (awake bricks, pending entries, ticks this frame, ms) and the wind lines (direction, speeds, fire's sector, emitters), the audio line (output, muted, main-thread ms mean and p99), streaming queue / in flight / ready / inserts / evictions / budget hits, per-level loaded chunks, upload KB and writes; debug view, resolution scale, per-level trace distances ("level distances", `overlay/levels.rs`), vsync, crosshair, beam pre-pass; camera |
| "Lighting" section | `overlay/lighting.rs` | time of day, sun azimuth/elevation/radius/intensity, exposure, sky intensity, colour variation, GI on/off, GI rays (1-16), pixels per bounce ray, GI ray length, denoise on/off, temporal alpha floor, à-trous iterations, reset lighting history |
| Frame plot | `overlay/plot.rs` | 240 frames of interval, CPU, GPU with 120 and 60 fps guides |
| "Controls" window | `controls.rs` `ui` | every key binding as a striped two-column grid, bottom right, collapsible from its title bar |
| "Editing" window | `edit_overlay.rs` `panel` | walk/fly mode, pick info, brush shape/radius/flatten, material swatches, undo/redo depth and buttons, last edit ms, edited chunk counts, save/load buttons, status line |
| Brush preview | `edit_overlay.rs` `preview` | Painter outline of the brush at the pick; drawn even with the overlay hidden |

Overlay-only settings (no CLI flag): `crosshair`, `sky_intensity`,
`temporal_alpha_min`, per-level `max_trace_distance`.

## 7. Invariants and gotchas

**Layout and encodings**

- Linear index inside a brick (voxels) or a chunk (bricks) is
  `x + y*8 + z*64`, x fastest (`consts::brick_index`). The 64^3
  `ChunkBuilder` scratch uses `x + y*64 + z*4096`. Octant order in
  downsampling is `x + y*2 + z*4`. `consts.rs`: "must never change".
- Occupancy: `occupancy[w]` is the 64-bit word for z = w; bit `y*8 + x` in
  it. Invariant: bit set iff `voxels[i] != 0` (`Brick::invariant_holds`);
  mutate only through `Brick` methods. `ChunkData.brick_occupancy` has the same
  layout over bricks; bit set iff the ref is not `BrickRef::EMPTY`.
- WGSL has no u64: occupancy words are `array<vec2<u32>, 8>`, `.x` = low 32
  bits (y 0..3), `.y` = high 32 bits (y 4..7). Little-endian, so the bytes are
  the same as the Rust `u64`. Brick voxels are `array<u32, 128>` (4 material
  bytes per word).
- Sentinels: `BrickRef`/`ChunkRef::EMPTY = 0xFFFF_FFFF`,
  `ChunkRef::UNLOADED = 0xFFFF_FFFE`, uniform = `0x8000_0000 | material`, pool
  index otherwise (< `0x8000_0000`). Both `EMPTY` and `UNLOADED` have the
  uniform flag bit set, so decode them first (`ChunkRef::kind` and WGSL check
  `!= REF_EMPTY` and `< REF_UNLOADED` before the flag). `uniform(0)` is
  `EMPTY`. `ChunkData::EMPTY` is not all zeroes (a zero `BrickRef` points at
  pool entry 0).
- Other sentinels: `OBJECT_NONE = 0xFFFF_FFFF` (world hit), `SKY_LEVEL = 0xFFFF`
  in `normal_material.a`, sky depth `3e38` (finite so fast-math cannot fold
  it), infinite trace distance sent as `INFINITE_DISTANCE = 1e30`,
  `ATTR_NONE = 0xFFFF_FFFF`, indirect light alpha `-1` = no bounce sample this
  frame.
- Pool indices are GPU buffer indices; there is no remapping. Pools reserve
  full capacity up front (growing a large `Vec` would copy it on the
  streaming thread; the streamer commits the brick pool's pages on its first update) and hand
  out the lowest free index first so uploads merge into long runs.
  `Pool::len` is a high-water mark. `PoolFull` is an error, never a panic;
  the streamer leaves the farthest chunks unloaded.
- Material id 0 is air. `MaterialRegistry::register` hands out the other ids
  in table order; a save records the table and loads remap by name.

**Windows and coordinates**

- Toroidal addressing: chunk `c` lives at slot `w.x + w.y*d.x + w.z*d.x*d.y`
  with `w = c.rem_euclid(dims)` (`Level::slot_of`). The GPU avoids division:
  `toroidal_slot` adds `LevelInfo.origin_mod` (= origin `rem_euclid` dims,
  computed on the CPU) and subtracts dims once per axis.
- Window origin is `center - dims/2`; the camera's chunk is at index
  `dims / 2` (the exact centre for the default odd side 31).
  `Level::chunk_ref` returns `UNLOADED` outside the window.
- Level L voxel edge is `2^L / 16` m; chunk edge `4 * 2^L` m. Coarse voxel =
  `v >> ΔL`. Default trace distances are each level's inscribed distance
  (`(min(dims.x, dims.z) - 1) / 2` chunks: 60/120/240 m, last level
  infinite).
- Render origin: the level 0 window min corner (`GpuWorld::render_origin`).
  Shaders see only positions relative to it; matrices are camera-centred, so
  no large number enters an `f32` matrix. The origin shifts by one chunk
  whenever level 0 recentres; previous camera position and previous object
  transforms are re-expressed against the current origin, so motion vectors and
  history survive the shift. `LevelInfo` is built from `table_origins` (the
  origin each GPU table was last uploaded), not the CPU origin, so a
  table deferred by the upload budget is never read with a newer origin.
- Camera position is `DVec3` (f64) on the CPU. The CPU object tracer works
  relative to the world origin in f32, so its precision drops far from the
  origin; the GPU uses the render origin.

**Upload ordering**

- Bricks are uploaded before chunks; while any brick is deferred by the
  budget, chunks wait, so an uploaded chunk never references a brick the GPU
  does not have. While any chunk is deferred, level tables are written with
  references to pending chunks masked as `UNLOADED` and rewritten unmasked
  once the chunks land, so a recycled brick or chunk index never shows
  through a stale table. Gaps of up to 8 entries between dirty
  indices are filled with current CPU contents (always valid).
- `update_objects` must run after `upload_dirty` (it skips objects whose table
  is still pending) and before `update_levels` (which publishes the count).
- The palette is uploaded by `upload_all` and again whenever
  `World::palette_generation` changes (`World::register_material`,
  `World::materials_changed`).
- `World::release_chunk` marks nothing dirty: freed pool entries keep stale
  data that nothing references any more.

**Traversal**

- `trace.wgsl` mirrors `raycast.rs` line for line with the same constants
  (`common.wgsl` names each Rust twin). Nested DDAs restart from the entry
  point clamped into the cell, never nudged by an epsilon. Zero direction
  components become `±1e-20`. A hit normal is never zero.
- Secondary rays from a hit at level L must start the level loop at L
  (`min_level`), or fatter coarse geometry self-shadows.
- Unloaded chunks at a non-coarsest level are traced at the next coarser level
  over the unloaded run; the coarsest level reads them as air. The beam and
  solid-top clip count unloaded as solid.
- GPU-only optimisations that the CPU does not have: the solid-top clip
  (`LevelInfo.solid_top_m`) and the beam restart (`trace_skip_t`, primary rays
  only, with `TRACE_RESTART` so `t_next` is computed from the cell and restarts
  are bit-identical). The CPU-vs-GPU tests check that hits still agree.
- Objects: world first, then objects up to the world hit, `[t_min, t_max)`, so
  the world wins a tie. `trace_skip_t` is a world-only bound and is cleared
  while objects are traced. Object code is compiled in only through the
  `TRACE_OBJECTS` override, and the object pipeline variants are bound only
  while `object_count > 0`, so a world without objects renders the same bytes
  at the same cost. Object hits report level 0.
- No copies of occupancy words into function-scope arrays, no dynamic vector
  indexing and no integer division in the hot loops (naga keeps such arrays
  in memory; ARCHITECTURE §5 has the measurements).

**Editing, history, persistence**

- Interactive edits must check `World::edit_region_loaded` first: writing into
  an `UNLOADED` chunk treats it as air and the late generation result is then
  dropped.
- History snapshots are restored finest level first (a coarse brick may be
  rebuilt from the finer one). Undo needs the entry's level 0 chunks loaded.
  The newest undo entry survives any cap. Stamping an object back is not
  recorded in history.
- Edited level 0 chunks are stashed into the edited store as deltas from
  the generator's chunk when they leave the window and are restored by
  generating and patching, so an edited copy always wins over a plain generation result. Coarse chunks are never
  stored: they are dropped and derived from level 0 when they load.
  Saves hold only the level 0 deltas plus objects, seed and camera; the
  generator rebuilds the rest, so it must stay pure and a save loads only
  on the same generator identity. Saves are written to `.tmp` and renamed.
- The simulation and physics run only in the loaded level 0 window:
  a chunk outside it is frozen (its rule state in the edited
  store, its time standing still) and resumes when it loads; the state
  hash and saves read an edited chunk the same from the window or the
  store.
- Loading is two-phase: `World::read_save` checks the whole file (objects
  included) without touching the world, and `World::apply_save` installs it;
  a failed load changes nothing.

**Streaming**

- `Streamer::update` never blocks: workers report through a bounded channel
  sized to the in-flight cap, and the main thread only `try_recv`s. Worker
  window checks use relaxed atomics; the main thread re-validates every result
  (in window, slot still `UNLOADED`) before inserting.
- Eviction happens at the start of `update`, before anything new is inserted
  (tested). Results whose chunk left the window are dropped and recycled.
- The insert budget counts the generator's `ChunkKind`, not the packed result.

**Renderer, app, build**

- Every GPU struct is `#[repr(C)]`, `Pod`, size-asserted and names its WGSL
  twin; change both sides in the same commit. Padding field names differ
  between Rust and WGSL (`_pad: [u32; 3]` vs `_pad0.._pad2`); only sizes and
  offsets must match.
- `beam.wgsl` hard-codes `@workgroup_size(8, 8)` and relies on
  `passes::WORKGROUP == 8`; other image passes take `WG_X`/`WG_Y` overrides.
- The composite pass encodes sRGB itself for UNORM targets (offscreen
  `Rgba8Unorm`, and the window surface, chosen UNORM because egui-wgpu wants
  it); for an `*Srgb` or float target it outputs linear
  (`present::choose_surface_format`, `present::composite_encodes_srgb`).
- `Renderer::new` refuses an output size beyond the device's texture limit
  or a G-buffer over 4 GiB (`GBuffer::check_size`); `Renderer::resize`
  keeps the old size with a warning instead.
- GPU timings are read back a few frames late through a 3-slot ring and are
  never waited for; `--bench` calls `wait_idle` + `poll_timings` per frame.
- Overlay changes reach the GPU one frame late (the overlay runs after
  `render_frame`).
- `App::exiting` drops the window while the event loop still exists: dropping
  egui-winit's clipboard after the loop ends segfaults on Wayland.
- Shaders: the binary embeds them (`build.rs`) but reads the directory if it
  exists (`--shader-dir`, `$LITHIUM_SHADER_DIR`, else the render crate's shader
  directory, baked in at build time), per file. With `hot-reload`, a shader that fails to
  compile keeps the previous pipeline and logs the error.
- Edition 2024 code uses let chains (`if let... &&...`, e.g. in `app/mod.rs` and
  `renderer.rs`), stabilised in Rust 1.88. The `rust-version` in `Cargo.toml` is
  1.95, the minimum the egui crates need.
- Debug builds are far too slow to run the app; tests rely on the dev profile's
  `opt-level = 1` for workspace crates.
