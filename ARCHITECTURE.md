# Lithium architecture

Lithium is a GPU ray traced micro-voxel game engine in Rust. This document is
the source of truth for its design; when implementation forces a deviation,
update this file in the same change.

## 1. Goals and non-goals

Goals, in priority order:

1. **Fully GPU ray traced.** Primary visibility, shadows, ambient occlusion and
   diffuse global illumination are all traced against the voxel data. No
   meshes, no rasterized geometry (UI excepted).
2. **Micro voxels.** Default scale is 16 voxels per metre (6.25 cm). The
   renderer is unitless; only the player controller and generator care about
   metres.
3. **Editing is O(1) and streams every frame.** Place and remove voxels with
   brushes at interactive rates. The world is the source of truth on the CPU;
   the GPU holds a mirror that is patched incrementally.
4. **Level of detail.** Nested clipmap levels with doubling voxel size give
   kilometre view distances for the cost of a few hundred metres of detail.
5. **Maintainability, optimisation, extendability**, in that order of care but
   never one at the cost of the others. Small crates, explicit data layouts,
   measurable performance (GPU timestamps, stats overlay), pluggable
   generators, attributes and render backends.

**Compute is the scarce resource.** Prefer storing or caching reusable results
over repeating CPU or GPU work when reuse is cheaper. Simulation, rendering,
geometry and derived data should update only when due or when their relevant
inputs change; inactive work sleeps. Every cache needs explicit invalidation
and every sleeping system needs correct wake-up behaviour. Bound retained data
and measure the compute saved while preserving deterministic state and intended
visual quality. This principle applies throughout the engine.

Non-goals: scripting, skeletal animation, a general rigid-body engine.
Audio (`lithium-audio`)
is a voxel-driven, ray-traced, presentation-only sound engine
(`docs/systems/audio.md`). Multiplayer (`lithium-net`) provides a server that
orders and validates commands and sends what a save stores, and a client that
generates terrain from the seed and runs the deterministic simulation itself
(§9.1, `docs/systems/networking.md`).

## 2. Workspace layout

```
Lithium-Voxel-Engine/
  Cargo.toml                  workspace; shared [workspace.dependencies]
  ARCHITECTURE.md             this file
  AGENTS.md                   conventions and build/verification rules
  README.md                   overview, build, controls, CLI reference
  docs/README.md              documentation hub
  docs/GLOSSARY.md            short definitions of the engine's terms
  docs/STANDARDS.md           definition of done and verification bar
  docs/CODEMAP.md             where everything lives: module map, call flows, GPU layout, tests
  docs/WORLD_SEED.md          world seed rules and standard benchmark cameras
  docs/images/                showcase screenshots embedded in README.md
  LICENSE, NOTICE             Apache-2.0 and the third-party notices
  CONTRIBUTING.md             how to build, test and send a change
  crates/
    lithium-core/             world data model, editing, CPU raycast, LOD, materials, config
    lithium-gen/              procedural world generation (terrain, trees, grass)
    lithium-render/           wgpu context, GPU world mirror, passes, camera, screenshots
      shaders/                WGSL, read at runtime when present, else embedded
        common.wgsl           constants, structs mirrored from lithium-core/render
        world.wgsl            bind group 0: the GPU world buffers
        frame.wgsl            bind group 1: camera + frame uniforms, camera rays
        trace.wgsl            world and object traversal (the heart of the engine)
        sky.wgsl              procedural sky radiance and ambient
        beam.wgsl             beam pre-pass: conservative start distance per 8x8 tile
        primary.wgsl          primary rays -> G-buffer
        material.wgsl         surface albedo with per-voxel variation (primary + GI hits)
        lighting.wgsl         soft sun shadow + one-bounce GI rays -> raw radiance
        lighting_*.wgsl       its parts: defer queues, sun, direct/bounce/cache/AO entries (one module)
        denoise.wgsl          temporal accumulation + à-trous filter
        composite.wgsl        tonemap + present (fullscreen triangle)
        view_model.wgsl       the held view: tools and the torch in the hands, over the frame
        trace_test.wgsl       traces a ray buffer for the GPU-vs-CPU test
    lithium-stream/           streaming: distance-ordered generation on workers, budgeted inserts
    lithium-sim/              tick simulation: active set, timing wheel, rule registry, fire, grass; water as still bodies, moving columns, analytic fall streams and porous soaking; wind emitters; rules.toml and data rules
    lithium-content/          content packs: pack.toml, materials, generator stages, rules, tools, sounds in one directory
      pack/                   the built-in default content pack, embedded in the binary
    lithium-audio/            sound engine: sound map, virtual emitters, procedural voices, ray-traced reverb and occlusion, events, kira output, sounds.toml
    lithium-entity/           the player entity: `player.toml`, the controller, the entity store, commands and save section
    lithium-net/              multiplayer: protocol, renet transport, server, client, prediction, chunk-hash repair, the headless world
    lithium-server/           binary `lithium-server`: the dedicated server (a headless world, no GPU)
    lithium-app/              library (machine settings, run) and binary `lithium`: window, input, player, egui, CLI; `demos/` (the demo registry and the engine's demos; a game binary registers its own through `run_game`)
  content/
    example/                  a second pack: generic materials, meadow with oaks, ponds, caves and crystal spires
  examples/
    mod-sample/               example mod (clay): a material, a stage, a rule, a tool, a custom command
```

Dependency direction is strictly `app -> render -> core`, `app -> stream ->
gen -> core`, `app -> content -> sim -> gen, core`, `app -> content ->
audio -> sim, core`, `app -> content -> entity -> core`, `app -> net ->
content, stream, sim, entity, gen, core`, `server -> net` (and `stream -> core`;
the app also uses `gen` and `core` directly; `content -> core, gen` for
the files they parse). Each crate parses its own content file
(`MaterialRegistry::from_toml`, `GeneratorPipeline::from_toml`,
`RulesFile::from_toml`, `tools_from_toml`, `SoundTable::from_toml`);
`lithium-content` only ties them together. Core reaches the simulation only
through a trait it defines (`session::TickSystem`) and plain data
(`SimRecord`, the change journal). `core` has no GPU dependency and no
windowing dependency; it must build and test headless in under a few seconds.

Dependency versions are pinned in the workspace `Cargo.toml`. Rust edition 2024.

## 3. Units, constants and coordinate conventions

| Name | Value | Meaning |
|---|---|---|
| `VOXELS_PER_METER` | 16 | LOD 0 voxel edge is 1/16 m |
| `BRICK_SIZE` | 8 | voxels per brick edge; brick = 512 voxels |
| `CHUNK_BRICKS` | 8 | bricks per chunk edge; chunk = 512 bricks = 64^3 voxels = 4 m at LOD 0 |
| `CHUNK_SIZE` | 64 | voxels per chunk edge |
| `MAX_LEVELS` | 8 | LOD levels supported by the shader (also the ceiling of the per-level bit fields: the ray-query instance mask, the 3-bit level in its instance data and in the streaming priority key); default config uses 6 |
| `REFERENCE_SEED` | 1 | `lithium_gen`: the world seed of offscreen runs, benches, replays, tests and golden hashes; interactive sessions draw a random seed (docs/WORLD_SEED.md) |
| `GENERATOR_VERSION` | 35 | `lithium_gen`: bumped whenever generated worlds change; saves and recordings refuse another |

Coordinates:

- World space is right-handed, **+Y up**, metres, `f32`/`Vec3`.
- Voxel space at level L is world space scaled by `VOXELS_PER_METER / 2^L`,
  integer `IVec3`. Level L voxel `v` covers world `[v, v+1) * 2^L / 16` m.
- A voxel position is `(chunk, brick, voxel)` where
  `chunk = v >> 6`, `brick = (v >> 3) & 7`, `voxel = v & 7` per axis, using
  arithmetic (floor) shifts for negatives.
- **Linear index inside a brick or chunk is `x + y*8 + z*64`** (x fastest).
  This is used identically by CPU code, GPU buffers and occupancy masks.
- Camera looks down **-Z** in view space; projection is reverse-Z infinite
  (`depth = near / z`). There is no depth buffer: the G-buffer stores the
  hit distance `t`, and the projection is used only to generate primary
  rays (from the inverse view-projection, never from a rasterized geometry
  pass) and motion vectors.

### 3.1 Threads and the work pool

**One engine work pool** (`lithium_core::work`). All off-frame CPU work in the
engine is submitted as prioritized units to a single shared pool service,
`work::engine` (configured once at startup by the app from machine settings
via `work::configure`), under a `Priority` class. A game submits its own work
the same way (`docs/systems/extending.md`, "The work pool").

| Class (highest first) | Tier | What runs there |
|---|---|---|
| `Frame` | front | presentation the next frames take: the flame list (`lithium-render/src/flames.rs`) and the sound map's chunk counts (`lithium-audio/src/soundmap/worker.rs`). Also the frame's own parallel loops, through `rayon(Priority::Frame)`: the light list's rescans (`lithium-render/src/lights/scan.rs`) and the sound map's changed bricks. A frame starts such a loop only when `WorkPool::idle_everywhere` is true (both tiers idle); otherwise it runs the loop itself, because a loop started on a busy tier waits behind that tier's units and the frame's core goes to back-tier work meanwhile |
| `Physics` | front | the parallel loops of a world step (object physics, `Session`, §4.5) and the plans of destroy events (`lithium-app/src/destroying.rs`) |
| `Rules` | front | the tick (`lithium-sim`): rules (fire, lava, grass), heat, the water's in-tick work |
| `Water` | back | the water core's step between ticks (`water/core/schedule.rs`) |
| `Terrain` | back | chunk generation, coarse levels, restores and derivations (`lithium-stream/src/workers.rs`, nearest first) |
| `Background` | back | destroy plans (`lithium-app/src/destroying.rs`), sample decoding, the light pages' retry, pool commits at load, offline tools; a game's jobs by default |

The class order is `PoolConfig::classes`, set in one place. The reasons for it:

- Frame work is short and is what the player sees next, so it goes first.
- The world's steps come next. A slow event lags the world, but frames keep their flames and sound.
- The tick and the water's step never run at once: the tick joins the step first, because the step is the tick's input. The water sits on the back tier so its long parallel loops never run inside the world's steps.
- Terrain is below the world, at a lower OS priority than the simulation, but is never starved by it: the world's units are few and short-lived, and terrain keeps a floor of one worker beside them.
- Background work may wait, with a floor of one unit so a long flight's streaming cannot starve a destroy plan.

**Tiers.** Two tiers of worker threads, each a rayon pool. The front tier has the physical cores less two. The back tier has the logical cores less two and runs below the main thread (`PoolConfig::lower_back`: `SCHED_IDLE` on Linux, falling back to `nice` where that is refused, and QoS utility on macOS). Between tiers the OS decides by their priorities.

Why two tiers: a rayon thread waiting in a parallel loop runs whatever its pool hands it, so a 30 ms water step queued in the world's pool could run inside a physics step's join and hold the world for it. The back tier's jobs never enter the front tier's loops.

**Units.** A unit is one of:

