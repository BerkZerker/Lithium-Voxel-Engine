# Objects and physics

Pieces of the world that move: a region of voxels is cut out into a rigid
body, traced by the same voxel DDA as the terrain, simulated against the
level 0 voxels at a fixed 1/120 s step, and stamped back into the world
once it comes to rest.

The equations are on [objects-physics-math.md](objects-physics-math.md).
This page has none.

## Contents

- [What an object is](#what-an-object-is)
- [Objects larger than 4 m](#objects-larger-than-4-m)
- [Lifecycle: cut, move, sleep, stamp](#lifecycle-cut-move-sleep-stamp)
- [Tracing objects](#tracing-objects)
- [The physics step](#the-physics-step)
- [Contacts against the world](#contacts-against-the-world)
- [Contacts between objects](#contacts-between-objects)
- [The player and other boxes](#the-player-and-other-boxes)
- [Carrying](#carrying)
- [The solver](#the-solver)
- [Sleeping, stamping, freezing and falling out](#sleeping-stamping-freezing-and-falling-out)
- [Objects in saves and undo](#objects-in-saves-and-undo)
- [Configuration and extension points](#configuration-and-extension-points)
- [Cost](#cost)
- [Known limitations](#known-limitations)
- [Coupling to other systems](#coupling-to-other-systems)

## What an object is

An object is **one chunk's brick table plus a rigid transform**
(`VoxelObject`, `crates/lithium-core/src/object.rs`):

- **Voxels.** A 64³ grid of level 0 voxels (4 m on a side,
  `OBJECT_GRID`, `object.rs`), stored exactly like a world chunk: a
  `ChunkData` brick table in the world's chunk pool and its mixed bricks in
  the world's brick pool, with uniform and empty bricks as sentinels; or
  a grid of up to 4³ such chunks, 16 m
  ([below](#objects-larger-than-4-m)). See
  [world-model.md](world-model.md) for bricks, chunks and pools.
- **State** (`ObjectState`, `object.rs`): the world position of the
  centre of mass in `f64` metres, a rotation quaternion, linear and angular
  velocity, and `voxel_origin`, the world voxel that object voxel (0,0,0)
  was cut from. Hits add `voxel_origin` to the object voxel, so per-voxel
  colour variation keeps the pattern the voxels had in the world.
- **Shape** (`ObjectShape`, `object.rs`), measured once at creation
  (`measure`, `object.rs`): solid voxel count, the tight bounds of the
  solid voxels, the centre of mass, and up to 256 **surface samples**
  (voxels with an air face-neighbour, chosen by a fixed stride).
- **Structure bytes** (`VoxelObject::structure`,
  `crates/lithium-core/src/object/structure.rs`): the structure layer's
  byte (grain, piece colour, built; [world-model.md
  §11](world-model.md#11-attribute-layers)) of each voxel, as pages of
  512 bytes keyed by object brick index (`x + y*8 + z*64` in the object
  grid), in brick order, only where a byte is non-zero and never on an
  air voxel. They live on the CPU record, not in the pools: nothing
  renders them, so the object's chunk table, bricks and GPU mirror are
  the same with or without them. `World::pack_object` puts the pages in `PackedChunk::structure`, so
  parking, saves and undo records carry them with the voxels, and every
  creation path (`add_object_measured`) takes them back from there,
  dropping out-of-range bricks, duplicates and bytes on air (a spawn's
  pages come from a peer).
- **Mass and inertia**: each voxel weighs its material's density
  (`MaterialPhysics::density` in the material registry: stone 2600,
  dirt 1500, wood 600 kg/m³, ...), and the centre of mass is
  density-weighted (`measure(packed, &materials)`); the inertia is that
  of a solid box the size of the bounds (`VoxelObject::new`).
- **Identity**: `ObjectId` is a slot in `ObjectSet`, process local and
  reused after removal; `serial` is the object's stable name. The
  authority assigns it (`World::allocate_object_serial`) and the
  command that creates the object carries it, so every machine agrees;
  an object recreated by undo keeps its serial. `ObjectSet::find(serial)`
  looks one up. Commands, logs and the GPU mirror's previous transforms
  name objects by serial only.

Why one chunk per object: the GPU mirror then uploads objects through the
normal dirty path, both tracers walk them with the same brick and voxel DDA
as terrain (`trace_chunk`), the brick occupancy masks skip empty space
inside objects for free, and a table costs 2 KB. A separate per-object
brick buffer would have needed a new buffer and a second walker
(ARCHITECTURE §4.8). An object bigger than one chunk is a grid of chunks
([Objects larger than 4 m](#objects-larger-than-4-m)). Limits: 4,096 live objects in a world
(`MAX_OBJECTS`, `object.rs`; objects asleep or frozen outside the
loaded level 0 window are parked and do not count, see
[parking](#sleeping-stamping-freezing-and-falling-out);
lithium-core's bench-only `bench-objects` feature raises it to 16,384 for
the `brick_wall` and `rubble_blast` physics examples, and no workspace
crate enables it), all of which the GPU traces (`MAX_GPU_OBJECTS`
4,096, `crates/lithium-render/src/gpu_world/objects.rs`;
over it the nearest to the camera are traced). Each slot
reserves one brick table in the chunk pool (`WorldConfig::chunk_capacity_for`),
2 KB of GPU memory, 8 MB for 4,096. `ObjectSet` keeps a map from serial
to slot, so commands, stamps and a blast's serial checks find an object
by serial in log time.

## Objects larger than 4 m

Implemented in `crates/lithium-core/src/object/grid.rs`.

An object spans up to `MAX_OBJECT_CHUNKS` (4) chunks per axis,
`MAX_OBJECT_VOXELS` (256 voxels, 16 m). Object voxel `v` lies in chunk
`v >> 6` at `v & 63`. The chunk at offset zero is the object's own table
(`VoxelObject::chunk`, `PackedChunk::data`), so an object of one chunk has no parts; the others are its **parts**
(`VoxelObject::parts`: offset and chunk pool index; `PackedChunk::parts`:
offset and voxels), kept only where they hold a voxel. All live objects'
parts share `MAX_OBJECT_PARTS` (1,024) further tables, reserved in the
chunk pool beside the `MAX_OBJECTS` first ones (2 MB of GPU tables); an
object whose parts do not fit is refused like one past `MAX_OBJECTS`
(a save parks it).

What reads an object's voxels goes through one lookup, `packed_voxel`
and `World::object_voxel`, so physics (samples and grid contacts),
stamping, the structure pages and the shape measure handle any size
without knowing about chunks. Structure pages are keyed by
`object_brick_key`: the brick index in its chunk plus 512 per chunk
(`x + y*4 + z*16`); chunk zero's key is its plain brick index. The shape takes up to
256 surface samples per chunk, at most 1,024
(`MAX_LARGE_SURFACE_SAMPLES`): a 12 m log keeps the sample spacing of a
4 m one. Inertia stays the box of the solid bounds.

**Tracing.** The CPU tracer walks the object's chunks one after another
(each clipped to its part of the solid bounds), keeping the nearest hit.
The GPU list gets **one entry per chunk**: the object's transform with
the centre of mass moved into that chunk's voxels
(`com - 64 * offset`), its part of the bounds, its own cull box and
voxel origin; `traced_objects()` lists the object once per entry. No
shader changed, the broad phase and the light pages' mover grid see the
chunks as boxes, and an object of one chunk uploads the same bytes as
before. Every entry counts against `MAX_GPU_OBJECTS`.

**Where large objects come from.** `pack_voxels` makes a grid of chunks
for voxels spanning more than 64, so debris can be large (such as a felled
grown tree, [destruction.md](destruction.md#floating-pieces-delete-slump-or-fall)),
and so can a spawn of `SpawnShape::Voxels` with parts.
Brush cuts stay one chunk (`object_from_region` refuses past 64 voxels,
and stops collecting as soon as the voxels outgrow the grid). An object is
never split: destruction acts on world voxels, and what it frees is split
into pieces before it becomes objects, so a large object only arises from
a component that is one piece of grown wood or from a spawn. The pieces a
destroy event frees fit in one chunk; a felled tree can use up to the
16 m limit. Saves and recordings carry the parts.

Tests: `object/tests_large.rs` (voxels and bytes across chunks, pack,
save and recording round trips, rays into each chunk, a 12 m L that
falls, collides and stamps, one and four threads step alike),
`gpu_world/objects.rs` `a_large_object_is_an_entry_per_chunk`.

## Lifecycle: cut, move, sleep, stamp

```
world voxels --cut--> object at rest --physics--> moving --(slow and touching 0.4 s)--> asleep
                                                     ^                                     |
                                                     +-------(support lost, checked 4x/s)--+
asleep for stamp_after (600 steps) --Stamp command--> world voxels
```

Every arrow that creates, writes back or deletes an object is a command
([editing.md](editing.md#commands)): `Cut`, `Spawn`, `Stamp`,
`Despawn` and `Shed`. Physics only moves objects and *proposes* stamps,
deletions and sheds; the session, acting as the authority, issues the
commands.

**Shed**: an object holding generated foliage
(`VoxelObject::leaves`: a material with a `foliage_reach`, without the
structure byte's built bit; derived from the voxels whenever the object
is added) that strikes something faster than `IMPACT_SPEED` (1 m/s along
the contact normal, before the solve) is proposed for a shed, in id
order after the deletions. The authority issues `Shed { serial }`
(`foliage/shed.rs`): the foliage voxels leave the object as fallen
leaves for the particles, the rest is rebuilt under the same serial with
its pose and the velocity of its new centre of mass, and an object of
foliage alone is gone. A felled tree's crown bursts where it hits the
ground; placed leaves stay.

**Cut** (`CommandKind::Cut(CutCommand { region, serial, velocity,
angular_velocity })`; inner `World::cut_to_object`,
`crates/lithium-core/src/object/cut.rs`): copy every solid level 0 voxel
inside a brush region (the same centre test as edits) into a new object
exactly where the voxels were, remove them from the world with
`apply_edit_propagated`, so dirty tracking and the coarse levels update
like any brush edit, and start the object with the command's velocities.
The voxels' structure bytes go with them (the removal clears the world's
copies, as for any voxel turned to air). The copy step alone is
`World::object_from_region(edit, serial)`; `World::object_from_voxels`
reads the bytes from the world, and `object_from_structured_voxels`
takes them given (debris, whose voxels are gone by the time the objects
are made). The
command is refused (`CommandError::Unloaded`) while a level 0 chunk of the
region is not loaded; a cut of air creates nothing; `ObjectTooLarge` when
the voxels span 64 or more on any axis. The span is checked after every brick, so a huge brush is
refused after collecting at most about one grid of voxels.

**Create from data**: `CommandKind::Spawn(SpawnCommand { serial, shape,
state })` with `SpawnShape::Ball { radius, material }` (`solid_sphere`)
or `SpawnShape::Voxels(PackedChunk)` (any grid, for example from
`pack_dense`). The inner `World::add_object(&PackedChunk, ObjectState)`
(`crates/lithium-core/src/object/store.rs`) is for tests, tools and
loading. Both fail cleanly, without leaking pool entries, on pool
exhaustion, at `MAX_OBJECTS`, or for an empty grid. Every creation path
(`add_object_measured`) takes the voxels' materials as they are: an
object's voxels carry no wear.

**Stamp** (`CommandKind::Stamp { serial, pose }`; inner
`World::stamp_object`, `cut.rs`): the object is first set to the
command's pose (quantised: 1/4096 m, 2^-30 per quaternion component), so
every peer writes the same voxels whatever its own physics did. Then, for every level 0 world
voxel near the object, take the object voxel under its centre
(nearest-voxel resampling of the turned grid); where that is solid and the
world voxel is air (or liquid), write the material and the object voxel's
structure byte, its grain turned to the axis nearest its image under the
stamp rotation (`grain_turn_table`, integer arithmetic; see the [maths
page](objects-physics-math.md#stamping-resampling-the-turned-grid)), its
colour and built bit unchanged. Solid world voxels keep their material
and byte. An unmoved cut-and-stamp restores the bytes exactly. The
change propagates to coarse levels like an edit, then the object is
deleted. The command is refused (and the pose left as it was) while any
level 0 chunk under the object is not loaded; the session proposes it
again next step. Stamping is not in the edit history.

**Remove**: `CommandKind::Despawn { serial }`; inner
`World::remove_object` (`store.rs`) frees the pool entries and returns
the voxels and state. `World::reset` removes every object.

## Tracing objects

Both tracers run **the world first, then the objects up to the world hit**;
the nearer hit wins and the world wins a tie (GPU `trace`,
`crates/lithium-render/shaders/trace.wgsl`; CPU `World::trace_from_level`,
`crates/lithium-core/src/raycast/levels.rs`). World first because an
object behind the terrain, or behind the grass a bounce ray meets first, is
then rejected by its box test instead of walked
(ARCHITECTURE §5 "Objects").

**Which objects**: both tracers walk the object broad phase, a
uniform grid over the object boxes whose cells list the objects in them
(`lithium_core::object::cull`; GPU `trace_object_grid`, built each frame
by `gpu_world::object_grid` over the traced objects; CPU
`World::trace_objects`, built on the first trace after the objects
change). A ray tests only the objects listed in the cells it crosses,
each once, in the cell where it enters the object's box, and stops after
the cell holding the best hit, so the hit is the one a loop over every
object finds. Rules and proof: [traversal.md](traversal.md) section 10,
[traversal-math.md](traversal-math.md) §6a. The light pages' mover tests
(is a pixel near a moving object, or is one between it and the sun) read
a second grid over the boxes widened by 0.25 m (`object_boxes_hold`,
`object_boxes_meet_ray`, `WorldUniform::mover_grid`) instead of looping
over every object per pixel.

Per object tested (`trace_object`, `crates/lithium-render/shaders/trace.wgsl`; CPU twin
`World::trace_object`, `crates/lithium-core/src/object/trace.rs`):

1. A padded world-space box test, a cheap cull.
2. Transform the ray into object voxel space with the object's
   world-to-local matrix. The map is affine, so the ray parameter `t` is
   unchanged and hits compare directly with world hits.
3. A slab test against the solid voxel bounds.
4. `trace_chunk` over the object's brick table from entry to the nearer of
   exit and the best hit so far.

A hit reports the object (its buffer index on the GPU, its id on the CPU),
level 0, the object voxel plus `voxel_origin`, and a normal in object axes
that `hit_world_normal` / `World::hit_normal` turn into the world.

Secondary rays (shadows, bounces) trace the world in LOD segments, then the
objects once at full detail, so objects cast and receive sun shadows and
one-bounce light like terrain ([lighting.md](lighting.md)). Primary pixels
on objects follow the object's own motion for reprojection: the hit goes
back through last frame's transform (`hit_prev_point`, `trace.wgsl`).

**The `TRACE_OBJECTS` override.** The tracing pipelines are built twice,
without and with the object code (`OBJECT_CONSTANT`,
`crates/lithium-render/src/passes/mod.rs`), and the object variant is
bound only while the mirror holds objects. Compiled in but skipped, the
object loop would still cost frame time through register pressure alone;
this way a world without objects renders the same bytes at the same cost.

**GPU mirror** (`GpuWorld::update_objects`, `gpu_world/objects.rs`):
each frame with objects it writes one 272-byte `GpuObject` per traced
object (matrices relative to the render origin, last frame's transform
keyed by serial and kept for every object, traced or not, so an object
that re-enters the traced set keeps its motion vectors, bounds, chunk
index, `voxel_origin`). Objects whose brick
table is still waiting for upload are left out for that frame. Over
`MAX_GPU_OBJECTS` (4,096, the same as `MAX_OBJECTS`, so only the
bench-only feature reaches it), the nearest to the camera are traced and a
warning is logged once. The two grids' words follow, up to 0.9 MB.

**Table size.** Every object owns a full 64³ brick table (one
chunk-pool slot, 2 KB on the GPU) however small it is. The walk does not
care: each object ray is clipped to the solid voxel bounds before the
brick DDA, so a small object costs the same steps in a 64³ table as it
would in a smaller one.

## What moves free and what is on the grid

Objects are drawn and picked in their continuous pose (free motion).

| Thing | Translation | Rotation | Where |
|---|---|---|---|
| Objects (cut, spawned, thrown balls, stacked boxes) | free (`f64` m) | free (quaternion) | `ObjectState`, `object/physics`; drawn by `gpu_world/objects.rs` |
| Destruction debris objects | as objects | as objects | `World::object_from_voxels` (`destruct`) |
| Remnant cubes (particles) | free (`f32` voxels) | free spin | `lithium-sim/src/particles/mod.rs` |
| Leaves, dust (particles) | free | free (leaves turn), dust faces the camera | `particles/mod.rs` |
| Water spray | free, packed to 1/8 voxel for the GPU | camera-facing squares | `passes/spray.rs` (`pack`), `crates/lithium-render/shaders/spray.wgsl` |
| Foliage sway | **whole voxels** (snapped to the voxel grid) | none | `lithium_core::sway`, `crates/lithium-render/shaders/sway_rewrite.wgsl` ([wind.md](wind.md)) |
| Water bodies | **voxel cells**; the surface sits at a partial voxel's display level | none | `lithium-core/src/water.rs`, `World::water_levels` ([water.md](water.md)) |
| Clouds | their own 2 m cells, drifting a whole number of micrometres per tick (effectively free) | none | `lithium_core::clouds` (`CloudDrift`) ([sky.md](sky.md)) |
| Flames | splats on burning voxels (voxel-anchored) | none | `crates/lithium-render/shaders/emissive.wgsl` |
| Camera and player | free | free | `lithium-app/src/player.rs`, `lithium-entity/src/player.rs` |
| Edits, stamps, deposits | **voxel grid** by construction | none | the command path ([editing.md](editing.md)) |
| Characters | objects: free | as objects | [characters.md](characters.md) |

## The physics step

`ObjectPhysics` (`crates/lithium-core/src/object/physics.rs`) is CPU and
deterministic for a given sequence of steps, with the same bits on any
number of threads: the contact search and the solve run on the engine's
work pool (`lithium_core::work`, the `Physics` class of its front tier:
inside the world's flight in windowed play, through
`WorkPool::install` from a step in place, or on the caller's own rayon
pool when it runs on one, as the thread-count tests do), and every
parallel result is joined in body or island order, never in the order
tasks finish. It does not read time at all: the world's clock (`World::clock`, a
`WorldClock { step }` at 120 steps per second, `clock.rs`) is advanced by
a `Session` (`session.rs`), the one place a step happens. Offscreen
runs call `Session::update(world, frame_time)` once per frame; in a
window the simulation thread calls it when steps fall due
(`lithium_core::Host`, ARCHITECTURE §4.5):

- **Fixed step, integer time.** A `StepPacer` turns frame time into whole
  steps of 1/120 s (`PHYSICS_DT` = `STEP_SECONDS`): the fraction of a
  frame carries over (nothing is dropped), at most 12 steps run per frame,
  and real time beyond a one-second backlog is not turned into steps, so a
  slow machine runs the simulation slower than real time instead of
  spiralling. Real time decides only *how many* steps run, never what a
  step computes. `Session::advance(world, n)` and `simulate(world,
  seconds)` run a fixed number of steps for demos and tests.
- **Order.** A step copies every object into a *body*
  (`physics/body.rs`: state, world inverse inertia, world box, role) and
  sorts the bodies **by serial**, so the result never depends on which
  slot an object happens to occupy. Each body takes one
  role: *dynamic* (awake with every chunk of its box resident: gravity,
  contacts, integration) or
  *static* (asleep, or awake and frozen: it does not move, but others
  collide with it as with an immovable body). Then, for the whole world
  at once (`ObjectPhysics::step`): the broad phase grid (when something
  needs it); sleeping bodies count rest steps and check support (one
  thirtieth of them per step); gravity; the environment's forces on
  every awake body (the `ExternalForces` hook, below); sleeping bodies
  struck by a moving one wake and join the step; contacts with the world
  and between objects (`physics/narrow.rs`); a sequential-impulse solve
  per contact island, warm-started (`physics/islands.rs`); push-out;
  integration; sleep; the impulses are kept for the next step.
- **After each step** (`Session::step`): the clock advances, then physics
  lists its proposals (`ObjectPhysics::proposals`) and the session
  carries them out: delete objects that fell out of the world, then
  stamp objects that slept long enough.

Why a fixed step: the same inputs give the same motion regardless of frame
rate, and a resting contact behaves the same at 30 and 240 fps. Why CPU: a
few dozen objects are cheap there ([Cost](#cost)), the GPU is saturated by
rendering, and collision needs the CPU anyway. Why one solve over each island of touching bodies rather
than one object at a time: a stack is a chain of contacts between bodies
that move each other, and solving them together (Gauss-Seidel over the
chain) is what lets the bottom box hold up the top one; bodies in
different islands cannot affect each other within a step, so islands are
solved apart, on separate threads.

**Broad phase** (`physics/broad.rs`). A hashed uniform grid of
1 m cells over the step's body boxes: each body is entered in every cell
its box touches, cells hash into a power-of-two table filled by a
counting sort in body order (linear, no comparison sort, every bucket
ascending). Queries: the bodies overlapping a body's box (each found once,
in the cell holding the low corner of the two boxes' intersection, then
sorted) and the bodies near a point. It is built at most once per step,
only when there is a dynamic body or a support check needs it, and kept
while no box changed, so a field of sleepers does not rebuild it. Two
cells sharing a bucket, or a wrapped key (21 bits per axis), only add
candidates the exact box test drops.

## Contacts against the world

Each step transforms every surface sample of every dynamic body into the
world and looks up the level 0 voxel it falls in (`world_contacts`,
`physics/contacts.rs`). A sample inside a **collider** voxel is a
contact:

- **Colliders** are every material except air and foliage (grass blades,
  flowers, leaves) (`Colliders::of`, `physics/contacts.rs`). A piece of
  meadow cut out of the ground would otherwise be pinned in place by the
  blades around it.
- **Normal: the exit-direction rule.** The contact normal is the axis
  direction with the shortest way out of the solid: from the sample's
  voxel, walk up to 3 voxels along each of the six axis directions and
  take the direction whose first non-solid voxel is closest. If all six
  are solid for 3 voxels, the normal is straight up (`exit_direction`,
  `physics/contacts.rs`). The **penetration depth** is that distance.
- **Arm**: the vector from the centre of mass to the sample, for torque.
- **Materials**: the contact remembers the friction and
  restitution of the two materials touching, the object's voxel under
  the sample and the world voxel it is inside ([The solver](#the-solver)).

- **Open air**: a body whose box touches only empty storage
  bricks (or uniform ones of a material objects pass through) skips its
  samples (`Colliders::region_may_collide`).
- **Reads** go through a level 0 reader that remembers the last chunk
  (`physics/voxels.rs`), so a body's reads skip the window's toroidal
  slot arithmetic.
- **Reduction** (`physics/reduce.rs`): per axis normal with more
  than four contacts, a body keeps the extreme point in each diagonal
  direction of the tangent plane, along its own axes nearest the world
  tangents (so a body turning slightly keeps the same samples and their
  warm starts). A brick flat on the ground goes from 32 contacts to 4.

Why surface samples against voxels, not shape-against-shape: it is exact
for the world's voxel geometry, needs no convex decomposition, and costs at
most 256 voxel reads per object per step. Why axis normals: the world's
surfaces are axis-aligned voxel faces, and the shortest exit gives a normal
that pushes the object out of the nearest face rather than across a thin
wall. Limits: samples are voxel centres, so a fast object can pass through
a thin wall between steps (tunnelling); corners and edges of the
object between samples do not collide.

## Contacts between objects

The same idea, with another object's grid in place of the world
(`grid_contacts`, `physics/contacts.rs`):

- **Broad phase.** Every pair with at least one dynamic body whose padded
  world boxes (`VoxelObject::world_bounds`) overlap, found through the
  grid ([The physics step](#the-physics-step)). Pairs are visited in
  serial order, each once.
- **Two solid boxes** (`physics/box_box.rs`): when both objects'
  voxels fill their bounds with one colliding material
  (`ObjectShape::box_material`: masonry bricks, planks, the stack demo's
  cubes) the pair is tested exactly: the separating axis test over the 15
  axes of two boxes, then the incident face clipped against the reference
  face (at most four points, midway between the surfaces), or one point
  between two crossing edges. A brick pair then costs a few dozen
  multiplications instead of two sets of sample transforms, and gives at
  most four contacts. Box pairs rest face to face. Their warm
  start key names the voxel corner nearest the point in the owner's grid.
- **Narrow phase, both ways.** Each surface sample of one object is
  transformed into the other's grid; a sample inside a collider voxel of
  that grid is a contact. Then the other way round. Testing both ways
  catches a small object poking into a large one's face, which the large
  one's sparse samples would miss.
- **Normal**: the exit-direction rule in the *other object's* grid (its
  local axes, turned into the world), pointing out of it; if all six
  directions are solid for 3 voxels, the local axis nearest the direction
  from that object's centre of mass to the sample. **Arms** from both
  centres of mass, so the impulse turns both.
- **Materials**: the sample's voxel in its own object and the voxel of
  the other grid it is inside, as against the world.
- **Immovable partners.** A sleeping or frozen object is static: the
  moving one bounces off it and it does not move. A moving body that
  strikes a sleeping one (faster than the sleep thresholds, and a sample
  of one is inside the other) wakes it on the spot, before the solve, so
  the blow moves it (`wake_struck`); something settling slowly onto a
  sleeping pile leaves it asleep.
- **Support.** A sleeping object counts as supported if a sample one
  voxel lower is inside the ground *or another object* (for two solid
  boxes: the box one voxel lower overlaps the other), so a sleeping
  stack stays asleep, and the top falls when the bottom is taken away.
- **Threads** (`physics/narrow.rs`): the dynamic bodies, in
  serial order, are cut into runs, each worked by one rayon task into its
  own buffers, and the runs' contacts are joined in run order: the list
  is the one a single thread makes. The struck-sleeper test runs the same
  way; the struck set is sorted and woken in order.

Why samples against grids and not shape against shape: the same exact,
convex-decomposition-free test as the world contacts, and it reuses the
object voxel lookup the tracer already has. With at
most 256 samples per object and a box broad phase, a few dozen objects
are cheap ([Cost](#cost)). Limits: as with
the world, samples are voxel centres, so two objects overlap by about
half a voxel at rest, edges between samples do not collide, and fast
objects can pass through each other between steps.

## The player and other boxes

Box collision lives in core as **`lithium_core::sweep::sweep_aabb`**
(`crates/lithium-core/src/sweep.rs`), reusable across players, NPCs,
cameras and games. It moves an
axis-aligned box x, then z, then y; on each axis the voxel layers the
leading face crosses are tested nearest first, and the box stops just
before the first layer holding a solid cell. Solid means any material
but air and foliage (`FLAG_FOLIAGE`), the same colliders objects use, so
a walker passes through grass blades, flowers and leaves and rests on
the soil under them. A blocked horizontal move may
climb a step (`SweepOptions::step_height`), swept like any move. While a
level 0 chunk it could touch is not loaded it refuses
(`SweepError::Unloaded`) instead of treating the chunk as air.

**Anchored boxes.** An `Aabb`'s corners are `f32`
metres from a level 0 voxel `Aabb::anchor`; `Aabb::standing_at(feet:
DVec3, ..)` anchors at the chunk under the feet and `Aabb::reanchored`
moves the anchor along after a move (a whole-chunk shift, exact). In
absolute `f32` metres the 0.1 mm skin falls below half an ULP from about
2 km, so a box would stop inside a wall far from the origin (and could
then pass it), and at 1,000 km a 144 fps step is half an ULP and the
walker would stall; anchored, a walk 5 km, 100 km and 1,000 km out is
the same walk to the bit (`lithium-entity/src/player/tests.rs`
`a_far_walk_equals_the_walk_at_the_origin`).

**Objects are solid cells too.** With `SweepOptions::objects` (the
default), a level 0 cell also counts as solid when an object's voxel
covers its centre: the nearest-voxel rule stamping uses, read through the
objects whose world boxes meet the swept region. So the player stands on
objects, is stopped by them, and climbs low ones like a kerb. Every object
that stopped the box is reported as a `SweepContact` (object, serial, the
axis normal, and the mean centre of its blocking cells).

**The eye.** The walker is the player entity's
controller (`lithium_entity::Walker`, [characters.md](characters.md) §4): its box is the
entity's state, moved at the physics step from the recorded input. The
app (`player.rs`) writes the camera at the feet plus the eye height,
interpolated between the last two steps, the height eased over a step
up or down while walking on the ground (Settings > Camera "step
smoothing", default 0.1 s, 0 snaps; never more than one step behind).

**Pushing.** The walker (`crates/lithium-entity/src/walker.rs`: input
to motion, the sweep, pushes, inside the entity step so a replay pushes
the same) pushes each object that stopped a horizontal move: an impulse
along the move that would bring the object's surface up to walking
speed, capped at the species' `[walker] push_n` (default 2000 N) times
the step,
applied at the blocking cells' centre through `World::apply_impulse`,
which also wakes the object. Light objects follow at walking speed, a
tall one topples, a tonne-weight boulder barely rolls. Objects do not push
the player: a moving object passes through the player's box, and the
sweep, which never tests cells already inside the box, lets the player
walk out.

Why cells and not the object's exact rotated voxels: the box sweep stays
an exact swept test on one grid, objects cost one transform and one voxel
read per cell near them, and the half-voxel this can be off by matches
the half-voxel the physics contacts sink by. Why the push is not a
command of its own: it is part of the entity step, so every peer pushes
the same ([Networking](#networking)).

## Carrying

**What the player does.** With the objects item (inventory, Tools) a
right click on terrain cuts the brush region into an object (an undoable
`Cut`, at rest) and picks it up; on an object it picks that object up.
The object then floats in front of the eye along the view, its centre
`[carry] gap_m` (1 m) plus half its longest side away, and follows the
look and the walk. It is still a rigid body: it pushes other objects,
stops at walls and slides over the ground when the view points into
them, and its spin dies away. While carrying, right click drops it (it
falls from rest) and left click throws it along the view; switching to
another item drops it. Objects heavier than `[carry] max_mass_kg`
(6000 kg) or longer than `max_size_m` (3 m) are refused; a refused cut
stays an object and falls.

**Who holds what: the player's state.** Carrying is part of the player's
state, never frame-local. The `lithium.carry_object` entity command
(`crates/lithium-entity/src/carry.rs`; the entity serial, the order, the
object serial and the distance or throw speed in 1/4096 units) is
logged and replayed like the player's input. The entity system takes it
into `PlayerState::holding` (`Holding::{Nothing, Object, Releasing}`,
saved and hashed with the player) at the player's next step. At each
of its steps, after the controller moved it, a carrying player puts a
`Push::Hold { serial, target }` in its pushes: the target is the eye
(the feet plus `[walker] eye_m`) plus the look times the distance, the
look's pitch kept within about -50° and +70° so the object never stands
where the feet are. A release puts `Push::Release { serial, velocity }`
(the look times the speed; 0 drops it) once and holds nothing after.
Any controller a game registers gets carrying: it is done around it.

**On a client** the pick-up of terrain is one request, `CutAndHold`:
the server cuts, names the object with its own serial
([networking.md](networking.md) §7 item 2) and has the player hold it
in the same step if its `[carry]` allows, so nothing falls in between.
The item waits for its cut to come back (`ClientEvent::Cut`,
`carry::answer`) and for the world to pass the cut's step, then carries
what the player holds, or reports why it holds nothing. A right
click while it waits does nothing; switching items forgets the wait. The
server checks every carry order against the pack's `[carry]`,
so a modified client cannot carry what the pack forbids.

**The drive** (`crates/lithium-core/src/object/carry.rs`). The session
applies a step's pushes before physics (`World::apply_push`). A hold
sets the object's velocity toward the one that closes the gap to the
target in 0.06 s (at most 15 m/s, the change at most 120 m/s² over the
step), less the gravity physics then adds, and damps its spin with a
0.1 s time constant; it keeps the object awake (its still and rest
counters reset), so a held object never sleeps and is never stamped.
Contacts are solved after the drive as for any object, so the drive
cannot push an object into the ground or through a wall. The drive does
not depend on the mass: what may be carried is the authority's choice
(the limits), and a throw's speed is the throw's energy as the object's
speed (`[carry] throw_energy_j` 6000 J, within 3 to 20 m/s: a 30 kg
stone flies at 20 m/s, a 1.5 t ball of dirt at 3 m/s), which the app
computes from the object's mass and puts in the command. Holds and
releases name objects by serial; one on a missing or parked object does
nothing. The app lets go (a release command) of an object that is gone
(undone, fallen out of the world).

**Between the world's steps.** The camera's look is the frame's and the
world's steps are a step or more behind it (ARCHITECTURE §4.5), so what
the player sees is ahead of the world: the renderer
draws the carried object moved by the gap between where the camera holds
it now and where the world's last step held it (`World::carried`, the
targets of the last step, presentation only; `Renderer::set_carried`,
`crates/lithium-render/src/gpu_world/carried.rs`). With the world home
the shift is folded into the object list; on a frame drawn without the
world only the carried object's entries move. The CPU pick and physics
keep the world pose; the shift is capped at 4 m.

**Cost.** A hold is a few floating point operations per carried object
per step; the shift rewrites one object's list entries on a held frame.
No allocation per step or frame (the pushes reuse the session's list).

**Extension points.** `[carry]` in `tools.toml` (`CarrySettings`); the
`lithium.carry_object` command (`EntitySystem::carry`, `carry_payload`)
for a game's own input or AI; `Push::Hold` and `Push::Release` from a
game's own `EntityStep`; `World::apply_push` to drive an object from a
tool or a test.

## The solver

**Sequential impulses** (`physics/solver.rs`), Catto's projected
Gauss-Seidel in velocity form, over the contacts of each island:

- **Islands** (`physics/islands.rs`): two movable bodies
  touching are in the same island (union-find; the root is the lowest
  body index); static bodies and the world join none, since the solver
  never changes their velocities. Contacts are counting-sorted by island,
  keeping their order within it, and whole islands are packed, in root
  order, into batches of at least 128 contacts (about four per worker
  thread). Each batch gets its own run of 64-byte solver bodies: its
  movable bodies, then copies of the static bodies and of the world it
  touches (the world is a body of zero inverse mass, so no contact
  branches on what it touches). Batches are solved by halves with
  `rayon::join`. No two batches share a movable body, so the result is
  the same bits on 1 or N threads; it is written back by body index. A
  rubble heap is one island, so the solve of a heap stays on one thread:
  the parallel gain there is the contact search.
- 8 iterations over an island's contacts in order (bodies by serial; per
  body its world contacts, then its pairs). Fewer make the top of a box
  stack jitter and a cold stack fall.
- **Normal impulse**: drive the relative approach velocity at the contact
  to a target, clamping the *accumulated* impulse to be non-negative, so
  contacts push and never pull. A contact between two objects pushes
  both, each by its inverse mass and inertia; a static partner (the
  world, a sleeping or frozen object) has none.
- **Restitution**: the target is a bounce of the contact's restitution
  (0.2 by default) times the approach speed, but only for approach speeds
  above 0.6 m/s; slower contacts do not bounce, so resting contacts stay
  at rest.
- **Friction**: Coulomb friction with the contact's coefficient (0.6 by
  default); the accumulated tangential impulse is clamped to the friction
  cone (at most that coefficient times the normal impulse).
- **Per-material coefficients** (`Surfaces`,
  `physics/contacts.rs`): each material may set `friction` and
  `restitution` (`MaterialPhysics`, `[physics]` in `materials.toml`); a
  material that sets neither takes `PhysicsSettings::friction` and
  `restitution`. A contact combines its two materials: friction by
  geometric mean (two equal values give exactly that value), restitution
  by the larger. So ice under a stone box gives sqrt(0.6 × 0.05) = 0.17
  and the box slides down a 20° slope it holds on stone, and one bouncy
  side is enough for a bounce. The table is rebuilt each step (256
  entries); each contact reads one more voxel (its own object's voxel
  under the sample), CPU only.
- **Box inertia**: the inverse inertia tensor of the box of the solid
  bounds, rotated into world axes each step.
- **Warm starting.** Each contact has a stable name: (the serial of the
  object whose sample it is, the serial of the object it is inside or
  "world", the sample index). After the solve the accumulated impulses
  are kept, sorted by that key (`WarmCache`); next step a contact with
  the same key and nearly the same normal starts from them, applied
  before the first iteration (`PhysicsSettings::warm_start`, default 1:
  all of it). A contact that did not recur starts cold, so waking up,
  teleporting, a stamp or an edit under an object need no explicit cache
  clearing. The cache is world state (`World::contact_warm`):
  saves keep it and the state hash folds each
  object's entries, so a body awake in a lasting contact at a save
  takes the same next step after the load as in a continuous run.
  A stack of three boxes rests with no visible jitter; without warm
  starting its top box shakes (`warm_starting_reduces_resting_jitter`).

After the impulses, a **position push-out** moves each dynamic body by
80 % of the mean penetration of its contacts beyond a quarter-voxel slop,
at most 2 voxels per step; between two moving objects the penetration is
shared by inverse mass. This is a position-level form of Baumgarte
stabilisation. Light damping (linear always, angular while touching), an
angular speed cap of 40 rad/s, then **semi-implicit Euler**: velocity
first, then position and rotation from the new velocity.

Formulas: [objects-physics-math.md](objects-physics-math.md#sequential-impulses).

## Sleeping, stamping, freezing and falling out

- **Sleep.** An object in contact (with the ground or another object)
  that moves slower than 0.12 m/s and turns slower than 0.25 rad/s for
  `PhysicsSettings::sleep_after` steps (default 48, 0.4 s) falls asleep;
  its velocities are zeroed and it is no longer integrated
  (`ObjectPhysics::step`). `sleep_after: None` keeps objects awake.
- **Wake.** A sleeping object checks every 30 steps (0.25 s) whether any
  surface sample would touch a collider, in the ground or in another
  object, one voxel lower (the ground first, the grid's nearby objects
  only if the ground does not hold it). If none does (the ground or the
  object under it was taken away), it wakes (`supported_by_world`,
  `supported_by_body`, `physics/contacts.rs`). The checks are staggered
  by serial (an object checks on the steps where step + serial is a
  multiple of 30), so 4,000 sleepers cost the same small amount
  every step instead of a spike every 30th. A moving object that strikes
  it wakes it at once
  ([Contacts between objects](#contacts-between-objects)).
- **Stamp.** An object asleep for `stamp_after` steps (default 600, 5 s) is stamped
  back into the world, so the set of moving objects stays small and rubble
  stays where it fell. At most `stamps_per_step` (default
  64) are issued in one step: when more are due,
  `ObjectPhysics::proposals` lists them in serial order and the session
  stops after that many succeed; a stamp refused over unloaded ground
  takes no slot. The cap spreads a rubble field that falls asleep together
  over several steps instead of one long one. `None` keeps objects forever.
- **Where physics runs: the loaded window** (`physics/distance.rs`).
  Physics never reads coarse LOD levels. An
  object's *chunks* are the level 0 chunks of its rotated world box
  grown by 0.25 m (what the contacts and support probes read past its
  voxels) and one step's travel.
  - *Inside* (every chunk loaded in the level 0 window,
    `World::level0_resident`): full physics; asleep it counts rest
    steps, checks its support, wakes when struck and is stamped.
  - *Outside*, asleep or awake: frozen, not stepped, with its pose,
    velocities and every counter held (no rest steps, no support checks,
    never stamped, never woken by a strike) until the window loads its
    chunks again; then it carries on where it stopped (an object thrown
    out of the window hangs in the air, unseen, and falls on when you
    come back). Nothing makes a chunk load for it. It is never deleted.
  - *A world without a chunk base* (no generator: the loaded chunks are
    the whole world, as in tests and the `rubble_blast` example; the
    streamer always sets one in the app) streams nothing. A chunk of an
    object's box that is not loaded there is space past the world's
    edge: it reads as air and does not stop the object, and the centre's
    chunk decides whether the object is inside.
- **Fall out.** An awake object below the world-absolute
  `PhysicsSettings::fall_limit_y` (default -4096 m) is deleted. The limit
  does not move with the camera, so a rising camera never deletes a
  resting object.

- **Parking far objects** (`crates/lithium-core/src/object/far.rs`).
  At the start of every step an
  object whose centre is outside the level 0 window, some chunk of
  whose box is not loaded, and that is asleep or frozen is **parked**:
  packed into
  `World::far_objects`, keyed by serial
  (like the edited-chunk store for chunks), and its slot, pool entries and
  GPU table are freed. A parked object comes back, in serial order, as
  soon as there is a free slot and pool room, when the level 0 window
  holds its centre again or its chunks are all loaded
  (`restore_far_objects`). Parking is storage, not state: a parked
  object keeps its
  pose, velocities and sleep counters, counts for `World::state_hash`, is
  written to saves (a load parks whatever does not fit in the
  `MAX_OBJECTS` slots), and
  commands still find it by serial (`World::has_object`, `delete_object`;
  a stamp of it is refused as unloaded). It is not drawn while parked
  (it lies beyond the level 0 window) and nothing collides with it:
  outside the loaded window nothing moves. So objects resting far away do
  not make a cut near the player fail with `TooManyObjects`. A restore
  is refused while `MAX_OBJECTS` objects are live, and how many are live
  depends on the window (inside it nothing is parked), so with many
  objects a restore can be refused on one machine and not on another.

## Objects in saves and undo

**Saves**: after the
chunks, each object's serial, position (`f64`), rotation, velocities,
`voxel_origin`, flags (asleep), the still and rest steps, bricks in the chunk record
format and its structure pages as a level 0 chunk's,
live and parked objects alike, in serial order
(`crates/lithium-core/src/save/objects.rs`, `write_objects`); the header
holds the serial counter, so a load keeps every serial. The
reader rejects non-finite transforms, more than 65536 objects and serials
out of order (`read_objects`). Loading installs each object with
`add_object_measured` (shape, mass and inertia re-measured on read) and
restores the asleep flag and both sleep counters, so a body resting at
the save is stamped at the same step after the load as in a continuous
run; objects past the `MAX_OBJECTS` slots are parked
(`install`). The state hash folds both counters. After
the objects, the save also writes the contact warm-start cache
(`write_warm`, every entry in key order, keyed by serials) and a
load puts it back, so a body awake on the ground or sliding at the save
goes on step for step as in a continuous run; the state hash folds
each object's entries (only objects with entries add to it). See [editing.md](editing.md) for the save format.

**Undo.** `EditHistory::cut(world, &CutCommand)`
(`crates/lithium-core/src/history.rs`) is the undoable cut: the entry
records the object's serial; undo (a `Restore` command) restores the
voxels and deletes the object, redo removes the voxels again and
recreates the object, under the same serial, as it was when undone,
structure pages included (the `ObjectRecord`'s `PackedChunk::structure`;
recordings encode them, as they do `Spawn` voxel shapes).
The state hash folds an object's pages in only when it has some. Stamping is not recorded,
so undoing a cut after its object was stamped duplicates matter (a known,
documented limitation).

## Impacts for sound

While a presentation observer is enabled (`World::observe`, the sound
engine turns it on), each physics step records the hardest contact of
every body that approaches its contact faster than `IMPACT_SPEED` (1
m/s): the object's serial, the contact point, the approach speed and the
world material struck (`ObjectPhysics::note_impacts`, after
`find_contacts` and before the solver). The record is presentation only:
the solver never reads it, it is not saved or hashed, and a disabled
observer costs nothing. The sound engine rate-limits it per object and
plays the impact sound the pack assigns to the struck material, if it has
one ([audio.md](audio.md); the approach speed is on
[objects-physics-math.md](objects-physics-math.md)).

## Configuration and extension points

| What | API | Notes |
|---|---|---|
| Tunables | `PhysicsSettings` (`physics.rs`): `gravity` (−9.81 y), `restitution` (0.2) and `friction` (0.6) for materials that set none, `stamp_after` (Some(600) steps, 5 s), `stamps_per_step` (64: most stamps issued per step, lowest serials first when more are due), `fall_limit_y` (-4096 m; raise it for a world with a void under it), `warm_start` (1.0; 0 turns warm starting off), `sleep_after` (Some(48) steps; `None` never sleeps) | `Session::new(settings)` |
| Contact materials | `friction` and `restitution` under `[physics]` in `materials.toml`, or `MaterialPhysics::with_contact(friction, restitution)` from code | a material's own value wins over the settings; a game changes every unset material at once through `PhysicsSettings`, and one material through its table entry |
| Pacing | `StepPacer { max_steps_per_frame: 12, max_backlog_steps: 120 }` (`clock.rs`) | `session.pacer` |
| Spawn | `CommandKind::Spawn` with `SpawnShape::Ball` or `Voxels(PackedChunk)` (`solid_sphere`, `pack_dense`); serial from `World::allocate_object_serial` | any voxel shape up to 4 chunks (256 voxels) per axis |
| Cut, stamp, despawn | `CommandKind::Cut(CutCommand)`, `EditHistory::cut`, `CommandKind::Stamp { serial, pose }`, `CommandKind::Despawn { serial }`; inner `World::cut_to_object`, `object_from_region`, `stamp_object`, `remove_object` for tests and tools | |
| Forces from the environment | `ObjectPhysics::forces` (`physics/forces.rs`): a `Forces` list of `Arc<dyn ExternalForces>`, each returning a `Wrench { force, torque }` (world axes, about the centre of mass) for an awake object at the world's current step; default `[WindDrag, WaterForces]` (drag relative to `World::flow`); `Forces::push`, `remove(name)`, `none()` | applied after gravity, before contacts, to dynamic bodies; sleeping and frozen objects are not pushed |
| Push an object | `World::apply_impulse(serial, impulse, at)` (`store.rs`): velocity and spin from an impulse at a world point; wakes the object | not a command: the walker calls it inside the entity step; addressed by serial |
| Carry an object | `[carry]` in `tools.toml` (`CarrySettings`: `max_mass_kg` 6000, `max_size_m` 3, `gap_m` 1, `throw_energy_j` 6000, `min_throw_m_s` 3, `max_throw_m_s` 20); the `lithium.carry_object` entity command (`EntitySystem::carry`); `Push::Hold` / `Push::Release` and `World::apply_push` | [Carrying](#carrying) |
| Move a box (players, NPCs) | `sweep::sweep_aabb(world, Aabb, motion, SweepOptions { step_height, objects }, &mut Sweep)`, `sweep::aabb_free`; contacts in `Sweep::contacts` (each with the object's `serial`) | x, z, then y; refuses while unloaded |
| Query | `World::trace_from_level` (reports `hit.object`, the object's serial), `World::hit_normal`, `World::object_voxel`, `World::object(serial)` | |
| Parked objects | `World::far_objects` (`FarObjects`: `len`, `contains`, `get`, `iter` by serial), `World::has_object(serial)`, `delete_object(serial)`, `pack_object_by_serial(serial)` | live and parked alike; physics parks and restores |
| Step | `Session::update(world, frame_time)`, `advance(world, steps)`, `simulate(world, seconds)`, `step`; `PhysicsReport` (steps, stamped, removed, awake, ms) | `World::clock` counts steps |
| Threads | the step runs on the current rayon pool: the global pool, or a game's own through `ThreadPool::install` | same bits on any thread count |
| Exact box contacts | automatic for objects whose voxels fill their bounds with one colliding material (`ObjectShape::box_material`, measured at creation) | masonry bricks, planks |
| Step profile | `ObjectPhysics::profile()` (`StepProfile`: ms per phase, contacts, dynamic bodies), recorded only with lithium-core's bench-only `bench-objects` feature | the `brick_wall` and `rubble_blast` examples print it |

The app shows the pattern: the objects item (`crates/lithium-app/src/carry.rs`)
cuts the brush region into an object and carries, throws and drops it
([Carrying](#carrying)), and `--demo objects=N` (`crates/lithium-app/src/objects.rs`)
cuts balls out of the terrain for screenshots and benchmarks.

Every game-facing API names objects by
serial: `CommandOutcome::Cut(Some(serial))` and `Spawned(serial)`,
`Hit::object`, `SweepContact::serial`, `World::apply_impulse` and
`World::object`. `ObjectId` is the process-local slot the GPU mirror and
the physics step use; it stays out of the prelude.

Constants a game cannot set (solver iterations, slop, push-out,
sleep thresholds, sample count, voxel density) are listed with their
locations on the [maths page](objects-physics-math.md#constants).

## Cost

Rendering: each object in view adds tracing work, mostly bounce rays
walking full-detail object grids, while world bounce rays switch to
coarse levels after a few voxels. Objects out of every ray's way cost
almost nothing on the GPU. The CPU mirror rebuilds every `GpuObject` and
both object grids each frame, so its cost grows with the object count.
`--demo objects=N --bench` measures it.

Physics: a few dozen tumbling objects cost a fraction of a millisecond per
frame, most of it testing surface samples against the world and against
overlapping neighbours. Sleeping and parked objects cost nearly nothing,
and an object outside the loaded window is frozen or parked, so it costs
nothing a frame. For many small pieces, `crates/lithium-core/examples/brick_wall`
(a blasted wall of 8×4×4-voxel masonry bricks) and `rubble_blast` (one
explosive per block of 1,000 masonry bricks, so every brick is a real
debris piece, with the session's full step) print the per-phase step
profile at 1 and N threads; the final state is the same at any thread
count. Planning a 1,000-piece blast runs on the destroy worker and applying
it takes a few milliseconds on the main thread.

## Known limitations

- The `MAX_OBJECTS` restore limit under
  [parking](#sleeping-stamping-freezing-and-falling-out) depends on how
  many objects are live in the local window.
- Tunnelling of fast-moving small objects through thin walls, and
  voxel-centre sample overlap at rest.

## Coupling to other systems

### Physics steps with the world

Object physics steps together with the tick rules and water as part of the
world, on the shared work pool. In windowed play every world step runs on
the simulation thread (see [The physics step](#the-physics-step)); the
step's physics follows its tick and its players, its parallel loops on
the work pool's front tier (`WorkPool::install`, `Priority::Physics`, the
stepping thread waits). When any part of a step is slow, the whole world
(flying objects and players included) waits together while only the
camera's look keeps moving. Offscreen runs, replays and tests step on
their own thread the same way. Same bits either way and at any thread
count.

### Per-material density and mass

Mass and centre of mass come from the material physics table's density
per voxel, so a wooden beam is lighter than a stone block of the same
shape. The inertia is that of a solid box the size of the bounds, not an
exact voxel tensor. The material table is documented in
[destruction.md](destruction.md).

### Debris creation API

`World::object_from_voxels(&[(IVec3, u8)], serial)`, split out of
`object_from_region` (cuts call it with their brush's voxels), makes an
object at rest exactly where the voxels are, without changing the world
(an object's voxels carry no wear). Destruction turns each piece an event
cut loose (and each brittle chunk) into an object this way, under serials
the authority reserved for the event (`World::allocate_object_serials`),
then sets the launch velocity and spin of explosive debris; pieces under
16 voxels fall as remnants or become granular deposits instead. Undo of
the event deletes the objects by serial, redo recreates them. See
[destruction.md](destruction.md).

### Buoyancy and drag in water and wind

`ObjectPhysics::forces` (`physics/forces.rs`) is the hook: every step,
after gravity and before contacts, each awake object's velocity changes
by the summed force over its mass and its spin by the summed torque
through its world inverse inertia. `WindDrag` and `WaterForces`
(buoyancy and water drag, `object/buoyancy.rs`) are registered in
`Forces::default`. A dry object costs almost nothing: when no storage
brick within 4 voxels of its box can hold a liquid (empty, unloaded, or
uniform in a material that does not flow) and the world's
`FlowSampler::may_hold_moving_liquid` says the box holds no moving water,
`WaterForces` returns zero without sampling the lattice.

`WindDrag` adds `object_wind_drag(&world.wind, object, clock_seconds)`
(`object::drag`, tested against the table in
[wind-math.md §11](wind-math.md#11-object-drag)), so gusts
(`Command::Gust`) and the prevailing wind push light debris. Wind drag in
calm air is plain air resistance.

Buoyancy needs submerged *volume*, which surface samples do not give:
each shape carries a lattice of up to 4x4x4 cells (the centroid and
volume of each cell's solid voxels, built once when the shape is
measured); every step each cell's submerged fraction is sampled at 4
heights (liquid voxels, partial voxels cut at their display level), the
submerged volume pushes up at its centroid (righting torque), with
quadratic water drag and spin damping; the liquid's density is its
material's (water 1000 kg/m³). Wood floats about 60 % submerged, stone
sinks (`wood_floats_and_stone_sinks`). Cuts and debris take solid voxels
only; a stamped object writes over the water it rests in.

**Flow and two-way coupling.** Drag works on the velocity relative to the
liquid's flow: each wet cell asks the world's **`FlowSampler`**
(`lithium-core/src/flow.rs`, `World::flow`) and the drag uses the
submerged-volume mean. Core cannot see the water simulation, so the
simulation installs its sampler (`CoreFlow`, the water core's span and
stream velocities, `water/core/flow.rs`) each tick; the default,
`SurfaceFlow`, reads the river flow layer, so a river carries a log even
where its water is still voxels (`floating_wood_drifts_with_the_current`,
`a_log_drifts_down_a_river`). A sleeping object wakes when the flow at
its centre passes `FLOW_WAKE_M_S` (0.25 m/s). In the other direction, an
object entering the water faster than 0.5 m/s strikes it as an impulse
([water.md](water.md) "Objects, players, blasts and water"), so one
dropped in splashes. Moving water does not enter objects, so a cell whose
own voxels are dry also probes the liquid beside the object's box at its
height. The water reads the object poses each tick from a quantised box,
which keeps float noise out of the water. Wind drag from the shared
`WindField` matters only for light objects.

**On the sea's waves** ([water-math.md §16](water-math.md#16-buoyancy-drag-and-flow)).
Where an object's column is open still water and the sea is up, a lattice
point is in the water when it lies under the drawn surface
(`World::waves`, the step's sea, prepared before the physics;
`lithium_core::sea::SeaPlace`, `Sea::surface`): a crest lifts the object
and a trough lets it down. An object up to 2 m across reads the surface
once, as a plane through its centre; a wider one at every cell. The drag
also works against the waves' orbital velocity, its rise whole and its to
and fro times the pack's `wind.toml` `[sea]` `push` (1 for full lateral
orbital wave forces that carry a float; 0 to ride up and down only), and
the dry check's margin grows by the sea's reach. A heave damping
(`WATER_HEAVE_DAMPING`, 3 a second, in all water) opposes a float's rise
and fall through the water, so a float on a swell does not keep bobbing at
its own period (`object/physics/tests/waves.rs`). A flat sea changes
nothing, to the bit. See [water.md](water.md) and [wind.md](wind.md).

### Networking

Objects are not state-replicated. Each client runs the object physics on
the objects in its world, from their deterministic creation, and the
authority's commands settle what must be identical everywhere: `Cut`,
`Spawn`, `Stamp` (with its pose), `Despawn` and `Shed` are commands on the
single mutation path with authority-assigned serials, and debris is
created by the logged `Destroy` command (the same pieces and serials on
every peer). A client's physics proposes stamps and despawns, but only
the authority issues them. Physics timers are step counts (`still_steps`,
`rest_steps`, `stamp_after`) and real time reaches the simulation only
through the step pacer. Objects are identified by serial, never by slot.
The design, what a client does with objects and where peers can differ
are in [networking-readiness.md](networking-readiness.md#9-object-sync).

## Read next

- [objects-physics-math.md](objects-physics-math.md): state, integration,
  contacts, impulses, inertia, sleep, transforms.
- [traversal.md](traversal.md): the DDA that walks object grids.
- [destruction.md](destruction.md): where debris objects come from.
- [networking-readiness.md](networking-readiness.md): how objects stay in step across peers.
- [lighting.md](lighting.md): how objects are lit and reprojected.
- [README.md](README.md): all systems.
