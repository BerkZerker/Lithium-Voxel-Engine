# Traversal

How a ray finds the first solid voxel: three nested grid walks (chunks,
bricks, voxels) inside a loop over clipmap levels, an exact beam pre-pass
for primary rays, and a CPU twin that must agree with the GPU.

Paths are relative to the repository root, except that shader files are
named bare (`trace.wgsl`) and live in `crates/lithium-render/shaders/`.
Equations, pseudocode and
proofs are on [traversal-math.md](traversal-math.md). The data being walked
is described in [world-model.md](world-model.md).

## Contents

1. [Where it sits](#1-where-it-sits)
2. [The shape of a trace](#2-the-shape-of-a-trace)
3. [Choosing a level](#3-choosing-a-level)
3a. [The hand-over blend](#3a-the-hand-over-blend)
4. [Uniform cells](#4-uniform-cells)
5. [Unloaded chunks fall back to coarser levels](#5-unloaded-chunks-fall-back-to-coarser-levels)
6. [Secondary rays start at the hit's level](#6-secondary-rays-start-at-the-hits-level)
7. [The solid-top clip](#7-the-solid-top-clip)
8. [The beam pre-pass](#8-the-beam-pre-pass)
9. [Exact skips: tight brick boxes and Chebyshev jumps](#9-exact-skips-tight-brick-boxes-and-chebyshev-jumps)
10. [Objects](#10-objects)
10a. [Translucent voxels: `TRACE_TRANSLUCENT`](#10a-translucent-voxels-trace_translucent)
10b. [Trace backends: the compute DDA and hardware ray queries](#10b-trace-backends-the-compute-dda-and-hardware-ray-queries)
10c. [Swaying foliage](#10c-swaying-foliage)
11. [GPU-only and shared parts](#11-gpu-only-and-shared-parts)
12. [The parity tests](#12-the-parity-tests)
13. [Code generation lessons](#13-code-generation-lessons)
14. [Measured numbers](#14-measured-numbers)
15. [Ray-query measurements](#15-ray-query-measurements)
16. [Using and extending the tracer](#16-using-and-extending-the-tracer)
17. [Rejected designs](#17-rejected-designs)

## 1. Where it sits

`trace()` in `trace.wgsl` is the only GPU function that knows
the world's structure (ARCHITECTURE §5). Its callers:

- the **primary pass** (`primary.wgsl`): one ray per pixel into
  the G-buffer, started at its tile's beam distance;
- the **lighting pass** (`lighting.wgsl`): sun shadow rays, one
  bounce ray per pixel and a shadow ray at each bounce hit, all through
  `trace_secondary` (`secondary.wgsl`); see [lighting.md](lighting.md);
- the **beam pre-pass** (`beam.wgsl`), which reads the same masks
  with box tests rather than rays (section 8).

The CPU twin is `World::trace_from_level` and friends in
`crates/lithium-core/src/raycast.rs`, written to mirror the shader line for
line with the same constants. The app uses it for brush and carve picking
(`crates/lithium-app/src/brush.rs`, `carve.rs`), for dropping objects
and demo props onto the ground, and for the `--lod-report` and
`--trace-report` tools. Both tracers are tested against each other and the
CPU one against a brute-force stepper (section 12).

## 2. The shape of a trace

A trace is three nested Amanatides-Woo grid walks (DDAs) inside a level
loop:

1. **Level loop** (`trace_world`, `trace.wgsl`; `raycast/levels.rs`):
   pick the finest level whose window contains the current point and whose
   trace distance reaches it, walk that level up to where the ray leaves
   the window or the distance, then step a hair past that point and pick
   again. "Window" here is the level's *traced box*: level 0's simulation
   margin (`Level::trace_margin`) is loaded but never traced, and the
   GPU's level uniform describes the box (its origin, base and extent; the
   table keeps the window's toroidal size).
2. **Chunk walk** (`trace_level`, `trace.wgsl`; `raycast/walk.rs`):
   walk the level's chunk table. Empty chunks cost one table read;
   uniform chunks hit at once; mixed chunks are entered.
3. **Brick walk** (`trace_chunk`, `trace.wgsl`; `raycast/walk.rs`): walk
   the chunk's 8^3 bricks, testing the chunk's brick mask first. Empty
   bricks cost one bit test; uniform bricks hit at once; mixed bricks are
   entered.
4. **Voxel walk** (`trace_brick`, `trace.wgsl`; `raycast/walk.rs`): walk
   the brick's 8^3 voxels testing mask bits held in a register; read the
   material byte only on the hit.

**Restart-style descent, not a stack.** Each nested walk starts afresh at
the point where the ray entered its cell: the start cell is the entry
point clamped into the parent cell, and its stepping state is computed from
scratch. Restarting costs a few operations and keeps error from
accumulating across levels. Positions are clamped into the cell, never
nudged by an epsilon, avoiding cracks at cell faces. GigaVoxels'
kd-restart (Crassin et al.) and Arbore et al. favour the same style for
shallow hierarchies.

Each level traces in that level's own voxel space, but the ray parameter
`t` means the same distance at every level, so hits from different levels
compare directly ([maths §1](traversal-math.md#1-ray-spaces-and-the-meaning-of-t)).

A hit reports `t`, the outward normal of the face entered, the material,
the level, the voxel coordinate at that level, the step count and which
object was hit (`Hit`, `raycast.rs`; `trace.wgsl`).
The normal is never zero, even for a ray that starts inside solid
([maths §5](traversal-math.md#5-uniform-cell-hits)).

## 3. Choosing a level

The level loop (`select_level`, `trace.wgsl`; `select_level_rel`,
`raycast.rs`) always takes the finest level that both contains the
point and reaches its distance. With the default 60/120/240 m distances the
rings are spheres inside their windows, so a ray hands from level 0 to 1 at
60 m, to 2 at 120 m and to 3 at 240 m, where a voxel is about 0.8 pixels at
1080p ([world-model-math §6](world-model-math.md#6-window-geometry-and-trace-distances)).
Level switches are capped at 16 per ray (`MAX_LEVEL_SWITCHES`,
`raycast.rs`): one per level plus two per unloaded run.

A ray that starts outside its `min_level`'s window (a CPU pick or tool
ray from afar) ends each coarse level's span where it enters the
window just finer (the windows nest, so that is the next one it can
enter), and reads that level from there, as `World::sample_level` does.
Renderer rays all start inside, so the GPU tracer compiles this only
with the `TRACE_OUTSIDE` override (`passes::OUTSIDE_CONSTANT`), which
only the GPU-vs-CPU tests set: compiled in and never taken it cost the
primary pass 1.4 %.

## 3a. The hand-over blend

On by default (`RenderSettings::lod_blend`, `--lod-blend on|off`). At
grazing views a coarse level reads darker than the fine one before it
(past the 120 m ring about 15 %: fine grass blades hide bare dirt and
gravel, flat coarse voxels cannot), and the ring shows as a step; chunks
streaming in pop the same way. The blend turns the step into a ramp.
With `FRAME_FLAG_LOD_BLEND` active, the primary pass gives each pixel a
cut `u` in [0, 1) each frame (interleaved gradient noise moved by the
golden ratio each frame, `primary.wgsl` `lod_blend_noise`) and its ray
hands every level over at `(1 - LOD_BLEND_BAND u)` of the level's trace
distance (`trace.wgsl` `trace_lod_cut`, `level_reach`; the band is the
outer quarter). A surface in a level's band then shows the coarse level
with a probability growing from 0 at the band's inner edge to 1 at the
ring, and the TAA averages the pixels' picks into a gradient. Only
primary rays blend; secondary rays start at their hit's level as before
(§6), and the hand-over never moves outward, so no ray reads a level
past its trace distance. The beam pre-pass (§8) counts a level as
covering a segment only to the band's inner edge while the blend is on,
so its skips stay conservative (`--beam-check --lod-blend on` reports
identical frames).

The CPU twin (`raycast/levels.rs`, the GPU-vs-CPU trace test, the
`--lod-report` ring rule) always hands over exactly at the trace
distance: the cut is 0 everywhere but the primary pass with the blend
on, so with it off the GPU and CPU traces agree exactly, and with it
on a primary pixel in a band may legitimately sit one level coarser than
the CPU's.

On a grazing meadow view, turning the blend on spreads a 25 % brightness
step over ~5 pixel rows into a smooth ramp over ~40 rows without
requiring per-level albedo hacks. Measured at 1920x1080 on a mid-range
desktop GPU: primary goes from 1.36 to 1.85 ms (near and grazing), beam
+0.02 ms, total GPU frame 7.19 to 7.64 ms (+6-7 %; warp divergence
across the band rather than additional steps).

## 4. Uniform cells

A uniform chunk or brick is fully solid with one material and has no
memory behind it. The tracer hits it at the face where the ray entered,
without descending: the hit voxel is the entry point clamped into the cell,
and the normal is the face of the last step. When there was no step yet
(the ray started inside the cell, or a level switch landed inside it) the
face is worked out at voxel size from the ray direction
(`uniform_cell_hit`, `trace.wgsl`; `raycast/walk.rs`; derivation in
[maths §5](traversal-math.md#5-uniform-cell-hits)). Underground, this is
what makes rays that reach rock almost free.

## 5. Unloaded chunks fall back to coarser levels

A chunk still streaming in must not render as a hole. A run of consecutive
`UNLOADED` chunks at level L is reported back to the level loop as a span;
the loop traces exactly that span at coarser levels, then drops back to the
finest level (`trace_level` run handling, `trace.wgsl`;
`trace_world`, `trace.wgsl`). The coarsest level reads unloaded as
air. The rule is simple to state: every point is read from the finest level
whose window contains it, whose trace distance reaches it and whose chunk
there is loaded (`World::sample_level`, `raycast/levels.rs`, which the
brute-force test uses as its definition). With everything loaded the
fallback is never entered.

## 6. Secondary rays start at the hit's level

A shadow or bounce ray leaving a surface found at level L starts its level
loop at L and never traces a finer level (`min_level` argument of
`trace_world`; `World::trace_from_level`, `raycast/levels.rs`).

**Why.** Coarse levels are built with the any-rule, so coarse geometry is
fatter than the fine geometry under it
([world-model.md](world-model.md#8-lod-downsampling)). A ray leaving a
coarse surface sits slightly above or inside the finer surface under it. If
it were allowed to fall back to the finer level it would immediately hit
that finer detail and shadow itself, producing a dark self-shadowed band
beyond the level 0 distance.

The lighting pass goes further and steps *coarser* with distance
(`trace_secondary_world`, `secondary.wgsl`): a first segment of a few
voxels at the hit's level clears the surface's own detail, then each
segment doubles in length and moves one level coarser. Distant occluders
only need coarse detail; this is the voxel equivalent of a cone footprint.
Sun, bounce and bounce-shadow rays use 160-voxel first segments
(`secondary.wgsl`, `lighting.wgsl`; 16 m at level 0). Shorter first
segments (8 and 4 voxels) let the coarse levels' any-rule close canopy
gaps and block sun, sky and bounce light on forest floors. The
schedule is in [maths §9](traversal-math.md#9-secondary-ray-segments).
Rays that show the world to the camera by way of a surface (reflections,
the view through glass and water) do not step coarser: `trace_view`
traces them with the primary schedule from the surface.

## 7. The solid-top clip

For every level the mirror computes the top face of the highest window row
that holds any chunk that is not `EMPTY` (unloaded counts as solid), each
time it uploads that level's table (`solid_top_row`,
`crates/lithium-render/src/gpu_world.rs`). An upward ray above that
height can only meet empty chunks in that level, so `trace_world` ends the
level's chunk walk there and moves on to the next level as if it had walked
them (`trace.wgsl`). Hits are identical; the CPU tracer still walks
the empty chunks, and the GPU test's "open sky" world checks agreement. It
removes nearly all of the sky cost of high views: at the 60 m camera,
primary goes from 1.81 to 1.43 ms.

## 8. The beam pre-pass

Before the primary pass, one thread per 8x8 pixel tile computes a distance
that **no primary ray of the tile can hit anything before**
(`beam.wgsl`). The primary pass then starts each level's chunk walk
at that distance and does not descend into chunks or bricks that end before
it (`trace_skip_t`, `trace.wgsl`).

**How it stays exact.** All pixel rays of a tile lie inside a circular
cone around their mean direction (the cone contains the four corner rays,
hence every ray between them). The cone is marched in segments; each
segment's bounding box is tested against the occupancy of every level a
primary ray could read there, counting unloaded and uniform cells as solid.
The march stops at the start of the first segment that may touch a solid
voxel. Because every ray in the cone is at least as far along its own
length as along the axis, no ray can hit before that start. It is
conservative by construction, not by a safety margin; the primary pass
subtracts only a rounding margin. Proof sketch:
[maths §10](traversal-math.md#10-the-beam-pre-pass).

**The restart must not change the arithmetic.** The chunk walk normally
accumulates its next-crossing values step by step, so a walk started
further along would round differently. The primary pipeline therefore sets
the override `TRACE_RESTART` (`trace.wgsl`): the chunk walk recomputes
each crossing from the cell on every step, and a restarted chunk is entered
at the latest of its entry planes, bit-identical to the full walk
([maths §11](traversal-math.md#11-why-the-restart-is-bit-identical)).
Secondary rays keep the accumulating form, which is 2 % cheaper for
lighting, because they never restart.

**Alternatives measured and dropped:** ESVO's corner rays minus a constant
(not conservative for thin grass between sample rays); early-exit mask
loops (4x slower than fixed trip counts); several threads per tile;
brick-only granularity (loses most of the primary gain); 3x3x3 chunk boxes.
The march is capped at 48 tests per tile.

Checks: `lithium --offscreen --beam-check` renders a view with the
pre-pass on and off and requires identical G-buffer bits and image bytes;
two GPU tests do the same on random worlds (section 12).

## 9. Exact skips: tight brick boxes and Chebyshev jumps

Two skips leave out the reads of cells that must be empty without
changing which cells a walk visits or the arithmetic it uses, so every hit
is bit-identical to the walk without them; only the iteration count drops.
Each is a pipeline override, and each pass takes the ones that measured
faster for it.

**Tight brick boxes** (`TRACE_BOXES`, on in the lighting pass). For every
chunk pool slot the mirror keeps the box of the chunk's non-empty bricks,
packed into one `u32` and written with every chunk upload (`chunk_boxes`,
`world.wgsl`; `BrickBox`, `crates/lithium-core/src/raycast/bounds.rs`).
The brick walk steps over the cells before the box with its usual step
but without reading the brick mask, and ends at the first cell past the
box (a walk cannot come back into a box it has left). Surface chunks are
mostly air above the ground: a sun ray leaving the ground now ends its
brick walk at the top of the box, and a bounce ray entering a neighbouring
chunk above its terrain crosses the air without mask reads. Lighting is
2.5-3 % faster. In the primary pass it made things 11 % slower, because
primary rays already start near their hit at the beam distance and the
extra loop diverges, so it is off there. A slab test that skipped whole
chunks whose box the ray misses cost more than it saved in both passes and
was dropped. Maths: [§13](traversal-math.md#13-per-chunk-tight-brick-bounds).

**Chebyshev jumps** (`TRACE_JUMPS`, on in the primary pass). Whenever the
mirror uploads a level table it computes, for every window cell, the
Chebyshev distance in chunks to the nearest chunk that is not `EMPTY`
(`UNLOADED` counts as occupied, as for the solid-top clip and the beam),
over window coordinates so no cube wraps around the window
(`LevelDistances`, `crates/lithium-core/src/raycast/distance.rs`). The
distance travels in the `EMPTY` entries of the GPU table itself
(`REF_EMPTY_FAR | k`, `gpu_table_entry` in
`crates/lithium-render/src/gpu_world.rs`), so the walk reads nothing extra.
On an empty chunk at distance two or more, every chunk within one less is
empty too, and the walk jumps to where it leaves that cube. It does not
restart from the exit point (that would round differently): it replays its
own per-axis crossing values and merges them in its own step order, so it
lands on the same chunk with the same `t` values as the step-by-step walk,
in both the accumulating and the `TRACE_RESTART` form
([maths §12](traversal-math.md#12-chebyshev-jumps)). Primary is 1-2 %
faster; lighting was 3 % slower (its rays walk short LOD-stepped segments),
so it is off there. On the CPU tracer, which has neither the beam nor the
solid-top clip, the two skips cut a view's iterations by 40-60 %
(`--trace-report`), whereas on the GPU the beam and the clip already
removed most of what the jumps target.

The CPU tracer takes the boxes by default and the jumps when given a
distance field (`TraceSkips`, `World::trace_skipping`, `ChunkDistances`).
The field costs about 28 microseconds per changed level window on the
CPU, 10 when the set of empty chunks did not change.

## 10. Objects

Dynamic objects are each one chunk's brick table and are traced with the
same brick and voxel walks as the world, after the world and up to the
world hit; the nearer hit wins, the world on a tie (`trace_objects`,
`trace.wgsl`). All of it sits behind the `TRACE_OBJECTS` pipeline
override: a world with no objects runs shaders with no object code and
renders the same bytes at the same cost. The beam distance is a world-only
bound and is cleared while objects are traced. Details:
[objects-physics.md](objects-physics.md).

**Which objects a ray tests.** A loop over every object's box for every
ray grows with the object count and cost 4.5 ms at 3440x1440 with 32
objects, most of it in rays nowhere near one. Every object ray, on both
tracers, walks an object broad phase instead
(`lithium_core::object::cull`, `CullGrid`): a uniform grid over the union
of the object boxes, about eight cells per object (at most 64 a side and
32,768 in all), whose cells list the objects overlapping them in index
order (compressed rows: `cells + 1` offsets, then the items). A grid that
would list more than 32 (object, cell) pairs per object is made coarser,
so its size is bounded by the object count (32 measured fastest, 8 and 64
slower).

The walk (`CullGrid::walk`, GPU twin `trace_object_grid`) clips the ray
to the grid, steps its cells in order and tests an object only in the
cell where the ray enters its box: an entry in an earlier cell was tested
there, one in a later cell will be. So an object spanning many cells
costs one box test per cell it is listed in but one walk, and the walk
stops after the cell holding the best hit so far. The candidates leave
out only objects whose box the ray cannot meet, so the hit is the one the
loop over every object finds (`trace_objects_brute`, the test reference).

- GPU: `gpu_world::object_grid` builds it on the CPU each frame over the
  traced objects (up to `MAX_GPU_OBJECTS`, 4,096) and writes its words
  into the `chunk_boxes` buffer after the chunk slots, so the world
  layout keeps its binding count under Metal's 29; its placement
  and first word are `WorldUniform::object_grid`. A second grid over the
  boxes widened by `OBJECT_GRID_PAD` (0.25 m, `WorldUniform::mover_grid`,
  its words after the first's) answers the light pages' mover tests
  (`object_boxes_hold`, `object_boxes_meet_ray`: is a pixel near a moving
  object, or is one between it and the sun), which looped over every
  object per pixel; listing the padded boxes in the trace grid instead
  made object rays 10 % slower in a dense pile. Primary rays use the same grid
  rather than per-tile object masks, which measured no faster at 32
  objects and grow with tiles times objects.
- CPU: `World::trace_objects` builds the grid over the world's objects in
  their presented poses on the first trace after they change
  (`object::cull_cache`, keyed by `ObjectSet::generation`, the motion
  snap and the hidden serials) and shares it between traces.

## 10a. Translucent voxels: `TRACE_TRANSLUCENT`

Translucent materials (water, glass, ice, stained glass: the
`translucent` flag in `materials.toml`) are surfaces to some rays and
media to others. A primary ray stops at a lake surface like at any
solid; a refracted ray, a sun shadow ray or a bounce ray **crosses** it
and finds the bed, and must know how much light the water or glass took
on the way (stained glass colours the shadow behind it).

- **The flag.** A ray crosses translucent voxels when its
  `trace_skip_translucent` is set on the GPU (`trace_translucent_begin`)
  or `TraceSkips::translucent` on the CPU (`World::trace_through`). It
  then treats them as empty and adds up, per crossing, the path length
  (`trace_translucent_t`, `Transmission::translucent_t`) and the optical
  depth, extinction times length per colour channel
  (`trace_optical_depth`, `Transmission::optical_depth`). The light that
  gets through is `exp(-optical depth)` (`trace_transmittance`,
  `Transmission::transmittance`).
  At a coarse level the first sqrt 3 voxels of path through a run of
  solid translucent cells count `2^-level` of their length:
  a one-voxel pane is a whole coarse voxel thick there, so its tint
  does not change with the LOD of the crossing; the rest of a thick block and liquids
  count whole ([traversal-math §5a](traversal-math.md#5a-crossing-translucent-voxels)).
- **Crossing at the level loop.** The chunk, brick and voxel walks are
  the plain ones: they stop at a translucent cell like at any other. The
  level loop (`trace_level_crossing`, CPU `World::cross_level`) then
  records the cell, a uniform translucent chunk (the sea) or brick whole,
  else the run of voxels of the hit's material the ray crosses one after
  another in its brick (at most `RUN_STEPS`, 22; an edge or corner tie
  ends the run, avoiding running a grazing view under a surface out of
  crossings), from its entry to its exit plane, and traces the level on
  from just past that plane (`CROSS_RESUME`, a thousandth of a voxel
  along the exit axis; an exit through an edge or corner clears every
  plane it meets so slow axes do not round back into the previous cell).
  A restart that starts inside the next cell entered it at the exit
  plane, so a crossing continues from there and an opaque hit keeps its
  exact `t`. At most `MAX_RAY_CROSSINGS` (96) cells per level span; past
  that the next counts as opaque. Materials are tested against a 256-bit
  mask in the world uniform (`WorldUniform::translucent`), not the
  palette. Rays that cross nothing run exactly the plain walk.
- **The override.** All of it sits behind the `TRACE_TRANSLUCENT`
  pipeline override, bound only while the GPU mirror holds translucent
  voxels (`GpuWorld::has_translucent`, counted as bricks, chunks and
  tables upload; a freed slot counts until reused). The tracing passes
  are built in four variants (objects x translucent,
  `passes::trace_variants`). A world without translucent voxels renders
  the same bytes at the same cost: `trace_world` calls
  `trace_level_crossing` or the plain `trace_level` by the override, so
  the plain path stays completely untouched (even a folded-away branch
  inside a walk measured 0.7 % slower primary rays,
  [§13](#13-code-generation-lessons)).
- **Objects.** Translucent voxels of objects are always hits (a cut glass
  pane is shaded as a surface); crossing them would need the object
  crossings ordered against the world's.
- **Physics** uses the material's `flows` flag instead: water is not solid
  to `sample_solid`, object contacts and the player sweep; glass and ice
  are ([objects-physics.md](objects-physics.md)).
- **Moving water's walk** ([water.md](water.md#drawing-columns-and-streams)).
  Moving water is not the voxel grid: in the primary pass only, after
  the world trace, the ray walks the moving water the simulation laid
  out that tick (`MovingWater`; `WaterUniform` and bindings 7-9 and 19
  of the primary pass's group 2) through the box of its bricks
  (`MovingWater::bounds`) up to the world hit: an empty chunk or
  a brick without a page in one step; in a brick with a height page, the
  surface over the cells it crosses (a bilinear patch, met at a
  quadratic's first root, or the water's side), and before that hit the
  pieces of falling water on the brick's fall pages, each a convex slab
  or round rod met where the last plane the ray comes in by lies before
  the first it goes out by (`water_moving.wgsl`, `water_moving`;
  `water_falls.wgsl`, `fall_brick`). It sits behind
  the `WATER_VOXELS` primary override, bound only while there is moving
  water; if the backend's compiler rejects the variant the plain one is
  used with a WARN. `trace.wgsl` is untouched: shadows, bounce, picking
  and the CPU raycast do not see moving water, and the GPU-versus-CPU
  trace tests stay exact. Still water's surface under the waves is its
  own walk (`water_waves.wgsl`, `wave_hit`), also primary only.

The maths is in [traversal-math.md §5a](traversal-math.md#5a-crossing-translucent-voxels);
how lighting uses the crossings is in [lighting.md](lighting.md).

## 10c. Swaying foliage

The walks have no sway code. A compute pass rewrites
the GPU mirror's pool bricks of levels 0 and 1 that may show a swayed
voxel to what `World::swayed_voxel` shows there
([wind.md §6](wind.md#6-how-foliage-moves)), so the
chunk, brick and voxel walks, the beam pre-pass (its voxel tests read the
rewritten occupancy) and the exact skips all see the swayed foliage and
stay exact. The CPU twin is a foliage walk
(`crates/lithium-core/src/raycast/foliage.rs`, `TraceSkips::sway`): the
same cells and arithmetic as the plain walk, with each cell of a pool
brick read as `swayed_voxel` defines it, so a pick lands on the blade on
screen (`World::raycast_shown`). An empty brick next to sway
voxels is drawn through a GPU-only receiving brick that the sway pass
links into its chunk (reference, occupancy bit, brick box) only while it
holds voxels, so the walks still need nothing; the CPU twin reads an
empty brick beside a brick a sway voxel can come from, and walks the
whole chunk (the GPU's box may have grown past the CPU's). Displacing
inside the walks directly was exact but 4.2 ms slower at the near
camera; see [wind.md §12](wind.md#12-rejected-designs). The ray-query
backend's boxes are built from the rest content, so a swayed voxel
outside its brick's rest box is missed by ray-query rays.

## 10b. Trace backends: the compute DDA and hardware ray queries

`trace.wgsl` defines the walks and `trace_world_dda`; `trace_world`, the
name every caller uses, comes from the backend file `trace.wgsl`
includes, `trace_backend.wgsl` (the compute DDA, the default
everywhere). A pipeline built for the ray-query backend
(`passes::TraceBackend::RayQuery`, `ShaderLoader::load_variant`) loads
`trace_rq.wgsl` in its place behind `enable wgpu_ray_query;`, with the
same signature, so `trace()`, `trace_secondary()`, `trace_to_point()` and
the object loop are unchanged. Only the passes that trace from a surface
have a ray-query variant (lighting: sun, bounce, radiance cache and
specular rays; fog; emissive); primary and beam rays start at the camera and
step through every level and stay on the DDA. `--trace-backend
compute|rq|auto` picks the backend per pipeline at startup
(`context::TraceBackends`); `rq` and `auto` need wgpu's experimental ray
queries, and without them (any backend that does not advertise the
feature) the compute DDA is used, silently for `auto` and with a warning
for `rq`. `auto` picks ray queries only where measured faster; on
desktop Vulkan GPUs the compute DDA remains faster for LOD-stepped
lighting rays (§14).

**Structures** (`lithium_render::accel`, `Accel`). One BLAS per non-empty
pool chunk of every level window with one AABB per non-empty brick,
clamped to the brick's solid voxels (a uniform brick's AABB is its
cell); one shared one-box BLAS per level for uniform and unloaded
chunks; one TLAS with an instance per such chunk of every level, masked
by level (bit `l`), its custom data the cell number and level. The
level loop stays `trace_world_dda`'s (hardware traversal has no native
LOD stepping): each level segment is one query of that level's
instances, so a secondary ray costs one query per LOD segment. A
candidate is resolved against the live level table and pools (a stale
instance reads as what the table holds now: a chunk that left the
window or emptied is skipped, one that changed is walked as it is), its
brick walked from its entry with the brick DDA, and the nearest hit
committed. Unloaded chunks and pool chunks whose own BLAS is not built
yet are not hits: the nearest one before the hit ends the segment like
the compute walk's unloaded run, and the level loop falls back to the
coarser level. Crossing rays walk through translucent voxels, and if
they crossed any, a crossing pass adds up the path through every
translucent voxel before the hit in `t` order: rounds of the same query
each take the four nearest candidates after the last one taken and walk
them front to back. The hardware reports candidates in any order, and
the sum depends on the order (a run of solid translucent cells at a
coarse level counts its first voxels thin): summing in arrival order gave
an optical depth up to 20 % low on Metal. Objects are traced
after the world as in the compute backend.

**Upkeep.** Built in full on the first frame, then per frame for the
cells whose table reference or chunk changed (streaming, window moves,
edits), the chunks the upload saw change, and the chunks of dirty bricks
whose tight box changed (`GpuWorld::take_changes`), within
`--rq-build-budget` cells (default 64) or an eighth of the backlog,
whichever is larger; the TLAS is rebuilt in every frame whose instances
changed. Structures are pooled by size class and rebuilt in place (no
refit: a chunk's brick count changes). Streaming cost:
[streaming.md](streaming.md) §4.

**Agreement.** Within a tolerance, not bit for bit
([maths §17](traversal-math.md#17-the-ray-query-backend)): 100 % of
50,000 rays per world agree on voxel, level and material with `t` within
$10^{-2}$ voxel (all but 2 of 250k within $10^{-3}$), the 2 others are
rays crossing water whose `t` differs by 0.016 voxel.

## 11. GPU-only and shared parts

| Part | GPU | CPU | Why it differs |
|---|---|---|---|
| Level loop, three DDAs, tie order, constants | yes | yes | mirrored line for line |
| Uniform-cell hits, entry-face rule, unloaded fallback, `min_level` | yes | yes | |
| Objects after the world | yes | yes | |
| Translucent crossings (`TRACE_TRANSLUCENT`) | yes, translucent variants only; the chunk walk in its own copy | yes, `TraceSkips::translucent` | same cells and sums; the optical depth uses the GPU's `log` and fused multiply-adds (1e-4 relative) |
| Coordinates | level-local (window min corner, render-relative) | absolute level voxels | GPU floats stay small; `t` is the same |
| Branchless steps, no `%`, masks read from the buffer | yes | no | code generation only, same arithmetic |
| Solid-top clip | yes | no | skips only `EMPTY` chunks, hits identical |
| Tight brick boxes | lighting | yes (by default) | exact; measured per pass |
| Chebyshev jumps | primary | with a `ChunkDistances` field | exact; measured per pass; the GPU field travels in the table |
| Beam pre-pass and `TRACE_RESTART` | primary only | no | skips only what cannot hold a hit |
| LOD-stepped secondary segments | lighting (light rays; reflections and refraction take the primary schedule, `trace_view`) | no | a lighting policy built on `min_level` |
| Ray-query backend (`trace_rq.wgsl`) | lighting, fog, emissive, opt-in | no | brick entry by slab test, tolerance §17 of the maths page |

## 12. The parity tests

The guardrail for every traversal change (see `AGENTS.md` — run after
every `trace.wgsl` change):

```
cargo test --release -p lithium-render -- --ignored
```

- `gpu_trace_matches_cpu_raycast`
  (`crates/lithium-render/tests/gpu_trace.rs`): 50,000 random rays
  (some with zero direction components, `t_max` of 2, 30 or 100 m, one in
  five with `min_level` 1), on a random two-level world with unloaded
  level 0 chunks and on an "open sky" world, each at two render origins.
  A hit must match the CPU in voxel, level, normal, material and object,
  with `t` within 0.001 voxel. The only allowed difference is an edge tie
  (entry within float noise of two voxel faces), at most 1 per 1000 rays.
- `gpu_traces_objects_like_the_cpu` (`gpu_trace.rs`): the same with
  turned and moved objects.
- Both run a world with water, glass and stained glass pools (uniform
  water bricks and chunks at both levels) in three modes: the plain
  pipeline, the `TRACE_TRANSLUCENT` pipeline stopping at translucent
  voxels, and crossing them against `World::trace_through` (same hits,
  path length within the hit tolerance per boundary, optical depth
  within that times the densest extinction plus 1e-4 relative); the
  random world runs in the translucent pipeline too. A grazing entry
  widens the `t` tolerance by `1 / |d . n|` (at most 10x), and a ray
  starting inside a voxel within float noise of one face may pick either
  voxel.
- `restarted_traces_are_bit_identical` (`gpu_trace.rs`) and
  `beam_prepass_keeps_frames_identical` (`gpu_trace.rs`): the beam
  restart changes nothing.
- `gpu_trace_matches_cpu_raycast_with_sway`,
  `rewritten_pool_is_the_swayed_world` and
  `moved_windows_and_edits_keep_the_rewrite_exact` (`tests/gpu_sway.rs`):
  after the sway passes, the plain GPU walk and the CPU foliage walk agree
  exactly on 50,000 rays of a sloped meadow with blades and a tree (about
  4,300 swayed hits), at two render origins, with boxes and with jumps,
  after the wind moved on and after it stopped; the rewritten pool equals
  the CPU's swayed voxels. The CPU twin is checked against a brute-force
  stepper over `swayed_voxel` (`raycast::tests_sway`).
- `exact_skips_keep_traces_bit_identical` (`gpu_trace.rs`): the tight
  brick boxes, the Chebyshev jumps and both, against the walk without
  them, bit for bit, in the accumulating and the `TRACE_RESTART` form, on
  four worlds including a sparse one with wide empty regions.
  The CPU twins are `exact_skips_keep_hits_bit_identical` and
  `chebyshev_jumps_keep_hits_bit_identical`; the distance field and the
  box are checked against brute force (`distance_field_matches_brute_force`,
  `box_matches_brute_force_on_random_masks`).

The CPU tracer is in turn tested against a brute-force stepper that walks
each ray in steps of 1/100 of a level 0 voxel and bisects the first solid
sample (`crates/lithium-core/src/raycast/tests.rs`), on one- and
two-level random worlds, with unloaded chunks, rays starting inside solid,
and `min_level`. These run in plain `cargo test`.

## 13. Code generation lessons

Rules for anyone touching `trace.wgsl`:

- **No local arrays.** naga keeps a dynamically indexed function-scope
  array in memory. Copying the eight mask words into one cost 14 % of the
  primary pass; reading the word from the storage buffer (cached) is
  faster. The voxel walk keeps the current z-slice word in a register and
  reloads it only on z steps.
- **No runtime branch per brick read.** Reading a brick from one of two
  bindings by a compare on its slot cost the primary pass 5 % and
  the lighting 8-17 % at the three cameras even with the second never
  taken, so the bricks lie in one buffer of a fixed size (ARCHITECTURE §6.3).
- **No integer `%` or `/` in the hot loops.** The toroidal slot uses a
  precomputed origin remainder and one conditional subtract per axis
  (`toroidal_slot`, `trace.wgsl`).
- **No dynamic vector indexing.** `v[axis]` with a runtime axis compiled to
  branches. A step builds a one-hot mask of the smallest component and
  updates the cell, crossings and normal with `select` (`argmin_mask`,
  `trace.wgsl`).
- **Registers are occupancy.** Object code compiled in but skipped at run
  time cost 0.14 ms per frame; pipeline overrides keep unused paths out of
  the binary.
- **Even folded-away branches are not free.** `if (OVERRIDE && ...)` as
  a branch of the chunk walk's `else if` chain cost the primary pass
  0.7 % and the lighting pass 0.5 % with the override false (a
  short-circuit `&&` lowers to control flow before the constant folds).
  `if (OVERRIDE) { ... }` blocks inside the brick walk measured free;
  the chunk walk's translucent case lives in its own function entered
  from an `if (TRACE_TRANSLUCENT)` branch.
- **Keep the walks minimal.** A "cross this voxel and walk on" branch
  inside the voxel loop made every lighting ray 0.8 ms slower at 1080p
  (27 %) whether it crossed anything or not, and the same at the brick
  walk still cost 0.3 ms; handled at the level loop by restarting the
  plain walk, crossings cost only the rays that cross.
- **Driver crash.** The NVIDIA 595 Vulkan compiler crashed (SIGSEGV in
  `create_compute_pipeline`) on an integer vector division `v / size` in
  `translucent_cell_exit`; bit shifts compile cleanly.
- **No forced loop bounds.** naga's `force_loop_bounding` (on by default
  in wgpu) wraps every loop in a 64-bit iteration counter. Every loop in
  the shaders terminates by construction, so `shader::wgsl_module`
  compiles the modules without it (`create_shader_module_trusted`):
  frames got 7-10 % faster on a mid-range desktop GPU (primary -18 %,
  lighting -9 %, à-trous -12 %), byte-identical. The fog's
  `fog_integrate` and the sky tables keep the bound
  (`shader::LOOP_BOUNDED_ENTRIES`): without it the driver rounds their
  marches differently. A new loop must have a bound or an obvious end.
- **Overlap dependent loads where the walk allows it.** With
  `TRACE_BOXES` (the secondary-ray passes) the brick walk loads a cell's
  brick ref together with its mask word instead of after the mask test
  (lighting -0.4 to -0.8 %); the primary pass measured slower with it
  and keeps the load behind the test. Keeping the chunk's mask word in a
  register across steps (as the voxel walk does) was slower for lighting
  (+4 %).
- **Measure, don't guess.** Each change is kept only if the three-camera
  bench improves and the parity test stays exact.

## 14. Measured numbers

Measured at 1920x1080 on a mid-range desktop GPU (Vulkan), each row adding
its change to the ones above:

| Change | Primary ms (default camera) | Note |
|---|---|---|
| Plain DDA | 2.91 | |
| Masks read from buffer | 2.51 | |
| Toroidal slot without `%` | 1.93 | |
| Branchless step | 1.70 | |
| `origin_mod` precomputed | 1.67 | |
| Solid-top clip | 1.60 | high view 1.81 to 1.43 |
| Beam pre-pass with restart | 1.04 plus 0.15 beam | 1.59 without beam; high view 1.54 to 1.05 |
| Chebyshev jumps (primary) + brick boxes (lighting) | 1.047 (from 1.054) | lighting 3.89 to 3.79; frame -1.4 to -1.9 % across cameras |
| Object broad-phase grid | — | 32 objects at 1080p: 7.55 to 7.00 ms; 3440x1440: 16.81 to 15.56 ms; no-object frames unchanged |

Primary iterations per pixel at the default camera dropped from 79.2 to
41.2 with the beam. Heat map analysis identified sky rays, the horizon
band, tree silhouettes and grass at grazing angles as the expensive cases;
the solid-top clip and the beam removed most of the sky and near-air cost.
Remaining hot spots: the horizon band where rays run parallel to L1-L3
terrain, tree silhouettes, and grazing grass.

## 15. Ray-query measurements

At 1920x1080 on a desktop Vulkan GPU, lighting pass mean, compute DDA
against ray queries: near 2.20 vs 10.71 ms, grazing 2.07 vs 9.82 ms, high
1.78 vs 2.10 ms, forest 3.04 vs 2.48 ms (the one view where ray queries
win, with few tall bricks). In a 50 m/s flight: 1.15 vs 2.73 ms, plus
0.54 ms of acceleration structure builds and 1.6 ms of main-thread CPU.

Grass is the bottleneck: its brick AABBs fill the space above the ground,
and a ray walks every box it enters before the nearest hit is known.
Ending each query at the first hit only reduced near from 10.7 to 8.4 ms
and is incorrect for bounce rays. That is why the compute DDA is the
default and `auto` keeps it on desktop Vulkan.

Constraints that shaped the backend ([§10b](#10b-trace-backends-the-compute-dda-and-hardware-ray-queries)):

- **Rebuild cost.** Global per-frame rebuilds destroy frame time;
  bottom-level structures are per chunk and rebuilt only on change.
- **No LOD in hardware traversal.** Fixed-function BVH traversal cannot
  step to coarser levels on the fly, so each level has its own instance
  mask and level-loop segment.
- **Exactness.** Candidates arrive in BVH order with slab-tested entry
  `t`, so hits differ by float rounding and the parity tests use an
  explicit tolerance.
- **Vendors.** Hardware AABB performance varies across GPU
  architectures, so the compute DDA is the portable default.

## 16. Using and extending the tracer

- **One signature.** GPU: `trace(origin, dir, t_min, t_max, min_level)`
  returning `Hit` (`trace.wgsl`). CPU: `World::raycast(ray, t_max)` for
  picking, `World::trace_from_level(ray, t_min, t_max, min_level)` for
  everything else, and `World::trace_with_distances` /
  `raycast_with_distances` with per-level trace distances (the renderer's
  overrides and LOD bias) so a CPU pick matches the frame on screen.
  A CPU hit on an object carries the object's serial in `Hit::object`
  (the GPU `Hit` keeps the buffer slot, which the renderer maps). A new
  backend keeps this signature: it is a file that defines `trace_world`
  (and its own bindings in group 0), aliased for `trace_backend.wgsl` by
  a `TraceBackend` source variant (`passes::TraceBackend::source`); the
  passes build their tracing pipelines with
  `passes::build_trace_variants_backend`.
- **Secondary rays** from a hit must pass the hit's level as `min_level`.
- **Pipeline overrides**: `TRACE_RESTART` (primary only), `TRACE_OBJECTS`
  (only while objects exist), `TRACE_BOXES` (lighting) and `TRACE_JUMPS`
  (primary). New optional features follow the same pattern so a world
  without them costs nothing; a pass that adds a trace call chooses its
  skips by measuring (`passes::primary::PRIMARY_CONSTANTS`,
  `passes::lighting::LIGHTING_CONSTANTS`).
- **CPU skips**: `World::trace_skipping(ray, t_min, t_max, min_level,
  TraceSkips { boxes, jumps })` gives the same hits as
  `trace_from_level` with fewer steps; a caller that traces many rays
  against a world that does not change can build a `ChunkDistances` once
  and pass it as `jumps` (rebuild it after the tables change).
- **Diagnostics**: `--debug-view iterations` (heat map), `--trace-report`
  (CPU step statistics by sky, hit level and screen band), `--lod-report`
  (hit distances per level), `--beam-check`, `--bench`.
- **Constraint for custom windows**: the chunk walk is capped at 96 steps
  per level, so a level's `dims.x + dims.y + dims.z` must stay below about
  96 or a long diagonal ray can stop early in that level
  ([maths §14](traversal-math.md#14-iteration-accounting-and-caps)).

## 17. Rejected designs

Measured and rejected:
coalesced 4^3 skipping in the brick and voxel walks (primary -2 %, lighting
+8 %); caching the z word in the brick walk; one `u32` mask load instead of
a `vec2`; a stack-based octree descent and DAG compression; primary rays
starting at reprojected depth (not conservative with moving grass and
objects); checkerboard primary tracing (replaced by resolution scale +
upscaling TAA, while lighting keeps its own checker).

## Read next

- [traversal-math.md](traversal-math.md): DDA equations, proofs, pseudocode
  and constants.
- [world-model.md](world-model.md): the bricks, chunks and levels being
  walked.
- [lighting.md](lighting.md): the secondary rays that dominate the frame.
- [objects-physics.md](objects-physics.md): how objects are traced.
- [README.md](README.md): all systems.
