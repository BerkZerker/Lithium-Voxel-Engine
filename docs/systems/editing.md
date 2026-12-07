# Editing, undo and saves

Brush edits applied at level 0 and propagated brick by brick to the coarse levels, undo and redo by brick snapshots, edit-only save files, the crosshair pick, cutting terrain into objects, and the app's walking collision.

The maths behind this page (coverage tests, propagation ranges, undo memory, the save layout, the walking sweep) is in [editing-math.md](editing-math.md).

## Purpose and where it sits

Editing is how the world changes after generation. Every change is a *command* applied by one function, `World::apply_command` (see [Commands](#commands)); the app (`lithium-app`) turns mouse and keyboard input into commands.

```
mouse / keys (app/input.rs)
   └─ EditTool (editing.rs): pick, paint cadence, strokes
        └─ Brush::edit (brush.rs) ──> Edit { Sphere | Box | Cylinder }
             └─ EditHistory::apply (core history.rs): quantise to a
                FixedEdit, snapshot, then
                  └─ World::apply_command(Command::Edit, step) (core command.rs)
                       └─ World::apply_edit_propagated (core lod.rs)
                       ├─ level 0: brick by brick, Inside / Partial / Outside
                       ├─ store_brick: empty / uniform / pooled, edited.mark
                       └─ propagate_changed: coarse bricks above changed ones
                            └─ DirtyTracker ──> GPU upload next frame
```

The full call path, click to pixels, is in [CODEMAP §3b](../CODEMAP.md#3b-a-brush-edit-from-click-to-pixels).

## Commands

Every world mutation is a `Command` (`crates/lithium-core/src/command.rs`) applied by `World::apply_command(&Command, step)`; single-player code calls `World::issue(kind)`, which applies a local command at the current clock step. A command is self-describing and integer: `origin` (a `ClientId`, `LOCAL` today), `seq` (0, kept so wire formats need no change) and a `CommandKind`:

| Kind | Carries | Does |
|---|---|---|
| `Edit(FixedEdit)` | brush shape in fixed point, material, write mode (fill, replace, or a connected fill with its start voxel) | the brush edit with propagation; a place fills (a solid into air, ground cover and liquid, a liquid into air only), a replace overwrites; the voxels it changes to a solid material get the structure layer's built byte |
| `Cut(CutCommand)` | region, the new object's serial, launch velocity and spin | cuts the region into an object and removes it |
| `Spawn(SpawnCommand)` | serial, shape (`Ball` or packed voxels), state | creates an object that was not cut (a thrown stone) |
| `Stamp { serial, pose }` | serial, fixed-point pose | writes an object into the world at that pose |
| `Despawn { serial }` | serial | deletes an object that fell out of the world |
| `Shed { serial }` | serial | takes an object's generated foliage out where it struck something, as falling leaves (the rest keeps its pose and speed; an object of foliage alone is gone) |
| `Restore(Restore)` | brick and chunk values, objects to delete and recreate | undo and redo; writes back the structure pages and wear of the bricks it writes |
| `Destroy(DestroyCommand)` | origin voxel, force (Q10), direction, the tool's integer parameters, seed, first debris serial | a force event computed against the world at its apply step, with its debris objects and granular settle ([destruction.md](destruction.md)) |
| `Gust(GustCommand)` | kind, centre, radius, strength, envelope in steps | adds a wind emitter |
| `SetTime { hour }`, `SetDayLength { seconds }` | the time of day; seconds per day (0 stops it) | sets the clock's day (console `/time`, the overlay's slider) |
| `SetWeather(WeatherCommand)` | storm or calm, duration, ramp | a storm or calm over the wind cycle's own (console `/weather`) |
| `SetSea(SeaSettings)` | every sea setting | replaces the world's sea settings, in range |
| `Deposit(DepositCommand)` | where falling voxel particles came to rest | stamps the landed remnants |
| `Settle(SettleCommand)` | what burnt-out voxels held | issued by the simulation as a consequence, never logged |
| `Custom(CustomCommand)` | the handler's id in `World::commands`, an integer payload | a game's own change through its registered `CommandHandler` |
| `Place(PlaceCommand)` | pattern id, fixed-point anchor, yaw (turns/65536), extent, materials, seed, overlap mode, record serial | lays a pattern of pieces with colours, the built bit and a placement record; reports the materials used ([building.md](building.md)) |
| `RemovePiece(RemovePiece)` | a voxel of the piece | removes that placed piece, leaving its joints; reports the material recovered |
| `CheckLoad(LoadCheck)` | storage bricks near a write | drops the placed pieces past their materials' load limits; issued by the authority after a command that wrote near pieces ([destruction.md](destruction.md)) |
| `CheckFoliage(FoliageCheck)` | storage bricks near a write | starts the fall of foliage no wood holds any more; issued by the authority after a command that wrote voxels |

**Integers, not floats.** Brushes, poses and velocities are fixed point: positions (`i64`, so an edit anywhere in the world is exact) and lengths (`i32`) in 1/256 voxel (1/4096 m), quaternions in $2^{-30}$, axes in $2^{-20}$ ([editing-math.md §8](editing-math.md#8-command-quantisation)). `FixedEdit::from_edit` rounds an `Edit` once; `to_edit` turns it back with a fixed sequence of IEEE operations, so every machine applies the same brush. The applied brush is the quantised one, at most 1/8192 m from what the player aimed.

**Stable names.** Objects are named by serial, never by pool index or `ObjectId` slot. The authority (the app, or the server when hosting) assigns serials with `World::allocate_object_serial` and the command carries them; applying a command with a serial moves the counter past it.

**Refused, never half applied.** A command touching a level 0 chunk outside the window or not loaded yet fails with `CommandError::Unloaded` and changes nothing, instead of treating the chunk as air (constraint 13 of [networking-readiness.md](networking-readiness.md)). The check covers the whole brush, not the part inside the window, so a command means the same wherever the window is. Other refusals: a full pool or the object cap (`CommandError::World`), an unknown or reused serial, a malformed shape, a command stamped for another step (`NotDue`).

**The log.** While `World::log` is recording (`CommandLog::start`; off by default because undo commands carry their snapshots), each applied command is appended as `(step, Command)`; refused commands are not. `Session::replay(settings, entries)` plays a log back step by step ([objects-physics.md](objects-physics.md) for the step loop). `--record` and `--replay` write and read it.

**Custom commands.** A game registers a `CommandHandler` (a stable `name` and an `apply(world, payload)` that refuses whole) in `World::commands` before the first step; `CommandRegistry::command(name, payload)` builds the `CommandKind::Custom` to issue, `Payload` / `PayloadReader` encode the integer arguments, and the outcome is `CommandOutcome::Custom(u64)`, the handler's own value. Ids are registration order; recordings store the `(id, name)` table and a replay maps ids by name (`CommandRegistry::map_recorded`), refusing a recording that names a handler the run lacks. The registry closes with the materials at the first step (`World::close_registration`), and saves record its version. The example mod's kiln is one ([extending.md](extending.md#commands)).

**Outcomes name objects by serial**: `CommandOutcome::Cut(Some(serial))`, `Spawned(serial)`; `World::object(serial)` finds the object.

**Recordings** (`RECORDING_VERSION` in `command/codec/mod.rs`; only the current version is read) carry the seed, the steps, the time of day at the start, the anchor and load tracks and the log, the generator pipeline's hash, the content pack's name and version, the pattern table and the custom command table; `--replay` refuses another pack or terrain.

**Observed for presentation.** While `World::observe` is enabled (the sound engine turns it on), every applied command also leaves a summary there (`ObservedKind`: an edit with the material most of its region held before it, sampled before applying; a destroy's tool parameters and its four most broken materials; the object, gust, time, weather, sea and placement kinds), next to the level 0 brick changes. The record is presentation only: never saved, recorded or hashed, never read by the world; the sound engine drains it each frame for dig, place and break sounds ([audio.md](audio.md) §7).

**What is not a command.** Streaming inserts, evictions and restores of stored chunks are derivable and local to each machine. Loading a save is a snapshot (the start of a log), not a command, so the app refuses to load while `--record` records.

## Brushes

An `Edit` (`crates/lithium-core/src/edit.rs`) is a shape in world metres (`f64` positions) plus one material byte. Material 0 removes. The voxel tests run on `Edit::local`: the shape in `f32` metres from the lattice anchor nearest it (`lattice_anchor`, 1,024 m), so a brush 10,000 km out covers the same voxels as the same brush at the origin (`raycast/tests_far.rs`), and within 512 m of the origin the anchor is zero. Picks are anchored rays (`Ray::from_world`) and `Pick::point` is a `DVec3`.

| Shape | Parameters | Used by the app as |
|---|---|---|
| `Sphere` | centre, radius | the default brush |
| `Box` | min, max (max exclusive) | the box brush, and *flatten* |
| `Cylinder` | centre, unit axis, radius, half height | a hole drilled along the hit normal |

**Placing never deletes.** An edit with a material other than 0 writes as its `EditWrite` says. `EditWrite::Fill`, what `FixedEdit::from_edit` gives and so what the brush, `--edits`, `--edits-at`, the mod sample and every game-facing place issue, writes a material that does not flow into air, into ground cover (grass blades, flowers, saplings: `MaterialRegistry::replaceable`, the same rule the building framework's placements use) and into liquid voxels (the materials `MaterialRegistry::flows` marks, which the water core displaces from the journal, the body keeping its volume and its level rising). A liquid (water) is written into air only: blades poke through it and nothing is ever deleted. Solids, leaves, wood, glass, planks and anything else inside the shape stay as they are; water placed into water changes nothing (no volume is added). `EditWrite::Replace` (`FixedEdit::replacing`) overwrites every voxel inside the shape: for engine writers that convert voxels on purpose (the torch item, the app's demo sites and `--destroy` scene boxes). Removing (material 0) clears everything inside the shape in either mode. The direct writes `World::apply_edit` and `World::apply_edit_propagated` are replaces (tests and benches build scenes with them); `World::apply_edit_with` takes the mode. The building tool's placements have their own overlap modes ([building.md](building.md)).

**Placed water fills only the air connected to where it was aimed.** `EditWrite::FillConnected { start }` (`FixedEdit::filling_from`) is the fill limited to the voxels inside the shape reachable from level 0 voxel `start` through face-connected voxels the fill may write (`edit/reach.rs`): a walk over the shape's voxels inside the edit's span before the bricks are written, one 512-bit mask per brick. It writes nothing when `start` is outside the shape or not writable (rock, water). The brush issues it for a flowing material placed (`Brush::command`), starting at the voxel in front of the hit face (`place_start`: the hit point half a voxel out along the normal), so a 1 m sphere in a tunnel under a thin roof does not wet the slope above it, and a sphere against a wall does not fill the cave behind it. Solid places, removes, `--edits` and `--edits-at` keep the plain fill. The start is in the command, and the walk reads only the world, so a replay or a peer writes the same voxels (the set is a connected component: the walk order does not change it).

**The centre test.** A voxel is affected if and only if its centre is inside the shape (`Edit::contains_voxel`). That one rule makes edits reproducible, independent of the order bricks are visited in, and testable against a brute-force voxel loop (`sphere_affects_exactly_the_voxels_inside`, `cylinder_matches_brute_force_and_coverage_is_sound` in `edit.rs`).

**Only touched bricks are visited.** The shape's bounds are converted to a range of level 0 bricks, clipped to the level 0 window (`Edit::span`, `edit.rs`). An edit *command* is refused unless every level 0 chunk of the whole brush is loaded (`World::edit_region_loaded`), so the clip only matters to the inner functions tests and benches call directly.

**Coverage classification.** Each brick in the span is first classified against the shape (`Edit::coverage`):

- **Outside**: no voxel centre of the brick can be inside. Skipped without reading the brick.
- **Inside**: every voxel centre is inside. A replace or a remove fills the brick with one material in one operation, and it is stored as a uniform reference with no pool allocation (or as empty when removing); a fill tests each voxel's old material.
- **Partial**: neither could be proven. Every voxel of the brick is tested individually.

The classification is *conservative*: a brick may be called Partial when it is really Outside or Inside, which only costs time. It is never called Inside or Outside wrongly, which would change voxels. The proofs per shape are in [editing-math.md](editing-math.md#1-coverage-tests).

**Uniform materialisation and collapse.** All writes go through `World::edit_brick` and `World::store_brick` (`crates/lithium-core/src/world.rs` and `world/store.rs`). Storing a brick picks the cheapest representation: empty, uniform (a sentinel reference, no memory) or pooled. A uniform *chunk* that receives a non-uniform brick is first materialised into a real chunk of 512 uniform brick refs; a chunk whose bricks all become the same uniform ref collapses back into a uniform chunk reference, and an all-empty chunk becomes empty. A brick that becomes uniform after an edit frees its pool entry. Pools, dirty sets and the edited set stay consistent on every path. `edit_brick` diffs the brick before and after once (`journal::diff_mask`, eight voxels a word) and hands the mask and the old brick to the store, which records the journal entry and its `water_before` mask from them instead of comparing and diffing again. See [world-model.md](world-model.md) for the reference sentinels.

## Propagation to the coarse levels

An edit is applied at level 0 only. The coarse levels must then show the same change, or a crater would vanish beyond 60 m. `World::apply_edit_propagated` (`crates/lithium-core/src/lod.rs`) records the level 0 bricks that actually changed and `World::propagate_changed` (`crates/lithium-core/src/propagate.rs`, `propagate_levels`) rebuilds only the coarse bricks above them, level by level, continuing upwards only from coarse bricks that changed in turn. Each coarse brick is the any-rule downsample of the 2 x 2 x 2 finer bricks under it: a coarse voxel is solid if any of its 8 children is solid, with the most frequent non-air child material ([world-model.md](world-model.md)).

These cases decide what happens at the window edges (`World::coarse_source`):

- if the fine chunk under the coarse brick is unloaded, or outside its window, the coarse brick is left as it is ([world-model.md §9](world-model.md#9-brick-granular-propagation));
- if the coarse chunk is outside its window, nothing is written at that level;
- if the coarse chunk is itself unloaded, it is left to the streamer, which derives it from level 0 when it loads ([below](#coarse-chunks-are-derived-never-stored)); in a world without a chunk base it is rebuilt whole from its fine children by `downsample_region` (`lod.rs`), when those are loaded.

**Why brick-granular.** A radius 2 m sphere touches about 500 level 0 bricks and about 125 level 1 bricks, so rebuilding the whole coarse chunks around it would redo thousands of bricks and re-upload them. It would also replace generator-made coarse bricks around the edit with downsampled ones, which differ slightly (grass blades) and show as a square patch from afar. Brick-granular propagation keeps that seam to the brush footprint. A test checks it gives the same voxels as whole-chunk rebuilding (`brick_propagation_matches_whole_chunk_rebuild`).

**Known seam.** A rebuilt coarse brick is a downsample, not what the generator would have produced at that level, so it can differ slightly from its generated neighbours.

## Undo and redo

`EditHistory` (`crates/lithium-core/src/history.rs`) snapshots *before* applying: every level 0 brick whose coverage is not Outside, and at each coarse level every brick that propagation may rebuild, each stored as empty, uniform or a full brick copy; a coarse chunk that is still unloaded is recorded as a marker: in a world with a chunk base the streamer derives it when it loads, possibly with the edit, so undo derives it again if it has loaded by then (`World::derive_coarse_now`); in a world without one propagation rebuilds it whole, and the bricks above such a chunk at the next level are snapshotted too, because that rebuild propagates on into them (`EditHistory::apply`, `history.rs`).

The snapshot is a `Restore` (brick patches, whole-chunk patches, object serials and records, and placement records: every record on a level 0 brick the step snapshots, and a placement's new serial as absent, so undo deletes the record and redo brings it back; [building.md](building.md#placement-records)). A level 0 brick patch also carries the brick's structure page (`BrickPatch::structure`, `None` for no page; [world-model.md §11](world-model.md#11-attribute-layers)); the restore writes it back exactly after the brick, then clears any byte on an air voxel, so undo and redo bring back grain, piece colours and built bits with the voxels. Recordings encode it as a `u8` flag and 512 bytes per patch. The GPU attribute layers are not snapshotted: their only user is the water's display copy, which the simulation rewrites every tick ([world-model.md §11](world-model.md#11-attribute-layers)); a layer that holds state of its own would need its own snapshot. Undo reads the same keys again (`World::restore_inverse`; that becomes the redo entry) and issues the snapshot as a `Command::Restore` through `apply_command`: undo is a forward command in the log, not a write behind it. The restore writes the old values back, finest level first, through the normal `store_brick` path (`World::apply_restore`, `command/restore.rs`). So pools, dirty sets and the edited set stay consistent, and the GPU sees the restore next frame. Before writing anything it checks serials, the object cap and that both pools have room for the most the step can allocate (`restore_preflight`), so a failed undo or redo changes nothing and keeps its entry. Chunk replacements allocate the new bricks before freeing the old ones (`World::insert_packed`), so a full pool never leaves a hole.

- **Fixtures pop in the same step.** Every history step that writes (`apply_fixed`, destroy, cut, place, remove piece) ends with `World::fixture_pops`: the torches whose support the step took away are removed by replace edits inside the open stroke, so undo restores the support and the torch together and a replay's log carries the removals as ordinary `Edit` commands ([lighting.md, "Torches"](lighting.md#torches), `lithium_core::fixture`). Undo and redo themselves check nothing (a restore writes exactly).
- **Strokes.** Edits made while a mouse button is held form one stroke and undo as one step (`begin_stroke`, `end_stroke`). A placed torch is its box edits in one stroke too: the stick's two-voxel segments and the head ([lighting.md, "Torches"](lighting.md#torches)), checked loaded before the first is applied. Each brick is snapshotted only the first time a stroke touches it, so painting back and forth over the same ground does not grow the entry.
- **Byte cap.** 256 MiB by default (`DEFAULT_HISTORY_BYTES`). Above it the oldest undo entries are dropped first, then the oldest redo entries; the newest undo entry is always kept (`enforce_cap`). A radius 2 m sphere costs at most a few hundred KB; the arithmetic is in [editing-math.md](editing-math.md#3-undo-memory).
- **Pool-full and object-cap errors.** Undo and redo fail with `CommandError::World(BrickPoolFull | ChunkPoolFull | TooManyObjects)` and nothing changes; the check ignores frees along the way, so it can refuse within a few thousand bricks of a full pool.
- **Limits.** Undo needs every level 0 chunk of the entry to be loaded, otherwise it fails with `CommandError::Unloaded` and the entry is kept. Coarse bricks whose chunk has left its window are skipped; the edited store keeps whatever they were. Loading a save clears the history.

## The edited-chunk store and saves

### What "edited" means

`World::edited` (`crates/lithium-core/src/edited.rs`) is the set of `(level, coord)` chunks that differ from the generator: level 0 chunks written by an edit and coarse chunks rebuilt by propagation. `store_brick` marks a chunk edited (the store funnel, `world/store.rs`), and so does `downsample_region`. When an edited level 0 chunk leaves its window (including its simulation margin, [world-model.md §6](world-model.md#6-clipmap-levels)) it goes into an in-memory store as its delta, and the streamer restores it when the window comes back ([streaming.md](streaming.md#6-edited-chunks-stored-on-eviction-restored-instead-of-generated)); an edited coarse chunk is dropped and derived again (below).

### Edited level 0 chunks keep only their changes

A stored level 0 chunk is its difference from the generator's chunk, whatever changed it: edits, growth, fire, the water's write-back, snow, physics stamps (`crates/lithium-core/src/edited/`). The store funnel (`World::store_brick`) keeps a **touched mask** per live chunk: the first time a real change reaches a brick (writes that change nothing return before it), the brick's bit is set and its previous content is copied (512 bytes, or nothing when it was uniform or empty). That previous content is the generator's, because an untouched brick of a chunk was generated, or regenerated by a restore. When the chunk leaves its window, each touched brick is encoded against its copy as a `ChunkDelta` entry: `Empty`, `Uniform(m)`, `Sparse` (a 64-byte mask of the voxels that differ and their materials, up to 448 of them) or `Full` (all 512 materials), and a brick written back to exactly its copy is dropped. The structure pages, the frozen simulation record and the content hash of the whole chunk travel with the delta, so the state hash reads a stored chunk without regenerating it. Restoring a delta is generating the chunk and overwriting the touched bricks: the streamer generates on its workers as for any chunk and patches at insertion, and the touched mask is then the bricks that differ from the generator's chunk, with their copies taken from it.

Where the generator's content is not known, a brick is stored by its content: a chunk installed whole (`put_chunk`: a recording's restore) marks every brick touched with an unknown base, and so does a write into an unloaded chunk (it is air plus the write, not the generator's). One restore onto the generator's chunk learns the bases, and the next stash keeps only the changes. A world with no generator (`World::set_chunk_base`; the streamer installs its own) stores its level 0 chunks against an all-air chunk.

### Coarse chunks are derived, never stored

A coarse chunk leaving its window is dropped, never stored, and one streamed in over edited level 0 chunks is derived from them: the stream worker generates it, then rebuilds every coarse brick above a level 0 brick that differs from the generator's, by the any-rule from the level below, keeps a rebuilt brick only where it differs from the generator's brick at its own level, and continues upwards from those (`crates/lithium-core/src/edited/derive.rs`, [streaming.md](streaming.md#6-edited-chunks-stored-on-eviction-restored-instead-of-generated)). That is live propagation's rule written as a function of the state instead of its history, so a derived chunk equals the one live propagation built with everything loaded, whatever order chunks streamed in, and a crater stays visible from afar after its level 0 chunks were evicted ([editing-math.md §4.2](editing-math.md#42-coarse-chunks-derived-from-level-0)). The two part only where a level 0 brick was written back to exactly its generated content (an undo of an edit made while its coarse chunk was away): live propagation keeps the downsample above it, a derivation the generator's brick. Both describe unedited terrain, avoiding a per-brick "was touched" mark that would always downsample at the cost of extra memory per edited chunk. Tests: `a_derived_coarse_chunk_equals_live_propagation`, `derivation_is_independent_of_residency_and_stream_order` and `a_crater_stays_visible_from_400_m` (`edited/tests_derive.rs`), `derived_coarse_chunks_do_not_depend_on_stream_order` and `edits_survive_eviction_and_save_load` (`lithium-stream/tests/streaming.rs`).

Live propagation leaves a coarse chunk that is unloaded during a write to the streamer instead of rebuilding it whole from its fine children (`CoarseSource::Derived`), so what it holds does not depend on what was loaded at the time and only bricks above real changes differ from the generator's. A world without a chunk base (unit tests painting worlds by hand) keeps the whole rebuild: nothing could derive the chunk later. Coarse chunks that live propagation rebuilt are still marked edited, but saves do not write them: the streamer derives them from the loaded level 0 chunks.

### Saves write the deltas

A save writes each edited level 0 chunk, live or stored, as its delta against the generator's chunk with the chunk's content hash, kind and mixed brick count, and no coarse chunks (`crates/lithium-core/src/save/deltas.rs`). A stored delta whose bases are all known is written as it is; a live chunk is encoded from its touched bricks and their copies, as a stash would; a chunk with a brick of unknown base is generated once at save time and encoded against it (`World::save_delta`). A chunk whose edits all put back the generator's voxels has an empty delta and is not written. So the file has one form per world content, the same whether a chunk is live or stored and whatever happened to it. Loading stores the deltas as they are, with no generation. The app then streams the window in around the camera the load ends with, and only then restores the simulation, so the water finds its bodies against the saved terrain. A save is tied to its generator: the app refuses a save from another generator version, terrain pipeline or pack (`LoadedSave::check_identity`), since its deltas would patch another world's chunks. A world without a chunk base (no generator: unit tests, tools) writes deltas against air (every non-empty brick by content), which load onto any world. A save loaded with renumbered materials has its deltas' content hashes recomputed on the generator's chunks when the streamer next updates (`World::resolve_stale_hashes`, [editing-math.md §4.3](editing-math.md#43-delta-saves)). There is one format (`SAVE_VERSION` in `save.rs`); saves of another version are refused. Only edited state is written: the edited chunks' deltas, the objects, the simulation's pending work and the wind settings.

### Saves in memory and chunk repairs (networking)

A save can be written to and read from memory (`World::save_to_bytes`,
`World::read_save_bytes`, `save/bytes.rs`): the same bytes as the file.
A file load checks the save's level count and window dims against the
world (`SaveLayout::Exact`, as always); a network join reads with
`SaveLayout::Content`, which only checks that the objects fit, since a
save holds level 0 chunks by coordinate and derives coarse levels on
load. One chunk's save record (its delta and structure pages) is
`World::chunk_record`, read back by `World::read_chunk_record`; a client
whose chunk differs from the server's takes the server's record with
`World::repair_chunk` (`edited/repair.rs`): a loaded chunk has only its
differing bricks written back through the store funnel and propagated,
as an undo writes them; a chunk out of the window has its stored delta
replaced, its frozen simulation record kept ([networking.md](networking.md) §11).
`World::changed_chunks` (off by default) notes the level 0 chunks real
brick writes changed, so a server hashes only those at a checkpoint.

### Saves: only the edits

A save file (`crates/lithium-core/src/save.rs`) holds exactly the edited level 0 set, live and stored, as deltas from the generator's chunks, plus the generator seed, the camera, the dynamic objects with their serials, rest counters and contact warm starts, the clock and command-log position, the tick simulation's pending work and water tile levels, and the generator, content pack, material and rule names it was made with ([simulation.md §12](simulation.md#12-saves-eviction-and-freezing)). It does not hold the pools. The generator is deterministic, so this is the whole state; a dump of the pools would be hundreds of megabytes.

The format is hand-rolled, versioned and little-endian: a header (magic, version, voxels per metre, level dims, seed, generator and pack identity, clock, camera, material and rule tables), then per edited level 0 chunk its delta (base, touched mask, each touched brick's form and voxels, the content hash, kind and mixed brick count), then its structure pages: a `u16` count, then per page the brick index and 512 bytes, checked on load: ascending, not all zero, no byte on air), then the objects (each followed by its structure pages in the same form, keyed by object brick index, and with its still and rest steps after its flags, so a body resting at a save is stamped at the same step after a load), then the contact solver's warm starts (last step's impulse per contact in key order, so a body awake in contact at a save takes the same next step after a load), the placement records (the serial counter, then per record its serial, pattern name, pose, extent, materials, seed, overlap mode and piece count), the pending change journal and the simulation records, then an end marker (the full layout is in the module docs of `save.rs`). Occupancy masks are not stored; they are rebuilt on load. Files are written to a temporary name and renamed, so a crash never leaves a truncated save. The byte layout is in [editing-math.md](editing-math.md#4-save-file-layout).

Loading has two phases, so a bad file changes nothing (`crates/lithium-core/src/save/load.rs`). `World::read_save` reads and checks the whole file against the world without touching it: every chunk and object record, all-air mixed bricks rejected, every object measured, and room for the objects in the emptied pools. `World::apply_save` then unloads the world (`World::reset`), puts every saved level 0 chunk into the edited store (as the deltas they are; coarse chunks are derived when they load) and creates the objects, steps that cannot fail; `load_edits` is the two together. The streamer restores the chunks as the windows reach them. The app reads the save, starts a new generator and streamer if the seed differs, and only then applies the save and swaps them in; it also clears the undo history and resets the temporal lighting history (`Scene::load_from`, `crates/lithium-app/src/persist.rs`). The app does not swap in a fresh `World`: that would lose the window positions, the GPU dirty state, runtime material registrations and object serial continuity. Save and Load are in the pause menu; `F5` and `F9` stay as dev shortcuts for the current slot (`saves/world.lith`, `--save PATH`, or the slot the menus last saved, loaded or made; the pause menu's Save and Load screens list the slots, [gui.md](gui.md#menus)); CLI `--save`, `--load`. The menus' New world empties the world the same way (`World::reset`, then a new generator and streamer; `crates/lithium-app/src/new_world.rs`).

A save also carries the generator version, the clock, the simulation state and the material name table (ids map by name on load). Chunks are written in key order (level, then z, y, x; live and stored chunks merged; level 0 only) and objects in serial order, so two saves of the same world are identical files, wherever its windows are (`save_byte_identical`).

## Picking

Every frame the app casts a CPU ray through the crosshair, up to 64 m (`brush::pick_as_rendered`, `crates/lithium-app/src/brush.rs`). `World::raycast` is the CPU twin of the GPU tracer, and the pick runs with the level trace distances the GPU renders with (`RenderSettings::trace_distance`: per-level overrides and the LOD bias), so it lands on the surface the player sees (`World::raycast_with_distances` takes the per-level distances and leaves the world untouched). The pick returns the hit point, the voxel, the level and the outward face normal; for an object hit, the normal is turned with the object ([objects-physics.md](objects-physics.md)).

From the pick, `Brush::edit` (`brush.rs`) builds the edit:

- Remove (left click) centres the brush on the hit point; Place (right click) centres it one voxel out along the normal so it sits on the surface.
- The cylinder's axis is the hit normal.
- *Flatten* (Q with a material held, after the three shapes; or the flatten item) replaces the shape with a box on the hit face, snapped to the voxel grid: removing cuts everything within twice the radius above the face, placing lays a slab one radius thick (filling, like every place: what was there stays) (`flatten_box`).
- Flatten has two switches only: Q (the shape ring) and the flatten item; the hotbar and the inventory (E) choose the material and the break tool.
- Radius 0.1 to 8 m, changed by Alt and the mouse wheel in steps of x1.2; keys 1 to 9 pick a hotbar slot; Q with a material held cycles sphere, box, cylinder and flatten (`Brush::next_option`).

**The building tool** (the build item) shares the pick: free mode anchors a placement one voxel out of the picked face, snap mode reads the placement record under the crosshair. Its commands go through the same history ([building.md](building.md#the-building-tool)).

## Paint cadence

Holding a button paints (`EditTool::update`, `crates/lithium-app/src/editing.rs`). The first dab happens on press. Later dabs need both at least 50 ms since the last dab and a brush-centre move of at least a quarter of the radius (and at least one voxel). This keeps a held button from stacking identical edits every frame while still following a sweeping motion. An edit touching an `UNLOADED` level 0 chunk is refused by the world (`CommandError::Unloaded`) and the tool shows a status message, because writing into an unloaded chunk would treat it as air and the late generation result would then be dropped (`editing.rs`). The 50 ms cadence uses the wall clock: it decides *when* the player issues a command, which is input, not simulation. The break tool has its own cadence (a preset's `swing_s`, below).

## Cutting terrain into an object

The objects item's right click on terrain cuts the brush region at the crosshair into a rigid body and carries it (`carry::press`, `crates/lithium-app/src/carry.rs`; carrying, throwing and dropping are in [objects-physics.md](objects-physics.md#carrying)). The app builds a `CutCommand` (region, a fresh serial, at rest: `CutCommand::at_rest`) and passes it to `EditHistory::cut`, which snapshots the region and issues it. Applying the cut, `World::object_from_region` copies the solid level 0 voxels inside the brush into a new object exactly where they were (`crates/lithium-core/src/object/cut.rs`), the same region is removed from the world as a normal edit, and the object starts with the command's velocities. The history entry records the object's serial, so undo deletes the object (if it still exists) and puts the voxels back, and redo recreates it, under the same serial, as it was when undone. A cut of air creates nothing and records nothing. A cut spans at most 4 m per axis (`OBJECT_GRID`; a larger one is refused with `WorldError::ObjectTooLarge`). Brush edits on objects are refused; the pick reports them. Physics and stamping back are in [objects-physics.md](objects-physics.md).

## Walking collision

Walking is the default interactive mode; F switches to flying and back (Space opens the glider), and `--flying` (implied by `--offscreen`, `--fly`, `--camera` and `--bench`) starts in the air. The player is an entity moved at the fixed 1/120 s physics step by its controller (`crates/lithium-entity/src/walker.rs`; the app's `player.rs` sends its input and places the camera; [characters.md](characters.md)). With `player.toml`'s defaults the box is 0.6 x 1.8 m with the eye at 1.62 m, gravity 20 m/s², jump 6.5 m/s, walk 4.5 m/s and sprint twice that. Movement is resolved by `lithium_core::sweep::sweep_aabb` (`crates/lithium-core/src/sweep.rs`) one axis at a time (x, z, then y): the voxel layers the box's leading face enters are tested nearest first, and the box stops just before the first solid layer. A cell is solid when its level 0 voxel is not air, foliage or a flowing material, or when an object's voxel covers its centre. A horizontal move blocked while on the ground retries up to the pack's step height higher (0.5 m, 8 voxels), which handles kerbs, stairs, rough micro-voxel ground and low objects; a grounded player who walks off an edge snaps down to a floor within the same distance instead of going airborne, so the step-up stays armed on the way down a slope. Walking holds still while a level 0 chunk the move touches is unloaded. Objects that stop the player are pushed ([objects-physics.md](objects-physics.md#the-player-and-other-boxes)). The sweep and its edge cases are in [editing-math.md](editing-math.md#5-the-walking-sweep).

## Design choices and what was rejected

| Choice | Why | Rejected alternative |
|---|---|---|
| Centre test for brush membership | Exact, order-independent, testable against brute force | Overlap fraction or anti-aliased edges |
| Brick coverage classification | Interior bricks become uniform refs in one write; air and deep bricks are skipped | Testing every voxel in the bounds |
| Edit at level 0, propagate up with the any-rule | One source of truth; thin features stay visible from afar | Editing every level independently |
| Brick-granular propagation | Only the bricks above real changes are rebuilt; no square patch from afar | Whole coarse chunks (more work, visible patch) |
| Undo by brick snapshots through `store_brick` | Restores use the normal mutation path, so pools and dirty sets stay consistent | Inverse brush operations (not invertible: removing then placing loses materials) |
| Edit-only saves | Small files; the generator reproduces the rest | A dump of the pools |
| Brush preview drawn with egui | No shader change; keeps rendering shaders decoupled | A composite-shader overlay |

## The break tool and destroy events

Holding a break item (pickaxe, shovel, axe; presets in a `ToolRegistry`, `tools.toml`) switches the left button from the brushes to the break tool; Alt and the wheel set the force. A click aims at the first level 0 voxel along the view that conducts force (`World::destroy_aim`, through grass and leaves) and queues a `DestroyCommand` (`crates/lithium-app/src/destroying.rs`). The event copies the bricks it reads and is computed on the engine's work pool; it applies through `EditHistory::destroy` at the first frame its result is there. A preset with `swing_s` hits again at that interval while the button is held, on whatever the crosshair picks then; the hits of one hold are one undo step. Each event reserves `MAX_DEBRIS_OBJECTS` (1,024) object serials (`World::allocate_object_serials`) for its debris; the overlay and `--destroy` print the pieces (floating, detached, objects, chunks, deleted, deposited, settle moves).

**Undo of arbitrary brick sets.** `EditHistory::apply_bricks(world, &BrickWrites, issue)` snapshots exactly the given level 0 bricks and, per coarser level, the bricks above them (deduplicated keys, the same whole-chunk handling as brushes), then runs `issue` (the command that writes them); on error nothing is recorded. `EditHistory::destroy(world, plan)` uses it for `CommandKind::Destroy`. Undo writes the old bricks back, with the wear of those bricks. The step also holds the event's debris objects (by serial, as `cut` does) and its granular settle: undo restores the voxels and deletes the objects, redo writes the voxels again and recreates the objects under the same serials.

**Player-built voxels.** An `Edit` command with a material sets the structure layer's built bit on the voxels it changes; the piece load check reads it.

## Configuration and extension points

- **New brush shapes.** Add an `Edit` variant with bounds, a centre test and a conservative coverage test, and a `FixedShape` variant with its quantisation in `FixedEdit::from_edit` / `to_edit`. Everything else (span, propagation, undo, saves, commands) works unchanged.
- **A game's kind of world change.** Register a `CommandHandler` in `World::commands` and issue `CommandKind::Custom`: integer payload, deterministic, refused whole while its level 0 region is not loaded; logs, recordings and replays carry it by name. See [extending.md](extending.md#commands).
- **An engine kind of world change.** Add a `CommandKind` variant and its arm in `World::apply_command` (integer fields, stable names), and its encoding in `command::codec`.
- **Direct voxel writes.** `World::set_voxel` and `World::edit_brick` write level 0 (or any level) without propagation or undo; call `World::propagate_bricks` (or `propagate_changed` with the touched bricks) afterwards so the coarse levels follow. Inside a custom command handler this is the command path; elsewhere it bypasses it (tools and tests only).
- **History cap.** `EditHistory::new(cap_bytes)`.
- **Saves.** `World::save(path, &SaveMeta)` and `World::load` / `load_edits` are public; the game supplies the seed and camera in `SaveMeta`. To prepare other state that can fail between reading and installing (a new generator for the save's seed), call `World::read_save` and `World::apply_save` separately.

See [extending.md](extending.md) for how a game uses these together.

## Read next

- [editing-math.md](editing-math.md): coverage proofs, propagation ranges, undo memory, save layout, the walking sweep
- [world-model.md](world-model.md): bricks, sentinels, any-rule downsampling
- [streaming.md](streaming.md): how stored edited chunks come back
- [objects-physics.md](objects-physics.md): what happens to a cut object
- [destruction.md](destruction.md): force-based destruction and debris
- [networking-readiness.md](networking-readiness.md): the deterministic command path
- [README.md](README.md): all systems
