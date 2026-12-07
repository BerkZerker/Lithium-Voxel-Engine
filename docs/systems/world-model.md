# World model

How Lithium stores the voxel world: one-byte voxels in 8^3 bricks with
64-bit occupancy masks, chunks of 8^3 brick references, shared pools,
concentric clipmap levels, LOD downsampling and the GPU mirror contract.

Paths in this page are relative to the repository root. The equations,
bit layouts and memory arithmetic are on the maths page,
[world-model-math.md](world-model-math.md).

## Contents

1. [Where it sits](#1-where-it-sits)
2. [Voxels and the material palette](#2-voxels-and-the-material-palette)
3. [Bricks](#3-bricks)
4. [Chunks and uniform sentinels](#4-chunks-and-uniform-sentinels)
5. [Pools and references](#5-pools-and-references)
6. [Clipmap levels](#6-clipmap-levels)
7. [Coordinates at each level](#7-coordinates-at-each-level)
8. [LOD downsampling](#8-lod-downsampling)
9. [Brick-granular propagation](#9-brick-granular-propagation)
10. [Dirty tracking and the GPU mirror contract](#10-dirty-tracking-and-the-gpu-mirror-contract)
11. [Attribute layers](#11-attribute-layers)
12. [Memory](#12-memory)
13. [Configuring and extending the world](#13-configuring-and-extending-the-world)
14. [Rejected designs](#14-rejected-designs)
15. [Known issues](#15-known-issues)
16. [Generation: bit-exact and versioned](#16-generation-bit-exact-and-versioned)

## 1. Where it sits

`World` in `crates/lithium-core/src/world.rs` is the **CPU source of
truth**. Everything that changes voxels (generation and streaming, brush
edits, undo, object cut and stamp, save loading) writes into it, and
everything that reads voxels on the CPU (picking, object physics, saves,
the CPU tracer) reads it. The GPU holds a mirror of the same bytes at the
same indices (`crates/lithium-render/src/gpu_world.rs`), patched each frame
from the world's dirty sets. Only `crates/lithium-render/shaders/trace.wgsl` and the beam
pre-pass interpret the structure on the GPU; see
[traversal.md](traversal.md).

```
 generator / streamer ─┐                          ┌─> CPU raycast, physics, saves
 edits, undo, objects ─┼─> World (pools, levels) ─┤
 save loader ──────────┘        │ dirty sets      └─> GpuWorld mirror ─> trace.wgsl
                                └──────────────────────> (same indices, no remap)
```

The world holds the brick pool, the chunk pool, one
`Level` per clipmap ring, the material palette, the dirty tracker, the
edited-chunk set (see [streaming.md](streaming.md) and
[editing.md](editing.md)), and the dynamic objects (see
[objects-physics.md](objects-physics.md)). All levels and all objects
share the two pools. Level 0 exists only inside its window: the
simulation and physics run in its loaded chunks
([simulation.md §8](simulation.md#8-where-it-runs-the-loaded-window)).

## 2. Voxels and the material palette

A voxel is a `u8` material id; `0` is air. There is nothing else per voxel
in the base format. Extra per-voxel data is opt-in through attribute layers
(section 11), which keeps the common case to one byte.

The palette (`crates/lithium-core/src/materials.rs`) has 256 entries of
`GpuMaterial` (128 bytes: albedo, roughness, emission, metallic, tint,
refraction and scattering terms, flags), mirrored in
`crates/lithium-render/shaders/common.wgsl`. Id 0 is `AIR`; every other id is defined by the
content pack (`materials.toml` order) and code names materials rather than
hardcoding ids (saves store names). Tests use the engine
test palette in `lithium_core::testutil` (feature `testutil`). There is no
built-in table: `MaterialRegistry::default()`
(and so `World::new`) holds only air, a pack installs its table, and
`World::load` takes the table a save's names map onto. Flags are the `FLAG_*` bits in `materials/look.rs` (emissive, foliage, liquid,
blade, translucent, tree, hue shift and the animation flags). Colours are
authored in sRGB and stored linear.

Per-voxel colour variation is not stored. The shader hashes the level 0
voxel coordinate (`crates/lithium-render/shaders/material.wgsl`), so the pattern is stable across
LOD transitions and costs no memory. It is presentation, not world state,
which matters for networking (see
[networking-readiness.md](networking-readiness.md)).

Extension point: `MaterialPalette::register(name, GpuMaterial)`
(`materials.rs`) hands out the next free id and refuses duplicates and
a full palette. Register through `World::register_material` (or call
`World::materials_changed` after changing `World::materials` directly):
it bumps `World::palette_generation`, and the GPU mirror re-uploads the
32 KiB palette (256 entries of 128 bytes) before the next frame.

## 3. Bricks

A brick (`crates/lithium-core/src/brick.rs`) is an 8x8x8 block: a
512-bit occupancy mask stored as eight 64-bit words, then 512 material
bytes. It is 576 bytes, 64-byte aligned, and identical in memory on the CPU
and GPU.

- **The mask is what traversal reads.** A ray walks voxels testing bits;
  it reads a material byte only once it has hit. Keeping the mask
  separate means one cache line answers "is anything here?" for a whole
  brick.
- **One word per z slice.** Word `z` holds the 64 voxels of slice `z`, so
  the voxel DDA keeps one word in a register and reloads it only when it
  steps in z ([maths §3](world-model-math.md#3-occupancy-masks)).
- **Invariant:** mask bit set exactly when the material byte is non-zero.
  The setters keep it (`brick.rs`); bulk writers call
  `rebuild_occupancy` (`brick.rs`).

**The linear index convention** `x + y*8 + z*64` (x fastest) is used for
voxels in a brick, bricks in a chunk, mask bits and GPU buffers alike
(`crates/lithium-core/src/consts.rs`). It must never change: saves, the
GPU layout and every shader depend on it
([maths §2](world-model-math.md#2-index-arithmetic)).

Why 8^3: a slice is exactly one 64-bit word, a brick mask is one cache
line, and a chunk of 8^3 bricks reuses the same mask layout one level up.

## 4. Chunks and uniform sentinels

A chunk (`crates/lithium-core/src/chunk.rs`) is 64^3 voxels: a 512-bit
brick occupancy mask plus 512 four-byte brick references (2112 bytes). The
brick mask has the same layout as a brick's voxel mask, so the brick DDA
skips empty bricks without reading the reference table.

References are packed `u32`s (`crates/lithium-core/src/refs.rs`):

| Reference | Value | Meaning |
|---|---|---|
| `BrickRef::EMPTY`, `ChunkRef::EMPTY` | `0xFFFF_FFFF` | all air, nothing allocated |
| `ChunkRef::UNLOADED` | `0xFFFF_FFFE` | not generated yet; the tracer falls back to a coarser level |
| uniform | `0x8000_0000 \| material` | fully solid with one material, nothing allocated |
| pool index | `< 0x8000_0000` | index into the brick or chunk pool |

**Uniform sentinels** are what make 16 voxels per metre affordable
underground: most chunks below the surface are one material, and each is
a table entry with no pool memory behind it. Tracers hit a uniform cell at
its entry face without reading memory
([traversal-math §5](traversal-math.md#5-uniform-cell-hits)).

Representations change automatically (`World::store_brick`,
`world.rs`):

- writing one voxel into a uniform chunk first expands it into 512
  uniform brick references, then the touched uniform brick into a real
  brick;
- a brick that becomes all air is freed; one that becomes fully solid with
  one material collapses to a uniform reference;
- a chunk whose bricks all become empty, or all the same uniform
  reference, collapses back into a chunk sentinel.

## 5. Pools and references

`Pool<T>` (`crates/lithium-core/src/pool.rs`) is an array with a free
list and a hard capacity. `BrickPool` and `ChunkPool` are the two
instances (`world.rs`).

- **Pool index equals GPU buffer index.** The mirror never remaps; a brick
  reference in a chunk means the same thing on both sides.
- **Capacity is fixed and reserved up front** (`Pool::new`). Growing a
  300 MB vector by doubling stalls the streaming thread for up to 125 ms,
  so the pool reserves address space for its capacity and never moves. The brick pool's capacity is what the windows hold at
  worst plus the edit reserve (`WorldConfig::worst_brick_pool`; 2.44M
  bricks, 1.4 GB, at the default six levels with a 96 m simulation
  distance; ARCHITECTURE §4.5, §6.3).
- **The brick pool's memory is committed while the app loads.**
  `World::commit_brick_pool` writes every reserved slot once
  (`Pool::commit`, on the work pool),
  so the pages exist before inserts fill them. Otherwise a first write
  into a reserved page faults on the frame thread: about 0.19 µs a brick
  against 0.03 for the copy alone. A view denser than the estimate faults
  in only the bricks past it. The chunk pool is not committed (2112-byte
  chunks, about 16 pages a frame of 32 inserts).
- **The lowest free index is reused first** (`pool/free_set.rs`: a bit
  per slot below the high-water mark plus a summary bit per 64-slot
  word, so a pop is a couple of word scans and a free two bit sets; a
  slot below the mark is live iff it is not in the set). Allocations
  cluster, so a frame's new bricks upload in a few long runs. A LIFO
  list would scatter them, and a min-heap pays a sift per allocation and
  per free.
- **An insert checks for room first** (`Pool::has_room`).
  `World::insert_packed` (`world/insert.rs`) counts the chunk's mixed
  bricks, checks both pools, then allocates them in brick order (each
  marked for upload) and the chunk, so a failed insert allocates
  nothing; an empty or uniform chunk only writes its table slot.
- **Exhaustion is an error, never a panic.** `PoolFull` propagates as
  `WorldError::BrickPoolFull` or `ChunkPoolFull`; the streamer leaves the
  farthest chunks unloaded ([streaming.md](streaming.md)).
- **Each brick slot carries its materials.**
  `BrickPool` (`pool.rs`) wraps the brick `Pool` with a
  `BrickMaterials` per slot: the brick's distinct materials, up to seven
  (97 % of generated mixed bricks), or `UNKNOWN`. The streaming workers
  compute it when they pack a chunk (`PackedChunk::materials`), and
  `World::insert_packed` stores it; every other write (`get_mut`,
  `alloc_with`) makes the slot `UNKNOWN`, so a summary is never stale,
  except a rewrite that brings its own (`World::store_edited_brick`:
  the simulation's writes and the coarse rebuilds).
  The GPU mirror's per-upload bookkeeping (translucency census, sway
  classes) and the light list read the ids and scan the 512 voxels only
  when unknown; debug builds check every known summary against the
  voxels. 8 bytes a slot (6.4 MB for an 800k pool).

Pool indices are process-local. Outside `lithium-core`, game code should
name bricks and chunks by coordinates, never by pool index.

## 6. Clipmap levels

A `Level` (`crates/lithium-core/src/level.rs`) is a window of chunk
references around the camera at one level of detail. Level `L` has voxels
`2^L` times larger than level 0. All levels are concentric and each one
also covers the footprint of the finer ones, so a transition is just "trace
the next level from here".

Default configuration: six levels of 31-chunk cubes (`LevelConfig::cubes`,
`crates/lithium-core/src/config.rs`):

| Level | Voxel | Chunk | Window (chunks) | Window extent | Trace distance |
|---|---|---|---|---|---|
| 0 | 6.25 cm | 4 m | 31x31x31 | 124 m cube | 60 m |
| 1 | 12.5 cm | 8 m | 31x31x31 | 248 m cube | 120 m |
| 2 | 25 cm | 16 m | 31x31x31 | 496 m cube | 240 m |
| 3 | 50 cm | 32 m | 31x31x31 | 992 m cube | 480 m |
| 4 | 1 m | 64 m | 31x31x31 | 1,984 m cube | 960 m |
| 5 | 2 m | 128 m | 31x31x31 | 3,968 m cube | unlimited (the window's faces) |

The window side is one setting for every level
(`LevelConfig::cubes(n, window)`, `DEFAULT_WINDOW` 31; `ViewSettings::window`
in the app, `--lod-window`).

**The simulation margin** ([simulation.md §8](simulation.md#8-where-it-runs-the-loaded-window)).
Level 0's window may be wider than what it draws: `WorldConfig::sim_margin`
chunks on each horizontal face (10 for the reference client's default
96 m: a 51x31x51 window around the 31-chunk cube), loaded and stored
like the rest of the window (same pools, same streamer, same edited
store) for the simulation only. `Level::trace_margin` names them; the
*traced box* (`trace_origin`, `trace_dims`, `in_trace_box`) is the
window less the margin, and it is all the tracers, the GPU table (the
margin is `UNLOADED` there), the chunk distance field, the light reach,
the light pages and the render origin see, so frames are those of a
world whose window is the box. `WorldConfig::window_dims(0)` is the
whole window; `levels[0].dims` in the config stays the drawn cube (and
is what saves record), the world's `Level::dims` is the whole window.

**Toroidal addressing.** A chunk's table slot is its coordinate wrapped by
the window size (`Level::slot_of`, `level.rs`). When the window moves
by one chunk, only the slab that left is invalidated, and the chunks
entering reuse exactly those slots. Nothing in memory shifts.

**Recentring** (`Level::recenter_into`, `level.rs`;
`World::recenter_all`, `world.rs`) puts the camera's chunk at index
`dims / 2` of each window, every frame. It returns which coordinates left,
which are newly required, and which pool chunks were released. The world
frees those (after packing edited ones into the edited store) and marks
the slots dirty. The delta's vectors are reused across frames, so a moving
camera allocates nothing.

**Why 60/120/240 m.** Each trace distance is the level's *inscribed
distance* (`LevelConfig::inscribed_distance`): the largest sphere around
the camera that stays inside the window wherever the camera sits in its
centre chunk, `(d - 1) / 2` chunks (15 for both 31 and 32). A distance
past the window's half-width would let the window edge, not the distance,
end the level: the ring would become a box and jump by a chunk whenever
the window recentred. With inscribed distances the rings are spheres
(`--lod-report` measures L0 hits up to 60 m, L1 60-120 m, L2 120-240 m)
and every level hands over at the same angular voxel size, a little under
one pixel at 1080p
([maths §6](world-model-math.md#6-window-geometry-and-trace-distances)).
**Rule: a ring must fit inside its window.**

**Independent of axis.** In a cube the
sphere fits vertically too, so the level a primary ray reads depends only
on its Euclidean distance from the camera: looking up, down or sideways,
level 0 ends at 60 m, level 1 at 120 m, and the coarsest window reaches
as far up and down as sideways (480-512 m along each axis with four
levels, 1,920-2,048 m with six; its faces remain the
view's end, so horizontal diagonals reach further). `--lod-report` counts
"early hand-overs" (hits where a finer window's edge, rather than its
distance, gave the ray to a coarser level): none with cubes. Bricks
follow the surface, not the volume: the 31-wide cubes hold about 546k
bricks at the spawn, more where the terrain is steep
([streaming-math §5.1](streaming-math.md#51-the-default-window)).

## 7. Coordinates at each level

World space is right-handed, +Y up, metres. Level `L` voxel space is world
space scaled by `16 / 2^L` (`crates/lithium-core/src/coords.rs`). A voxel
coordinate splits into chunk, brick-in-chunk and voxel-in-brick by shifts
and masks. All splits are floor operations, so negative coordinates work:
voxel `-1` is in chunk `-1`, brick 7, voxel 7, never in chunk 0
(`coords.rs` test `floor_semantics_for_negatives`). The voxel containing a
fine voxel at a coarser level is a right shift by the level difference
(`voxel_to_coarser`, `coords.rs`). Formulas:
[maths §1-2](world-model-math.md#1-units-and-level-scale).

Range: level voxel coordinates are `i32`, so the world could reach
±134,217 km on every axis at level 0; nothing clamps Y below that. The
world's edge is the named constant `WORLD_LIMIT_M` = 134,000,000 m
(`consts.rs`): the largest coordinate whose
level 0 voxel, chunk and `chunk << 6` arithmetic stays in `i32` at every
level including the farthest window corner (`WORLD_LIMIT_MARGIN_VOXELS`,
a const assertion), rounded down. Nothing saturates silently at it:

| Writer | At the edge |
|---|---|
| `--camera` | refused at parse time with the reason |
| Flying, walking, `--fly`, a load's camera, a replay's anchors | clamped by `Scene::keep_camera_in_world`, one `warn!` per arrival |
| Commands (edit, cut, spawn, stamp, destroy, grow, gust, deposit, settle) | refused with `CommandError::OutsideWorld` and a `warn!`, not logged |
| Objects | bounded by construction: physics moves an object only on loaded level 0 chunks (the window, which follows the clamped camera); spawns past the edge are refused |
| GPU `origin_chunk * 64` | unreachable: window origins stay within the margin |

`coords.rs` test `keys_round_trip_at_the_world_limit` splits and joins
keys at ±`WORLD_LIMIT_M` plus the farthest window reach on every level.
The `f64` forms `world_to_voxel_d` and `world_to_chunk_d` place the
windows (`World::recenter_all` takes the camera as `DVec3`).

**Anchored positions.** The GPU only ever sees
positions relative to the render origin. On the CPU, every position a
system keeps or computes in `f32` is measured from a point of a 1,024 m
lattice near it (`coords::lattice_anchor` for metres,
`lattice_anchor_voxel` for voxels), never from the world origin, so it
keeps sub-millimetre precision anywhere up to the edge. Within 512 m of
the origin the anchor is zero and the arithmetic is unchanged. Who anchors
where:

| System | Anchor |
|---|---|
| Core `Ray` (pick, brushes, destroy aim, CPU object trace) | `Ray::anchor`, the lattice point of its origin (`Ray::from_world`) |
| Brushes (`Edit`) | `f64` corners and centres; commands carry `i64` centres |
| The walk sweep | the player's lattice point |
| Particles, spray, flames, impact probe | the presentation anchor / lattice point of the event |
| Water simulation (spawn, locate, wake, settle, contacts, ripples, bodies, flow sampler) | the lattice point of the block or voxel concerned; public positions are `f64` |
| Waves and ripple rings (GPU) | `WaterUniform::wave_origin` with the origin's phase reduced mod 2π in `f64` |
| Audio | `AudioFrame`: the listener's lattice point; kept positions move with it |

## 8. LOD downsampling

Coarse levels are produced two ways:

- **Generated directly** at their own voxel size by the terrain generator
  (`crates/lithium-gen/src/terrain/mod.rs`, `generate_box(lod, ...)`).
  This is how almost all coarse chunks are made.
- **Downsampled** from the finer level when an edit changes the finer
  level (`World::downsample_region`, `lod.rs`, and propagation below).

**The any-rule.** A coarse voxel is solid if *any* of its 8 children is
solid; its material is the most frequent non-air child material, ties to
the earliest child (`majority_material`, `lod.rs`). Fast paths: an all
empty set of children gives an empty brick, eight identical uniform
children give that uniform reference, a uniform child chunk becomes a
uniform octant (`lod.rs`). Within a mixed child the eight
children of a coarse voxel are read as one word: eight of one material
give it at once, otherwise each distinct material is counted by one
word compare in first-appearance order (`coarse_material_word`, the
same result as the voxel rule, tested by `the_word_rule_is_the_voxel_rule`).

**Why any-rule and not majority.** "Solid if at least half the children are
solid" dissolves grass blades, flowers and canopies, which are one voxel
thick: from a distance a meadow becomes bare dirt and forests thin out.
The any-rule keeps thin features visible, preserving forest silhouettes
from afar. The cost is that coarse geometry is *fatter* than
fine geometry. That is why secondary rays must never trace a level finer
than the one their ray started from ([traversal.md](traversal.md#6-secondary-rays-start-at-the-hits-level)).

**The liquid rule.** The plain any-rule would raise a coarse lake
surface by up to one coarse voxel (50 cm at level 3). Materials with the
`liquid` flag therefore count only when no child is a non-liquid solid:
the coarse voxel is the most frequent non-liquid solid if there is one;
otherwise the most frequent liquid if at least 4 of the 8 children are
liquid; otherwise air (`coarse_material`, `lod.rs`). Without liquids the
rule is the plain any-rule. Details: [water.md](water.md#water-at-coarse-levels)
and [maths §7](world-model-math.md#7-downsample-rules).

## 9. Brick-granular propagation

After an edit at level 0, `World::propagate_changed` (`propagate.rs`)
rebuilds only the coarse bricks above the level 0 bricks that actually
changed. It goes level by level and continues upwards only from coarse
bricks that changed in turn. A coarse chunk that is itself unloaded is
left to the streamer, which derives it from level 0 by the same rule
when it loads
([editing.md](editing.md#coarse-chunks-are-derived-never-stored));
in a world without a chunk base it is rebuilt whole when its fine
children are loaded. A coarse brick whose fine chunk is unloaded or
outside the fine window is left alone (`World::coarse_source`,
`propagate.rs`).

- **The result** equals what the derivation gives on load, brick for
  brick (they part only above a brick written back to exactly its
  generated content, as everywhere; [world-model-math §8](world-model-math.md#8-propagation-index-maths)).
  Every coarse brick written is marked for upload and noted as a
  changed brick, as a window write is. Coarse levels are not state: the
  state hash does not move.
- **A level of 64 or more coarse bricks** (such as a fire's 3,600 written
  bricks per tick) rebuilds them on the pool, a read of the level
  below, then writes them in key order; with a whole coarse chunk to
  rebuild in the level the bricks go one by one as before.
- **Counters** (`World::propagation_stats`, never state): coarse bricks
  written. The offscreen bench
  reports them per frame with the renderer's changed bricks
  (`RendererStats::changed_bricks`). No allocation per change:
  `World::propagate_changed_in` takes the caller's buffer (the tick's),
  the per-level list is reused.

Why brick-granular: rebuilding the ~8 whole coarse chunks around a radius
2 m sphere costs 3.2 ms and re-uploads about 4k bricks. It also replaces
generator-made coarse bricks around the edit with downsampled ones, which
differ slightly (grass blades) and show as a square patch from afar. With
brick-granular propagation, `--edit-bench 100` measures 0.78 ms of CPU for
undo snapshot, level 0 apply and propagation together (ARCHITECTURE §4.5). The
test `brick_propagation_matches_whole_chunk_rebuild` (`propagate.rs`)
proves both paths give the same voxels.

Edits themselves are applied at level 0 only; see
[editing.md](editing.md).

## 10. Dirty tracking and the GPU mirror contract

`DirtyTracker` (`crates/lithium-core/src/dirty.rs`) records brick pool
indices, chunk pool indices, and per level a bitset of table slots whose
reference changed. Every mutation path marks what it touched
(`store_brick`, `insert_packed`, `evict_chunk`, `move_window`). The GPU
mirror reads the sets once per frame and clears them.

The contract (`crates/lithium-render/src/gpu_world/upload.rs`):

1. **The CPU is the source of truth.** The GPU never allocates or edits
   world data.
2. **Indices are shared.** Brick `i` on the CPU is brick `i` on the GPU.
3. **Upload order protects references.** Dirty bricks go first, merged
   into runs (gaps up to 8 entries are filled with current CPU data),
   within a per-frame byte budget (64 MiB by default) and a time budget
   (`GpuWorld::budget_ms`, 4 ms by default, the machine setting
   `streaming.upload_budget_ms`; at least one run is written a frame, so
   uploads always progress; a byte budget below one entry still writes
   one entry a frame per table). Chunks upload only
   once no brick is pending. Indices are recycled (an evicted chunk's
   bricks go to the next chunk inserted), so while any chunk is pending
   the level tables are written with every reference to a pending chunk
   replaced by `UNLOADED` (the coarser level shows there for those frames)
   and rewritten unmasked once the chunks land: a GPU table only ever
   references chunks whose contents and bricks match the CPU
   (`gpu_world/upload.rs`, tested against a CPU model of the
   buffers). A dirty level's table whose window did not move and that
   masks nothing is patched: only its dirty slots are recomputed,
   plus, when the set of `EMPTY` chunks changed and the distance field was
   recomputed (rereading only the occupancy rows of the dirty slots), the
   cells whose distance changed (the old and new fields compared),
   and only the span of changed slots is written; a moved or
   masked table is built whole (the pending set is a bit set over chunk
   indices, the window's slot maps are cached until the window moves).
4. **Derived per-level data is recomputed on table upload**: `origin_mod`
   and `solid_top_m` (`gpu_world.rs`; the top row comes from the distance
   field's occupancy rows, `LevelDistances::top_occupied_row`), which the
   tracer uses
   ([traversal.md](traversal.md#7-the-solid-top-clip)).

A radius 2 m carve uploads roughly 155 KB in 24 writes for 0.08 ms of
CPU. Streaming budgets are in [streaming.md](streaming.md).

## 11. Attribute layers

An attribute layer is per-voxel data that is not a material: a water fill
level, a wind weight, a temperature, a colour. `AttributeLayer<T>`
(`crates/lithium-core/src/attr.rs`) stores one page of 512 values of `T`
per brick that has data, in an ordered map keyed by the brick's **global
level 0 coordinate** (`voxel >> 3`), not by its pool index. Three reasons:

- Uniform bricks have no pool slot, yet they are exactly the underground
  stone that damage, temperature or grain data must attach to.
- `store_brick` frees and reallocates pool slots as bricks change between
  mixed, uniform and empty, so a pool-keyed page would be lost or attached
  to an unrelated brick.
- Pool indices differ between machines because streaming order differs;
  networked and saved state must use stable ids
  ([networking-readiness.md](networking-readiness.md)).

**The world's layers.** `World::attributes` (`AttributeSet`,
`crates/lithium-core/src/attr/set.rs`) holds up to four `u32` layers
(`World::register_attribute_layer(name)`) and one page table they share:
a brick with data in any layer has a **stable GPU page index** for as
long as it has data. `World::set_attribute(layer, voxel, value)` writes
one value; `World::attribute(layer, voxel)` reads it.

- **Created on first write.** A write needs the voxel's level 0 chunk
  loaded and its brick not empty. A uniform brick is *materialised* into
  a pool brick of the same voxels first, so the GPU can index it (nothing
  visible changes and the chunk is not marked edited).
- **Kept while the brick changes.** When `store_brick` gives the brick a
  new pool slot, the page follows it. While the brick is stored as a
  uniform reference again (an edit filled it with one material) the CPU
  keeps the data and the GPU sees no page there until the next write.
- **Dropped** when the brick becomes empty, and for all bricks of a level
  0 chunk that is evicted, leaves the window or is replaced whole, and by
  `World::reset`. A layer that must survive eviction (such as water) keeps its
  own store and is saved with the chunk.

**On the GPU** (§10 of this page; ARCHITECTURE §6.1): `attr_pages`
(binding 7) holds 2048 `u32`s per page, the four layers one after another;
`attr_index` (binding 5) holds a page index per **pool slot**. The
mirror uploads dirty pages first, in the same per-frame budget as bricks
(bricks wait while a page waits), and rewrites the `attr_index` entries of
every brick run it uploads from `World::attr_page_of_slot`. That function
checks that the page's brick still lives in the slot, so a slot recycled
for another chunk never shows the old page. Shaders read
`attr_lookup(brick, voxel_index)` (the offset of layer 0, or `ATTR_NONE`)
or `attr_value(brick, voxel_index, layer, fallback)` in
`crates/lithium-render/shaders/world.wgsl`. A brick that has a page reads 0 for layers without
data.

**The structure layer.**
`World::structure_layer` (`StructureLayer`,
`crates/lithium-core/src/attr/structure.rs`) is a CPU-only
`AttributeLayer<u8>`, level 0 only, with a page only where some byte is
non-zero; nothing renders it, so it has no GPU page and frames are
unchanged. (Not `crate::structure`, the tree rasterisers.) Each voxel's
`StructureByte` packs three fields, the constants named once on the type:

| Bits | Field | Values |
|---|---|---|
| 0-3 | grain | 0 none, 1-13 the axis (`destruct/grain.rs` `AXES` index + 1) |
| 4-6 | piece colour | 0 not a piece, 1-7 a piece (touching pieces differ) |
| 7 | built | a player placed the voxel |

`World::structure(v)` reads a byte, `World::set_structure(v, byte)` writes
one (the chunk must be loaded and the voxel solid). Its rules differ from
the GPU layers' because the byte belongs to the voxel, not to the storage:

- **Air has byte 0.** Every level 0 `store_brick` that turns a voxel to
  air clears its byte (one map lookup per store, skipped while the layer
  is empty); a page whose bytes are all zero is freed.
- **Another material keeps only built.** Every
  level 0 store compares a brick that has a page with what it held: a
  voxel that became another material (plank to ember or charcoal, dirt
  to grass, stone painted over with dirt) keeps only its built bit, since
  colour and grain described the old material's piece. A piece voxel
  (colour 1-7) becomes *residue* instead: built, colour 0, grain field 15
  (`StructureByte::RESIDUE_BYTE`), and residue stays residue, so
  the piece load check can tell a burnt plank's embers and charcoal from
  a brush's solid (residue grounds nothing). A voxel whose material
  changes keeps only its built bit; there is no exception for wear,
  which never changes a material. The store applies it, so every writer follows it: rules (fire, grass,
  reactions, data rules), the partitioned passes, the water write-back,
  the burn-out settle, destroy and brushes. Writers that
  set bytes (placement, stamps, the edit command, undo) write them after
  the store.
- **Uniform keeps the page.** A storage brick collapsing to a uniform
  reference keeps its bytes (a wall interior can be one material with
  varying piece colours). No brick is materialised for it.
- **It travels with the edited store.** Setting a byte marks the chunk
  edited, so every page lives in an edited chunk. `pack_chunk` copies a
  level 0 chunk's pages into `PackedChunk::structure`; a stashed chunk
  takes them into the store and `insert_packed` installs them again when
  the chunk comes back; eviction, a window move and a whole-chunk
  replacement drop the live pages after the stash. Saves write them
  per level 0 chunk ([editing.md](editing.md#saves-only-the-edits)).
- **Undo restores them exactly.** Each level 0 `BrickPatch` carries its
  brick's page, written back after the brick ([editing.md](editing.md#undo-and-redo)).
- **The edit command sets built.** Voxels a brush command changes to its
  material get exactly `BUILT` (grain and colour cleared: the old fields
  described the old voxel); unchanged voxels keep theirs, and direct
  `apply_edit` writes follow the material rule above.
- **State hash.** `World::state_hash` folds in the edited chunks' pages
  (live or stored alike) only when some page exists, so a world without
  structure bytes hashes as before.
- **Objects own pages.** A cut or a debris object takes its
  voxels' bytes along (`VoxelObject::structure`, keyed by object brick
  index; [objects-physics.md](objects-physics.md#what-an-object-is)) and
  a stamp writes them back with the grain turned with the object.

The GPU `u32` layers are neither snapshotted by undo nor saved: their
only engine user is the water's display copy, which `World::water_levels`
and the water simulation rewrite every tick, so restoring it from an
undo entry would show levels the simulation no longer has. Damage is wear
in its own CPU layer, `World::wear`, mirrored to a GPU attribute layer
for display ([destruction.md](destruction.md#hits-to-break)).

## 12. Memory

The edited store keeps a level 0 chunk outside its window as its
changes from the generator's chunk ([editing.md](editing.md#edited-level-0-chunks-keep-only-their-changes)):
a crater costs about 3 KB per chunk instead of 49 KB, a layer of snow
9 KB instead of 63 KB. A live edited level 0 chunk holds a 4 KB touch
table and a 576-byte copy of each touched mixed brick's previous
content beside its pool bricks. Coarse
chunks are not stored at all: one over edits is derived from
level 0 on a stream worker when it loads. Saves write the same deltas
and no coarse chunks.
The store has a soft cap, `WorldConfig::edited_store_cap_bytes` (1 GiB
by default): over it new brush edits fail with `EditedStoreFull`, and
stashing never drops a chunk.

Per item: a brick is 576 bytes, a chunk 2112 bytes, a table slot 4 bytes.
The brick pool is sized for what the windows hold at worst
(`worst_brick_pool`: 2.44M bricks, 1,342 MiB, at six levels with a 96 m
simulation distance), and the chunk pool is sized from the windows
(`chunk_capacity_for`). The GPU buffers per brick slot are allocated
once for the whole pool (ARCHITECTURE §6.3: 1,678 MB of bricks and
receiving bricks at six levels), as the chunk buffers are. Formulas and totals:
[maths §11](world-model-math.md#11-memory-model).

**Surfaces do not shrink with voxel size.** Coarse levels cost little for
*volume*, but every level's window spans the same number of brick columns
(31x31 chunks of 8x8 bricks, about 61k columns), and a terrain surface
crosses about one brick per column at any scale. So every level costs
about the same for surfaces: the four 31-wide cubes of the first four
levels hold about 546k bricks at the spawn. Memory, not time, is the
budget to watch when adding world detail.

## 13. Configuring and extending the world

What a game built on Lithium can change, all in `lithium-core` (the
game-facing names are in `lithium_core::prelude`):

| Want | Use | Notes |
|---|---|---|
| More or fewer LOD levels | `WorldConfig::with_level_count(n)` | 1 to 8 (`MAX_LEVELS`); the last level traces to infinity |
| Window side | `LevelConfig::cubes(n, window)`, or the app's `ViewSettings { window }` | at most 32; odd sides centre the camera chunk exactly |
| Different windows or distances | `WorldConfig::from_levels(Vec<LevelConfig>)` | keep each finite distance at or below `inscribed_distance`; `dims.x + dims.y + dims.z` must be at most 98 (`MAX_WINDOW_DIM_SUM`, the chunk step cap of 96 plus 2); `WorldConfig::validate` rejects larger windows and `World::new` panics on them (see [traversal-math §14](traversal-math.md#14-iteration-accounting-and-caps)) |
| A smaller or larger brick ceiling | `WorldConfig::brick_pool_capacity`, `--brick-capacity` | The pool and the GPU buffers grow to what the windows need up to it; the renderer lowers it to one binding |
| Memory for edits kept outside the window | `WorldConfig::edited_store_cap_bytes` | 1 GiB by default; over it new brush edits fail with `EditedStoreFull` |
| New materials | a content pack's `materials.toml`, or `MaterialRegistry::register` / `register_look` | names are the identity in saves; registration closes at the first step (`World::close_registration`, called by `Session::step`), and saves record `MaterialRegistry::version()` |
| Custom terrain | generator stages (`lithium-gen`, [streaming.md](streaming.md#generator-stages)) or a whole `ChunkGenerator` | coarse levels are generated directly, not downsampled |
| Game-defined world changes | a `CommandHandler` in `World::commands` ([editing.md](editing.md#commands)) | closes with the materials; recordings map its id by name |
| Read voxels and objects | `get_voxel`, `sample_solid`, `raycast`, `World::object(serial)` | hits and contacts name objects by serial |
| Write voxels | commands (`World::issue`); inside a handler `edit_brick` plus `propagate_changed` | coarse levels and undo follow the command path ([editing.md](editing.md)) |
| Per-voxel data | `AttributeLayer<T>`, `World::register_attribute_layer` | keyed by global brick coordinate ([§11](#11-attribute-layers)) |

Engine internals stay public for the sibling crates but are not game API:
the pools and `BrickRef`/`ChunkRef`, `ChunkData`,
`Level`, `DirtyTracker`, `EditedChunks` and `ObjectId` slots, which
`lithium-render` mirrors and `lithium-stream` fills. A game never keeps
one: they depend on streaming order and differ between machines. The registries and their persisted identities are
summarised in [extending.md, "Registries: one story"](extending.md#registries-one-story).

## 14. Rejected designs

- **Sparse voxel octree or DAG.** Good at storage and rendering, bad at
  O(1) edits, streaming and GPU mirroring. A flat three-level brickmap with masks gives
  most of a tree's traversal speed.
- **Majority downsampling.** Dissolves thin content (section 8).
- **Whole-chunk propagation.** Slower and visible as square patches
  (section 9).
- **A growable pool.** Stalled frames by up to 125 ms (section 5).
- **Per-voxel colour storage.** A hash in the shader gives the variation
  for free (section 2).
- **Remapping between CPU and GPU indices.** Shared indices make the
  mirror a byte copy.

## 15. Known issues

- Coarse geometry is fatter than the fine geometry under it (the
  any-rule), which is why secondary rays never trace a finer level than
  the one they start from (section 8).
- Memory scales with surface area at every level, not with volume
  (section 12): a rich view needs a larger brick pool, and a full pool
  leaves the farthest chunks unloaded.
- Coarse levels are not edited directly: an edit at level 0 reaches them
  only through propagation (section 9).

## 16. Generation: bit-exact and versioned

The world is a generator plus edits, and every client can
generate terrain itself and receive only edits and commands
([networking-readiness.md](networking-readiness.md)). That only works if
the generator gives the *same bits* on every machine, not just on every
run of one build. Floating-point `+ - * /` and `sqrt` are exactly
specified by IEEE 754 and Rust never fuses them, so the risks are the
functions whose last bit is left to the platform: `sin` and `cos` (platform
maths libraries disagree on about 3 % of inputs
against pure-Rust `libm`), and `powi`, an LLVM intrinsic with no
exactness promise.

- **Pure-Rust trigonometry.** `lithium_gen::math::{sin, cos}` call the
  `libm` crate (built without its `arch` feature), used by the grass wind
  field, tree branch and blob directions and log orientations
  (`crates/lithium-gen/src/math/mod.rs`). The noise library
  (`lithium-gen::math::noise`)
  uses only `+ - * /`, `floor`, `abs` and `sqrt` on integer lattice
  hashes, which are exact, and pins its values in tests
  ([generation-math.md §2](generation-math.md#2-the-noise-library)).
- **Forbidden methods.** `clippy.toml` in `lithium-gen` and
  `lithium-core` rejects `f32`/`f64` trigonometry, `powi`, `powf`,
  `exp`, `ln` and `mul_add`; `.cargo/config.toml` explains why no
  `target-cpu=native` may be set for shared worlds. The one allowed use in
  core is the palette's sRGB conversion (presentation only). The brush
  sphere test squares with a multiply.
- **Identity.** `lithium_gen::GENERATOR_VERSION`
  and `TerrainConfig::stable_hash()` (seed and cave level, fixed
  algorithm) name a generator; recordings and saves store both and refuse
  a mismatch, as does the network handshake.
- **Golden hashes.** `crates/lithium-gen/tests/golden.rs` checks the
  content hashes of generated chunks of seed 1: the
  surface chunk at the origin at all four levels, a cave chunk, both
  chunks of a tree trunk on a chunk border, and chunks of the shore, sea,
  lake, river and other landform generators. The hashes must match on
  every platform. Generation is also thread-count independent
  (`generation_is_thread_count_independent` in `lithium-stream`).

## Read next

- [world-model-math.md](world-model-math.md): bit layouts, index
  arithmetic, downsample formulas, memory model.
- [traversal.md](traversal.md): how rays walk this structure.
- [streaming.md](streaming.md): how windows are filled and emptied.
- [editing.md](editing.md): brushes, undo and saves on top of this model.
- [README.md](README.md): all systems.
