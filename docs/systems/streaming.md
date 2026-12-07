# Streaming and generation

Keeps every clipmap level filled with chunks around the camera by generating them on the engine's work pool, inserting them within a per-frame budget, evicting what leaves, and restoring edited chunks instead of regenerating them.

The maths behind this page (priority key, window geometry, budget arithmetic, bounds) is in [streaming-math.md](streaming-math.md).

## Purpose and where it sits

Lithium's world is a stack of clipmap levels (see [world-model.md](world-model.md)). Each level is a cubic window of 31 x 31 x 31 chunks that follows the camera. Nothing in a window exists until something fills it. Streaming is that something: it decides which chunks to make next, makes them off the main thread, and installs them into the [`World`](world-model.md) so the GPU mirror uploads them and the tracer can see them.

It lives in its own crate, `lithium-stream`, so it can be tested headless and reused by tools. It depends only on `lithium-core` (the world) and `lithium-gen` (the generator trait). The app owns one `Streamer` and calls it once per frame (`crates/lithium-app/src/app/mod.rs`, inside `App::frame`).

```
camera position ──> Streamer::update(&mut World, camera)
                      1. recentre windows, evict, stash edited chunks
                      2. collect finished chunks from the workers
                      3. insert within the frame budget (or restore edits)
                      4. submit the most urgent missing chunks
                                     │
                      work pool's    <┘  ChunkGenerator::generate(lod, coord)
                      terrain lane  ──>  bounded channel ──> step 2 next frame
                      (back tier, cores - 2, nearest first)
```

The four steps are `Streamer::update` (`crates/lithium-stream/src/streamer.rs`); the insert step is in `streamer/insert.rs`.

## Data flow, step by step

### 1. Windows and recentre events

Every frame each level is re-centred on the camera's chunk at that level (`World::recenter_staggered`, `crates/lithium-core/src/world.rs`). A level only moves when the camera crosses one of its chunk boundaries, so level 0 (4 m chunks) moves most often and level 3 (32 m chunks) rarely. A camera crossing a coarse chunk face crosses every finer one too; level 0 steps at once, the coarser levels at most two a frame, longest waiting first (avoiding a single frame paying table uploads for five or six levels at once), so the coarsest is a frame or two late, off centre by that much travel. Rendered frames at such a step match the unstaggered ones but for a far detail that streams in two frames later. When a window moves:

- edited level 0 chunks that will leave are stashed as their deltas first, and edited coarse chunks are dropped, to be derived again when they load (`World::stash_leaving`, `crates/lithium-core/src/edited/stash.rs`);
- the slots that left are reset to `UNLOADED` and their pool refs returned (`Level::recenter_into`, `crates/lithium-core/src/level.rs`); it walks only the slabs that left and entered, in the order a scan of both windows would report them (avoiding 29,791 containment tests per moving level in the 31-wide cubes);
- the bricks and chunks behind those refs are freed and the slots marked dirty for the GPU (`World::move_window`, `world.rs`);
- the coordinates that entered the window are returned as `required`, and the streamer queues them.

Because the level table is toroidally addressed, moving a window never shifts memory: only the slab that left is touched. Eviction therefore happens at the start of the update, before anything new is inserted (test `a_window_move_evicts_before_anything_new_is_inserted`, `tests/streaming.rs`).

The very first update, and any update after `Streamer::invalidate`, scans every unloaded slot of every window instead (`Streamer::scan`, `streamer.rs`). Nothing is generated synchronously at startup.

### 2. The request queue and its ordering

Required chunks go into a `RequestQueue` (`crates/lithium-stream/src/requests.rs`): one bit per window slot of each level, so it never holds a stale or duplicate entry. A push outside the window is ignored; the chunk is required again when it re-enters. The queue pops in key order (below) for the *key camera*, the camera of the last frame in which anything was pushed (a window moved, or a cancelled, failed or evicted chunk came back), and builds that order on demand: a pop walks the windows ring by ring outwards from a lower bound on each level's nearest request, visiting only the rows and x spans near the ring's shell and skipping rows with nothing requested (`requests/shell.rs`), and sorts one (ring, level) group at a time. A re-key therefore costs a bound per level instead of a key per entry: the walk's progress, the current group and the pushes since give a lower bound on every remaining request's distance from the old key camera, and the camera's move can lower a distance by no more than its length ([streaming-math.md](streaming-math.md#13-when-the-queue-is-re-keyed-and-the-ring-walk)). This avoids re-keying and sorting tens of thousands of entries on every push frame; requests with equal keys break ties deterministically by level and then z, y, x. Popped requests are still re-checked (in the window, slot `UNLOADED`, not pending).