- a one-off job (`WorkPool::spawn`), whose `Task` can be taken when done or waited on;
- a request of a `Lane`: many small jobs with per-worker state, allocation free to submit (the streamer's chunks);
- a blocking `install`, for callers that wait anyway.

**Order within a tier.** A free worker starts the waiting unit of the highest class first, first in first out within a class. A running unit is never preempted, but a worker that finishes a unit stands aside in two cases: a higher class is running on its tier, or a caller from outside the tier is waiting in `install` (the tick waiting on the water's step it took over, a loader). The worker returns to rayon's loop, helps the higher unit's parallel loops or takes the install, and the work it left starts again when they end.

**Floors.** `PoolConfig::floors` (terrain and background, one each) keep that many units of a class going beside higher work. They also let a class whose higher classes already run take a worker before them, so streaming goes on through a long water step and a destroy plan through a long flight's streaming.

**Waiting.** A waiter never waits for a unit to start. `Task::wait` runs a unit no worker has started on the calling thread (`Lane::run_here` for lanes), so a busy pool cannot hold it up and the tick waiting on the water's step cannot deadlock a one-thread pool.

**What stays outside the pool**, and why:

- The main thread: it draws, takes input and owns the world between flights. It never blocks on a unit it did not submit and could run itself. Main-thread work of the frame (light list rescans within their budget, the upload, streaming inserts) stays on the frame, because its results are needed by the same frame.
- The audio output callback (`cpal` through kira, `lithium-audio`'s `playback` feature): a real-time deadline the OS schedules.
- The shader watcher (`notify`'s own thread, `hot-reload`).
- The driver's threads (wgpu, the OS).

**Determinism.** The pool decides when a unit runs and on which thread,
never what it computes or the order its results apply in: every system
keeps its merges in key order, so results are the same
at any thread count and scheduling (`--sim-threads 1` sizes both tiers
to one worker).

## 4. World data model (`lithium-core`)

### 4.1 Voxel

A voxel is a `u8` material id. `0` is air. Materials live in a palette
(`MaterialPalette`, 256 entries, see §4.6). Additional per-voxel attributes
are **attribute layers** (§4.7), not fields on the voxel: selective allocation
keeps the baseline voxel at one byte everywhere while extra data is opt-in per
brick.

### 4.2 Brick

```rust
#[repr(C, align(64))]
pub struct Brick {
    /// One bit per voxel, bit index = x + y*8 + z*64. Word w holds bits
    /// [w*64, w*64+64), i.e. word index == z. Bit (y*8 + x) in that word.
    pub occupancy: [u64; 8],
    /// Material id per voxel, index = x + y*8 + z*64.
    pub voxels: [u8; 512],
}
```

576 bytes. `occupancy` is the only thing traversal reads until a hit; the
material byte is fetched once per hit. Invariant: `occupancy` bit set iff
`voxels[i] != 0`. `Brick` has `get/set(x,y,z)`, `is_empty`,
`is_uniform -> Option<u8>`, `fill(material)`, and a `Pod` layout matching
the GPU buffers exactly (see §6.2).

### 4.3 Chunk

A chunk references 512 bricks through a `BrickRef` each:

```rust
/// u32 packed reference to a brick inside a chunk's brick table.
/// 0xFFFF_FFFF = empty (all air)
/// 0x8000_0000 | material = uniform brick, fully solid with one material, no
/// brick allocated (the common case underground)
/// otherwise = index into the brick pool
pub struct BrickRef(u32);
```

```rust
#[repr(C)]
pub struct ChunkData {
    /// bit set iff the corresponding BrickRef is not EMPTY. Same indexing as
    /// Brick::occupancy but over bricks.
    pub brick_occupancy: [u64; 8],
    pub bricks: [BrickRef; 512],
}
```

2112 bytes. Chunks live in a `ChunkPool` (Vec + free list) and are referenced
by `ChunkRef(u32)` with sentinels `EMPTY = 0xFFFF_FFFF` (fully air),
`UNLOADED = 0xFFFF_FFFE` (not generated yet; the tracer falls back to the
next coarser level over it, and the coarsest level reads it as air, §5) and
**uniform chunks** `0x8000_0000 | material` (`ChunkRef::uniform(m)`: all
64^3 voxels solid with one material, no `ChunkData` allocated, same encoding
as a uniform `BrickRef`; pool indices are `< 0x8000_0000`). Uniform chunks
are what deep underground looks like: in a typical terrain window, over three quarters of chunks can be all-stone. `World::insert_packed`
stores an all-uniform chunk as the sentinel; `set_voxel` on a uniform chunk
materialises a `ChunkData` of 512 uniform `BrickRef`s (and then the usual
uniform-brick materialisation applies); a pool chunk whose bricks all become
the same uniform ref collapses back. The tracers (CPU and `trace.wgsl`)
treat a uniform chunk like a uniform brick: hit at the chunk entry face, the
voxel being the entry point clamped into the chunk. `downsample_region`
turns a uniform fine child into a uniform octant of the coarse chunk.

### 4.4 Level (clipmap ring)

```rust
pub struct Level {
    pub lod: u8, // voxel edge = 2^lod * (1/16 m)
    pub dims: UVec3, // window size in chunks, e.g. (31, 31, 31)
    pub origin: IVec3, // chunk coord of the window's min corner
    pub table: Vec<ChunkRef>, // dims.x*dims.y*dims.z entries, toroidal
    pub max_trace_distance: f32, // metres; rays beyond this use the next level
}
```

The table is **toroidally addressed**: chunk coord `c` lives at
`(c.rem_euclid(dims))` flattened as `x + y*dims.x + z*dims.x*dims.y`. Moving
the window by one chunk invalidates only the slab that left, so streaming
never shifts memory. The window is re-centred on the camera every frame
(`Level::recenter(camera_chunk)` returns a `RecenterDelta` with the chunk
coords that became invalid, the ones that became required, and `released`:
the pool refs taken out of invalidated slots, which are reset to `UNLOADED`.
`World::recenter_level`/`recenter_all` free the released chunks and mark the
slots dirty; `recenter_into` reuses the delta's `Vec`s across frames). The
centre chunk sits at index `dims / 2` of the window.

**Where the simulation runs: the loaded level 0 window.** Level 0 exists only
in its window. The tick simulation (rules, water, heat field) and object
physics run in the level 0 chunks the streamer has loaded; a chunk whose
neighbourhood is not loaded is frozen: its rule state is a `SimRecord` in the
edited store (riding in the chunk's stored delta while it is stashed), its time
stands still and it resumes where it stopped when it loads again. Moving water
at the window's edge parks and pours back when that chunk is inside again;
still water waits in its voxels; objects outside freeze with their velocities.
Anchors order shared budgets (nearest first). What a tick reads therefore
depends on what the streamer has loaded, so runs agree when they stream alike
(a replay streams in around each recorded anchor; see
[docs/systems/simulation.md §8](docs/systems/simulation.md#8-where-it-runs-the-loaded-window)).

**The simulation margin.** To give water and tick simulation reach beyond the
drawn level 0 cube without maintaining a separate simulation map, level 0's
window is widened past what is drawn: `WorldConfig::sim_margin` chunks on each
horizontal face (10 for the default 96 m, `ViewSettings::sim_distance_m`),
loaded by the same streamer into the same pools and simulated like the rest of
the window. Only the tracers skip them: `Level::trace_margin` names the
*traced box* (the window less the margin); the CPU tracer, the GPU
level uniform (whose origin, base and extent are the box's while the
table keeps the window's toroidal size), the GPU table (the margin is
`UNLOADED`), the chunk distance field (the margin counts as empty), the
beam pre-pass, the light reach, the light pages' directory keys, the
ray-query cells and the render origin all use the box, so frames do not
change. The cost is memory (the margin's bricks are in the CPU pool and,
as the GPU buffer mirrors the pool by index, in the GPU's brick buffer:
about 243 MB each at 96 m) and streaming (2.7 times the level 0 chunks
at start); the simulation's per-tick cost follows what is active, not
the window. The margin is a machine setting that changes what the world
does, so a recording keeps level 0's window (one value: a change
reloads the world, which a recording never spans).

**Where the windows come from:** the level count, each level's `dims` and trace
distance, the simulation distance and the chunk pool are per-machine settings
(the brick pool is sized for what they hold at worst, §4.5). They are fixed
while a world runs: applying another level count, simulation distance or chunk
pool saves the world to memory, rebuilds it at the new size and loads it back
behind a loading screen (`World::resize`, `Scene::resize_world`;
[docs/systems/settings.md](docs/systems/settings.md)). The app builds its
`WorldConfig` from `MachineSettings` (`crates/lithium-app/src/settings/`): a
quality preset detected for the GPU (`low`, `medium`, `high`, `ultra`), the
settings file in the OS config directory, and flag overrides (`--levels`,
`--lod-window`, `--sim-distance`). Offscreen runs and benchmarks always use
`high`, which is the table below. The presets set one cube side for every
level (`ViewSettings::window`), never per-axis dims; level 0's window bounds
where commands apply and what simulates
([docs/systems/settings.md](docs/systems/settings.md)).

Level L's window covers `dims * 64 * 2^L / 16` metres. The windows are cubes so
that LOD and rendered distance are independent of axis (`LevelConfig::cubes`,
side `DEFAULT_WINDOW` 31):

| L | voxel | chunk | dims | extent | max_trace_distance |
|---|---|---|---|---|---|
| 0 | 6.25 cm | 4 m | 31x31x31 | 124 m | 60 m |
| 1 | 12.5 cm | 8 m | 31x31x31 | 248 m | 120 m |
| 2 | 25 cm | 16 m | 31x31x31 | 496 m | 240 m |
| 3 | 50 cm | 32 m | 31x31x31 | 992 m | 480 m |
| 4 | 1 m | 64 m | 31x31x31 | 1,984 m | 960 m |
| 5 | 2 m | 128 m | 31x31x31 | 3,968 m | inf |

**The distance rule.** Every trace distance is its level's *inscribed
distance* (`LevelConfig::inscribed_distance`: `(min(dims.x, dims.z) -
1) / 2` chunks, 60 m x 2^L): the largest sphere around the camera that
stays inside the window wherever the camera is in its centre chunk. In a
cube that sphere fits on every axis, so the level a primary ray reads at
ray parameter `t` is the first whose distance reaches `t`: a function of
the Euclidean distance from the camera alone, never of direction
(`--lod-report` counts zero "early hand-overs"; test
`raycast::tests_iso`). Euclidean rather than Chebyshev: the tracer's `t`
already is the Euclidean distance, and only a sphere is the same in
every direction (a Chebyshev cube reaches √3 times further along its
diagonals). The coarsest level traces to its window's faces: the view
reaches 480-512 m along x, y and z alike with four levels (1,920-2,048 m
with the default six, 7.7-8.2 km with eight). Each level hands over at the
same angular voxel size (about one pixel at 1080p, 70 degree FOV).

An odd side centres the camera chunk exactly (index `d / 2` = 15 of 31):
the window reaches at least 15 chunks on every side, giving 60/120/240 m
hand-overs. Bricks scale with terrain surface area rather than volume: at
the spawn, six 31-wide cubes hold about 1.37M bricks. The chunk pool holds
at most 16 chunks per window column (`CHUNK_ROWS_PER_COLUMN`): only mixed
chunks take an entry (at most ~2.5 per column in typical terrain).

Levels are concentric; level L+1 also holds data under level L's footprint.
That duplication is at most 1/8 + 1/64 + ... < 15% and buys trivial
transitions. All levels share the same `BrickPool` and `ChunkPool`.

### 4.5 World

```rust
pub struct World {
    pub config: WorldConfig,
    pub bricks: BrickPool,       // Vec<Brick> + free list; index == GPU index
    pub chunks: ChunkPool,       // Vec<ChunkData> + free list; index == GPU index
    pub levels: Vec<Level>,
    pub materials: MaterialPalette,
    pub dirty: DirtyTracker,     // what the GPU mirror must re-upload
    pub edited: EditedChunks,    // chunks that differ from the generator (level 0 stored as deltas)
    pub objects: ObjectSet,      // dynamic voxel objects (§4.8)
    pub clock: WorldClock,       // integer steps
    pub log: CommandLog,         // recorded commands, and the position
    pub changes: ChangeJournal,  // level 0 writes for the tick simulation
    pub observe: Observer,       // presentation-only record for sound: never saved or hashed
    pub sim_hash: u64,           // the simulation's hash, in state_hash
    pub wind: WindField,         // the world's wind: settings (session setting) and emitters
    // ... attributes, far objects, palette generation
}
```

Core operations (all in `lithium-core`, all unit tested):

- `get_voxel(level, IVec3) -> u8`, `set_voxel(level, IVec3, u8)` with
  allocate-on-write, uniform-brick materialisation (a uniform brick that gets
  one voxel changed is expanded into a real brick), and free-on-empty.
- `apply_edit(&Edit)` where `Edit` is an enum of brushes (`Sphere { center,
  radius, material }`, `Box`, `Cylinder { center, axis, radius,
  half_height }`), implemented
  by iterating only the bricks the brush AABB touches. Edits are applied at
  level 0 and **propagated to coarser levels** (any-rule, see "Edits" below).
- `raycast(ray, max_t) -> Option<Hit>`: a CPU implementation of exactly the
  same hierarchical DDA the shader uses (§5). Used for brush picking, the
  CPU reports (`--lod-report`, `--trace-report`) and tests. Player
  collision does not use it: `sweep::sweep_aabb` sweeps a box against
  `World::sample_solid` at level 0 and against objects. Shader and CPU traversal are kept in sync by a test
  that compares them on a procedurally generated world (the GPU test runs
  only when a GPU is available and is `#[ignore]` by default).
- `downsample_region(level, min_chunk, max_chunk)`: rebuild coarse chunks
  from the finer level. Rule: a coarse voxel is solid if **any** of its 8
  children is solid; material is the most frequent non-air child material.
  (Any-rule keeps thin features like grass and canopies visible at distance
  instead of dissolving.)
- `DirtyTracker`: `HashSet<u32>` of brick indices, chunk indices, and a per
  level bitset of table slots (read only through the sorted accessors, so
  no state depends on hash order). Cleared by the GPU mirror after upload.
- `PackedChunk { data: ChunkData, mixed: Vec<Brick> }` is a chunk built off
  the main thread whose pool refs index `mixed`; `World::insert_packed`
  allocates the bricks, rewrites the refs and installs the chunk (used by
  generation and `downsample_region`).
  `ChunkKind` lives in core (re-exported by `lithium-gen`).
- `set_voxel`/`apply_edit` also collapse a brick that becomes fully solid
  with one material back into a uniform ref, freeing its pool entry.

**Edits** (`edit.rs`, `propagate.rs`, `edited.rs`,
`history.rs`, `save.rs`):

- Propagation is brick-granular: `apply_edit_propagated` records the level
  0 bricks that actually changed and `World::propagate_changed` rebuilds
  only the coarse bricks above them, level by level, continuing only from
  coarse bricks that changed in turn. A coarse chunk that is itself
  unloaded is left to the streamer, which derives it from level 0 when
  it loads (a world without a chunk base still rebuilds it
  whole by `downsample_region`). Rebuilding only changed coarse bricks avoids replacing generator-made
  coarse bricks around the edit and keeps edit cost low. `lithium --offscreen --edit-bench N`
  times edits.
- **Edited chunks** (`World::edited: EditedChunks`): the set of `(level,
  coord)` chunks that differ from the generator (level 0 edits and coarse
  chunks rebuilt by propagation), kept in ordered maps keyed by (level,
  z, y, x) so saves and state hashes iterate them the same way on every
  run (saves write chunks in that order and objects by
  serial). When a window moves, edited chunks that
  leave it go into an in-memory store before they are freed. A level 0
  chunk is stored as its changes from the generator's chunk (`ChunkDelta`, the touched mask and each
  touched brick as `Empty`, `Uniform`, `Sparse` or `Full`, encoded
  against copies of the touched bricks taken at the store funnel on
  their first real write, with the whole chunk's content hash so the
  state hash reads a stored chunk without regenerating it); a
  coarse chunk is never stored: it is dropped, and one streamed in
  over edited level 0 chunks is derived from them on the worker
  (`World::coarse_derive`, `CoarseDerive::derive`: live propagation's
  rule as a function of the state, so it does not depend on stream
  order). The streamer restores a level 0 delta by generating the chunk
  on a worker and patching the touched bricks at insertion
  (`World::restore_stored_with`, the generator installed as the world's
  `ChunkBase`); both are budgeted like a mixed insert, and a stored copy
  wins over a plain generation result that arrives later. Live
  propagation leaves an unloaded coarse chunk to the streamer.
  `World::reset` unloads everything and forgets all edits.
- **Undo** (`EditHistory`): before an edit, snapshot the level 0 bricks the
  brush covers and the coarse bricks propagation may rebuild (empty,
  uniform or a brick copy; ~250 KB for a radius 2 m sphere) plus "unloaded"
  markers for coarse chunks that are not loaded (an undo derives such a
  chunk again if it has loaded since, `World::derive_coarse_now`;
  without a chunk base it is rebuilt whole). Undo snapshots the
  same keys (that becomes redo) and writes the old values back with
  `store_brick` finest level first. Edits while a button is held form one
  stroke. 256 MiB cap, oldest dropped first. Undo needs the entry's level 0
  chunks loaded (`HistoryError::OutOfWindow` otherwise); coarse bricks
  whose chunk left its window are skipped.
- Edit commands are refused while a level 0 chunk the whole brush
  touches is outside the window or `UNLOADED`
  (`World::edit_region_loaded`, `CommandError::Unloaded`): `set_voxel`
  treats unloaded as air and the late generation result would then be
  dropped (see "Commands").

**Commands** (`command.rs`, `command/{fixed,
restore,codec}.rs`, `session.rs`). Every world mutation that is not
derivable is a `Command { origin: ClientId, seq: u32, kind: CommandKind }`
applied by `World::apply_command(&Command, step) -> Result<CommandOutcome,
CommandError>`; `World::issue(kind)` applies a local command at the
current clock step. Kinds: `Edit(FixedEdit)`, `Cut(CutCommand)`,
`Spawn(SpawnCommand)`, `Stamp { serial, pose }`, `Despawn { serial }`,
`Restore(Restore)`, `Destroy(DestroyCommand)` (§4.9),
`Gust(GustCommand)` (a local
wind emitter, physics input through wind drag), `Custom`, and
`SetTime { hour: DayPhase }` / `SetDayLength { seconds }` (the time of day,
`WorldClock::day`, re-anchored at the current step; `command/time.rs`),
`SetWeather(WeatherCommand)` (a storm or a calm for a while over the wind
cycle's storms, `WindField::weather`; `wind/weather.rs`),
`SetSea(SeaSettings)` (the world's sea, `World::sea`, refused when a setting
is out of range; `command/time.rs`), and `Place(PlaceCommand)` /
`RemovePiece(RemovePiece)` (a registered pattern of pieces at a fixed-point
anchor and integer yaw, refused whole, with a placement record and a material
report; `crate::place`, `docs/systems/building.md`; foliage flagged
`replaceable` and liquids count as air, and the water a placement covers is
displaced by the water core from the change journal instead of deleted),
and `CheckLoad(LoadCheck)` (the authority's history issues it after a step
that wrote near placed pieces; pieces past their materials'
`cantilever_pieces` and `span_pieces` over the seam graph of the connected
structure fall as debris objects; `destruct::load`; the simulation also
issues it, as a consequence, after rule writes
that take support from near pieces, and the placement preview runs it on
the would-be structure through an overlay), and `CheckFoliage(FoliageCheck)`
(the history issues it after a step that wrote
voxels, the simulation queues it after rule writes that take wood away;
foliage with a `foliage_reach` farther than that from wood through
foliage is detached and falls as leaves over the next ticks;
`crate::foliage`, `World::foliage`).
Rules:

- Commands are integer and self-describing: positions and lengths in
  1/256 voxel (1/4096 m), quaternions in 2^-30, velocities in 1/4096 m/s
  (`command::fixed`); `FixedEdit::to_edit` derives the float brush with
  exact IEEE steps, so every machine applies the same voxels. Objects are
  named by serial; the authority assigns serials
  (`World::allocate_object_serial`) and the command carries them.
- A command is refused whole, never half applied: `Unloaded` while a
  level 0 chunk it touches is not loaded (the whole brush, not the part
  inside the window), `World(..)` for a full pool or the object cap,
  `SerialInUse`, `NoSuchObject`, `Invalid`, and `NotDue` when stamped for
  another step than `World::clock`.
- While `World::log: CommandLog` records (off by default), every applied
  command is appended as `(step, Command)`. `Session::replay` plays a log
  back step by step; `--record PATH` / `--replay PATH` write and read
  it (`command::codec`).
- `EditHistory` snapshots into a `Restore` (brick and chunk patches,
  object serials and records) and undo/redo *issue* it as a command after
  reading its inverse (`World::restore_inverse`): undo is a forward
  command in the log.
- Physics proposes, the authority decides: `ObjectPhysics::proposals`
  lists rested and fallen objects and the `Session` issues `Stamp` (with
  the pose, quantised) and `Despawn` commands for them.
- State hashes (`state_hash.rs`): `World::chunk_hash(level, coord)` over
  a chunk's voxel content (independent of refs, pools and the edited
  store) and `World::state_hash` over the clock (step and time of
  day), every edited level 0
  chunk (coordinate order) and every object (serial order: serial,
  quantised pose, asleep flag, voxel count). Coarse levels are left out:
  they are derivable and depend on what was streamed in. With
  `Session::hash_steps` (`--sim-checksum`) the hash is taken at the start
  of every step, after the commands due; a recording and its replay
  agree at every step, with 1 or 8 generation threads.
- Anchors (`anchor.rs`): `Anchor { pos, radius }`; new APIs take
  `&[Anchor]` instead of "the camera" (`World::level0_loaded_around`,
  the anchor track of a recording). `Streamer::update` takes the camera
  position, the one exception.
- The load track (`residency.rs`): which level 0 chunks
  are loaded depends on how far a machine's streaming got, and the
  player's walk, object physics and the tick simulation all act only
  where they are (`World::level0_resident`). A recording keeps every
  change of that set by step (taken at each step's head, before its
  commands), and a replay answers from the track: a chunk counts as
  loaded only while the replay has it and the track says the original
  had it. Command checks stay on the replay's own chunks, so logged
  commands apply as they did. The track also keeps level 0's window
  origin wherever it moved: the move drops the leaving chunks' side
  state (wear, attributes, water levels, stored simulation), and the
  streamer moves it at another step than the one the camera's anchor
  is noted at (a frame before it offscreen, in the frame's work on
  the world interactively), so a replay moves it at the recorded step.
- Not commands: streaming inserts, evictions and stored-chunk restores
  (derivable, local), loading a save (a snapshot, the start of a log),
  and the tick simulation's writes and `Settle`s (consequences a replay
  regenerates; `World::apply_consequence` applies a command without
  logging it). `CommandLog::position` counts applied commands; saves keep
  it.

**Tick simulation** (`lithium-sim`; [docs/systems/simulation.md](docs/systems/simulation.md)).
Every level 0 write goes through `World::store_brick`, which, while a
simulation has enabled it, appends `(brick, changed-voxel mask, step,
source)` to `World::changes`. The simulation is the `Session`'s
`TickSystem`: at every step that starts one of its ticks (every
`120 / tps` steps), after the step's commands and before physics, it
drains the journal (waking bricks, marking disturbed voxels, running
on-place and on-neighbour-change rules), computes awake bricks on its own
rayon pool against the unchanged world, and applies their writes on the
main thread (one `edit_brick` per brick, one `propagate_changed` per
tick, then `Settle` consequences). Generated trees burn and fall when cut.
The simulation runs in the loaded level 0 window (§4.4): a chunk whose
neighbourhood is not loaded freezes into a `SimRecord` kept in the edited
store (riding in the chunk's stored delta while it is stashed) and thaws
where it stopped when it loads again; nothing is caught up.
`World::sim_hash` (the running per-tick hash plus a digest of every
pending entry) is folded into `World::state_hash`. `Session::update`
runs the steps real time has reached, at most twelve at once; steps it
could not run stay in the pacer, and past its one-second backlog the
world slows down; simulated time is never dropped.

**One simulation thread** (`session.rs`, `session/host.rs`,
`session/slot.rs`). A step is always `Session::step`, in place, on the
thread that holds the world: the commands due, the tick if one starts,
the per-step work, the players (`EntityStep::step`, which reads the world
at that step), physics, the clock, the proposals. Offscreen runs,
`--simulate`, replays, tests and the server call `Session::update` or
`advance` themselves, so their frames and hashes are reproducible. In a
window a dedicated thread (`lithium_core::Host`, "lithium-sim") steps the
world by its own clock, so no step waits for a frame and no frame for a
step:

- **The world is handed over, not shared.** The world and its session
  lie on a shelf (a mutex and a condition variable around
  `Option<(Box<World>, Box<Session>)>`) between their two users. The
  frame takes them for its work on the world (commands, streaming,
  picks, sound, the GPU upload, the GUI's actions: 1 to 3 ms) and puts
  them back (`Host::take`, `Host::lend`); the thread takes them when a
  step is due, runs the steps due and puts them back. Whoever does not
  hold them cannot touch them: `Slot<T>` (`WorldSlot`, `SessionSlot`)
  derefs only at home. Neither side reads half of a step, and no lock
  is held across unrelated work.
- **A frame never waits for a long step.** It waits up to 4 ms (half a
  step, `WORLD_WAIT`: a physics step of 2 to 3 ms costs that wait, not
  a frame of the world standing); a step still running then leaves the
  frame **held**: drawn without the world (`Renderer::render_held`),
  the camera's look and the player's last published position live. A
  long tick shows as a world that stands for its length, players
  included, never as a frozen window or menu. A waiting frame ends the
  thread's run of steps after the step it is in
  (`Session::update_while`), and the thread leaves the world on the
  shelf until that frame has taken it.
- **The beat.** After a run of steps the thread publishes the step
  count and the instant that step was due (`Beat`), and runs the hook
  given to `Host::start` (the app's publishes where the player stands).
  The frame places the camera between the player's last steps half a
  step behind the beat (`CAMERA_SLACK_STEPS`, `PlayerView`'s trail of
  the last four steps' feet), so a step that started late behind the
  frame's work is there when the camera reaches it, and times wind,
  sway and water presentation by the beat (`Scene::ahead`).
- **Overload is honest.** There is no tick budget and no pace
  controller. A world too heavy for real time falls behind up to the
  pacer's one-second backlog and then runs slower than real time,
  players and objects included. Heavy stages still fan out to the work
  pool (§3.1): object physics' loops, the tick's rules, and the water
  core's step between ticks, which runs on the pool so flowing water does
  not stall the tick.
- **Pause, saves, loads.** A menu in single player keeps the world at
  home (the thread steps nothing); `Session::reset_pacing` tells the
  thread to start its clock anew afterwards, as after a load, so that
  time is not stepped. A networked world never pauses and runs the same
  loop (the step limit holds the thread at the frontier or a
  checkpoint).

**Water** (`lithium-sim/src/water/core/`;
[docs/systems/water.md](docs/systems/water.md)).
The non-particle core has three forms: still bodies with integer volume
and a shared analytic level, moving water in floor-to-ceiling column spans
with fixed-point face fluxes, and analytic fall streams with delay lines.
There are 1024 fill units per voxel. Bodies wake into columns on edits or
impacts; quiet columns snap into body voxels through `ChangeSource::Water`.
A still body's level redraw uses `ChangeSource::WaterLevel`, waking rules
without disturbing voxels. Depth-rested open sheets can retain
unequal local levels in frozen column tiles; existing bake records preserve
their fill, and edits or incoming water wake them. Closed basins still snap
to bodies. A resting world has no awake water steps.

The step is prepared from world state at an integer tick and runs on the
work pool's back tier between ticks; the next tick completes it before its
own writes. All parallel results merge in key order. The step skips work
whose inputs have not changed, without changing any integer rule:

- Span and face CFL needs are computed once per step for the global count
  and tile classes; body-top level adjustments visit only supported spans.
- Spans reuse geometry-only height and surface calculations while their
  volumes are unchanged. Layout rebuilds and relinks invalidate that cache;
  stack and body support is always applied afresh.
- Pending tile builds compare complete solid and ownership masks and band
  bounds, and reuse geometry in unchanged vertical brick columns.
- Fine-face lookups of parallel neighbours batch four adjacent tile ranges
  per layout build, preserving candidate link order, overlap selection and
  coarse lookup behaviour.
- Derived body-link caches invalidate on outlet-list revisions and on
  rebuilt or dropped dependency tiles. They preserve link momentum and
  ordering and are neither saved nor hashed.

Porous ground soaks water out of the world into the ledger, counted in
the absorbed-water budget a game can spend. There are no water sources: water enters the
world only by commands, generated rivers are flat still water joined to
the sea or a lake, and a
bake is still water frozen out of the solver, never a steady flow. `WaterConfig` and its per-fluid parameters are
content data, with a `FluxLaw` extension point. A ledger conserves all
water, including in-flight streams and parked water. The water state
contributes to `World::sim_hash`. Foam, voxel spray and ripples are
presentation only. Objects float through `WaterForces`, `World::flow` and
`World::waves` (the sea's waves, the ones drawn);
blasts and object impacts feed column impulses. There are no simulated
water particles (no particle fluid solver). The simulation header's `WaterRecord` (`save/water.rs`) holds the core's bodies, columns, streams, parked
water, bakes, the objects in its water and the absorbed budget; the save and recording headers also store the time of day (`WorldClock::day`: anchor step, anchor phase, steps per day).

**Saves (`save.rs`, `save/{load,objects,sim}.rs`)**:
magic, version (`SAVE_VERSION`, 50; one active format, no legacy shims),
voxels per metre, level dims, seed, `GENERATOR_VERSION` and `TerrainConfig`
hash, content pack name and version, clock step, object serial counter,
command-log position, camera, the material table by name, the simulation
header (tick rate, rule registry version, running hash, rule table by name,
water and heat), the wind settings that differ from the defaults, the edited
chunks (with their structure pages), the objects with serials, the pending
change journal, and every `SimRecord` in chunk key order.
`LoadedSave::check_identity` refuses another generator or pack;
`LoadedSave::map_rules` maps rule ids by name; material bytes are remapped
by name on read; a missing name is an error.
Only what differs from the generator is stored (`save/deltas.rs`): each
edited level 0 chunk, live or stored, is written as its delta from the
generator's chunk (base, touched mask, each touched brick's form and voxels,
the chunk's content hash, kind and mixed count, then its structure pages),
one canonical form per content (`World::save_delta`: a chunk whose bases are
unknown is generated once and encoded against the generator's chunk, so the
bytes do not depend on stream order or history); a chunk whose edits all
restored the generator's voxels is not written, and no coarse chunks are
(derived from level 0 on load). A world without a chunk base writes deltas
against air. Loading stores the deltas as they are (no generation). The
deltas are only valid on the generator they were made against; the identity
check (generator version, pipeline hash, pack) ties a save to it.
The inner functions (`apply_edit_propagated`, `cut_to_object`,
`stamp_object`, `add_object`) stay public for tests, tools and benches.

`BrickPool` has one fixed size, determined up front by the settings so the
pool never needs to grow, shrink or page dynamically at runtime. The size
(`WorldConfig::brick_pool_capacity`) covers the worst-case brick count of
the configured level windows plus the edit reserve
(`WorldConfig::worst_brick_pool`): `WORST_BRICKS_PER_COLUMN_TENTHS` (7.0,
4.2 and 2.4 bricks per brick column for level 0, levels 1 to 4 and coarser
levels), yielding 2.29M, 2.44M and 2.60M bricks at five, six and seven
levels with a 96 m simulation distance; every preset fits one GPU storage
binding alongside the mirror's receiving bricks (§6.3). A game with other
terrain sets its own size (`StreamingSettings::brick_pool_capacity`),
`--brick-capacity` overrides it for testing a full pool, and a world built
without the app (tests, tools) uses `DEFAULT_BRICK_POOL_CAPACITY` = 2.5M.
Streaming stops 4 % short of capacity so edits and the simulation always
find bricks, evicting the farthest chunks instead, and the renderer warns
there (§6.3). The CPU pool reserves its address space up front and the app
commits pages during loading (`World::commit_brick_pool`) so page faults
do not stall frame-thread inserts. A world built without the app uses
memory only for the bricks it holds. Exhaustion is handled cleanly, never
panicked on: generation requests fail with `PoolFull` and the streamer keeps
the nearest chunks loaded, leaves the farthest unloaded and logs (§8); the
overlay shows pool usage.

### 4.6 Materials

```rust
#[repr(C)]
#[derive(Pod)]
pub struct GpuMaterial { // 112 bytes
    pub albedo: [f32; 3], pub roughness: f32,
    pub emission: [f32; 3], pub metallic: f32,
    pub tint: [f32; 3], pub ior: f32, // translucent class
    pub absorption: [f32; 3], pub reflectance: f32,
    pub scattering: [f32; 3], pub flags: u32, // FLAG_EMISSIVE, FLAG_FOLIAGE, FLAG_LIQUID, FLAG_BLADE, FLAG_TRANSLUCENT
    pub body: [f32; 3], _pad0: u32, // colour the medium scatters
    pub foam: [f32; 3], _pad1: u32, // foam colour of a flowing liquid
}
```

**Glossy materials**: an opaque material whose perceptual
`roughness` is below 0.5 (`GLOSSY_ROUGHNESS`) gets GGX specular
(`ggx.wgsl`, `passes::specular`): one reflection ray per pixel
along a visible-normal sample, the sun's lobe, and Fresnel from `F0 =
mix(0.04, albedo, metallic)`; `metallic` takes the diffuse share away.
Opaque materials are authored at 0.9 or 1.0 (snow 0.6), so only the glossy
entries (`iron`, `gold`, `copper` with `metallic = 1`, `polished_stone`)
get a reflection. The specular pass is an indirect dispatch sized by a flag
the primary pass sets when it sees a glossy material, so frames without
one render the same bytes.

**Translucent materials** are a class, not a
water special case: `FLAG_TRANSLUCENT` plus `tint` (linear transmittance
of one level 0 voxel, the colour stained glass gives light), `absorption`
(Beer-Lambert per metre, red first for water), `scattering` (per metre)
and `body` (the colour of the scattered light: water's milky blue-teal),
`ior` and `reflectance` (Schlick `F0`), and `foam` for flowing liquids,
all from `materials.toml`. Light crossing `d` metres of one is attenuated
by `exp(-sigma d)` per channel with `sigma = absorption + scattering + 16
ln(1/tint)` (`GpuMaterial::extinction`). The
default pack's members: `water` (7; also `FLAG_LIQUID` and
`MaterialPhysics::flows`), `glass` (37), `ice` (38),
`stained_glass_red`/`_green`/`_blue` (39..=41). `MaterialPhysics::flows`
(water only) makes a material non-solid to physics and simulated by the
water core; glass and ice are solid. `MaterialPhysics::porous`
(e.g. sand, limestone) is the rate at which
ground soaks water up.

The palette is a 256 entry storage buffer. The engine names no material
by id but `AIR` (0): the content pack's `materials.toml` order decides
the ids and code looks materials up by name (saves store names, so a pack may renumber). The engine has
no built-in table or world: `MaterialRegistry::default` and
`World::new` hold only air, `TerrainConfig::new` has no stages, and the
default pack's `materials.toml` and `generator.toml` are their only
source; tests build their worlds from the engine test palette
(`lithium_core::testutil`, feature `testutil`: the 71 generic materials
`air` to `torch_flame_core` at the ids their recorded hashes were taken
with, constants in `testutil::mat`). The `tree` flag marks wood, bark and leaves that sway as trees.

The palette is the GPU half of the **material registry**
(`MaterialRegistry`, `World::materials`): every id also has a CPU-only
`destruct::MaterialPhysics` entry (drain, halo, toughness, brittleness,
decay, noise, grain, density, debris class and chunk sizes, granular
repose and cohesion, support, transmission, the load limits of
placed pieces counted in pieces (`cantilever_pieces`, `span_pieces`). One call registers both
halves, `MaterialRegistry::register(name, GpuMaterial, MaterialPhysics)`,
so generators, mods and games add their own. Damage is wear, not
materials (§4.9): a voxel's id never changes by being hit. Object mass and centre of mass use each voxel's
density (§4.8). Colours are authored in sRGB (`GpuMaterial::diffuse_srgb`) and stored linear. Emissive materials (`GpuMaterial::with_emission` setting `emission` and `FLAG_EMISSIVE`, e.g. `--demo glow`) participate in global illumination.
Per-voxel colour variation is done
in the shader from a hash of the voxel coordinate (cheap and avoids a per
voxel colour layer). `material.wgsl`'s
`surface_albedo`, shared by the primary pass and the lighting pass's
bounce hits): the hash is of the *level 0* voxel at the voxel's min
corner (`voxel << level`), so the pattern does not reshuffle at LOD
transitions; it scales the albedo by +-8 % and shifts grass and foliage
slightly towards yellow or blue-green, both times
`RenderSettings::color_variation`.

### 4.7 Attribute layers (extension point)

`AttributeLayer<T: Pod>` is a sparse side table keyed by **global level 0
brick coordinate** (never by pool index): a
`BTreeMap` from the brick key to a `Box<[T; 512]>` page, iterated in key
order (chunk z, y, x, then brick index, so one chunk is one key range).
Pool indices change when chunks stream and when `store_brick` collapses
or reallocates a brick, and differ between machines, so they cannot key
data.

`World::attributes: AttributeSet` holds the world's layers: up to
`MAX_GPU_ATTRIBUTE_LAYERS` (4) `u32` layers
(`World::register_attribute_layer`, `set_attribute(layer, voxel, value)`,
`attribute`) and a page table they share, giving every brick with data a
stable GPU page index. Pages are created on first write (a uniform brick
is materialised into a pool brick so the GPU can index it; writes to an
empty brick are refused), follow the brick when `store_brick` gives it a
new slot, are kept on the CPU while the brick is a uniform ref, and are
dropped when the brick empties and for every brick of a level 0 chunk that
is evicted, leaves the window or is replaced whole (`World::reset` drops
all). GPU side (§6.1): `attr_pages` (binding 7, 2048 `u32`s per page,
layer-major, `WorldConfig::attribute_page_capacity` pages, default 4096 =
32 MiB) and `attr_index` (binding 5, a page per pool slot, rewritten with
every uploaded brick run from `World::attr_page_of_slot`, which checks the
page's brick still lives in the slot). Shaders call `attr_lookup(brick,
voxel_index)` (offset of layer 0 or `ATTR_NONE`) or `attr_value(brick,
voxel_index, layer, fallback)` in `world.wgsl`. The first consumer is
water: the layer `water_level` holds each liquid voxel's
display level, foam and river flow (`level | foam << 8 | flow << 16`,
the flow an angle and speed byte written by
`World::set_water_levels` / `set_water_foam` / `set_water_flow` through the batched
`World::set_attribute_brick`), read by the primary pass's slab cut and
the translucent shading's foam (undo snapshots and saves do not carry its pages: the water keeps its settled levels in simulation records). The
second is the wear: the layer `wear` holds each worn voxel's
`wear_value`, its wear as a share of its toughness (1-255) plus bit 8,
`WEAR_SPECKLE`, for loose materials (tool class soil or foliage),
mirrored from `World::wear` after every command and fade
(`destruct/wear_gpu.rs`), read by the primary pass's one wear path
(`material.wgsl` `wear_albedo`: thin dark crack lines on solid
materials, chipped speckle on loose ones; `WEAR_STAGES` and
`WEAR_SPECKLE` are shared constants in `common.wgsl`); it is
registered on the first wear, so an unworn world renders as before. Wind weight is derived in the shader instead of stored as an attribute layer (a per-voxel layer across level 0 and level 1 blade bricks would take ~1.2 GB) (`trace.wgsl` `foliage_clearance`, the blade's height above
the ground below, for materials flagged `FLAG_BLADE`;
`docs/systems/wind.md` §5).

**The structure layer.** A CPU-only `AttributeLayer<u8>` on `World::structure_layer`, level 0 only: one byte
per voxel (grain 0-13 in bits 0-3, piece colour 0-7 in bits 4-6, built in
bit 7, `StructureByte`), a page only where a byte is non-zero. Unlike the
GPU layers it belongs to the voxel: air clears it, a voxel rewritten
into another material keeps only built (applied in the level 0 store so every writer follows it), a uniform collapse keeps it, setting it marks the chunk edited, and it travels with the
edited store (`PackedChunk::structure`), undo (`BrickPatch::structure`),
saves and the state hash (only when non-empty). Objects own
pages too (`VoxelObject::structure`, keyed by object brick index,
on the CPU record so the GPU object path is unchanged): cuts and debris
take the bytes along, stamps write them back with the grain turned to
the nearest axis, and parking, saves, undo records and recordings carry them in `PackedChunk::structure`.

**No presentation writes.** Foliage sway runs on the GPU mirror (§6.1) rather than writing to the CPU world, so every CPU world write is authoritative state and saves, hashes, commands and rules stay clean.

### 4.8 Dynamic objects

Breakable, moving rigid voxel pieces (`object.rs`,
`object/{store,cut,trace,physics}.rs`, `save/objects.rs`).

```rust
pub struct VoxelObject {
    pub state: ObjectState, // position (DVec3, centre of mass), rotation (Quat),
                              // velocity, angular velocity, voxel_origin
    pub serial: u64, // stable name, authority-assigned (ids are slots, reused)
    pub chunk: u32, // chunk pool index of its brick table
    pub shape: ObjectShape, // voxel count, solid bounds, centre of mass, surface samples
    pub mass: f32, pub inv_inertia: Vec3,
    pub sleeping: bool, pub still_steps: u32, pub rest_steps: u32,
}
```

- **An object is one chunk.** Its voxels are a 64^3 grid of level 0
  voxels (4 m), stored exactly like a world chunk: a `ChunkData` brick
  table in the world's `ChunkPool` and its mixed bricks in the
  `BrickPool` (uniform and empty bricks as sentinels). The GPU mirror
  therefore uploads objects through the normal dirty path, and both
  tracers walk an object with the *same* brick and voxel DDA as a world
  chunk (`trace_chunk`). One chunk per object needs
  no separate table buffer, keeps the brick occupancy mask that skips
  empty bricks, and costs 2 KB of table per object. An object may be a
  grid of up to 4³ chunks (16 m, `MAX_OBJECT_CHUNKS`): the chunk at
  offset zero is the table above, the others are its parts
  (`VoxelObject::parts`, `PackedChunk::parts`), only where they hold
  voxels; every voxel read goes through `World::object_voxel` /
  `packed_voxel`, the CPU tracer walks the chunks in turn and the GPU
  list holds one entry per chunk, posed by the object's transform with
  the centre of mass moved by the chunk's offset, so no shader changed
  and an object of one chunk uploads the same bytes. Brush cuts stay one
  chunk (at most 4 m). `WorldConfig::chunk_capacity_for` reserves `MAX_OBJECTS` (4,096) tables plus `MAX_OBJECT_PARTS` (1,024) further ones.
- **Object space** is that grid in voxel units. `world = position +
  rotation * ((p - com) / 16)`; `ObjectState::world_to_local_matrix(com,
  origin)` builds the inverse for positions relative to any origin in
  `f64` and rounds once (the GPU uses the render origin, the CPU zero).
- `ObjectSet` (in `World::objects`): slots with `ObjectId`s (process
  local), a free list and the serial counter (`allocate_serial`,
  `find(serial)`). `add_object(&PackedChunk, ObjectState)`,
  `pack_object`, `remove_object` (frees the pool entries),
  `object_voxel`; `World::reset` removes every object. Game code creates
  and removes objects with `Cut`, `Spawn`, `Stamp` and `Despawn` commands.
- **Cut** (`CommandKind::Cut`; inner `World::object_from_region(&Edit,
  serial)`, `cut_to_object`): copy the solid level 0 voxels
  inside the brush (centre test, as for edits) into a new object at rest
  where they were (`voxel_origin` = the region's min voxel, so hits keep
  the world's per-voxel colour pattern), then remove them with
  `apply_edit_propagated` (dirty tracking, coarse levels). Refused while a
  level 0 chunk of the region is unloaded, and with `ObjectTooLarge` past
  64 voxels on an axis. The command carries the object's serial and launch
  velocities. `EditHistory::cut` is the undoable form: the entry records
  the object's serial; undo restores the voxels and deletes it, redo
  removes them again and recreates it, under the same serial, as it was
  when undone. The copy-to-object step is its own API,
  `World::object_from_voxels(&[(voxel, material)], serial)` (at rest
  where the voxels are, `ObjectTooLarge`
  past `MAX_OBJECT_VOXELS`, 256 voxels), shared by destruction debris and
  felled trees (§4.9); a brush cut is limited to one 64-voxel chunk.
- **Stamp** (`CommandKind::Stamp { serial, pose }`; inner
  `World::stamp_object(id)`): the object is set to the command's pose,
  then every level 0 voxel whose centre falls in a solid object voxel
  (nearest-voxel resampling of the turned grid) and is air takes its
  material, brick by brick, propagated like an edit; then the object is
  deleted. Refused (pose unchanged) while a level 0 chunk under it is
  not loaded. Not recorded in the edit history.
- **Physics** (`object::physics`, `ObjectPhysics`): fixed 1/120 s steps
  of the world clock (`World::clock: WorldClock { step }`, 120 steps per
  second; the simulation tick is `step / 6`), deterministic.
  A `Session` runs the steps (`session.rs`): its `StepPacer` turns frame
  time into whole steps (the fraction carries over, at most 12 per frame,
  a backlog past one second becomes slowdown), and every timer counts
  steps (`still_steps`, `rest_steps`, `stamp_after` = 600). Wall-clock
  time never reaches world state. A step works
  on per-object bodies **sorted by serial** (slots never matter) and
  solves the contacts of each island of touching bodies together (grouped into islands). The step finds pairs and support through a
  hashed 1 m grid over the body boxes, tests two solid boxes (bricks,
  planks: `ObjectShape::box_material`) exactly (separating axes and face
  clipping, at most four points), reduces a body's world contacts per
  axis normal to the patch's four extremes, and runs the contact search
  and the island solves on the caller's rayon pool; every parallel result
  is joined in body or island order, so any thread count gives the same
  bits (lithium-core depends on rayon for this). Gravity;
  contacts from up to 256 surface voxels (chosen by stride when the object
  is made) transformed into the world and tested against level 0 voxels,
  foliage (grass blades, flowers, leaves) excluded, and, for every pair of
  objects whose world boxes overlap (at least one moving), each one's
  samples tested against the other's grid; a contact's normal is the axis
  direction (of the world or of the other grid) with the shortest way out
  of the solid (3 voxels at most, else up) and its depth that distance.
  Sleeping and frozen objects are immovable partners; a moving object
  that strikes a sleeping one wakes it into the same step. Sequential
  impulses (8 iterations, two-body) with restitution above 0.6 m/s
  and Coulomb friction from the two materials touching (geometric mean
  of the frictions, larger restitution; materials that set none take
  the settings' 0.6 and 0.2) over a box inertia tensor (the solid bounds,
  mass from each voxel's material density taken about
  the box centre but used about the centre of mass: no parallel-axis
  term), **warm-started** from the previous step's
  accumulated impulses matched by (object serial, other serial or world,
  sample index) in a sorted cache (`PhysicsSettings::warm_start`, default
  1; Catto 2005; a stack of three boxes rests without jitter; world state in `World::contact_warm`, saved and hashed), then a
  push-out of 80 % of the mean penetration beyond a quarter-voxel slop,
  shared by inverse mass between two moving objects, capped at 2 voxels
  per step (`MAX_PUSH_M`), semi-implicit Euler, light damping. Slow
  (0.12 m/s, 0.25 rad/s) for `sleep_after` (48) steps (0.4 s) while
  touching: asleep; sleeping objects re-check support (ground or another
  object) every 30 steps. Asleep for `stamp_after` (default 600 steps,
  5 s, `None` to keep them):
  stamped back. Physics runs in the loaded level 0 window, never by the
  coarse levels (`object/physics/distance.rs`): with every level 0
  chunk of the object's box loaded, full physics; otherwise, asleep or
  awake, the object is frozen with its velocities and counters held,
  never deleted, until its chunks load again (§4.4). Only awake objects below the world-absolute
  `PhysicsSettings::fall_limit_y` (default -4096 m) are deleted, so moving
  the camera never deletes anything. The player collides with objects through
  `sweep::sweep_aabb` and pushes them (`World::apply_impulse`); objects
  do not push the player. An object asleep or frozen outside the loaded
  level 0 window is **parked** (`object/far.rs`): packed into
  `World::far_objects` by serial, freeing its slot, pools and GPU table,
  and recreated in serial order when the window holds its centre again
  or all its chunks are loaded, and a slot is free. Parking is storage, not state: the state hash,
  saves and commands by serial see parked objects like live ones; they
  are not drawn.
- **Saves** (§4.5): after the chunks, each object's
  serial, state, asleep flag and bricks in the chunk record format, live
  and parked objects in serial order; a load restores the serials and the
  serial counter and parks objects past the `MAX_OBJECTS` slots. The
  object step handles rigid bodies and contacts.

### 4.9 Destruction

Force digging and blasting (`lithium-core::destruct`;
design and numbers in `docs/systems/destruction.md` and
`destruction-math.md`). CPU only: the GPU sees the result as ordinary
brick writes.

- **Data.** Per material, `MaterialPhysics` in the material registry
  (§4.6). Tools are `ToolPreset`s in a `ToolRegistry` (data, in core,
  held by the app); a command carries the tool's integer `ToolParams`, so
  replays need no registry.
- **Command.** `CommandKind::Destroy(DestroyCommand { origin, force,
  dir, tool, seed })`, integer (force in Q10, 1024 per unit, one unit
  drains a metre of dirt; direction of length 4096). Its meaning is the
  fill computed against the world at the step it applies.
- **Fill.** `World::destroy_job` copies the level 0 bricks within reach
  (`R = min(1.5 F, 8 m)` plus a margin) into a `Region`; refused if any
  is unloaded. `DestroyJob::run` is a pure function of the copy: a
  26-connected max-path label-setting fill on integer labels with a Dial
  bucket queue, destination-paid entry costs (drain over tool class
  strength, grain anisotropy from a per-brick structure
  tensor, confinement, tool bias, hashed noise on the cost), per-metre
  decay, Euclidean falloff applied once, break test with a Rankine wear
  jump and a brittle crack halo; water carries force but is never
  written; foliage is cleared but passes no force into conducting
  material. Labels are the unique greatest solution of the step
  equations, so a brute-force relaxation reproduces them (tested). For
  reach over 4 m a monotone max-path DP first proves whole uniform bricks
  break (a lower bound; the result is a subset of the exact one).
  Per-event tables are built with `+ - * / sqrt` and own series, never
  libm: bit-exact across machines.
- **Apply.** `EditHistory::destroy` (or `World::apply_command_planned`):
  if the region is unchanged since the copy, the plan's brick writes go
  through `edit_brick` and `propagate_changed`; otherwise the command is
  recomputed. Undo snapshots exactly the written bricks
  (`EditHistory::apply_bricks`). The app computes every event on the
  work pool and applies it at the first frame its plan is back; the
  frame that sends one waits half a millisecond for it, which a dig
  meets.
- **Damage is wear.** Wear points per level 0 voxel
  (`World::wear`, `destruct/wear.rs`) that never change a voxel's
  material: a voxel breaks when its wear reaches its material's
  `toughness`, and shows stage `ceil(3 w / toughness)` of
  `WEAR_STAGES` = 3, the same for every material. A hits tool adds
  `power x strength` a hit; a force tool's sub-threshold hit jumps the
  wear to the top of a later stage (brittleness and overshoot), and a
  worn voxel's break threshold shrinks with it. A voxel not hit again
  for its tool's fade time (`ToolPreset::heal_s`, 2 s by default)
  drops to the top of the stage below (`World::step_wear`, run in the
  simulation tick; it writes no voxel). Wear is persistent state: in
  saves, join snapshots, undo patches and the state hash,
  so a joining peer matches the host; a chunk that leaves the
  world and any change of a voxel's material drop it. The renderer draws it from
  the `wear` attribute layer (§4.7) as cracks or chips.
- **After the fill (`destruct::post`, still inside the pure
  job).** Connectivity: 6-connected searches over supporting voxels from
  the removed set's border, 512-bit masks per brick, uniform bricks as one
  node; a piece is anchored on an unloaded brick, the search box's edge
  (the region now spans the reach plus 4 m; unloaded bricks outside the
  fill's box are *missing* slots, not a refusal), a 4 m span or 65 536
  voxels. Classification, largest first: under 16 voxels removed as
  remnants (granular deposited), granular
  majority deposited, foliage removed, else a debris object while 1,024
  last (past the world's cap the rest fall as remnants). Brittle chunks: Rosin-Rammler sizes, voxel Voronoi
  cells (isotropic boxes for stone, grain-stretched for wood, shells for
  crystal), thrown in an ejecta cone by a tool with throw. Granular settle: drop,
  then integer slope relaxation (repose and cohesion from the table) in a
  box out to 6 m, computed into the plan (one undo step, exact replays).
  Overhangs stand;
  a cut tree falls as one object (tree felling), and placed pieces are
  judged by the piece load check (always on, limits as material data) over the seam graph. Debris
  objects are named by serials the authority reserves
  (`World::allocate_object_serials`; `DestroyCommand::serial`), so undo,
  redo and replays name the same objects. Every step is integer or
  fixed-order `f64` and tested against brute force on random worlds.
- **Pieces and fracture.** The region copy carries
  its bricks' structure pages. An edge between two different non-zero
  piece colours (a seam) costs the weaker material's entry; natural
  voxels of a material with `fracture_cell_m` on a Voronoi cell wall
  (jittered integer grid, `WorldConfig::fracture_seed`) cost
  `fracture_weak` times theirs. A loose component holding a piece drops
  its `mortar` voxels as remnants and splits into one-colour regions;
  natural fracture rock splits into cells, and fracture rubble chunks are
  cells. The job packs and measures the debris objects
  (`DestroyPlan::prepared`), so the apply only inserts them. A destroy
  write clears the structure byte of a voxel that becomes another solid
  material (landed granular material is natural). The fill
  prices a grained voxel along its stored grain axis when its byte has
  one, else along its brick's inferred axis (generated trees).
- **Generated collapse** (`lithium-gen`, §8): sinkholes with rubble cones,
  parameters in `TerrainConfig::collapse`.

## 5. Traversal (`trace.wgsl`, `lithium-core::raycast`)

The one algorithm everything depends on. Three nested Amanatides-Woo DDAs,
each restarted at the entry point of the cell it enters:

```
trace(ray, t_min, t_max, min_level) -> Hit:
  t = t_min; floor = min_level; resume_t = INF
  for iter in 0..MAX_LEVEL_SWITCHES: // 16
    if t >= resume_t: floor = min_level; resume_t = INF
    L = finest level >= floor whose window contains ray(t) and whose max_trace_distance >= t
    if none: if resume_t == INF: return MISS else t = resume_t; continue
    t_exit = min(t_max, exit t of L's window box, L.max_trace_distance, resume_t)
    t_dda = t_exit
    if dir.y > 0: t_dda = min(t_exit, t where the ray crosses L.solid_top + EPS_L) // GPU only
    r = trace_level(L, ray, t, t_dda) if t <= t_dda else MISS
    if r is a hit: return hit
    if r is an unloaded run [a, b]: // streaming in progress
      floor = L + 1; resume_t = min(resume_t, b + EPS_L); t = a + EPS_L
    else: t = t_exit + EPS_L // step into the next ring
  return MISS
  // Hand-over blend (on by default, `--lod-blend`): primary rays
  // read max_trace_distance * (1 - 0.25 u) for a per-pixel, per-frame
  // noise u, so the TAA ramps between levels (docs/systems/traversal.md
  // §3a); every other ray and the CPU twin use u = 0.

trace_level(L, ray, t0, t1):
  chunk DDA over L.table (toroidal lookup, bounds = window box):
    ref = table[chunk]
    if ref is UNLOADED and L is not the coarsest level:
      extend the current unloaded run; continue
    if in an unloaded run: return the run [entry t of its first chunk, this chunk's entry t]
    if ref is EMPTY/UNLOADED: continue
    chunk_mask = chunks[ref].brick_occupancy
    brick DDA inside the chunk (8^3 cells), skipping cells whose mask bit is 0
    without touching the brick table:
      bref = chunks[ref].bricks[i]
      if bref is UNIFORM: return hit at the brick entry face with that material
      brick_mask = bricks[bref].occupancy (8 x u64, loaded once per brick)
      voxel DDA inside the brick (8^3 cells) testing bits in registers:
        on set bit: material = bricks[bref].voxels[i]; return Hit
```

Unloaded fallback: a chunk that is still streaming in
must not render as a hole. A run of consecutive `UNLOADED` chunks at level
L is traced at the coarser levels over exactly its span, then the trace
drops back to the finest level. Equivalently, every point is read from the
finest level whose window contains it, whose trace distance reaches it, and
whose chunk there is loaded (`World::sample_level`; the brute-force test
stepper uses it). The CPU and GPU tracers agree exactly on a world with
unloaded level 0 chunks (`gpu_trace_matches_cpu_raycast`).

Hit carries `t`, `normal` (axis of the last DDA step, signed by ray
direction), `material`, `level`, `voxel: IVec3` (absolute integer voxel
coordinates of that level; the tracers walk level-local cells internally),
`iterations` (for the heat-map debug view) and `object`
(`None` for the world, see "Objects" below).

`t` is in units of the world-space direction at every level: level voxel
space is world space scaled by `16 / 2^L`, and tracing the scaled ray keeps
`t` unchanged. A uniform brick hit reports the voxel containing the clamped
entry point. When the hit is in the very first cell of a level trace (no DDA
step yet, e.g. the ray starts inside a solid voxel, or a level switch lands
inside a solid coarse voxel), `t = t_start` and the normal is the face the
ray would have entered through: `-sign(dir)` on the axis whose previous
boundary crossing (`t_next - t_delta`, at voxel granularity) is latest. The
normal is never zero.

Secondary rays (shadow, AO, GI) leaving a hit found at level L must start
the level loop at L, not 0: `World::trace_from_level(ray, t_min, t_max,
min_level)` (and the shader's equivalent `min_level` argument). Coarse
geometry is fatter than fine geometry (any-rule), so a secondary ray from a
coarse surface that falls back to a finer level starts *above* finer detail
it then hits, which shows up as a dark self-shadowed band beyond the level 0
trace distance.

Rules that keep this fast and correct:

- Each nested DDA computes its start position by `ray(t_enter)` clamped into
  the cell, and derives its own `t_delta`/`t_next` from scratch. Restarting
  costs a few flops and avoids accumulated error between levels. Positions
  are clamped to the cell rather than nudged by epsilon, preventing cracks
  between adjacent cells.
- Direction components of exactly 0 are replaced by `1e-20` with the sign
  preserved, once at ray setup.
- Iteration caps: per-level DDA caps are generous constants (`MAX_CHUNK_STEPS
  = 3 * 32`, `MAX_BRICK_STEPS = 24`, `MAX_VOXEL_STEPS = 24`); a global cap
  terminates runaway rays and reports `iterations = cap` so the heat map
  shows them.
- Occupancy words are read one `vec2<u32>` (the z slice) at a time
  straight from the storage buffer; the voxel DDA keeps the current slice
  in a register and reloads it only on z steps, and reads the material
  byte only on a hit. (Avoid copying the eight words into a local array: naga keeps dynamically indexed function-scope arrays in memory.)
- No dynamic vector indexing and no integer division in the hot loops:
  a DDA step builds a one-hot mask of the smallest `t_next`
  component (ties x, y, z, as `raycast::argmin`) and updates `cell`,
  `t_next` and the normal with `select`; the toroidal slot is `cell +
  origin_mod` with one conditional subtract per axis (`LevelInfo.
  origin_mod` = window origin `rem_euclid` dims, computed on the CPU).
  Eliminating dynamic indexing and integer division significantly speeds up primary and lighting traversal.
- **Solid-top clip** (GPU only): `LevelInfo.solid_top_m` is the
  top face of the highest window row that holds a chunk which is not
  `EMPTY` (unloaded counts as solid), recomputed by `GpuWorld` whenever it
  uploads that level's table. An upward ray above it can only meet empty
  chunks in that level, so `trace` ends the level's chunk DDA there and
  continues with the next level exactly as if it had walked them. Hits are
  identical; the CPU tracer still walks the empty chunks (the test's "open
  sky" world checks agreement). It removes nearly all sky cost of high
  views.
- Uniform bricks and empty chunks are decided from the mask alone.
- Coalesced skipping inside 8^3 masks (4^3 octant masks per brick and per
  chunk, `0x0F0F0F0F`-style) was measured and rejected: it saved at most
  ~2 % of primary time while increasing lighting cost (mask reduction, DDA
  restarts per skip and higher register pressure). The hardware ray query
  backend is described under "Trace backends" below.
- **Beam restart** (GPU primary rays only): `trace_skip_t`, a
  private variable the primary pass sets from its tile's beam distance
  (§7 step 0), is a ray parameter no primary ray of the tile can hit
  anything before. Each level's chunk DDA then starts at the chunk
  containing `ray(max(t0, trace_skip_t))`, entered at the latest of its
  entry planes, and chunks and bricks whose exit `t` is below it are not
  descended into. To make the restarted walk bit-identical to the walk
  from `t0`, the primary pipeline sets the override `TRACE_RESTART`: the
  chunk DDA computes `t_next` from the cell on every step (the same
  expression as the first cell's) instead of accumulating `t_delta`, so
  every `t` is a function of the cell, not of where the walk began.
  Secondary rays keep the accumulating form (2 % cheaper lighting).
  Hits are identical; `--beam-check` and two GPU tests verify it.
- **Exact skips** (`docs/systems/traversal.md` §9, maths
  §12-§13): two ways to leave out the reads of cells that must be empty
  without changing the cells a walk visits or its arithmetic, so hits are
  bit-identical and only iterations drop. *Tight brick boxes*
  (override `TRACE_BOXES`): each chunk pool slot has the box of the
  chunk's non-empty bricks (`chunk_boxes`, §6.1); the brick walk steps
  over the cells before the box without mask reads and ends at the first
  cell past it. *Chebyshev jumps* (override `TRACE_JUMPS`): the `EMPTY`
  entries of each uploaded level table carry the Chebyshev distance $k$
  to the nearest non-empty chunk of the window (`REF_EMPTY_FAR | k`,
  §6.1); on an empty chunk with $k \ge 2$ the chunk walk jumps out of the
  cube of empty chunks around it, replaying its own per-axis crossing
  values (accumulated, or from the cell under `TRACE_RESTART`) and merging
  them in its own step order, so it lands where the step-by-step walk
  would, bit for bit. Each pass enables the skips that measure faster for
  it: lighting uses tight brick boxes, primary uses Chebyshev jumps. A slab
  test against the box that skips whole chunks was measured and rejected.
  The CPU tracer takes the boxes by default and the jumps given a
  `ChunkDistances` field (`World::trace_skipping`, `TraceSkips`);
  `exact_skips_keep_traces_bit_identical` compares every combination with
  the plain walk on the GPU.

**Objects** (§4.8): `trace(origin, dir, t_min, t_max,
min_level)` is `trace_world` (everything above) followed by
`trace_objects` up to the world hit, and the nearer hit wins (the world
on a tie). World first, because an object behind the terrain, or behind
the grass a bounce ray meets first, is then rejected by its box test
instead of walked. `trace_objects`
loops over `WorldUniform.object_count` `GpuObject`s: a padded world-space
box cull, the ray transformed into object voxel space
(`world_to_local`; `t` is unchanged by an affine map), a slab test of the
solid voxel bounds, and `trace_chunk` over the object's brick table from
the entry to `min(exit, best t)`; the first voxel's face, if the ray
starts inside, comes from `entry_face` as for the world. A hit reports
`object` (the buffer index; `None`/`OBJECT_NONE` for the world), level 0,
the object voxel plus `voxel_origin`, and the normal in object axes
(`hit_world_normal` / `World::hit_normal` turn it). Secondary rays
(`trace_secondary`) trace the world segments with LOD stepping, then the
objects once at full detail up to the world hit, so objects cast and
receive sun shadows and one-bounce GI like terrain. The beam distance
(`trace_skip_t`) is a bound for the world only and is cleared while
objects are traced, so the pre-pass needs no change and stays exact
(`--beam-check --demo objects=16`: identical).

The `TRACE_OBJECTS` pipeline override compiles the object code in; the
tracing passes (primary, lighting) are built with and without it and use
the object variant only while the mirror holds objects. Compiled in but
skipped at run time (count 0), the object loop costs frame time through
register pressure; this way a world without objects pays zero object-tracing register pressure and produces byte-identical frames.

**Translucent voxels** follow the same
pattern with the `TRACE_TRANSLUCENT` override (four variants per tracing
pass: objects x translucent; the temporal pass has its own), bound while
the GPU mirror holds a translucent voxel (`GpuWorld::has_translucent`, a
census kept as bricks, chunks and tables upload). A ray with
`trace_skip_translucent` (CPU: `TraceSkips::translucent`,
`World::trace_through`) crosses translucent voxels: the plain walks stop
at a translucent cell, and the level loop (`trace_level_crossing`, CPU
`World::cross_level`) records the cell (a uniform chunk or brick whole,
else the voxel) and restarts the level walk just past it, recording the
path length and the optical depth
(`trace_translucent_t`, `trace_optical_depth`; `Transmission`). Primary
rays stop at translucent surfaces; shadow, bounce and refracted rays
cross them and are tinted by `exp(-optical depth)`. Translucent
voxels of objects are always hits. Physics uses
`MaterialPhysics::flows`: water is not solid to `sample_solid`, contacts
or the sweep; glass and ice are.

**Moving water's surface and falls** (`water_surface.wgsl`,
`water_moving.wgsl`, `water_falls.wgsl`).
Moving water is drawn from what the simulation's tick publishes
(`lithium_core::water::MovingWater`: a grid of chunks naming brick tables
naming, per brick, a height page of its surface and a chain of fall
pages, uploaded by `lithium_render::water::WaterGpu` into buffers of a
fixed size), not from written voxels. The columns' water is a smooth
surface: a bilinear patch per 0.25 m cell between corner heights,
blended between the last tick's heights and this one's. A fall stream's
water is straight pieces of its arc: slabs as wide as the stream and as
thick as its water, joined square to the arc, a round rod for a stream
falling straight down. Behind the `WATER_VOXELS` override (bound while
there is moving water; a WARN fallback to the plain variant if a
backend rejects it), the primary ray walks the bricks up to its world
hit and stops at the first patch or piece it meets. The foam reaches
the lighting pass through the G-buffer albedo's alpha. `trace.wgsl`
and the CPU raycast do not know moving water, so the GPU-versus-CPU
trace tests stay exact; the rays that should see it walk it beside
their trace (`water_view.wgsl`): the lighting's
reflection rays and its ray through glass, in `WATER_VOXELS` variants
of the `specular` and deferred translucent entries (the water's shader
files bind under the same numbers in both passes), where still water's
flat face also takes the waves' normal, and a ray that crossed still
water shows its surface from the trace's note of the liquid it entered
(override `TRACE_LIQUID_ENTRY`, the lighting's pipelines). A camera in
moving water sees it from below: the frame tests the camera against
the pages and the primary ray walks out of the water through the pages
and the world's still water in turn (override `TRACE_RUNS`, the moving
water's primary pipelines). Shadow, bounce and cache rays do not see
moving water (it casts no shadow; the sun on a bed under it is dimmed
by the depth over it). The CPU pick meets it through
`MovingWater::raycast` (`lithium-core` `water/walk.rs`, the same steps
on the CPU).

**Trace backends.** `trace_world` comes from a backend file `trace.wgsl`
includes: `trace_backend.wgsl`, the compute walk above (the default
everywhere), or for a pipeline built with `TraceBackend::RayQuery`
`trace_rq.wgsl`, hardware ray queries against per-chunk acceleration
structures (`lithium_render::accel`): one AABB BLAS per non-empty pool
chunk of every level (one AABB per brick, clamped to its solid voxels),
one TLAS with an instance per chunk masked by level, the same level loop
with one query per level segment (no LOD in hardware traversal),
candidates resolved against the live tables and walked with the brick
DDA, unloaded chunks falling back as above. Only the lighting, fog and
emissive pipelines have the variant; chosen at startup by
`--trace-backend compute|rq|auto` per pipeline (`context::TraceBackends`),
the device requests wgpu's experimental ray queries only when one is
chosen, and missing support falls back to the compute walk. It agrees
with the CPU within a tolerance, not bit for bit (`traversal-math.md` §17),
and `auto` falls back to compute where ray queries are not faster for
LOD-stepped lighting rays.

The CPU implementation in `lithium-core::raycast` mirrors this control flow
line for line, with the same constants, so that the two can be diffed by eye.
The GPU optimisations are code generation (same arithmetic, same tie
order) plus the solid-top clip, which skips only empty chunks; the CPU
keeps the plain form and the GPU-vs-CPU test checks that hits agree.

## 6. GPU world mirror (`lithium-render::gpu_world`)

### 6.1 Buffers

| Buffer | Type | Size | Content |
|---|---|---|---|
| `bricks` | storage, read (binding 0) | `(slots + slots/4) * 576`, fixed (§6.3) | `Brick` structs, same index as CPU pool; then the sway's receiving bricks (GPU-only, see below). One buffer in one storage binding (wgpu clamps a Vulkan storage binding to 2 GiB, 3.73M bricks) |
| `chunks` | storage, read | `cap * 2112` | `ChunkData`, same index as CPU pool |
| `level_tables` | storage, read | sum of `dims` products x 4 | all levels' chunk tables, concatenated; `LevelInfo.table_offset` points at each. `ChunkRef` values, except that an `EMPTY` chunk at Chebyshev distance $k \ge 2$ from the nearest non-`EMPTY` chunk of its window is stored as `REF_EMPTY_FAR` (`0xC000_0000`) with k in the low byte (§5 "Exact skips"; `gpu_table_entry`) |
| `levels` | uniform | `WorldUniform`, 944 B | per level `LevelInfo` (80 B, `MAX_LEVELS` of them): origin chunk, lod, dims, table_offset, window min corner relative to the render origin, voxels_per_m, window extent, max_trace_distance (infinity sent as 1e30), origin_mod (origin `rem_euclid` dims), solid_top_m (§5); plus level count and capacities; the translucent, blade, tree and flutter material masks; the ray-query structures' offset from the render origin (packed in this uniform to stay within Metal's 29-buffer binding limit) |
| `materials` | storage, read | `256 * 112` | `GpuMaterial` palette, uploaded with the initial sync (`upload_all`) and again whenever `World::palette_generation` changes (`World::register_material`, `World::materials_changed`) |
| `attr_index` | storage, read | `(slots + slots/4) * 4`, growing (§6.3) | attribute page index per brick pool slot (0xFFFFFFFF = none), rewritten with every uploaded brick run from `World::attr_page_of_slot` |
| `attr_pages` | storage, read | `pages * 8192` | attribute pages: 4 layers x 512 `u32` per level 0 brick with data, stable page indices; dirty pages are uploaded before bricks within the same budget |
| `chunk_boxes` | storage, read | `cap * 4` | tight brick box per chunk pool slot: lowest and highest non-empty brick cell per axis, 3 bits each (`raycast::bounds::pack_brick_box`), written with every uploaded chunk run |
| `objects` | storage, read | `4096 * 272` | `GpuObject` per traced object: world-to-object and object-to-world matrices, last frame's object-to-world (motion vectors), solid voxel bounds, chunk index, padded world box, voxel origin; `WorldUniform.object_count` says how many |
| `sway.field`, `sway.field_prev` | storage, read (bindings 14, 15) | 8 B per brick column of levels 0-1 | the foliage sway's field (§7 step "sway"): ground and packed amplitudes per brick column, this frame's and last frame's (motion vectors) |
| `sway.uniform` | uniform (binding 16) | 352 B (with the four strongest emitters) | `SwayParams`, the frame's integer sway inputs |
| `sway.*` (sway passes only) | storage | rest copies of levels 0 and 1's sway voxels (half the pool's slots x 272 B, a 4-bit palette per voxel, packed on the GPU), the pack list (8 B per copy queued), per brick slot rest index, owner, signature, flutter signature, classes around it and queue entry (40 B), per receiving brick its link (4 B), per chunk slot position and receive masks (144 B), per brick column its state (4 B) | the rewrite's state, kept by the upload (`gpu_world/sway.rs`) |

**The mirror is not always a byte copy.** While the foliage
sway is drawn, the sway pass rewrites the pool bricks of levels 0 and 1
that may show a swayed voxel to what `World::swayed_voxel` shows there
(`docs/systems/wind.md` §6): every tracing pass then walks
the mirror as it is, with no sway code in the walks. A brick is
rewritten only when what it can show changed: a column's change counts
only in a sway class the brick's nine sources hold, and only the rows
whose displacements differ from last frame's field are redone (every column takes a fresh
field every frame). The rest content of
every brick holding a sway voxel is kept as a copy for the rewrite, an
upload restores a brick's rest content (and the rewrite redoes it), and
with the sway off the pass puts every brick back at rest. The CPU raycast
shows the same voxels (`TraceSkips::sway`), so the GPU-versus-CPU tests
stay exact. An empty brick has no pool slot to rewrite, so the empty
bricks next to sway voxels (levels 0 and 1, pool chunks) get GPU-only
**receiving bricks** past the pool's slots: the upload hands out
the slots (a quarter of the pool's slots, growing when they run short,
§6.3), and the sway pass links one into its chunk (brick reference,
occupancy bit, the chunk's brick box grown to it) only while a rewrite
leaves voxels in it. Nothing of this is in the world, its hash, saves or
recordings; with the sway off or nothing moved into them the chunks are
the CPU's byte for byte (the boxes may stay grown until the chunk's next
upload, which only costs).

`GpuWorld::update_objects` rewrites the object list every frame
the world has objects (nothing when it has none): positions relative to
the render origin, previous transforms kept per object serial for every
object (traced or not, so an object that re-enters the traced set keeps
its motion), objects whose brick table is still waiting
for upload left out, and with more than `MAX_GPU_OBJECTS` (4,096) the nearest to the camera (logged once). With the list it writes
the object grid (`lithium_core::object::cull`): a uniform grid over
the object boxes whose cells list the objects in them, which every object
ray walks instead of testing every object; the CPU tracer walks the same
structure, so the GPU-vs-CPU test stays exact.

The CPU `World` and the GPU mirror share pool indices by construction; there
is no remapping. Uploads go through `queue.write_buffer`, batched: the
mirror sorts dirty indices, merges contiguous runs, and issues one write per
run. Per frame budget is a knob (`GpuWorld::budget_bytes`, default 64
MiB) with the remainder deferred to the next frame to avoid stalls. Whole
level tables are small (a 31-wide cube's table is 116 KB, a 32x12x32 box's 48 KB) and are re-uploaded
entirely when any slot changed.

Incremental upload (`gpu_world/upload.rs`): runs
merge dirty indices up to 8 entries apart (the gap
is filled with the current CPU contents, which is always valid), and a run
is cut at the budget. Bricks are uploaded first; while any brick is still
deferred, dirty chunks wait too, so an uploaded chunk never references a
brick the GPU has not received. Pool indices are recycled (an evicted
chunk's bricks and slot go to the next chunk inserted), so a stale GPU
table could reach a recycled brick through the old chunk's GPU copy. While any chunk is deferred every level table that
references a pending chunk is written with that reference replaced by
`UNLOADED` (the tracer falls back to the coarser level there for those
frames), and rewritten unmasked once the chunks have landed; the
invariant is that a GPU table only references chunks whose GPU contents
and bricks match the CPU. The upload logic writes through an
`UploadSink` trait, so tests run it against a CPU model of the buffers.
`upload_all` (initial sync) writes everything in 64 MB slices. The chunk buffers are created at full pool capacity, and the buffers per
brick slot at the configured fixed pool size (§6.3); the context requests
the adapter's maximum buffer limits.

Dirty level tables are written whole, one call per level (since a masked table differs from the CPU's). Every table is written from a scratch copy that also carries the chunk
distances (`UploadState::build_gpu_table`); the distance field of a level
is recomputed only when its origin or its set of `EMPTY` cells changed
(`LevelDistances::update`). The level uniform uses the window origin each GPU
table was last uploaded with, so a table deferred by the budget is never
read with a newer origin. `RUST_LOG=lithium=debug` logs every upload.
`--bench` reports the upload bytes and write calls per frame.

### 6.2 Layout mirroring

`common.wgsl` declares `Brick`, `ChunkData`, `LevelInfo`,
`WorldUniform`, `GpuObject`, `GpuMaterial`, `CameraUniform`,
`FrameUniform`;
`denoise.wgsl` declares `AtrousParams` and `trace_test.wgsl` the test's
`TestRay`/`TestHit`. Every Rust `Pod` struct
mirrored in WGSL has a `const _: () = assert!(size_of::<T>() == N)` next to
it and a comment naming the WGSL struct. Changing one side requires changing
the other in the same commit. WGSL has no `u64`, so occupancy words are
declared `array<vec2<u32>, 8>` in WGSL with `.x` = low 32 bits (little
endian), which matches the `u64` bytes on the CPU side.

### 6.3 One fixed size

The buffers indexed by brick slot (`bricks`, `attr_index`, the sway's
per-slot buffers and rest copies) hold the brick pool's capacity in pool
slots, a quarter as many receiving bricks after them (as many as the
binding leaves) and half as many rest copies (`gpu_world/slots.rs`,
`Slots::for_pool`). `GpuWorld::new` allocates every buffer once; nothing
grows, shrinks, pages or is copied while the world runs. A pool that does
not fit one storage binding with its receiving bricks is refused when the
renderer is made (`RenderError::BufferTooLarge`); the presets' pools fit
the smallest binding supported (2 GiB under Vulkan, 3.73M bricks: the
largest preset takes 2.60M and 0.65M receiving). At six levels with a
96 m simulation distance the world's buffers take ~2,460 MB wherever the
camera is (1,678 MB of bricks, 264 MB of chunks, plus sway state).

**Another size.** Changing the level count or simulation distance in
settings rebuilds the world at the new size (`World::resize`) and makes a
new renderer for it, dropping the old one first so the change needs the
memory of one size (`Gfx::remake_renderer`, under one out-of-memory scope;
a size that does not fit leaves the old one running and the menu explains
why).

**Memory awareness.** `RendererStats::memory_warning`
(`lithium_render::memory::MemoryWarning`) says why the player should
lower the view or simulation distance: the world's GPU buffers past half
the VRAM (Vulkan's largest device-local heap), its CPU bricks (plus the
buffers on a unified-memory GPU) past half the RAM, the pool at its
limit (within 1 % of the streaming limit, cleared below 95 %), the
light pages' pool not fitting in GPU memory (the lighting then runs
without them; it is tried once, not halved or retried), or frames
skipped because the render targets of the size asked for do not fit
(the app puts back the last resolution and upscaler that
fitted, `apply::check_targets`; with none to go back to they are skipped
until a size that fits is asked for). The world keeps running; the warning is logged
once and shown under the HUD's top strip and in the settings' Video tab.

## 7. Rendering pipeline (`lithium-render`)

Everything is compute except the final composite. Resolution scale is a
runtime setting (default 1.0; 0.5 is useful for GI debugging).

0. **Beam pre-pass** (`beam.wgsl`, `RenderSettings::beam`,
   default on): one thread per 8x8 pixel tile computes a distance no
   pixel ray of the tile can hit anything before, written to an
   `r32float` texture of tiles. The tile's rays lie in a circular cone
   around their mean direction (it contains the four corner rays, hence
   their convex hull); the cone is marched in segments whose bounding
   boxes are tested against the occupancy of every level a primary ray
   could read there (from the finest whose trace distance reaches the
   segment to the first whose window and distance cover it), counting
   unloaded (non-coarsest) and uniform cells as solid: segments of 1, 2
   and 4 bricks start at brick granularity (chunk brick masks against
   the box), doubling after a clear test and halving after a blocked
   one; a blocked 1-brick test switches to voxel granularity (brick
   occupancy masks against the box), which then stays on with 1-brick
   segments, and a blocked voxel test ends the march; at most 48 tests. A point at axial distance `s` is at ray parameter
   `t >= s`, so the march's stopping distance is conservative by
   construction, not by a margin; the primary pass subtracts only a
   rounding margin (`s * 1e-4 + 2 mm`). Masks are loaded with fixed trip
   counts and no early exit so their loads overlap. Cones that only climb end once
   above every level's solid top; cones that leave the coarsest window
   report infinity, roughly halving primary traversal iterations.
1. **Primary pass** (`primary.wgsl`, 8x8 workgroups): one ray per pixel ->
   G-buffer: `depth: r32float` (t, or 3e38 for sky: finite so fast-math
   cannot fold it), `normal_material: rgba16uint` (octahedral normal in rg,
   material in b, level in a, `0xFFFF` level = sky), `motion: rgba32float`
   (xy: screen-space motion from the previous view-projection for
   reprojection; z: for object pixels, the distance from the previous
   camera to where the point was last frame, which the temporal depth test
   uses as its expected depth, else 0; `rg16float` and
   `rgb32float` are not core WebGPU storage formats), `albedo: rgba16float`
   (palette albedo with per-voxel hash variation, §4.6; 16-bit floats avoid banding on dark foliage), and
   `debug: r32uint` (primary DDA iterations for the heat map). Sky pixels
   get a procedural sky colour (sun disc, gradient, sun glow, no textures;
   `sky.wgsl`). Motion vectors are current uv minus previous uv; sky pixels
   reproject their direction only (rotation). Object pixels
   follow their object: the hit point goes through `world_to_local` and
   last frame's `prev_local_to_world`. Object normals in the G-buffer are
   turned with the object; consumers (`gbuffer_normal_decode`) snap a
   decoded normal to its axis only when within 2.5 degrees of one, which
   rounds the world's axis-aligned normals exactly.
(Before the passes, with the ray-query backend: the frame's BLAS and
TLAS builds, `Accel::record`, timed as pass `accel`; empty otherwise.
While the foliage sway is drawn, and once after it stops, the **sway**
pass (`passes::sway`): the field per brick column of levels
0-1 (`sway_field.wgsl`), the check of the row signature of every brick
slot that sways or is not at rest
and the rewrite of the changed bricks (`sway_rewrite.wgsl`), so the passes
below see the swayed foliage; empty otherwise.)

**Lighting checker** (`--lighting 1/2`): the lighting passes light every
other internal pixel in a fixed checker, in a compact image half as wide
(`frame.wgsl` `view_pixel`), and `upsample_checker` fills the others
from their four neighbours on the same surface. Primary rays trace every
pixel ([lighting.md](docs/systems/lighting.md) "Lighting checker").

2. **Lighting pass** (`lighting.wgsl`): per pixel reconstruct the hit point,
   then trace (a) one **sun shadow ray** jittered within the sun's angular
   radius (soft shadows), (b) one **cosine-weighted diffuse bounce** that
   returns sky radiance on miss or the direct-lit albedo of the hit on hit
   (one bounce GI with emissive materials counted); (c) ambient occlusion
   comes out of (b): an occluded bounce returns the dimmer lit surface it
   hits instead of the sky. Output is HDR `rgba16float`
   irradiance in two textures: direct and indirect, kept separate so the
   denoiser can filter indirect harder.
   **Translucent pixels** (`translucent.wgsl`, the
   `TRACE_TRANSLUCENT` variants): `main` shades a translucent surface
   whole (Schlick Fresnel; one reflection ray; one transmitted ray,
   refracted for liquids, straight for solids, crossing translucent
   voxels, lit at its hit by its own sun shadow ray and the sky
   ambient estimate; Beer-Lambert transmittance with absorption
   and scattering; the medium's scattering in its body colour; foam on
   moving liquid) into the direct texture, with a white G-buffer albedo
   (still water's surface is a height field with a smooth
   normal: the ocean, the ripple rings and the river flow scroll in
   per-level wave maps a compute pass writes each frame, from water
   columns baked only where the world changed, which the primary ray
   walks at the first two levels and which shade the flat water past
   them to level 4; the lighting pass reads the same maps for the waves'
   normal where its rays meet water; a point in a trough
   marks the albedo's alpha so its reflection starts over the world's
   water; moving water's surface and falls come from their own walk
   with smooth normals, and its foam in the albedo's alpha, mixed over
   the light); `bounce` skips it. Every sun shadow and
   bounce ray crosses translucent voxels and is tinted by them. The temporal pass gives
   translucent pixels a short history and a geometry marker the à-trous
   filter reads as sky (no filtering, never a neighbour).
   **Entries** (two entry points in one timed compute pass):
   - `main`, every pixel: one sun shadow ray towards a uniformly sampled
     point of the sun disc (`RenderSettings::sun_radius_deg`, default 0.5
     degrees, slider to 3). `direct = sun_color * sun_intensity * NdotL *
     visibility`. When GI is off it also writes `indirect = sky_ambient(n)`.
   - `bounce`, one thread per block of `gi_interleave` pixels (1, 2x1 or 2x2; default 1): the block's traced pixel rotates per frame (2x2:
     diagonal first); the others are marked "no sample" (alpha -1). Threads
     map to blocks, not to masked pixels, so no lanes idle. One cosine-
     weighted ray (`gi_rays`, default 1) up to `gi_distance` (default 48 m):
     a miss returns `sky_gradient(dir)` (the same function as the primary
     sky, without the disc); a hit returns `albedo_hit * (sun light at the
     hit, one more shadow ray of at most 32 m, + sky_ambient(n_hit) * 0.55)
     + emission_hit`, luminance-clamped at 24. Alpha holds the hit distance.
   - Every light term is radiance per unit albedo (irradiance / pi).
     Secondary rays start `0.02` voxels off the surface and at the hit's
     level, then **step to coarser levels** (`trace_secondary`): the first
     segment of S voxels at the hit's level, then 2S (in metres) at the
     next level, doubling (S = 160 for sun, bounce and bounce-shadow
     rays). Distant occluders only need coarse detail; the first segment
     clears the surface's own fine detail so the fatter coarse geometry
     does not self-shadow, and keeps a canopy's gaps open (shorter first segments let the coarse levels' any-rule seal closed forest canopies).
   - `gi_interleave = 1` (one bounce ray per pixel per frame) is the default;
     2 and 4 remain available as cheaper quality settings (`--gi-interleave`,
     overlay).
   - **Light pages**: the sky each voxel face sees is baked per face under
     a white sky and lit by the current sky, while live bounce rays carry
     only the sun; faces without a ready entry trace their sky live. Light
     pages use `cache.wgsl`, `passes/cache.rs` and `cache_update`; see
     [lighting.md](docs/systems/lighting.md).
3. **Denoise** (`denoise.wgsl`, SVGF-lite):
   - **Temporal** (entry `temporal`): reprojects through the motion
     texture with a bilinear 2x2 footprint into last frame's history
     (ping-pong by frame parity: `direct/indirect_history`, `moments`
     (history length, luminance mean and mean square, variance),
     `geometry` (depth bits + packed normal)). A tap is valid if its stored
     depth matches the distance the previous camera saw this point at
     within `2 voxels of the pixel's level + 1 %` and its normal matches
     (dot > 0.9). Both camera positions are relative to the current render
     origin, so recentring windows needs nothing extra. `alpha = max(1 /
     history, alpha_min)` (alpha_min 0.05) for direct; indirect uses
     `interleave / history` and `alpha_min * interleave` (same time
     constant, fewer samples) and keeps its history unchanged on frames
     without a sample. A disoccluded pixel without a sample takes the mean
     of this frame's samples in its 3x3 neighbourhood on the same plane.
     Variance below 4 samples is inflated so the filter blurs new pixels
     more. `FRAME_FLAG_HISTORY_RESET` (`Renderer::reset_history`, a one-shot
     for the next frame, which the app calls after loading a save and when
     the overlay's "reset lighting history" is clicked; also on resize)
     drops all history.
   - **À-trous** (entry `atrous`): `atrous_iterations` (default 4, 0-4)
     3x3 iterations with steps 1, 2, 4, 8 on the indirect light. Edge stopping: exact
     normal equality (axis-aligned voxel normals, compared packed), plane
     distance (`1.5 / 16 m + one pixel footprint per step`), luminance
     (4 sigma of the variance, which is 3x3-prefiltered in the first
     iteration and propagated with squared weights). The first iteration
     also filters the direct light of pixels with fewer than 4 frames of
     history. Every iteration is one dispatch inside one timed pass; the
     last writes `indirect_final`/`direct_final`; with 0 iterations or
     denoising off one pass-through dispatch copies.
   - **Grass disocclusion handling.** A history mip pass
     (`history_mip.wgsl`, inside the temporal timed pass) reduces the raw
     indirect into 2x2, 4x4 and 8x8 block means with mean distance. The
     temporal pass searches the 3x3 around the reprojected pixel when
     the bilinear 2x2 fails (indirect only: direct light restarts, so
     direct and indirect keep separate history lengths, `moments.w`);
     fills unsampled pixels without history from the mip chain (replaces
     the 3x3 same-plane fill); takes the spatial variance of the mip
     chain's 16-sample blocks while a pixel has fewer than 4 samples; and
     stores the variance of the accumulated light (one sample's divided
     by the samples averaged, `a/(2-a)` at the alpha floor) instead of
     one sample's, so the luminance stop tightens as history grows.
     Geometry texels carry `FLAG_FOLIAGE` in the depth word's sign bit.
     À-trous iteration 0 writes the next frame's indirect history
     (`indirect_feedback`): its filtered output for foliage pixels younger
     than 8 frames, a copy of the temporal result otherwise. Foliage edge
     stopping (foliage neighbours facing the same side within 5 % depth)
     is the opt-in `RenderSettings::foliage_filter`: measured against a
     ground truth it flattened grass, so it is off by default.
4. **Exposure pass** (`exposure.wgsl`, `passes/exposure.rs`,
   GPU only): a 128-bin log2 luminance histogram of the lit HDR colour
   (`shade.wgsl`, shared with the composite) at every 4th pixel in x and
   y (surfaces weigh 4, sky 1), then one workgroup takes the mean of its
   10-90 % part and moves a persistent exposure, in stops and
   frame-rate independent (`Renderer::set_delta_time`), towards
   `0.85 * 2^(-strength * (mean - log2 0.065))` within
   `auto_exposure_range` (the default view at 14 h keeps exposure 0.85;
   strength 0.5 by default). History resets snap. While the bloom or
   the TAA runs (the default) its `scene_main` entry shades every pixel
   once into the scene colour (`GBuffer::scene`, half floats) and meters
   the same pixels on the way; the bloom's bright-pass and the TAA read
   that texture instead of shading each pixel again. Empty when
   `auto_exposure` is off and nothing reads the scene colour.
   **Composite pass** (`composite.wgsl`, fullscreen triangle render pass):
   `albedo * (direct + indirect) + emission`, times the auto or manual
   `exposure` and `2^exposure_compensation`, the display transform
   (`tonemap.wgsl`: AgX graded by the content pack's look), gamma and a
   +-0.5 LSB dither (the sky gradient banded) when the shader encodes sRGB
   itself (UNORM targets only),
   debug views switchable by a uniform (`Normals`, `Depth`, `Iterations
   heat map`, `LOD level`, `Material id`, `Albedo`, `Direct only`, `Indirect
   only` (denoised), `Direct raw`, `Indirect raw`, `History length`,
   `Motion vectors` (hue = direction, brightness = length), `Variance`,
   `Pages` (the light pages' baked light at each pixel's face), `AO` (the
   short-range ambient occlusion)),
   crosshair. The shader encodes sRGB itself for UNORM targets (offscreen
   `rgba8unorm`, and the window surface, where egui-wgpu also wants UNORM;
   8-bit preferred, then `rgb10a2unorm`); for an `*Srgb` or float target
   it outputs linear (`present::composite_encodes_srgb`). The output
   size is checked against `max_texture_dimension_2d` and a 4 GiB G-buffer
   cap before anything is created (`GBuffer::check_size`,
   `RenderError::SizeTooLarge`).
   **Held view pass** (`view_model.wgsl`, `passes/view_model.rs`;
   [systems/view-model.md](docs/systems/view-model.md)): while the app hands
   it posed draws, one small render pass over each held model's screen
   rectangle walks the model's tiny voxel grid in view space, lights it by
   the sun, the sky and the held torch, exposes and tone maps it as the
   composite does and blends it over the frame (no depth: the hands are in
   front of everything). Presentation only: the models are no world
   objects, the world passes and `trace.wgsl` never see them, and after
   tone mapping no upscaler or denoiser history does either. No draws, no
   pass: frames are the bytes of a renderer without it (it is off in
   offscreen runs and benches unless `--view-model`).
5. **egui** overlay drawn last by `egui-wgpu` (interactive app only).

Bind groups are the same in every pass: group 0 = world (`world.wgsl`,
`GpuWorld::layout`), group 1 = frame uniforms (`frame.wgsl`:
`CameraUniform`, `FrameUniform`), group 2 = the pass's textures (and the
à-trous pass's `AtrousParams` uniform; the light pages' buffers at
bindings 48, 49 and 53 in the lighting, emissive and cache passes); passes that read the sky also
bind group 3 = the sky tables (`sky.wgsl`).

Random numbers: `sample2(pixel, dim)` in `lighting.wgsl` is the one
source of per-pixel, per-frame samples: a 64x64 blue-noise map generated
at startup with void-and-cluster (`blue_noise.rs`, ~ms) read at a
per-dimension offset, rotated each frame by the R2 low-discrepancy
sequence (Cranley-Patterson). Blue-noise error is high-frequency, which
the à-trous filter removes best. The PCG hash (`pcg_hash`/`hash3i` in
`common.wgsl`) remains for non-lighting uses: per-voxel colour variation
and the composite dither.

Sun and sky (`sun.rs`, Hillaire 2020). The time of day is world state (`WorldClock::day`, §4.5
"Commands"); `Renderer::render_frame` reads `world.clock.hour` every
frame and `sun::SkyLights` puts the sun on the content pack's sun path
(`sky.toml` `[sun]`, `lithium_core::sky::SunPath`: an equinox at 35
degrees latitude by default, a declination for seasons), the moon on the
opposite path, and picks the **key light** (the sun, or the moon while it
gives more light): `FrameUniform::sun_*` carry the key light, so shadows,
fog shafts and the disc follow the moon at night with one shadow ray per
pixel; the sky tables add the other body while it is above -20 degrees
(`AtmosphereUniform::counter_illuminance`, 144 bytes), and a hashed star
field turning about the celestial pole is drawn per pixel
(`SkyFrameUniform`, group 3 binding 7). `RenderSettings::sun_override`
(`--sun`) pins the drawn sun. Auto exposure has a floor (`sky.toml`
`[exposure] floor_ev`): scenes darker than it are shown darker.
Clouds (`passes/clouds.rs`; `docs/systems/sky.md`): a render-side voxel
volume of 2 m cells from 120 m up to 256 m above it whose occupancy is an
integer field in core (`lithium_core::clouds`: a 128-bit cell mask per
column, a cumulus dome over hashed value noise eroded by 3D value noise,
drifting with the quantised prevailing wind per tick; WGSL twin
`cloud_field.wgsl`), so every machine agrees on the cells.
A timed "clouds" pass evaluates the strips of a toroidal 1024² column
window the camera or the drift uncovers, the block tops the walks skip
by and the cloud shadow map along the key light; a "cloud_view" pass
after the fog walks blocks, columns and cells for an eighth of the
pixels a frame (shading the entry point as a volume) and reprojects the
rest, and `shade.wgsl` composites it; group 3 binding 8 is the window,
9 the shadow map; `sun_light` and the froxel fog multiply
by `cloud_shadow`, bounce and reflection rays read `cloud_flat`. Off
(`--clouds off`) nothing runs and frames
are byte-identical. The sky is
a planet's atmosphere, `RenderSettings::atmosphere` (`sun::Atmosphere`,
Earth by default: Rayleigh, Mie, ozone, radii; aerial perspective
distance scale; night sky). A **sky pass** runs first in the frame
(`sky_luts.wgsl`, `passes/sky.rs`, timed as "sky"): transmittance
(256x64) and multiple scattering (32x32, Hillaire's O(1) Psi_ms) when
the air or the ground albedo changes; every frame the sky view (192x108,
in final light units: `pi * sun_intensity * sun_color * sky_intensity`),
an ambient cube (the sky's irradiance/pi for the six axis normals) and a
32x32x32 aerial perspective volume (squared slices over 64 km of
atmosphere, distances scaled by `aerial_distance_scale`, default 16).
Bind group 3 (`sky.wgsl`, `SkyPass::read_layout`) carries the tables to
every pass that reads the sky: primary (sky albedo), lighting
(`sky_without_sun` at GI misses, `sky_ambient`), exposure and composite
(`sky_radiance` for sky pixels, `aerial_perspective` on surfaces in
`shade.wgsl`). The CPU integrates the same transmittance for the sun's
colour once per frame (`sun_color_at`), so direct light, the sun disc and
the sky agree. Lighting settings reach the shaders through
`FrameUniform` (176 bytes, including `wind`) and the exposure and atmosphere
uniforms; none rebuilds a pipeline.

Wind: `FrameUniform` ends with `wind: WindUniform` (80 bytes,
`crates/lithium-render/src/wind.rs`, set with `Renderer::set_wind`):
the prevailing direction and speeds, each noise octave's lattice edge,
seed and scroll offset split into whole lattice cells and a fraction, the
gust shading strengths (0 = off) and a wrapped presentation time. On a world
foliage hit the primary pass (`primary.wgsl`) scales the albedo by the gust
noise (`frame.wgsl` `wind_gust`) times the voxel's wind weight
(`material.wgsl` `wind_albedo`; blades weighted by height above the ground,
leaves 0.5) and optionally tilts the shading normal (`wind_normal`, off by
default). Albedo is multiplied after denoising, so the waves never lag.
With the wind off the uniform is zero and frames are byte-identical. Foliage
sway runs on the GPU mirror (§6.1).

GPU timing: `wgpu::Features::TIMESTAMP_QUERY` when available, one timestamp
pair per pass, resolved asynchronously, displayed in the overlay as a rolling
average. Never block the CPU on a query readback. Each pass is validated on
its own (a zero begin or an end before the begin drops only that pass from
the frame's sample), the frame total is the span from the earliest valid
begin to the latest valid end, and every collected frame goes into a bounded
queue (`GpuTimer::drain_samples`) so benchmarks lose no sample when two
readbacks land together; frames left untimed because all three readback
buffers were busy are counted. An empty pass (the beam pre-pass when it is
off, the cloud field with nothing to refresh) records no timestamps and
reports 0 ms; it is never encoded as a compute pass without dispatches,
because Metal leaves such a pass's query slots unwritten and they would
read an earlier frame's timestamps. A pass whose timestamp writes
were not handed out in a frame is reported as missing for the same
reason. The total counts overlapping passes once: Apple GPUs run
independent compute passes concurrently (ambient occlusion beside
lighting, fog and the cloud view beside temporal), so on Apple Silicon
the GPU total is well under the passes' sum and is the number to compare
with wall time. On Metal, render-pass timestamps are not used: Apple
GPUs sample the start of the vertex stage and the end of the fragment
stage, and the end often reads earlier than the begin, so the composite
pass is reported as untimed there and the total covers the compute passes
(`GpuContext::render_pass_timestamps_reliable`). Headless and
windowed contexts choose the backend the same way (`WGPU_BACKEND`, else the
primary backends), so offscreen and interactive numbers compare, and both
benchmark reports name the adapter and backend. The light pages' resolve
at the frame's start is timed too (`pages_resolve`); what stays untimed (queue writes,
buffer clears and copies before the first pass, the overlay) shows in
`--bench-frames` as `gpu gap`, the GPU time between one timed frame's
span and the next.

Shaders are loaded through `ShaderLoader`, which supports `#include
"file.wgsl"` (relative to the shader directory, resolved recursively, each file once
per module so cycles are harmless) and a `#define`-free design: constants
come from `common.wgsl` and from pipeline overridable constants
(`override`) for workgroup sizes. The loader reads from a shader
directory whenever it exists (`--shader-dir`, else `$LITHIUM_SHADER_DIR`,
else `crates/lithium-render/shaders`, baked in at build time) and otherwise
from copies embedded with `include_str!` through a build-script-generated
`embedded.rs`, so a release binary runs from anywhere. Hot reload is the
`hot-reload` cargo feature of `lithium-render` (a default feature of
`lithium-app`): `notify` watches the directory and pipelines are rebuilt
inside wgpu error scopes; a pipeline that fails to compile is logged and
keeps its previous version. A headless test runs every embedded entry
shader through naga's parser and validator.

Pipelines are built through the app's own pipeline cache
(`lithium_render::pipeline_cache`, Vulkan's `Features::PIPELINE_CACHE`):
loaded at start from the OS cache directory (`Lithium/pipelines/`, one
file per adapter, driver and binary, keyed by the executable's size and
modification time) and saved on the work pool after frames that built
pipelines, at most 256 MiB, the four newest files kept; a save under way
when the renderer goes is finished (waited for up to 2 s), so the next
launch keeps it. Launches therefore do not depend on a shared driver disk
cache that other builds can evict. Metal and DX12 have no wgpu pipeline
cache and rely on their system and driver caches.

**Additional lighting passes** (`docs/systems/lighting.md`): The
timed passes are sky, beam, primary, lighting, emissive, cache,
restir, temporal, atrous, specular, fog, exposure, taa, composite; each
new one is an empty timed pass while off, and turning a feature off
renders the earlier frame byte for byte.

**Particles and moving water.** The **particle** pass (`passes/spray.rs`,
`spray.wgsl`, timer slot `spray` after the primary, 18 timed passes) lights
up to 32,768 presentation-only spray points (sky ambient and one sun
shadow ray each) and splats them as camera-facing squares into a `u32`
per-pixel depth buffer with `atomicMax` of the inverted distance bits
(no 64-bit or texture atomics: Metal-safe) and an index buffer; the
composite pass draws the winners in the liquid's foam colour. Empty
while there is no spray. Points come from one presentation store, `lithium_sim::particles` (water spray, falling remnants of blasts and burn-outs, leaves the wind sheds, dust), packed in four
words each (`lithium_core::particle::ParticlePoint`); cubes and leaf
plates are drawn by a ray-box test per pixel against the G-buffer depth,
with a sunlit and a sky-lit colour per point and the face's sun and sky
shares in the index word. Every point is drawn as a 3D box (dust, steam, flames and sparks too); fire's flames and sparks are grown
on the GPU from the burning lights (`flame_list.wgsl`), so a fire of
any size draws whole, within a budget sized to the screen: far cells
draw coarser, merged cubes first, and past the coarsest step the fire
thins evenly. Landed
remnants that stamp rubble go back to the world as
`CommandKind::Deposit`; burn-outs issue `CommandKind::Settle` as
simulation consequences. The primary pass gains group 2 bindings 7 and
8 (the water uniform; the moving water's store, one buffer whose regions are the grid and tables, the height pages and the
fall pages, bound by the lighting pass under the same numbers) and
the `WATER_VOXELS` variants (§5); the lighting pass's group 2 binding 10
is the G-buffer albedo (foam); `WaterUniform` (1,744 bytes) carries the moving water's grid, the wave levels and bands,
the wave clock, the flow scroll, 64 ripple rings and 32 white rings,
the falls' look and gravity, the tick's blend and the water over a
camera in a trough, and is written only when it changes.

- **emissive** (`emissive.wgsl`, on, bound only while the CPU light list
  `lights::LightList` holds emissive voxels of the light reach, the level
  0 window clipped to 32 x 12 x 32 chunks around the camera's chunk):
  ReSTIR DI, one shadow ray per pixel, into `GBuffer::emissive`, which
  the temporal pass adds to the direct light; bounce rays then drop the
  emission of world hits in the light reach.
- **specular** (`ggx.wgsl`, lighting's `specular` entry, `specular.wgsl`;
  on): GGX reflections of glossy materials (§4.6) as indirect dispatches
  sized by the primary pass's glossy flag; the composite adds them with
  Fresnel.
- **fog** (`fog.wgsl`, on): a 160x90x64 froxel height fog with one sun
  shadow ray per froxel, applied after the aerial perspective in
  `shade.wgsl`.
- **taa** (`taa.wgsl`, on): Halton jitter in the camera matrices
  (§7.1), neighbourhood-clipped history of the exposed, tone-mapped
  colour, which the composite then only encodes.
- **upscaler** (`upscale/`, default TAAU, which is the taa pass above):
  `RenderSettings::upscaler` swaps the taa pass for another upscaler
  behind the `UpscaleBackend` trait (AMD FSR 1, an FSR 3.1 port, NVIDIA
  DLSS SR and RR under feature `dlss`, Apple MetalFX under feature
  `metalfx`, or a game's own). A shared inputs pass gives them the
  exposed, tone-mapped colour, reverse-Z depth, unjittered motion and
  reactive and composition masks from the G-buffer; the backend writes
  the same output-size history TAA writes, so the composite is
  unchanged. Particles and the crosshair stay after it, outside every
  history. An upscaler that cannot run falls back to TAAU. See
  [docs/systems/upscaling.md](docs/systems/upscaling.md).

### 7.1 Camera

`Camera { position: DVec3, yaw, pitch, fov_y, near }`. Position is `f64` on
the CPU so that a 10 km walk does not jitter; the GPU gets `position -
level0_window_origin_m` relative coordinates (camera-relative rendering).
`CameraUniform` carries view-projection, its inverse, previous
view-projection, position (relative), resolution, and frame index, plus this and last frame's TAA jitter (uv), which the three
matrices include (256 bytes).

The render origin is the level 0 window min corner (`GpuWorld::render_origin`; with a simulation margin, the traced box's), and every matrix is *camera-centred* (projection x
rotation only; reverse-Z infinite, `directx` convention: z in [0,1], y up),
so it maps an offset from the camera to clip space and no large magnitude
ever enters an `f32` matrix. Primary rays are `normalize(inv_view_proj *
(ndc, 1, 1))`. The tracer works per level in level-local voxel space
(origin at the window min corner) so its floats stay small too; hits report
absolute level voxel coordinates. CPU tools build the same primary rays
with `Camera::pixel_dir` (tested against the inverse view-projection). `prev_position` (relative to the current
origin) and `prev_view_proj` give motion vectors. Streaming moves the render
origin by a chunk whenever the level 0 window recentres; because both
camera positions are expressed relative to the *current* origin and the
matrices are camera-centred, motion vectors stay consistent across the
shift (temporal reprojection needs nothing extra; verified with offscreen
flights across several recentres and the `motion`/`history` debug views:
no smear at the shift).

### 7.2 Offscreen and screenshot mode

`Renderer::new_offscreen(ctx, world, loader, size)` renders the full
pipeline into its own `rgba8unorm` texture without a surface
(`RenderTarget::Offscreen`, `Renderer::read_back_png`). The binary exposes
`lithium --offscreen --frames 32 --size 1280x720 --camera "x,y,z,yaw,pitch"
--screenshot out.png [--debug-view NAME] [--bench]` (yaw and pitch in
degrees) which generates the world, renders N frames (so the temporal
history converges) and writes a PNG; `--bench` waits for each frame, skips
`min(8, N / 2)` warm-up frames and prints GPU time per pass (mean, p50,
p99, max; per pass `n` is the number of frames that pass was validly timed,
and composite is untimed on Metal, see "GPU timing" above). This is the
headless verification path for automated testing and regression comparisons.
`README.md` lists every flag. `F12` in the interactive app saves
`screenshots/<timestamp>.png`.

Additional offscreen and benchmarking capabilities:

- **Streaming & flights**: offscreen mode streams the whole view in first
  (`Streamer::drain`, `--stream-timeout`); `--lod-report` traces the view on
  the CPU and prints per-level hit distances; `--carve [--carve-from CAM]`
  carves at the look point; `--fly dx,dy,dz` moves the camera (m/s;
  offscreen: simulated 60 fps with per-frame streaming); `--spin DEG_PER_S`
  rotates the camera per simulated frame. The interactive app also supports
  `--fly`, `--exit-after`, `--screenshot-at`, `--overlay`, `--preload` and
  `--bench` (printing a flight summary at exit).
- **Lighting & scenes**: `--sun`, `--time-of-day`, `--day-length`,
  `--exposure-floor`, `--sun-intensity`, `--sun-radius`, `--exposure`,
  `--no-gi`, `--gi-rays`, `--gi-interleave 1|2|4`, `--gi-distance`,
  `--no-denoise`, `--atrous`, `--color-variation`, and demos (`--demo glow`,
  `--demo objects=N`, `--demo stack=N`). Debug views include `direct_raw`,
  `indirect_raw`, `history`, `motion`, `variance`.
- **Recording & replay**: `--record PATH` records every applied command,
  the camera's anchor track and the load track with the final state hash;
  `--replay PATH` replays a recording into a fresh world and checks the
  final state hash; `--sim-checksum` prints `World::state_hash` per step
  and at the end of an offscreen run (§4.5 "Commands").
- **Observability & checks**: `--beam-check` verifies that the beam
  pre-pass produces byte-identical G-buffer and final output (`Renderer::restart`,
  `read_gbuffer`, `read_back_rgba`); `--bench` reports mean / p50 / p99 / max
  per GPU pass and CPU stage plus primary iteration distributions
  (`Renderer::read_iterations`); `--bench-json PATH` writes the report as JSON;
  `--trace-report` prints CPU-traced iteration statistics. `RendererStats`
  carries `cpu_upload_ms` and `cpu_encode_ms`.

## 8. Streaming and generation (`lithium-gen`, `lithium-stream`)

`lithium-gen` exposes:

```rust
pub trait ChunkGenerator: Send + Sync {
    /// Fill a chunk at `level` LOD covering level-local chunk coord `coord`.
    /// `Empty`/`Uniform(m)` when the whole chunk is that (the builder's
    /// contents are then unspecified), `Mixed` when `out` holds the voxels.
    fn generate(&self, lod: u8, coord: IVec3, out: &mut ChunkBuilder) -> ChunkKind;
}
pub enum ChunkKind { Empty, Uniform(u8), Mixed }
```

`ChunkBuilder` is a 64^3 byte scratch (256 KB, reused per worker thread,
index `x + y*64 + z*4096`). `pack`/`pack_into` turn it into a
`PackedChunk` (detecting uniform and empty bricks) on the worker; only
`World::insert_packed` (brick allocation + install) needs `&mut World`.
`finish(&mut World, level, coord)` does both for single-threaded callers,
and `lithium_gen::generate_packed(gen, lod, coord, builder)` is the worker
entry point (the streamer's workers use the allocation-free
`generate_packed_into`, which fills a recycled `PackedChunk`). When
`generate` returns `Empty` or `Uniform(m)` the builder's contents are
unspecified (generators skip writing them: sky and deep
chunks cost only a height-grid evaluation). Generators may keep per-thread
scratch in the builder (`take_scratch::<T>` / `put_scratch`).

**Stages** (`crates/lithium-gen/src/pipeline.rs`): the
generator is a `GeneratorPipeline` of `GeneratorStage`s run in four
phases per chunk (bounds, features, then the empty/uniform fast paths,
columns, fill), each phase over every stage in list order, sharing one
`StageCx` (the noise fields and feature parameters in `Terrain`, the
column grid, the vertical bounds, per-stage scratch). The default list
(height, strata, caves, collapse, flora, props, trees, water) is the
world below, bit for bit; `flat` and `scatter` are built-in kinds for
content packs; a game inserts Rust stages or registers its own kinds
(`GeneratorRegistry`). The list and every stage's `serde` parameters come
from `generator.toml` (`GeneratorPipeline::from_toml`) and hash into
`GeneratorPipeline::stable_hash`, which saves and recordings compare.
Point queries (`height_at`, `water_at`, `blade_at`, `trees_in_box`,
`river_flows`) go through the same stages. The maths of the fast paths
is in `docs/systems/streaming-math.md` §7a.

The default stages (`docs/systems/generation.md` and
`generation-math.md` hold the details and formulas):

- **Noise** (`lithium-gen::math::noise`):
  gradient noise in 2D and 3D on integer lattice hashes, fBm, billow,
  ridged multifractal, domain warp, curl and Worley, pure `f32`
  arithmetic with pinned values.
- **Relief** (`relief`): a warped continental mask (sea floor, coast,
  lowland, upland), hills, ridged multifractal mountains inside a region
  mask (peaks of 120-180 m), valleys along the zero lines of a slow field,
  plateaus and terraces; a noise origin (`origin_x_m`/`origin_z_m`) picks
  seed 1's landscape. Hills are the `biomes`
  stage's **landform regions** (about 700 m each, plains, rolling hills,
  downs, knolls, mesas or foothills drawn from the biome at the region's
  site, blended; plains level the frame under them), the spawn meadow at
  the origin is an option, off by default, and a session starts at the
  seed's random safe landing (`spawn_point`).
- **Strata** (`strata`): soil, sand, gravel and dirt by slope and height;
  cliffs and terrace risers show 2.5 m of hashed rock bands (stone,
  limestone, sandstone); karst limestone under the soil of cave regions.
- **Biomes** (`biomes`): temperature (with an altitude lapse) and moisture
  pick meadow, forest, steppe, tundra or swamp from the pack's table,
  blended over 32-64 m (continuous parameters mixed, materials dithered);
  the biome sets the ground, grass, flowers, understorey, tree and shrub
  chances and the bare forest floor.
- **Caves** (`caves`): tunnels where two 3D noises' zero surfaces meet,
  caverns where a third rises, in cave regions, between a roof (3 m, none
  under cliffs: entrances, overhangs) and `max_depth_cm` (16 m) below the
  surface; level 0 only. **Sinkholes** (`collapse`) below.
- **Flora** (`flora`): blades 6-13 voxels with a base-mid-tip ramp, combed
  along a turning wind; flowers with 2-4 voxel heads; clover; pebbles and
  forest mushrooms; bare moss patches under dense canopy.
- **Props** (`props`): boulders and outcrops with the strata's bands and
  moss tops, fallen logs.
- **Trees** (`trees`): a species table (`[[stage.species]]`: maple, oak,
  pine, birch, pom-pom, bush) on 9 m tree and 4.5 m shrub grids; a
  skeleton from a hash (trunk, limbs, branches, one-voxel twigs; conifer
  whorls) with leaf plates one voxel thick in a species outline, needle
  sprays or dithered clumps (`leaves` style), or eroded ellipsoids (`bush`
  style, a species' `leaf_style = "bush"`); grown trees are shared through a cache.
- **Water** (`water`): seas, lakes at the lowest of six points of their
  128 m cell with an outlet at the spill point, rivers from heads on
  high ground in 4 m steps with curl meanders and valleys widening with
  flow, still pools that nothing feeds (still terraced pools). `--no-water` drops the
  stage.
- **Structures** (`structures`, `terrain/structures/`):
  ruins placed by sets on a jittered grid per set (spacing, separation,
  salt, chance, biome and site filters), built by layout programs (Rust
  `StructureLayout`s registered on the `GeneratorRegistry`, or data
  pieces joined at sockets) as analytic primitives in quarter-turn
  frames, so every level of detail draws the same shapes; footprints
  level, cut or bury the ground in the columns phase; a decay pass driven
  by age times a decay field ruins them; one cache entry per (set, cell).
  It runs last, after `water`: its sites refuse wet footprints through the
  same lake, river and sea queries, and drawing last means no later stage's
  fill lands inside a ruin.
- Everything is a pure function of `(seed, lod, voxel coord)` so chunks can
  be generated in any order on any thread. `GeneratorPipeline::generate_box`
  generates an arbitrary (unaligned) 64^3 box; tests use it to check that
  boxes straddling chunk borders match the chunks voxel for voxel. Saves
  and recordings store `GENERATOR_VERSION` and the pipeline hash.

Key memory choices (measured with `lithium
gen-stats --breakdown`): heights, grass density and patch noise are
sampled on a grid every 4 voxels (global multiples) and interpolated,
shared by a window column's chunks through a height cache; the cave field
on a 4-voxel 3D grid, trilinearly; caves at level 0 only (they would cost
about half the brick budget at every level and are never seen beyond
64 m); the subsurface-to-stone boundary snapped down to a brick boundary
so the bricks under the surface stay uniform; level 1 blades are the
any-rule merge of the level 0 blades, level 2+ has none but colours the
turf by them and stands reed stalks at levels 2-4 at the
density that keeps a reed bed's side area (any-rule would make a
wall of a sparse bed). Coarse levels
keep forests: trunks and branches inflate by half a voxel and leaf plates
by a quarter (level 1) or half (level 2+) a voxel.

**Brick pool sizing**: the brick pool is sized up front for the configured
level windows' worst-case surface density (§4.5). Bare forest floors, the
9 m tree grid cell and the caves' depth limit keep per-column brick counts
bounded across meadows, dense forests and mountainous cave terrain.

Collapsed caverns (`terrain/collapse.rs`):

- **Collapsed caverns.** At most one site per 64 m cell, hashed, where the
  cave region is positive, not on cliffs or beaches: a steep pit (radius
  3-9 m with two shape harmonics and value-noise wobble, depth 5-12 m), a
  slumped lip, and a rubble cone (gravel with 0.5 m stone blocks, 35°) on
  its floor. The pit lowers the chunk's interpolated columns (so flora,
  strata and caves follow) and the rubble is painted after the terrain;
  `h_min` drops to the lowest floor so the uniform-stone fast path never
  fills a pit; trees and props within a site's reach are not placed;
  `height_at` includes the pits. A pure function of the column in metres,
  so every level shows them. Parameters: `TerrainConfig::collapse:
  CollapseConfig` (serde, integers, hashed; default 40 per km² of cave
  region).

The streamer (`lithium-stream`, its own crate so it is testable headless)
runs each frame:

1. Recentre every level on the camera (level 0 at once, the coarser ones
   at most two a frame); collect required chunk coords sorted
   by distance to the camera, nearest first, finest level first.
2. Submit missing chunks to the work pool's terrain lane (in flight cap 256), receive the
   packed chunks through a bounded channel on the main thread and insert
   them there, marking dirty (the world is owned by the main thread; there
   is no lock).
3. Evict chunks that left a window (free their bricks).
4. Budget: at most N chunk insertions per frame (config, default 32) so frame
   time stays smooth; the overlay shows backlog.

Unloaded chunks fall back to the next coarser level (§5). Coarser levels load faster (8x less data per metre),
so the horizon fills in before the foreground finishes, which looks right.

**Streaming details** (`Streamer::update(&mut World, camera: DVec3)`,
`StreamerConfig`, `StreamerStats`):

- `World::recenter_staggered` frees what left each window and marks the
  slots dirty (level 0 every frame; of the coarser levels due to step, the
  two that waited longest, so the frame that crosses a coarse chunk face
  does not step six levels at once); the delta's `required` coords are queued. The first update queues
  every unloaded slot (startup generates nothing synchronously).
- Order: *ring* (distance from the camera to the chunk box in units of the
  level's chunk size), then level (finer first), then distance. Every level
  fills outwards at the same chunk rate, so coarse levels cover the
  horizon first per metre, and the coarse chunk under a region is
  requested before the fine chunks inside it (the tracer's fallback over
  unloaded chunks, §5, then has data) everywhere except within one chunk
  edge of the camera (ring 0 of both levels), where the level tie-break
  puts the finer chunk first; ring 0 of every level goes out in the same
  update, so the difference does not show. The queue is a bit per window
  slot and is re-keyed only when something was added (a window moved), at
  the cost of one distance bound per level: pops walk each window ring by
  ring from that bound and sort one (ring, level) group at a time,
  allocation free.
- Workers: a `Priority::Terrain` lane of the engine's work pool (§3.1; the back tier, `cores - 2` threads at lower priority): requests start in the
  order submitted, nearest first, at most `StreamerConfig::worker_threads`
  at once (0: every back tier thread), below the water's step and above
  background jobs; submitting allocates nothing once the lane's queue
  has grown (the pool spawns one small rayon job per worker that starts
  taking requests, not one per request; while the water's step runs on
  the tier terrain keeps one worker, its floor, and the rest help it). One `ChunkBuilder` per lane worker, kept between requests;
  packed chunks boxed and recycled through a free list
  (`lithium_gen::generate_packed_into`). Results return through a
  `sync_channel` sized to the in-flight cap, so workers never block. A
  request whose chunk left its window before generation started is
  skipped (windows are published as atomics); the main thread
  re-validates every result (in window, slot still `UNLOADED`). The
  same chunk gives the same bytes whatever thread generates it and in
  whatever order, so the pool's scheduling never changes the world.
- In-flight cap 256 outstanding requests (generating or waiting). It also
  caps throughput at 256 chunks per frame.
- Insert budget: 32 *mixed* chunks per frame (they allocate bricks);
  empty and uniform chunks only write a table slot and have their own cap
  of 1024. Leftovers stay queued.
- Pool exhaustion (a pool set too small: the presets' hold their
  windows' worst case, §4.5): a nearer chunk evicts farther ones for
  room; a chunk nothing farther makes room for stays `UNLOADED`, goes
  back to the queue and marks the pool full, and nothing as far as it is
  asked for until room appears or the camera's chunk changes (logged at
  most once per second). `Streamer::drain` (offscreen) stops there.
- `Pool` reserves its capacity up front, so the brick `Vec` never grows on
  the main thread. Its free
  list returns the lowest index first, so a frame's allocations cluster and
  upload in fewer runs.
- Edits: `World::apply_edit_propagated(&Edit)` applies at level 0 and
  rebuilds the coarser levels above it (any-rule, brick-granular, see §4.5). Coarse bricks whose fine chunk is unloaded are not
  rebuilt.
  Edited chunks are kept in `World::edited` when they leave a
  window (§4.5, "Edits"). A
  stored level 0 chunk is generated on a worker like any chunk and its
  delta patched on at insertion (`World::restore_stored_with`), and a
  coarse chunk over edited level 0 chunks carries a `CoarseDerive`
  snapshot the worker derives after generating (a stale fingerprint at
  insertion resubmits it, at most 3 times; `World::insert_derived`).
  A chunk's frozen simulation record rides in its stored delta
  (`ChunkDelta::sim`) and the restore hands it back to the edited store's
  frozen map, where the simulation thaws it where it stopped.

## 9. Application (`lithium-app`)

- winit 0.30 `ApplicationHandler` (`app/mod.rs`, input in
  `app/input.rs`), one window, `wgpu` surface
  with `PresentMode::AutoNoVsync` default and a toggle (`F2`); the window,
  surface, egui glue and F12 screenshots live in `gfx.rs`. Five swapchain
  images (frame latency 4) leave the compositor spares to hold, so its
  own stalls do not block the acquire. Each frame waits for the frame
  three back before acquiring (`Renderer::wait_for_frame`, `FRAMES_AHEAD`),
  which bounds how far the CPU runs ahead of the GPU.
- Input is named actions (`actions.rs`): a
  default binding table maps keys, mouse buttons, wheel directions and
  mouse motion (with the modifiers a chord needs) to actions, and the app
  does actions, never raw keys, so rebinding, gamepad and touch plug in
  without touching `App` ([systems/gui.md](docs/systems/gui.md#actions-and-bindings)).
  Tools are hotbar items; Q is the held item's options (held: a radial
  menu, tapped: the next one); Esc is the pause action. The settings'
  Controls tab rebinds the table, kept per machine in `prefs.toml`.
- Menus (`menu/`, [systems/gui.md](docs/systems/gui.md#menus)):
  a title screen at launch (skipped by every automation flag and
  `--no-title`), the pause menu, settings (video, audio, camera,
  controls), the world's time, a new world made in place
  (`new_world.rs`), save slots and dev toggles, drawn with egui in the
  content pack's `ui.toml` theme. They return actions the app does
  through its usual paths, and the world waits while one is open.
- Player: fly camera (WASD, Space/Ctrl, Shift sprint, mouse look with cursor
  grab on click, Esc opens the pause menu and releases it). The scripted `--fly` velocity keeps the
  camera at least 2 m above the generator's height field
  (`Scene::fly`; trees are not avoided). Walking is the default interactive mode; F switches to flying (Space opens the glider while falling), `--flying` starts flying.
  The player is an entity (`docs/systems/characters.md` §4): spawned by
  command from the pack's `player.toml`, moved at the physics step by its
  controller (`lithium_entity::Walker`) from its input, a
  `lithium.player_input` command sent when the keys or the look change, so
  recordings replay the walk. The walker: a 0.6 x 1.8 m box (eye at
  1.62 m), gravity 20 m/s^2, jump 6.5 m/s, moved by
  `lithium_core::sweep::sweep_aabb`: one axis at a time, sweeping the
  voxel layers its leading face enters (level 0 voxels that are not air,
  foliage or liquid, plus object voxels covering cell centres); a blocked
  horizontal move on the ground retries up to 8 voxels (0.5 m) higher.
  Swimming in liquids (Space rises, Ctrl dives), flight through
  everything. The app places the camera from the entity: interpolated
  between steps, at the feet plus 1.62 m, the height eased over steps up
  and down while walking on the ground with a 0.1 s time constant
  (Settings > Camera "step smoothing"; at most one step behind). Objects
  that stop the player are pushed with an impulse capped at 2000 N times
  the step (`World::apply_impulse`, inside the step). Walking pauses while
  a level 0 chunk the move touches is unloaded.
- Editing (`brush.rs`, `editing.rs`): each frame a CPU pick
  (`World::raycast`, 64 m) through the crosshair. Left click removes, right
  click places (brush centred one voxel out along the hit normal); holding
  paints a dab every 50 ms once the brush moved a quarter radius.
  Alt+wheel: radius 0.1-8 m in x1.2 steps (plain wheel and `1..9` select
  hotbar slots); `Q` cycles brush shapes (sphere, box, cylinder, flatten);
  `Ctrl+Z`/`Ctrl+Y` undo/redo. The brush preview is an outline drawn with
  egui's painter (circle on the surface, box edges, cylinder end circles
  projected with the camera's view-projection) rather than a composite-shader
  overlay. Vsync toggles with `F2`.
- Break tool (`brush.rs` `BreakSettings`, `editing.rs`, `destroying.rs`;
  §4.9): a break item on the hotbar (pickaxe, shovel, axe) turns it on with
  its preset, Alt+wheel sets the force, left click breaks once per click.
  Events run on the work pool and apply through the undo history. The
  Editing window includes a break section (preset, force, reach, last
  event's counts and times, pending events) and the preview draws a reach
  circle and a pulsing ring on pending events.
- The in-game GUI (`hud/`, [docs/systems/gui.md](docs/systems/gui.md)): a hotbar of the content pack's items (`items.toml`;
  1-9 and the wheel; the held item decides the mouse: left digs or
  breaks, right is the item's use), a top line (time, walking,
  biome) with status toasts, a performance overlay (F6) and an inventory
  (E: every item by category, drag and drop, the brush row, buttons to
  the A/B panel and both overlays; the mouse is free while it is open).
  Painted with egui into the presented frame only, never into an
  offscreen frame; the hotbar is kept per pack in `hud.toml` beside the
  settings file.
- egui debug overlay (`F1` toggles, hidden at start,
  `--overlay` shows it; `overlay.rs`, `overlay/lighting.rs`,
  `overlay/plot.rs`, `edit_overlay.rs`): fps with the worst
  interval of the last 240 frames, CPU time per stage (update, streaming,
  upload, encode, overlay, present, plus the swapchain wait; `profile.rs`), GPU time per pass, a 240-frame plot of frame interval,
  CPU and GPU time with 120 and 60 fps guides; output and traced size;
  brick and chunk pool usage; streaming queue / in flight / ready, inserts
  and evictions last frame, per-level loaded counts; upload bytes and
  write calls; debug view selector, resolution scale, one LOD distance
  bias slider (`RenderSettings::lod_bias`), vsync, crosshair and the beam pre-pass. A
  collapsible "Sky and time" section (the world's hour and
  day length through commands, a fixed sun, moon, stars, exposure floor)
  and a "Lighting" section: sun radius and
  intensity, exposure, sky intensity, colour variation, GI on/off, GI
  rays, pixels per bounce ray (1/2/4), GI ray length, denoise
  on/off, temporal alpha floor, à-trous iterations and a history reset
  button. The "Editing" window: pick info, brush
  shape/radius/flatten, material swatches, undo depth, last edit cost,
  edited chunk counts, save/load buttons. The seed is `--seed` (random per
  interactive session without it, logged and shown on the overlay's world
  line; the reference seed offscreen), and a save carries its own.
- Generator tools: `--gen-preview PATH` writes the height and
  biome maps from above without a GPU (`gen_preview.rs`);
  `lithium gen-stats --at X,Z` measures the brick pool a view elsewhere
  needs, `--stages` the time per generator stage.
- Dynamic objects (`objects.rs`, `carry.rs`): the objects item cuts the
  brush region at the crosshair into an object (`EditHistory::cut`, so
  `Ctrl+Z` puts it back), picks up, carries, throws and drops objects.
  Brush edits skip picks on objects (editing objects is out of scope; the
  pick reports them). `Scene::physics` runs every frame inside the update
  stage; the overlay shows objects, awake, traced, physics ms and steps.
  Offscreen `--demo objects=N` cuts N half balls of 1-2 m out of the
  terrain 4-14 m ahead, tosses them up, simulates 3 s and renders the
  frozen result.
- Tick simulation (`sim.rs`): `Scene::build` installs a
  `lithium_sim::Simulation` into the session unless `--no-sim`
  (`--sim-tps`, `--sim-threads`); `App::frame` runs `Session::update`
  between streaming and the upload, the camera is the anchor
  (`Scene::note_anchor`), and the overlay shows awake bricks,
  pending entries, ticks this frame and their ms (a `sim` CPU stage in
  the profile and `--bench`: the frame's wait for the world). The
  world's steps run on the simulation thread (§4.5):
  `Scene::build` starts the engine's pool (`sim::start_work_pool`,
  sized by `--sim-threads`) and `app::run` the
  thread (`Host::start`). `App::frame` acquires the swapchain image
  first (the acquire blocks about a frame time where presents are
  synchronised, and the world must not be held through it), takes the
  world, does its work on it, and lends it back at its end; a paused
  world and one a settings reload waits for stay home. A frame that
  finds a long step running is **held**: it draws without the world
  (`Renderer::render_held`: the GPU mirror, the world's inputs of the
  last frame with it, the palette kept at the hand-off), draws the last
  GUI again (`gfx::repaint_egui`), leaves streaming, picks, sound and
  the wind alone, follows the player's published position
  (`PlayerView::follow_held`), and keeps the actions that come
  (`app/input.rs` `Waiting`; the movement keys and the look act at
  once) for the next frame with the world. The windowed `--bench`
  counts held frames, the ticks' milliseconds and how late steps
  started (`--bench-frames` columns `held`, `tick`, `step late`).
- Save/load (`lithium_core::save`, §4.5): the save file holds only the
  edited level 0 chunks (live and stored) as their deltas from the
  generator's chunks plus generator seed and camera, in a versioned
  little-endian format (magic, version, voxels per metre, level dims, then
  per chunk its touched mask and touched bricks; objects, clock, names and
  simulation records follow), rather than a full dump of the pools. The
  generator is deterministic, so this is the complete state, and a save
  stays small. Loading
  fills the edited store of an unloaded world and the streamer restores
  those chunks (generate, then patch) as the windows reach them; loading
  also resets the temporal lighting history (`Renderer::reset_history`),
  since the world is replaced and the camera may jump. `F5`/`F9` save/load
  `saves/world.lith`; CLI `--load`, `--save`, and offscreen `--edits`,
  `--edits-from CAM`, `--edit-bench N`.
- Sound (`audio.rs`, `audio_offline.rs`; `docs/systems/audio.md`):
  the app owns an `AudioEngine` built from the content pack's
  `sounds.toml`, opened on the audio device (`playback` feature; a missing
  device is a warning and the null output), updated once per frame right
  after `Session::update` with the camera as listener and the walker's
  feet for footsteps. `M` mutes. `--no-audio` runs without it; offscreen
  frames run it on the null output; `--audio-render PATH` and
  `--audio-report` run the scene on a fixed clock without a GPU (capture
  output, WAV). Volumes, the event voice budget, the panning strength and
  the acoustics rate and threads are machine settings (`[audio]`).

### 9.1 Multiplayer (`lithium-net`)

Design authority: `docs/systems/networking.md` and its maths page.
In one paragraph: a server (the app with `--host`, or
the `lithium-server` binary around `lithium_net::HeadlessWorld`) owns the
authoritative world, validates client requests with a `CommandPolicy`,
applies them through the command path and broadcasts the world's
command log in order; clients run a replay session
(`Session::replay`, fed by `Session::push_replay`) that may not start a
step at or past the server's frontier (`Session::step_limit`), so the
simulation, physics and players run on every machine from the same
commands. Every 120 steps a checkpoint (the instant before a step runs,
every command stamped with it applied) is where join snapshots (a save in
memory, `World::save_to_bytes`), chunk-hash comparisons
(`World::changed_chunks`, `World::chunk_hash`) and repairs
(`World::repair_chunk`) happen on every machine at the same point. The
local player is predicted from the confirmed state without writing the
world; remote players are drawn as particle boxes (presentation only).
Off by default: single player opens no socket, the change set stays
disabled and the step limit is `None`.

## 10. Extension points (keep these clean)

Content is structured around a **content pack** first
(`lithium-content`: `pack.toml`, `materials.toml`, `generator.toml`,
`rules.toml`, `tools.toml`; `--content DIR`) and a Rust
API second; everything a world's state depends on (materials, custom
commands, stage kinds, rules) is registered under a stable name before
the first step (`World::close_registration` runs at the first
`Session::step`) and recorded in saves and recordings (pack identity,
`GeneratorPipeline::stable_hash`, registry versions and name tables).
Every crate has a `prelude` with its game-facing API; pools, brick and
chunk references and `ObjectId` slots are engine internals the game API
does not expose (objects are named by serial). The guide with a
walkthrough is `docs/systems/extending.md`; `examples/mod-sample` uses
every point below that a mod needs.

- Generator pipeline (§8): `GeneratorPipeline` of
  `GeneratorStage`s (`bounds`, `features`, `columns`, `fill` over a
  shared `StageCx`), one `serde` parameter struct per built-in stage,
  `generator.toml`, `GeneratorRegistry` for game stage kinds,
  `insert_after` for Rust stages, `check_materials` against a pack.
- `ChunkGenerator` trait: swap the whole generator, load a model, or import
  external voxel worlds. Whatever generates must stay a pure, bit-exact
  function of the seed, level and chunk coordinate: edited chunks are
  kept and saved as deltas from its chunks and regenerated on restore
  through `ChunkBase` (`World::set_chunk_base`;
  `lithium_gen::GeneratedBase` wraps a `ChunkGenerator`), and a save
  loads only on the same generator version, pipeline hash and pack.
- Where the simulation runs: the loaded level 0 window, widened past the
  drawn cube by `WorldConfig::sim_margin`; the edited store's cap
  (`edited_store_cap_bytes`) is a per-machine memory setting.
- `AttributeLayer<T>` / `World::attributes`: per-voxel data without
  touching the base format, keyed by brick coordinate, read on the GPU
  with `attr_lookup`.
- `Edit` enum: new brush shapes. Designed models are placed as patterns
  through `Place` or spawned as objects from voxels (`SpawnShape::Voxels`).
- Material registry (§4.6): `MaterialRegistry::register(name,
  GpuMaterial, MaterialPhysics)`, and content packs
  (`crates/lithium-content/pack/materials.toml`, `MaterialRegistry::from_toml`,
  `--content DIR`).
- Destruction (§4.9): `ToolRegistry` presets as data;
  `CommandKind::Destroy` from any gameplay system (with reserved debris
  serials); `DestroyJob::run` on any thread; `DestroyReport` and
  `DestroyPlan::debris` for sounds, particles and drops;
  `World::object_from_voxels` for any voxel set; the load limits
  (`cantilever_pieces`, `span_pieces`) for what players build.
- Generator parameters:
  every generated feature is a stage whose parameters are a `serde`
  struct in `TerrainConfig`'s stage list and part of the pipeline hash;
  new features are new stages, never constants.
- `CommandKind` (§4.5 "Commands"): an engine kind of world
  change is a variant with integer fields and stable names, applied by
  `World::apply_command`; logs, replays and the network carry it.
  A game's kind is `CommandKind::Custom` through a `CommandHandler`
  registered in `World::commands`, recorded with the
  handler's name.
- Console commands (`docs/systems/console.md`):
  `lithium_core::console::Console<C>`, a registry of typed `/name args`
  forms over a client context with a parser, help and tab completion;
  the engine's `/time`, `/weather` and `/fill` over `ConsoleWorld`, the reference
  client's own and a game's (`lithium_app::Game::console`). A handler
  changes the world only by issuing world commands, so the typed line is
  never recorded and console use replays like any input.
- Tools and gusts: `ToolRegistry` and `GustRegistry`
  from `tools.toml`; client-side data, since the commands they build
  carry their integers.
- Placement patterns: `Pattern` implementations in
  `World::patterns` (a `PatternRegistry`, closed with the materials,
  names in saves and recordings), the engine's masonry, stone, plank and
  pane families from the pack's `patterns.toml`; a pattern only
  classifies local points, core rotates (integer trigonometry) and
  writes. `CommandOutcome::Placed`'s `MaterialUse` and
  `World::place_preview` are the hook a survival mode reads; see
  `docs/systems/building.md`.
- `Session`: the one step loop (clock, physics, the authority
  turning proposals into commands); `Session::ticks` holds the per-tick
  `TickSystem` (the simulation).
- Tick rules (`lithium-sim`): `Rule` implementations in a
  `RuleRegistry` (stable ids and names; games from 1000), built-in rules
  chosen by name and data transform rules from `rules.toml` (`RulesFile`, `Simulation::with_rules`), `GrowthSource`
  for what grows (the grass blades, and the rivers' drawn flow and the
  ground water the water reads), the `Flammability` table; see
  `docs/systems/extending.md`.
- Water: the flowing liquid and its look are material data;
  `WaterParams` in `SimConfig::water`; no placed sources (a tap is a command each tick);
  `ExternalForces` (wind drag and water by default) for anything that
  pushes objects; see `docs/systems/water.md`.
- Trace backend (§5 "Trace backends"): `trace.wgsl`
  and its backend file are the only files that know the structure.
  Passes call `trace(origin, dir, t_min, t_max, min_level)` and read the
  returned `Hit`; a backend is a WGSL file defining `trace_world` (plus
  its own group 0 bindings) loaded in place of `trace_backend.wgsl` by a
  `passes::TraceBackend` source variant, with its world layout and bind
  group (`accel::Accel` for ray queries), chosen per pipeline at startup
  (`GpuContext::trace_backends`).
- Dynamic objects (§4.8): an object is one chunk's
  brick table plus a transform; the tracer gains a per-object loop after
  the world trace. Object-object contacts use the same surface samples
  against the other objects' grids. Objects larger than 4 m are
  a grid of up to 4³ chunks per object; objects cannot be edited with the
  brush (the pick reports them). `PhysicsSettings` (warm starting,
  sleep, stamping, fall limit) is the tuning surface.
- Physics: `World::sample_solid`, `raycast`, `sweep::sweep_aabb` (box
  against voxels and objects, step-up, contacts) and
  `World::apply_impulse(serial, ..)` all live in core and are what a physics layer,
  a player or an NPC controller builds on (`object::physics` samples
  level 0 voxels directly).
- Wind: `World::wind` (`WindSettings`, a session setting saves
  keep by name, started from the pack's `wind.toml`, `WindPack`, with a
  slow integer cycle of strength and direction, `WindCycle`;
  `WindField::sample`/`at`/`now` for any consumer), the sea it raises
  (`World::sea`, `SeaSettings`: the pack's `wind.toml` `[sea]`, saved
  by name, changed by `SetSea`; `lithium_core::sea::Sea` evaluates it
  for the simulation and the renderer draws the same sea), emitters
  (`lithium_sim::wind::Emitters`), and wind drag
  (`object::drag::object_wind_drag`), applied to awake objects through
  the physics' `ExternalForces` hook (`object::physics::forces`).
- Sound (`lithium-audio`, presentation only): `sounds.toml`
  (`SoundTable`: per material absorption, transmission and event sounds;
  ambience categories; rule, tool and named event sounds; samples only
  with a CC0 or CC BY entry in `sounds/LICENSES.toml`);
  `AmbienceRegistry` and `AmbienceLayer` (categories and their drivers,
  game ids from 1000); `VoiceRegistry` (procedural voices) and
  `SampleBank`; `Acoustics` (the ray estimator); `AudioBackend` (the output: kira device, null, capture,
  or a game's FMOD/Wwise); `SoundEvent::Custom` with `AudioEngine::emit`.
  Core's side is `World::observe` (`lithium_core::observe::Observer`):
  a presentation-only, capped record of brick changes, applied commands
  (with a destroy's broken materials and an edit's prior material) and
  physics impacts, never saved or hashed, which any presentation system
  may read.

## 11. Performance targets

Targets for mid-range desktop GPUs at 1920x1080 on the default world:

| Metric | Target |
|---|---|
| Beam + primary pass | < 2.0 ms |
| Lighting pass (sun + GI + light pages) | < 4.0 ms |
| Denoise (temporal + à-trous) | < 1.5 ms |
| Total frame | < 8 ms (120+ fps) |
| Brick upload after a radius-2 m sphere edit | < 1 frame |
| Chunk generation (LOD 0, mixed) | < 4 ms per chunk per core |

Key architectural optimisations that keep the frame within budget:

- **Beam pre-pass & exact skips**: the 8×8 tile cone march cuts primary
  DDA iterations while keeping output bit-identical; tight brick boxes
  accelerate secondary lighting rays and Chebyshev empty-chunk jumps
  accelerate primary rays.
- **Compacted shader variants**: shader modules compile without forced
  loop counters where safe (`shader::LOOP_BOUNDED_ENTRIES`); lighting and
  fog run lean opaque variants and defer pixels/froxels that cross
  translucent media to compacted `TRACE_TRANSLUCENT` dispatches; sparse
  sun-ray workgroups compact into `main_sun`; object tracing and moving
  water stay behind `TRACE_OBJECTS` and `WATER_VOXELS` pipeline overrides
  so scenes without them pay zero register overhead.
- **Cache-first light pages**: per-voxel-face sky visibility and emitter
  lighting bake once into light pages (`cache_update`, tracing two rays on
  two threads) and park in RAM when chunks leave the view, leaving live
  bounce rays to carry only sunlight.
- **Fixed-size GPU mirror**: brick and chunk pools allocate once at
  startup for the configured view and simulation distances, eliminating
  runtime buffer reallocations and copy hitches.
- **Dedicated simulation thread & shared work pool**: the 120 Hz step loop
  runs on its own thread (`Host`), while heavy parallel loops (terrain,
  water steps, physics, destroy plans) fan out across the prioritized
  two-tier work pool (`lithium_core::work`).

Targets are verified with the in-game performance overlay (`F6`) and
`lithium --offscreen --size 1920x1080 --frames 248 --bench` across the
standard benchmark cameras in [docs/WORLD_SEED.md](docs/WORLD_SEED.md).