The order is: **ring, then level (finer first), then exact distance**. A chunk's ring is its distance from the camera measured in its own level's chunk size. The consequences are the reason for the design:

- Every level fills outwards at the same pace *in chunks*. A level 3 chunk covers 512 times the volume of a level 0 chunk, so the coarse levels cover the horizon first and the distance fills in quickly.
- Away from the camera's own chunk, the coarse chunk over a region is requested before the finer chunks inside it. The tracer's coarser-level fallback (below) then has data to show while the fine level streams.

The key packs these three criteria into one 64-bit integer, so ordering is a plain integer comparison ([streaming-math.md](streaming-math.md#1-the-priority-key)).

### 3. Workers, cancellation and the bounded channel

Submitted chunks run on the engine's work pool (`lithium_core::work`, ARCHITECTURE §3.1): a lane of `Priority::Terrain` requests on its back tier, `cores - 2` threads below the main thread's OS priority (`SCHED_IDLE` on Linux, QoS utility on macOS), leaving a core for the main thread and one for the driver. At most `StreamerConfig::worker_threads` chunks generate at once (0: every back tier thread; `Streamer::set_worker_threads` changes it live on Apply). Requests start in the order submitted, which is the queue's nearest-first order; within the tier the water's step between ticks starts before them and background jobs (destroy plans, sample decoding) after them, except that a background job waiting while terrain runs takes one worker (its floor), so a long flight's streaming cannot starve it. The world's steps and the tick run on the front tier and never wait for a chunk. Submitting allocates nothing once the lane's queue has grown to the in-flight cap (the pool spawns one small job per worker that starts taking chunks, not one per chunk). While the water's step runs on the tier, or the tick waits on it, terrain keeps one worker (its floor) and the others stand aside after their chunk to help it, then take chunks again when it ends. Each lane worker keeps one 256 KB `ChunkBuilder` between requests (`Scratch`, `crates/lithium-stream/src/workers.rs`). Packed results are boxed and the boxes are recycled through a free list, so steady-state streaming does not allocate brick vectors. Dropping the streamer drops the requests that have not started; the ones running end on their own and their results are dropped. A chunk's bytes depend only on its coordinates and the generator, so the pool's scheduling (which worker, in which order, at what priority) never changes the world.

A window never changes size, and the level count never changes, while a world runs: applying a new view or simulation distance rebuilds the world at the new size and starts a new streamer for it (`World::resize`, `Scene::resize_world`; [settings.md](settings.md)).

Requests go to the lane and come back through a bounded channel (`workers.rs`). A request first checks whether its chunk is still inside its level's window. The window origins are published to the workers as atomics after every move (`Workers::publish_windows`, `workers.rs`). A chunk that left is reported `Cancelled` without being generated. The main thread re-validates every result anyway (in window, slot still `UNLOADED`), so a stale read of the atomics can only waste one generation, never corrupt the world.

Results come back through a `sync_channel` whose capacity equals the in-flight cap (`workers.rs`). Since the streamer never has more requests outstanding than that, a worker's send never blocks, and the main thread only ever polls (`try_recv`). The main thread never waits for a worker.

The world is owned by the main thread and has no lock. Only `World::insert_packed` (brick allocation and installation) needs `&mut World`; everything else, including packing the 64^3 voxels into bricks, happens on the worker (`lithium_gen::generate_packed_into`, `crates/lithium-gen/src/lib.rs`).

### 4. Per-frame insert budgets

Inserting a *mixed* chunk allocates bricks in the pool and marks them for upload. That is the main-thread cost, so it is budgeted: at most 32 mixed chunks per update (`max_inserts_per_frame`). Empty and uniform chunks only write one table slot, so they have their own generous cap of 1024 (`max_trivial_inserts_per_frame`). Chunks over budget wait in the ready list for the next frame (`Streamer::insert_ready`, `streamer.rs`). The kind is what the chunk packs to, reported by `generate_packed_into`, not what the generator claimed (a generator may return `Mixed` for a box that packs trivially); a restore is budgeted by its stored copy's kind.

With 31-wide cubes, a full frame of 32 mixed inserts touches ~2.7k bricks (p50; up to 4.6k) alongside ~350 trivial inserts. With the brick pool pre-committed and the free list a bit set (section 4a), that costs 0.30 ms p50 (p99 0.42-0.50 ms) in a 50 m/s flight, with overall streaming p99 at 0.67 ms.

The in-flight cap (512) bounds generated-but-not-inserted memory and the work wasted when the camera turns away. Because submission happens once per update, it is also a throughput cap per frame: 31-wide cubes need about 23.7k chunks/s at 50 m/s with six levels (961-chunk slabs, most of them empty or uniform), which 512 in flight sustains at 60 fps (`StreamerConfig::max_in_flight`).

**Ray-query structures** (only with `--trace-backend rq`):
every chunk the streamer inserts or evicts, and every slab a window move
brings in, changes a cell of the acceleration structures
(`lithium_render::accel`): its BLAS is rebuilt and the TLAS too, on the
GPU at the start of the frame. The build budget is `--rq-build-budget`
cells per frame (default 64) or an eighth of the backlog, whichever is
larger, so a backlog drains within about eight frames. In the 50 m/s
flight (`--fly 0,0,-50 --frames 600 --bench`) that is 350 cells per frame
on average (p99 707) with about 2,400 waiting, 0.34 ms of GPU builds
(`accel` row), 0.65 ms of CPU gathering (`rq update`) and 3 ms of wgpu
encoding. Until its cell is rebuilt a chunk that just loaded
traces as unloaded (the coarser level stands in), as it does while its
upload waits.

### 4a. Where the main-thread time goes

The streamer's own per-frame work is small; what a fast flight pays for on
the main thread is what the inserts start downstream:

- **Brick material summaries.** The worker that packs a mixed chunk also
  records, per brick, its distinct non-air materials (`BrickMaterials`, up
  to seven ids, or `UNKNOWN`; `PackedChunk::materials`). `World::insert_packed`
  stores them beside the bricks (`BrickPool`), and the GPU mirror's
  translucent census, sway class and light list read the ids instead of
  rescanning 512 voxels per uploaded brick. Any later write through
  `BrickPool::get_mut` marks the slot `UNKNOWN`, and the readers fall back
  to the scan there, so a summary is never stale.
- **Upload time budget.** Besides its byte budget the upload has a time
  budget (`GpuWorld::budget_ms`, machine setting
  `streaming.upload_budget_ms`, 4 ms by default, 0 for none): once it is
  spent, the remaining brick and chunk runs wait for the next frame, at
  least one run being written per frame. Pending chunks stay masked as
  `UNLOADED` in the tables, so a deferred chunk shows the coarser
  level, never a hole.
- **Table uploads.** Every insert dirties a level table slot,
  so in a flight every level's GPU table changes every frame. A table
  whose window did not move and that masks nothing is patched: only its
  dirty slots are recomputed, plus, when the set of `EMPTY` cells changed
  and the chunk distance field had to be recomputed (only the occupancy
  rows holding a dirty slot are reread), the cells whose distance changed
  (the old and new fields compared 16 cells at a time, since a streamed
  air chunk changes a few distances, not the whole table); the census and
  the sway bookkeeping see only the changed cells, and only the changed
  span of slots is written. A moved or masked table is built whole.
  `patched_tables_match_whole_uploads` checks a patched table,
  its top row, translucent census and sway copy against a whole upload
  of the same world.
- **Sway bookkeeping writes.** Adjacent foliage-sway rest-index slots share
  a single `write_buffer` call (run gap 1, still exact), and long queues
  are sorted through a bit set. Rest-index runs also bridge up to 256
  slots that hold no rest copy (the GPU's `pack` writes only slots with
  one, freezing them, so slots without one keep what the CPU last wrote),
  and chunk-indexed writes bridge up to 32 chunks, which cuts total flush
  write time over a 20 s flight from ~190 ms to ~53 ms.
- **Worker priority.** The workers run on the work pool's back tier
  (`PoolConfig::lower_back`) below the main thread: at `SCHED_IDLE` on
  Linux (falling back to nice +10 where refused), so a waking main or
  front thread takes the core immediately, and at QoS utility on macOS.
  At normal priority, busy terrain workers contend with the main
  thread: in a 50 m/s flight they stretched frame CPU times by up to 3x.
- **Sway signature resets.** A changed window cell resets the
  signatures of the bricks beside its sway bricks in the cells around
  (a walk of its 36 border columns, about 0.3 µs). A moved window's new
  cells, about 2,600 a step in a 50 m/s flight, mostly hold no sway
  brick, so cells without one are dropped before the walk. That costs 0.02
  ms/frame (mean) against 0.84 for walking every cell, and the total sway
  flush is about 0.3 ms.
- **Inserts themselves.** The brick pool's memory is committed while the
  scene loads (`World::commit_brick_pool`), so streaming takes no
  first-touch page faults (which double the per-brick copy cost on rising
  high-water marks). The app also queries the generator for the surface at
  the camera while loading, so river and lake cells are built before
  frame 0. The free list is a bit set, inserts check room once and
  allocate in brick order, and empty or uniform chunks write their table
  slot without rescanning the brick table, which leaves just the
  576-byte brick copies (0.06-0.07 µs each).
- **Start-up inserts.** `DirtyTracker` keeps its sets as a bit set plus a
  list (`IndexSet`), so growing to hundreds of thousands of entries during
  `Streamer::drain` does not rehash.

### 5. A full pool

The brick pool has one fixed size, sized for what the level windows hold at worst plus the edit reserve (ARCHITECTURE §4.5, §6.3; `WorldConfig::worst_brick_pool`: 7.0 mixed bricks per brick column at level 0 with its simulation margin, 4.2 at levels 1 to 4 and 2.4 at coarser ones, from dense reference views), so presets do not exhaust the pool on their own windows. The CPU pool commits all of it while the app loads and the GPU mirror allocates the same slots once.

Streaming fills the pool only up to `WorldConfig::streaming_brick_limit`, the ceiling less a reserve (`brick_reserve_permille`, 4 % by default) that edits and the simulation write into, so "edit failed: brick pool full" cannot happen because streaming took the last bricks. When a mixed chunk would cross the limit, the streamer **evicts the farthest loaded chunks** to make room, by the request priority of section 1 (farthest ring first; an edited chunk goes to the edited store as on any eviction), as long as they are farther than the chunk being inserted; the evicted chunks go back to the request queue. Only when nothing farther is loaded does the chunk itself wait: it stays `UNLOADED`, goes back to the queue and marks the pool full from its priority on (`streamer/insert.rs`, `Full`), as it does when an insert fails with `BrickPoolFull` or `ChunkPoolFull`. While the pool is full nothing as far as that chunk is asked for (nearer missing chunks still are, and evict their way in); the mark clears when room appears or the camera's level 0 chunk changes, without any timer or retry list. The warning is logged at most once per second (`log_pool_full`). Thus, with a view larger than the pool, the near world stays loaded and the renderer warns the player to lower view or simulation distance (`MemoryWarning::PoolCeiling`, ARCHITECTURE §6.3). The renderer also guards the edge case where every level's chunk at the camera is unloaded: primary misses draw black rather than sky (`SKY_FLAG_UNKNOWN`, test `the_camera_is_in_unknown_space_until_a_level_loads_its_chunk`; streaming test `a_descent_with_a_full_pool_keeps_the_camera_in_loaded_chunks`). Nothing leaks (tests `a_full_pool_stops_streaming_and_never_leaks` and `a_full_pool_evicts_the_farthest_chunks_for_nearer_ones` in `tests/streaming.rs`; `StreamerStats::evicted_for_room_total` counts the evictions).

### 6. Edited chunks: stored on eviction, restored instead of generated

The generator is deterministic, so anything evicted can be made again, except chunks the world changed. `World::edited` remembers every `(level, coord)` that differs from the generator: level 0 chunks written by an edit, the simulation or physics, and coarse chunks rebuilt by edit propagation ([editing.md](editing.md)). When such a level 0 chunk leaves its window it is stashed into an in-memory store before it is freed; a coarse one is dropped.

A stored level 0 chunk is its delta against the generator's chunk ([editing.md](editing.md)), so **a restore is generate + patch**: the streamer submits it to the workers like any chunk, and at insertion `World::restore_stored_with` overwrites the generated chunk's touched bricks in place and inserts it (the patch on the main thread copies only the touched bricks). The streamer gives the world its generator as the base deltas are stored against (`World::set_chunk_base`, `lithium_gen::GeneratedBase`) on its first update. A restore is budgeted by the stored copy's kind and mixed brick count at insertion (`Streamer::insert_ready`), and at insertion time the stored copy wins over the plain generation result, even one that was already in flight when the chunk was stored, for example after loading a save. Saves persist exactly this set as deltas ([editing.md](editing.md)); after a load with renumbered materials the streamer's update also recomputes the deltas' content hashes on its generator's chunks (`World::resolve_stale_hashes`, a no-op otherwise). Test: `edits_survive_eviction_and_save_load` (`tests/streaming.rs`).

**Coarse chunks are derived, never stored** ([editing.md](editing.md)). A coarse chunk leaving its window is dropped. When one is submitted, `World::coarse_derive` says whether edited level 0 chunks lie under it (`EditedChunks::has_edits_under`, one lookup in a count of edited level 0 chunks per coarse chunk) and, if so, takes a snapshot of what its derivation reads: the deltas of the stored chunks under it, the touched bricks of the live ones encoded the same way, the liquid materials and a fingerprint. The request carries it to the worker, which generates the chunk, the edited level 0 chunks and the intermediate chunks above their changed bricks, and patches the chunk (`CoarseDerive::derive`; the worker keeps the extra chunks in a scratch list). At insertion the fingerprint is taken again (`World::coarse_fingerprint`): if the level 0 chunks under it changed while it was on the worker, or a save was loaded, the chunk goes back on the queue, at most three times, then the last result is inserted anyway (live propagation keeps it current where its finer chunks are loaded; only a simulation writing every tick under a loading coarse chunk could keep it stale). `World::insert_derived` inserts it and rebuilds the bricks above its derived ones in the coarser chunks already loaded, which may have been built without them; the rebuild is skipped when the chunk above still holds its own derivation from the same inputs (`World::derived_rebuilds_skipped` counts them). The snapshot shares the stored deltas instead of copying them and hashes the fingerprint in the same pass, so the main thread's part per chunk is the lookups, the hash and the insert. Counters: `StreamerStats::derived_total`, `derive_stale_total`. Cost: a coarse chunk over n edited level 0 chunks costs about n generations and one per intermediate chunk on a worker ([editing-math.md §4.2](editing-math.md)). Test: `derived_coarse_chunks_do_not_depend_on_stream_order` (`tests/streaming.rs`).

The store counts its bytes (`EditedChunks::stored_bytes`, shown in the editing overlay) and has a soft cap, `WorldConfig::edited_store_cap_bytes` (1 GiB by default, `None` for none). Over the cap, new brush edits fail with `WorldError::EditedStoreFull`; nothing already stored is dropped, because stashing must never lose an edit.

### 7. The coarser-level fallback while streaming

The tracer never shows a hole while a chunk streams in. A run of `UNLOADED` chunks at level L is traced at the next coarser level over the run's span, then the trace drops back to the finest level (`crates/lithium-core/src/raycast/levels.rs`, `World::sample_level`; the same rule in `crates/lithium-render/shaders/trace.wgsl`). The coarsest level treats `UNLOADED` as air ([ARCHITECTURE §8](../../ARCHITECTURE.md#8-streaming-and-generation-lithium-gen-lithium-stream)). Combined with the ring ordering, the horizon fills first and detail sharpens towards the camera. See [traversal.md](traversal.md) for the trace side. The LOD hand-over blend (`--lod-blend`, on by default; [traversal.md §3a](traversal.md#3a-the-hand-over-blend)) dithers each ring's hand-over over the outer quarter of its trace distance, so a level's ring, and a finer ring's chunks arriving, show as a ramp the TAA resolves rather than a step.

## Generation is a pure function

A `ChunkGenerator` (`crates/lithium-gen/src/lib.rs`) fills one chunk of one level. Its output must be a pure function of the seed, the level and the voxel coordinate. That one requirement buys everything above:

- chunks can be made in any order, on any thread, and cancelled at no cost;
- an evicted unedited chunk can be made again, so eviction needs no storage;
- a save holds only the edits, and a fresh process reproduces the rest;
- neighbouring chunks agree at their borders without talking to each other (trees, props and grass blades are placed from global hashed grids and evaluated in a margin around each chunk).

The world generator (`GeneratorPipeline`, built from a pack's `generator.toml`; `crates/lithium-gen/src/pipeline.rs` and `terrain/`) derives a 32-bit seed per feature (each noise field, and placement hashing) from all 64 bits of its seed (`feature_seed`, `terrain/field.rs`), so every seed bit matters; seeds below 2^32 keep their 32-bit seed mapping. Placement hashes are kept apart by per-feature salts, which a compile-time check keeps distinct (`SALTS`, `terrain/mod.rs`). Determinism within one build and platform is tested (`determinism`, `crates/lithium-gen/src/terrain/tests.rs`, plus the border-agreement tests in that file), and so is thread-count independence (1 and 8 workers give identical chunk hashes, `crates/lithium-stream/tests/determinism.rs`). The generator is designed to be bit-exact *across platforms* too: pure-Rust `sin`/`cos`, no `powi` or `mul_add`, a `GENERATOR_VERSION` and `GeneratorPipeline::stable_hash()`, and golden chunk hashes in `crates/lithium-gen/tests/golden.rs` ([world-model.md §16](world-model.md#16-generation-bit-exact-and-versioned)).

The generator also reports whether a chunk is empty, uniform or mixed, so sky and deep-stone chunks cost only a height evaluation. Generation is cheap compared with insertion: about 0.5 ms per mixed level 0 chunk for simple terrain, and 1.0 ms p50 (1.3 ms p99) per mixed surface chunk in the default pack.

## Generator stages

The generator is a **pipeline of stages**: `GeneratorPipeline` holds an ordered list of `GeneratorStage`s and implements `ChunkGenerator`. The default pack's list builds the default world ([generation.md](generation.md)): `relief` (continents, mountains, valleys, plateaus, terraces, crags, canyons, chasms), `strata` (soil, sand, gravel and rock bands, karst), `biomes` (the climate's biomes and the region landforms), `caves` (tunnels, caverns, deep cave floors and lava), `ores`, `grotto` (dripstone, crystals, glowing mushrooms and moss), `collapse` (sinkholes with rubble cones), `flora` (blades, flowers, pebbles, mushrooms), `props` (boulders, outcrops, logs), `trees` (the species table), `formations` (spires, hoodoos, arches), `islands` (floating islands), `water` (seas, lakes and rivers; rivers are a sub-table of this stage because one grid resolves a river together with the lake or sea it runs into) and `structures` (ruins fitted to the ground). Another built-in kind is available to content packs: `scatter` (upright columns of a material on a hashed grid). Each kind has one `serde` parameter struct (`terrain/config.rs`), and the list with its parameters is `TerrainConfig` in code or `generator.toml` in a content pack.

Every chunk runs four phases, each over every stage in list order:

1. **bounds**: stages describe the chunk's vertical extent: the relief stage samples the surface, sinkholes and lake beds lower the minimum, water raises the top, flora says how far above the surface it writes, strata says what fills the deep;
2. **features**: trees and props that reach in from outside the chunk are found and filtered against sinkholes and water;
3. the **fast paths**: a chunk wholly above everything stages write is `Empty`, one wholly inside the deep fill (and not carved) is `Uniform`; otherwise the **columns** phase completes the per-column data (materials, sinkhole floors, water surfaces, the cave field);
4. **fill**: stages write voxels into the cleared builder.

Stages share one per-chunk context (`StageCx`): the noise fields and the parameters of the features other stages avoid (`Terrain`), the column grid, the bounds, and a typed scratch slot per stage. A game changes the world by changing the list: parameters in `generator.toml`, `GeneratorPipeline::insert_after("trees", Arc::new(MyStage))` for a Rust stage, or `GeneratorRegistry::register("my_kind", factory)` so `generator.toml` can name its kind. Built-in stages name their materials in their parameters and resolve them against the pack's table when the pipeline is built; `GeneratorPipeline::check_materials` refuses a pipeline built against one table and used with another (a Rust stage holding ids, say), naming the stage. The point queries the rest of the engine uses (`height_at`, `water_at`, `blade_at`, `trees_in_box`, `river_flows`) go through the same stages, so they answer for whatever list is loaded (and nothing when a stage is absent).

## Design choices and what was rejected

| Choice | Why | Rejected alternative |
|---|---|---|
| Streaming as its own crate | Headless tests with an analytic generator (`tests/streaming.rs`), reusable by tools | A module of `lithium-app` |
| Distance rings in each level's own chunk units | Horizon first, coarse data under every fine request away from the camera | Plain distance order, which fills level 0 entirely before any horizon appears |
| Main thread owns the world, workers only produce `PackedChunk`s | No locks; only the cheap install touches the world | A shared, locked world |
| Separate mixed and trivial insert budgets | Empty and uniform chunks are a table write; mixed chunks allocate and upload | One budget for every chunk kind |
| In-flight cap 512 | Fills the default view quickly and keeps a 50 m/s flight of 31-wide cubes fed at 60 fps; bounds memory and wasted work | 96 (limited flight to ~9.6k chunks/s); 256 (fell behind the chunk demand of a 50 m/s flight) |
| Pool reserved in full up front | Growing the 300 MB brick `Vec` by doubling stalls the main thread up to 125 ms | Growing on demand |
| Edited level 0 chunks kept in memory on eviction, as deltas | The generator cannot reproduce them; a delta is 2.4-24 KB a chunk where a whole chunk is 49-71 KB, and restoring is a generation plus a patch of the touched bricks | Whole chunks (3-25 times the memory); regenerating and replaying edits |
| Coarse chunks over edits derived on the worker | Their content is a function of level 0 alone, whatever was loaded when the edit happened; nothing coarse is stored or saved | Storing edited coarse chunks (content depended on load order, and a whole rebuild left a seam over the chunk) |
| Coarser-level fallback over unloaded chunks | No holes, no pop to sky | Rendering unloaded chunks as air |
| Cubic windows, 31 chunks a side | The level and view distance depend on distance from the camera alone, looking up and down as well as sideways; bricks follow the surface, so the spawn holds 2 % fewer | Flat 32x12x32 boxes, which handed over at 20-24 m x 2^L above and below the camera; 32-wide cubes (+5 % bricks at spawn) |

## Configuration a game would use

`StreamerConfig` (`crates/lithium-stream/src/lib.rs`):

| Field | Default | Effect |
|---|---|---|
| `max_in_flight` | 512 | Outstanding requests (generating or ready); fixed at creation, larger values later are clamped |
| `max_inserts_per_frame` | 32 | Mixed chunks inserted per update |
| `max_trivial_inserts_per_frame` | 1024 | Empty and uniform chunks inserted per update |
| `worker_threads` | 0 | Chunks generated at once at most; 0 means every thread of the work pool's back tier (`available_parallelism - 2`, at least 1) |

`Streamer::stats` returns `StreamerStats` (queued, in flight, ready, inserts, evictions, whether a pool is full, per-level loaded counts, totals) for an overlay. `Streamer::drain` runs updates with unlimited insert budgets until the windows are full, for loading screens, tools and offscreen rendering. With a pool too small for the windows `Streamer::is_idle` never becomes true (what does not fit stays queued); `Streamer::is_settled()` says when updates can change nothing more while the camera stays: idle, or the pool full with nothing generating or waiting, and `drain` stops there. `Streamer::invalidate` must be called after anything other than the streamer unloads chunks, such as `World::reset` or loading a save.

The windows themselves are configured in `WorldConfig` (`crates/lithium-core/src/config.rs`): level count, per-level dims and trace distances (built from one cube side by `LevelConfig::cubes`), the chunk pool capacity and the brick pool's ceiling. The app exposes `--levels`, `--lod-window`, `--sim-distance`, `--brick-capacity` (the ceiling, for tests of a full pool), `--max-inserts`, `--in-flight` and `--stream-threads` (`crates/lithium-app/src/cli.rs`).

## Extending

- **Add a stage.** Implement `GeneratorStage` (`name`, `hash_params`, usually `bounds` to say how high above the surface it writes and `fill`) and insert it into the pipeline, or register its kind in a `GeneratorRegistry` so `generator.toml` can list it. Stage scratch lives in `StageCx::scratch::<T>()`. See [extending.md](extending.md#a-generator-feature).
- **Configure the built-in stages.** Every parameter is a `serde` field of its stage's struct, hashed into `GeneratorPipeline::stable_hash`, which saves and recordings compare. Remove a stage to switch a feature off (`water`, `collapse`, ...).
- **Swap the whole generator.** Implement `ChunkGenerator` and pass it as `Arc<dyn ChunkGenerator>` to `Streamer::new` (import a map, load a model). The contract: pure in `(lod, coord)` plus your own seed, `Empty`/`Uniform` only when the whole chunk is that, and coarse levels sampled so that they read like the finer ones from a distance (thin solid features inflated as the any-rule does; sparse thin features such as reeds at the density that keeps their cover, [generation.md §6](generation.md#6-grass-flowers-and-the-forest-floor)). See [extending.md](extending.md#a-generator-feature).
- **Per-thread scratch.** A whole-world generator keeps scratch in the builder with `ChunkBuilder::take_scratch` and `put_scratch`, as the pipeline does with its column and cave grids.

## Tools for checking streaming

| Command | What it shows |
|---|---|
| `--offscreen --lod-report` | CPU-traces a pixel grid and prints the hit-distance range per level plus "ring rule violations" (e.g. L0 hits up to 60.0 m, L1 60-120 m, L2 120-240 m; `crates/lithium-app/src/lod_report.rs`) |
| `--offscreen --fly 0,0,-50 --frames 600 --bench` | A scripted flight with per-frame streaming |
| `--fly 0,0,-50 --exit-after 20 --bench` | The same with a window; prints a flight summary |
| `gen-stats --seed 1` | Generates the level windows (four levels unless `--levels` says otherwise) and prints per-level chunk kinds, bricks and memory |
| `RUST_LOG=lithium=debug` | Logs updates slower than 2 ms with a breakdown (`streamer.rs`) |

Rings count in chunks of their own level (section 2), so coarse chunks generate alongside near ones. In steady-state flight at 30-50 m/s the streaming main-thread overhead stays low (0.05 ms mean, 0.60 ms p99 at 30 m/s) and the windows keep up within roughly one slab of backlog. The coarsest levels cost the most per chunk, because they evaluate broad terrain bounds and tree feature queries.

## Architecture notes

- **Generator version in saves.** Saves store `GENERATOR_VERSION`, `GeneratorPipeline::stable_hash` and the content pack, and a load from another generator or pack is refused (`crates/lithium-app/src/persist.rs`).
- **Simulation anchors instead of one camera.** `Anchor { pos, radius }` (`crates/lithium-core/src/anchor.rs`) and multi-anchor APIs (`World::level0_loaded_around`, recording anchor tracks) are in place. `Streamer::update` takes a single camera position, so level 0 is loaded around one point only. See [networking-readiness.md](networking-readiness.md#5-one-camera-centred-window).
- **Pending ticks carried through eviction.** A chunk the tick simulation froze keeps its pending work as a `SimRecord` (awake and quiet bricks, disturbed masks, scheduled entries with relative delays, attribute pages): in the edited store's own map while loaded or unedited, and inside `ChunkDelta::sim` when an edited chunk leaves the window (`World::stash_leaving`). `World::restore_stored` moves the record back to the map, where the simulation thaws it once the chunk and its neighbours reload, resuming where it paused. See [simulation.md §12](simulation.md#12-saves-eviction-and-freezing).
- **Thread-count independence.** Streaming order may vary across worker counts, so anything that mutates world state must not depend on chunk completion order; generation satisfies this because it is pure.

## Read next

- [streaming-math.md](streaming-math.md): the priority key, window geometry, budgets and bounds
- [world-model.md](world-model.md): levels, pools, uniform sentinels
- [traversal.md](traversal.md): the coarser-level fallback in the tracer
- [editing.md](editing.md): what makes a chunk "edited", and saves
- [extending.md](extending.md): writing a generator
- [README.md](README.md): all systems
