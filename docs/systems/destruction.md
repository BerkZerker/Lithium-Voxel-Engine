# Destruction and materials

Force-based digging and blasting: a tool pushes a force into the world, the
force spreads through solid voxels and is drained by each material, voxels
break or crack, and pieces that lose their support fall as rigid objects,
slump as sand, or vanish.

Numbers marked measured are single-threaded release CPU timings.

The maths behind every rule here is in [destruction-math.md](destruction-math.md).

## Contents

1. [What the player sees](#what-the-player-sees)
2. [Where it sits in the engine](#where-it-sits-in-the-engine)
3. [Force propagation in 3D](#force-propagation-in-3d)
4. [The material physics table](#the-material-physics-table)
5. [Per-material feel for the existing palette](#per-material-feel-for-the-existing-palette)
6. [Tools](#tools)
   - [Hits to break](#hits-to-break)
7. [One destruction event, step by step](#one-destruction-event-step-by-step)
8. [Wear stages and fading](#wear-stages-and-fading)
9. [Floating pieces: delete, slump or fall](#floating-pieces-delete-slump-or-fall)
   - [Falling remnants and the burn-out settle](#falling-remnants-and-the-burn-out-settle)
   - [Pieces, seams and fracture](#pieces-seams-and-fracture)
10. [Structural collapse: generated cave-ins, trees and pieces](#structural-collapse-generated-cave-ins-trees-and-pieces)
    - [Structural load per piece](#structural-load-per-piece)
11. [Undo, LOD, streaming, saves and determinism](#undo-lod-streaming-saves-and-determinism)
12. [Interaction with water](#interaction-with-water)
13. [Design choices and what was rejected](#design-choices-and-what-was-rejected)
14. [Extension points for game developers](#extension-points-for-game-developers)

## What the player sees

- Tools take a few hits: a pickaxe strike on stone
  cracks a patch about half a metre across, deeper with each hit, and
  the fourth breaks it; an axe takes three on a trunk, a shovel two on
  dirt and one on sand. The wrong tool takes twice the hits on a smaller
  patch. Cracks fade a stage every two seconds once you stop ("Hits to
  break" below). What a digging tool breaks is removed cleanly: a spray of
  small chips and dust of its materials flies back out of the face and
  vanishes. Material it only cuts loose still falls (below).
- A blast (a tool with `broken = "chunks"`) blows a rounded crater with a
  jagged edge in stone, a smooth one in dirt, and a ring of cracked rock
  around the hole. Its stone throws chunky rubble that tumbles and comes
  to rest as part of the world, wood splits into long splinters along its
  grain, and crystal shatters into many small shards.
- Sand, gravel and loose dirt above a new hole slide down into a cone at
  their angle of repose. Damp dirt and turf hold a short vertical lip.
- A piece cut loose (a stalk of rock, a log's end, a beam) falls as a
  rigid object if it is smaller than 4 m on every axis; larger pieces stay
  where they are, so a big overhang keeps standing (see "Floating pieces"
  below; only a cut tree falls whole up to the 16 m object limit). Leaves
  and grass on removed ground disappear with it.
- Wear fades: a worn voxel loses a stage after a few seconds without a hit
  (2 s by default), so damage never accumulates into permanent clutter.
- Underwater blasts work: force travels through water and breaks the lake
  bed, and water floods the resulting crater.
- A cut tree falls as one object; natural overhangs stay standing; placed
  pieces fail at their seams when they reach past their load limit.
- Here and there the generated world has sinkholes: a cavern whose roof
  fell in long ago, a steep pit with a cone of gravel and stone blocks on
  its floor.

## Where it sits in the engine

Destruction is a world operation, so it lives in `lithium-core` as the
`destruct` module. It reads and writes only level 0 voxels, then hands its
results to systems that already exist:

| Step | Existing system it reuses | Page |
|---|---|---|
| Voxel storage, palette, uniform-brick sentinels | `World`, `Brick`, `MaterialPalette` | [world-model.md](world-model.md) |
| Writing results, undo as one stroke | `EditHistory`, `World::store_brick`, `World::propagate_changed` | [editing.md](editing.md) |
| Coarse levels follow automatically | brick-granular propagation in `propagate.rs` | [world-model.md](world-model.md) |
| GPU sees the change next frame | `DirtyTracker` and the budgeted upload | [streaming.md](streaming.md) |
| Falling pieces | `VoxelObject`, `World::object_from_voxels` | [objects-physics.md](objects-physics.md) |
| Wear fades (granular settle runs inside the event) | `World::step_wear`, run by the tick scheduler in `lithium-sim` | [simulation.md](simulation.md) |
| Network replay | the ordered `Command` path (`Destroy`) | [networking-readiness.md](networking-readiness.md) |
| Flooding new holes | `WaterSim` wake hooks | [water.md](water.md) |

Data flow for one event:

```
tool input (main thread): World::destroy_aim -> DestroyCommand { origin, force, dir, tool, seed }
  -> World::destroy_job: copy the bricks within reach into a Region (main thread, cheap)
  -> DestroyJob::run (on the work pool):
       coarse lower bound (reach > 4 m) -> fine fill
       -> connectivity -> classify pieces
       -> brittle chunks -> throw -> granular settle -> second connectivity
       -> hanging foliage -> brick writes, debris objects, worn voxels, report
  -> DestroyPlan
  -> main thread, at the first frame it is back:
     EditHistory::destroy: region unchanged? (else recompute) -> undo snapshot
     -> CommandKind::Destroy applied and logged -> store_brick, propagate_changed,
     debris objects made (World::object_from_voxels), wear added (fades: World::step_wear in the
     lithium-sim tick), wake water
```

The main thread waits half a millisecond for an event it has just sent,
never longer: a tool's dig is back within that and lands
in the frame it starts in; large events land a few frames later.

## Force propagation in 3D

Force-based destruction uses a 3D max-path Dijkstra flood fill starting at
the aimed solid voxel:

1. Start at the hit solid voxel with an initial force.
2. Visit voxels in order of remaining force, strongest first (a max-path
   Dijkstra flood fill over 26 neighbours). Each voxel is visited once,
   with the best force any single path brings.
3. Moving to a neighbour drains force by that voxel's material cost
   (scaled by step length, grain, fracture walls, directional bias, and
   deterministic cost noise) and applies per-metre distance decay.
4. Voxels reached with enough force break and propagate remaining force
   outward; voxels reached below the break threshold accumulate wear
   (forming a crack halo on brittle materials) and stop or dampen the
   front.
5. After the fill, disconnected solid pieces touching the cavity are
   classified by size and material: tiny crumbs become particles or slump,
   granular material settles, and larger rigid pieces detach as falling
   objects.

Key design properties of the 3D micro-voxel formulation:

| Aspect | Design | Why |
|---|---|---|
| Neighbourhood | 26 neighbours, steps of length 1, √2 or √3 voxels | 6 neighbours make octahedral craters in hard rock; 26 cut the worst distance error from 73 % to 13 % ([maths](destruction-math.md#2-step-lengths-and-the-26-neighbourhood)). |
| Material resistance | Drain per metre per material; structure patterns are real voxels of different materials | Brick and mortar are separate voxels at 1/16 m resolution. Wood keeps one directional effect: grain. |
| Attenuation | Decay per metre, applied per step as a fractional power | Per-voxel exponential decay would depend on voxel resolution and kill force within half a metre. |
| Distance falloff | Falloff on straight-line distance from the origin, applied once | Path length inherits the grid's shape; re-applying it at every voxel makes falloff depend on resolution ([maths](destruction-math.md#5-distance-falloff)). |
| Edge irregularity | Break noise jitters each voxel's entry cost | Keeps force non-increasing along every path, so the fill has one exact answer that a brute-force test can check ([maths](destruction-math.md#6-why-the-fill-has-one-exact-answer)). |
| Precision | Fixed-point integer force | Identical result on every machine, and exact bucketing. |
| Damage state | Wear points per voxel (`World::wear`), saved and in join snapshots and undo patches; the voxel keeps its material and the renderer draws the cracks | Persistent across joins and undo without multiplying palette entries. |
| Wear halo | Soft materials stop cleanly; brittle materials crack outward through a wear halo | A one-voxel crack band would be invisible at 6.25 cm. |
| Disconnected pieces | Floating pieces under 16 voxels fall as remnants or slump; larger ones become rigid objects | Preserves rubble without spawning thousands of tiny bodies. |
| Medium | Air stops force; water carries it with its own drain and damping | Underwater blasts break submerged terrain. |

## The material physics table

Every palette material gets a CPU-only `MaterialPhysics` entry, registered
next to its `GpuMaterial` so a mod that adds a material adds both. The GPU
palette is untouched. Units: force is measured so that **one unit of force
drains one metre of dirt**.

| Field | Meaning | Effect in game |
|---|---|---|
| `drain` | Force lost per metre travelled through the material (hardness). | How far a given tool reaches into it. |
| `halo` | Width in metres of the band beyond the break edge that is only worn. Never below one voxel. | Wide halo: a ring of cracks (stone, crystal). One voxel: clean scoop (dirt). |
| `toughness` | Wear points a voxel takes before it breaks (1 by default). The stage it shows is `ceil(3 w / toughness)`: three stages for every material. A material under 3 holds no stage and takes no force wear. | How many hits a voxel survives ("Hits to break"). |
| `brittleness` | 0 to 1. How far a force tool's overshoot jumps the wear, in stages. | 1: no dents, breaks outright (glass). 0: one stage per hit (tough). |
| `decay_per_m` | Fraction of force kept per metre travelled out of this material. | Low: absorbs blasts (snow, sand). High: carries shock far (stone, crystal). |
| `noise` | Per-voxel jitter of the entry cost, 0 to 1. | Jagged edges (stone 0.5) or smooth ones (sand). |
| `grain` | None, or along/across cost factors for the grain direction (stored in the structure byte, else inferred). | Wood and planks split along their length. |
| `density` | kg per cubic metre. | Mass of falling pieces; whether they float. |
| `debris` | `Rigid`, `Granular`, `Shatter`, `Vanish` or `Inert`. | What happens to broken and floating material. |
| `tool_class` | `wood`, `stone`, `soil`, `foliage`, `crystal` or `liquid` (`ToolClass`); by default the debris class's (rigid stone, granular soil, shatter crystal, vanish foliage, inert liquid). | Which of a tool's strengths applies ("Tools" below). |
| `chunk` | Rosin-Rammler typical size (P80, metres) and spread for rigid debris, plus the share of the broken volume that becomes chunks. | Chunky rubble, splinters or shards. |
| `repose_deg` | Angle of repose for granular material. | Slope of sand and gravel piles. |
| `cohesion_m` | Extra vertical height a granular face can hold. | Damp dirt keeps a lip; dry sand does not. |
| `supports` | Whether the material holds anything up. | False for leaves and grass blades: a branch held only by leaves falls. |
| `transmits` | Whether force passes through it at all. | False for air; true for solids and water. |
| `conducts` | Whether force goes on from it into conducting materials. | False for foliage: a blast clears the grass and leaves around it, but a meadow never carries force into the ground. |
| `cantilever_pieces`, `span_pieces` | Placed pieces of the material: how many pieces may reach out sideways past the last supported piece, and how many unsupported pieces in a row may bridge between supports on opposite sides. Unset: no limit. Natural voxels never read them. Example pack: brick and stone 2 and 6, plank 4 and 12, glass 1 and 4. | A brick beam three bricks past its pillar falls; a plank deck spans 3 m between two pillars. |
| `fracture_cell_m`, `fracture_weak` | Voronoi fracture: the cell edge in metres (0, the default: off) and the entry-cost factor on a cell wall (`(0, 1]`, default 1). Natural voxels only; placed pieces never split along cells. Example pack: stone, limestone and sandstone 0.3 m and 0.85; dirt and sand off. Default pack: stone, `stone_cracked` and `stone_shattered` 0.3 m and 0.85. | Rock craters follow cell faces and rubble comes out as angular cells. |
| `mortar` | A joint material (mortar in the example pack). | Out of a loose wall it falls as particles that land as gravel; the bricks fall as whole objects. |
| `replaceable` | Ground cover a placement builds over as air (grass blades, flowers, clover and saplings in the example pack). | A wall laid across a meadow writes over the grass blades under `Refuse`; the report counts them as `foliage`. |
| `friction`, `restitution` | Optional contact coefficients of rigid objects on or made of the material; unset takes `PhysicsSettings` (0.6, 0.2). A contact takes the geometric mean of its two materials' frictions and the larger restitution. | Crates slide down an icy slope they hold on stone. |

The exact formulas each field enters are in
[destruction-math.md §3-§8](destruction-math.md#3-entry-cost); the
contact coefficients are in
[objects-physics-math.md](objects-physics-math.md#contact-coefficients-from-two-materials).

### Contact coefficients in the example pack

Only materials whose feel clearly differs from a rough dry
surface set a value; everything else, stone, dirt, wood, plank and
gravel included, keeps the settings' 0.6 friction (dry rock, soil and
rough timber all sit around 0.5-0.7) and 0.2 restitution. No material
sets restitution: the combined value is the larger of the two sides, so
a soft material could not deaden a bounce anyway. The default pack sets
no contact coefficients.

| Material | Friction | Why |
|---|---|---|
| ICE | 0.05 | Wet ice is the slipperiest common surface (0.02-0.1); a stone box on it gets 0.17 and slides down slopes over 10°. |
| SNOW | 0.2 | Packed snow (ski and sledge runs, 0.1-0.3): things slide on a hillside, not on the flat. |
| MUD | 0.3 | Wet clay: about half of dry soil's grip. |

## Per-material feel for the existing palette

The default pack's values, chosen for physical material feel:

| Material | Drain | Halo | Brittle | Decay /m | Noise | Grain (along, across) | Density | Debris | Repose / cohesion |
|---|---|---|---|---|---|---|---|---|---|
| STONE | 4.0 | 0.25 m | 0.8 | 0.9 | 0.5 | none | 2600 | Rigid, 25 % chunks, P80 0.35 m, spread 1.2 | rubble 37° / 0 |
| MORTAR | 1.5 | 1 voxel | 0 | 0.6 | 0.3 | none | 1800 | Granular | 40° / 0 |
| PLANK | 2.0 | 0.1 m | 0.3 | 0.8 | 0.25 | 0.35, 1.6 | 550 | Rigid, 30 % chunks, P80 0.3 m, spread 0.8 | n/a |
| DIRT | 1.0 | 1 voxel | 0.2 | 0.6 | 0.15 | none | 1500 | Granular | 40° / 0.5 m |
| GRASS (turf) | 1.1 | 1 voxel | 0.2 | 0.6 | 0.2 | none | 1400 | Granular | 45° / 0.8 m |
| SAND | 0.5 | 1 voxel | 0 | 0.5 | 0.05 | none | 1600 | Granular | 34° / 0 |
| GRAVEL | 0.8 | 1 voxel | 0 | 0.55 | 0.3 | none | 1800 | Granular | 38° / 0 |
| SNOW | 0.3 | 1 voxel | 0 | 0.4 | 0.1 | none | 350 | Granular | 38° / 0.3 m |
| WOOD | 2.5 | 0.15 m | 0.3 | 0.85 | 0.35 | 0.35, 1.6 | 600 | Rigid splinters, 30 % chunks, P80 0.3 m, spread 0.8 | n/a |
| BARK | 1.5 | 1 voxel | 0.4 | 0.7 | 0.3 | 0.5, 1.3 | 500 | Vanish | n/a |
| LEAVES, DARK_LEAVES | 0.05 | 1 voxel | 0 | 0.95 | 0 | none | 100 | Vanish, does not support or conduct | n/a |
| GRASS_BLADE, GRASS_BLADE_LIGHT, DRY_GRASS, FLOWER_RED, FLOWER_YELLOW | 0.02 | 1 voxel | 0 | 1.0 | 0 | none | 50 | Vanish, does not support or conduct | n/a |
| MUSHROOM, MUSHROOM_STEM | 0.2 | 0 | 0 | 0.5 | 0.1 | stem 0.6, 1.2 | 300 | Vanish | n/a |
| WATER | 0.3 | n/a | n/a | 0.7 | 0 | none | 1000 | Inert: carries force, never breaks | n/a |
| GLOW (crystal) | 3.0 | 0.4 m | 1.0 | 0.95 | 0.6 | none | 2500 | Shatter, 50 % chunks, P80 0.12 m, spread 2.0, radial pattern | n/a |
| AIR | blocks force | | | | | | | | |

Why each row feels the way it does:

- **Stone** is hard and brittle. It keeps most of its force per metre, so
  a blast cracks a wide halo, and its high noise gives jagged edges.
  Rubble is chunky. Crushed rock rests near 35-40°.
- **Dirt** is soft and crumbly. It soaks up force quickly, so craters are
  smooth and have no crack ring. Loose soil rests at 30-45°, and damp dirt
  stands about half a metre.
- **Grass** is the root mat over dirt, slightly tougher and more cohesive,
  so turf overhangs crater edges.
- **Sand** flows to dry sand's 34°, so crater rims
  collapse inward.
- **Gravel** is lumpy (higher noise) and a little steeper than sand.
- **Snow** is the softest diggable solid and absorbs force fastest.
- **Wood** is tough and splits along its grain at about a fifth of the
  cross-grain cost. Real wood is 6-10 times tougher across the grain; the
  ratio is tempered so that wood still dents. Wood shows the same three
  wear stages as every material.
- **Bark** peels before the wood under it breaks and shares the trunk's
  grain.
- **Leaves and ground foliage** never resist and never hold anything up.
- **Water** carries force well: an underwater charge breaks the bed.
  It is never removed by force; the water simulation fills the crater.
- **Glow crystal** behaves like glass: no dents, force travels far, and it
  shatters into many small shards in a radial pattern.

Worked examples, **measured** with the force fill (a buried charge in a
block of one material; reach of the farthest broken and cracked voxel;
[destruction-math.md §17](destruction-math.md#17-worked-examples)):

| Event | Broken voxels | Breaks out to | Cracks out to |
|---|---|---|---|
| Force 1 on dirt | 3 657 | 0.63 m | 0.72 m |
| Force 4 on dirt | 104 443 | 1.95 m | 2.03 m |
| Force 1 on stone | 1 | nothing but the origin | 0.29 m |
| Force 4 on stone | 5 302 | 0.77 m | 1.15 m |
| Force 1 on sand | 13 757 | 0.97 m | (no stages) |
| Force 1 on wood (across the grain) | 117 | 0.38 m | 0.88 m |
| Force 4 on glow crystal | 13 705 | 1.09 m | (no stages) |
| Force 1 on snow | 25 238 | 1.19 m | (no stages) |
| Force 1 on gravel | 6 798 | 0.80 m | (no stages) |

Wear never gives a voxel another palette id. The whole table is
data-driven in a pack's `materials.toml` (loaded at startup; `--content DIR`
selects a content pack).

## Tools

Force digging sits next to the sphere, box and cylinder brushes, which
stay as the precise, force-free editing tools. A tool preset is data:

The break tools are hotbar items (one per preset). Holding one
switches the left button from the brushes to the break tool, Alt and the
mouse wheel set the force (x1.2 per notch, 0.05 to 16), and the left button
breaks. The overlay shows the reach
circle at the crosshair and a pulsing ring on every pending event (one
computing on the worker), and the last event's counts and times. The force
starts at the first voxel along the aim that conducts force, so a swing
at a meadow digs the ground under the blades.

| Preset | Force (area) | Directional bias | Power | Per-class strength | Broken | Feel |
|---|---|---|---|---|---|---|
| Pickaxe | 0.35 | 2 (forward cone) | 12 | stone, crystal 1.0, others 0.5 | particles | 4 hits on stone, the fourth breaking about 50 voxels (a fist-sized hole); 6 on a trunk for about 6. |
| Shovel | 0.5 | 1 | 12 | soil 1.0, others 0.5 | particles | 2 hits on dirt and grass, 1 on sand, gravel and snow, each breaking about 230 voxels; 8 on rock for about 27. |
| Axe | 0.35 | 1.5 | 12 | wood, foliage 1.0, others 0.5 | particles | 3 hits on a trunk, breaking 50-60 voxels; 8 on rock for about 6. |

Values above are the default pack's tool presets (checked by a test in
`lithium-content`). Every preset fires once per click (or repeats at `swing_s` while held). Tests
also define synthetic `testutil::tools::{bore, blast}` presets to cover
high-bias and chunk-producing force tools.

- **Force** sets reach.
- **Directional bias** makes entering voxels behind or beside the view
  direction more expensive, so the crater leans into the surface.
- **Outward throw** gives debris an initial velocity away from the impact.
- **Per-class strength** scales tool effectiveness by material category
  (`ToolClass`: wood, stone, soil, foliage, crystal, liquid). A material's
  class is its `tool_class` in `materials.toml`, defaulting to its debris
  class (rigid -> stone, granular -> soil, shatter -> crystal, vanish ->
  foliage, inert -> liquid); the default pack's trunks, bark and planks name
  `wood`, and its lava `liquid`. The debris class still determines what
  broken pieces become.
- **Broken** (`tools.toml` `broken`, `BrokenAs`; the default
  `particles`) is what the voxels the tool breaks become. `particles`:
  they are removed from the world and nothing else; the plan keeps a
  sample of them (`DestroyPlan::chips`, at most 512 by an even stride)
  and the presentation knocks chips and dust of their materials out of
  the face toward the tool ("Chips" below). `chunks`: part of the broken
  volume becomes rigid debris chunks with the tool's throw ("Brittle
  debris" below), a blast's rubble. Either way the pieces the event only
  cuts loose (no longer held) follow the connectivity rules: a piece
  falls as an object, slumps or falls as remnants, a cut tree falls,
  overhangs stand. Every digging tool (pickaxe, shovel, and any `[[tool]]`
  that does not say otherwise) is `particles`; the integer `ToolParams`
  carry it, so the command stays self-describing.

The maths is in [destruction-math.md §3](destruction-math.md#3-entry-cost)
and [§11](destruction-math.md#11-classification-debris-chunks-and-throw).
Throw gives debris its launch velocity; no shipped digging preset sets it.

## Hits to break

A tool with a `power` in `tools.toml` is a **hits tool** (the three
shipped digging tools are hits tools), so higher-tier tools break the
same approximate volume in fewer hits. A tool without `power` is a
force tool, as above (blasts, the tests' `blast` and `bore`).

- **Area.** A hits tool's `force` is its swing's area. The fill runs as
  for any tool, but every breakable material costs `1 / strength` per
  metre (a metre of dirt at full strength), a one-voxel halo, no decay
  and one cost noise (`HITS_NOISE`, 0.3), so the right tool bites the
  same voxels out of stone as out of dirt; grain, fracture walls,
  confinement and the bias still shape it. Every
  voxel the swing covers passes the swing on as if it broke, so each hit
  covers the same volume (`fill.rs` `wear_hit`).
- **Hits.** Each voxel it covers takes `power` wear points times the
  tool's strength on the voxel's tool class (`ToolParams::wear_per_hit`,
  at least 1); the halo takes the share of a hit the force reaching it
  leaves. A voxel breaks on the hit that brings its wear to its
  material's `toughness` (`materials.toml`, 1 by default). So a tier is
  another `[[tool]]` with the same force and another power: the default
  pack's tools are power 12, so stone (48) takes 4 pickaxe hits, wood
  and bark (36) 3 axe hits, dirt and grass (24) 2 shovel hits, sand,
  gravel and snow (12) one; a power-24 pickaxe would take 2 and break
  the same voxels (`tests_wear.rs`
  `two_powers_of_one_force_break_the_same_volume`).
- **The wrong tool** has a strength under 1 on the class (default pack:
  0.5): half the wear a hit, so twice the hits, and half the reach.
- **Holding the button**: a tool with a `swing_s` hits again every
  `swing_s` seconds while the button stays down, each hit a normal
  `Destroy` at whatever the crosshair picks then, so wear chains just as
  it does click by click. The default pack's three tools swing every 0.6 s
  (stone's 4 hits in about 2 s). Pointed at nothing (or an object) the
  tool keeps swinging, the animation only, and hits as soon as the
  crosshair lands on terrain. A tool without `swing_s` (force tools) hits
  once per press. `swing_s` must be below `[wear] heal_s`, or the wear of
  a held chain would fade between its hits (`tools.toml` refuses it). One
  hold is one undo step (the press's stroke). The hold is paced by the
  wall clock (`editing.rs` `next_swing`): only the hits' commands are
  recorded and replayed, never the hold.
- **Force tools.** A tool without a power (a blast, the tests' `blast`
  and `bore`) uses the same wear. A force that reaches a voxel below its
  break threshold does not break it: it jumps the wear to the top of
  stage `s + 1 + jump`, `s` the stage it shows now and `jump` from the
  material's brittleness and the overshoot, and breaks it once that goes
  past stage 3. A worn voxel's threshold is scaled by `(toughness - wear)
  / toughness`, so a cracked voxel breaks sooner. A material with
  toughness under 3 takes no force wear: below the threshold it is left
  alone.
- **What shows.** Every material has three wear stages (`WEAR_STAGES`),
  stage `ceil(w S / T)`, so the first hit already shows consistently
  across materials. The voxel keeps its material; the GPU attribute layer
  `wear` holds its `wear_value`, its wear as a share of its toughness (0 to
  255, `wear_share`) plus bit 8, `WEAR_SPECKLE`, for a loose material
  (tool class soil or foliage: dirt, grass, sand, gravel, snow, leaves).
  It is mirrored after every command and fade (`destruct/wear_gpu.rs`)
  and drawn by one shader path, `material.wgsl` `wear_albedo`, level 0
  world voxels only. A solid material shows thin dark crack lines: up
  to three hashed lines across the face it sees, one more per third of
  the share, each longer as the share grows, over a darkening of up to
  15 %. A loose one shows chipped speckle: hashed face cells darken, more
  as the share grows. The picture fades with the wear. `WEAR_STAGES` and
  `WEAR_SPECKLE` are shared constants in `crates/lithium-render/shaders/common.wgsl`. A world
  nobody has hit has no layer and renders the same bytes.
- **Fading** (`destruct/wear.rs`, `World::step_wear`). A voxel not hit
  again for its tool's fade time loses a stage: its wear drops to the
  top of the stage below; it fades again after the same time until none
  is left. Every tool has a fade time: `ToolPreset::heal_s`, in
  `tools.toml` `[wear] heal_s` (2 s by default),
  carried by the command as `ToolParams::fade_steps()` (0 in a command
  means the default), jittered by a tenth. A new hit restarts the clock.
  The simulation's tick runs the due fades after the falling foliage;
  they change no voxel, only the wear. Without a simulation (`--no-sim`)
  wear does not fade.
- **State and rules.** The wear is `World::wear` (`WearLayer`): a page
  of points per storage brick with worn voxels, and each voxel's next
  fade in a key-ordered queue. Only a destroy's apply adds to it (the
  plan carries `DestroyPlan::wear`, every worn voxel with its material
  and wear) and only `step_wear` takes from it; it is in
  `World::state_hash` while not empty. The event's region copies the
  wear pages it covers and the stale check compares them, so a fade
  between the copy and the apply recomputes the event and a replay gets
  the same voxels. Any change of a voxel's material drops its wear
  (fire, a brush, air, a settle), an undo or redo writes back the wear
  of the bricks it writes, and wear is persistent: saves and join
  snapshots keep it; the edited-chunk store does not. The command carries
  `power` and the fade in `ToolParams`, so a replay needs no tool file
  and the server orders hits like any destroy.
- **Budget.** Memory: a 512-byte page per storage brick with worn
  voxels, and about 60 bytes of map and queue entries per worn voxel (a
  swing covers a few hundred; they fade within seconds). CPU: one page
  lookup per popped voxel in the fill; per tick, the due fades only.

## One destruction event, step by step

1. **Command.** The tool aims (`World::destroy_aim`: the first level 0
   voxel along the view that conducts force) and builds a
   `DestroyCommand { origin, force, dir, tool, seed }`: origin voxel,
   force in Q10, the view direction quantised to length 4096, the
   preset's integer `ToolParams` (bias, throw, six tool class strengths),
   a seed (a hash of the step and a counter), and `serial`, the
   first of `MAX_DEBRIS_OBJECTS` (1,024) object serials the authority
   reserved for the event's debris (`World::allocate_object_serials`;
   `None` makes no objects). The command is self-describing: a replay
   needs no tool registry.
2. **Copy-in, refusal.** `World::destroy_job` copies every level 0 brick
   of the search box (`DestroyCommand::search_box`: the reach plus 4 m,
   around the fill's `brick_box`; uniform bricks stay one entry, mixed
   bricks are copied) into a `Region`.
   If any brick of the fill's box is in a level 0 chunk that is unloaded
   or outside the window, the event is refused (`CommandError::Unloaded`);
   unloaded bricks farther out become *missing* slots, which anchor.
3. **Fill, on the work pool.** `DestroyJob::run` is a pure function of
   the copy and the command. The app runs every event on the engine's
   work pool (a `Priority::Physics` lane, one plan at a time, its warm
   scratch memory kept between plans) and waits half a millisecond for
   the plan in the frame that sent it, which a dig meets. Events queue in
   issue order.
4. **Coarse pass** (reach over 4 m, i.e. force above 2.67): a cheap lower
   bound on every label proves whole uniform bricks break; they are
   cleared in one brick write and never visited voxel by voxel.
5. **Fine pass.** The exact max-path fill over voxels, from the origin
   and the faces of the cleared bricks, decides what breaks, what is
   worn and what is untouched, with a bucket queue on integer
   force.
6. **Connectivity, classification, debris, granular settle**
   (`destruct::post`, still inside the pure job): which solid pieces
   the event cut loose, whether each becomes an object, a deposit or
   nothing, the broken volume's chip sample (a particles tool) or
   brittle chunks of it and their throw (a chunks tool), and the
   granular drop and slump (all below).
7. **Apply.** The result is a `DestroyPlan`: new values for the changed
   level 0 bricks, the worn voxels (`DestroyPlan::wear`) and a report. It applies at the
   first frame it is back, through `EditHistory::destroy`, which
   snapshots exactly the written bricks and the coarse bricks above them
   (one click is one undo step), issues `CommandKind::Destroy`, and makes
   the plan's debris objects under `serial + i`. Before
   writing, the world compares the event's region with the copy; if
   anything changed under it (an edit, a fade, a stamped object), the
   plan is computed again in place, so what
   applies is always the command computed against the world at its apply
   step. That is what makes the log exact: a replay recomputes each
   `Destroy` at its logged step and gets the same voxels on any thread
   count (tested with 1 and 8 worker threads).
8. **Fades** are queued for every worn voxel (`World::wear`); coarse levels
   and the GPU mirror, wear included, follow through the usual dirty path.

**Latency (measured, single-threaded release CPU).** A pickaxe
or shovel event on meadow or rock computes in under 2 ms (fill plus
post-processing) and applies in under 1 ms in the frame it was clicked. An
explosive on the default meadow computes in tens of milliseconds on the
worker (about half fill, half connectivity, debris and settle); applying
it costs a few milliseconds on the main thread (undo snapshot, brick
writes, propagation). Granular ground costs most. The fine fill stops at
`MAX_FINE_POPS` (500,000) popped voxels and the settle at
`MAX_SETTLE_MOVES` (250,000) moves; results are then deterministic but
smaller than the exact answer (the report says `capped`). Tables in
[destruction-math.md §16](destruction-math.md#16-complexity-and-worst-cases).

**Stale copies, not per-voxel diffs.** Rather than merging per-voxel diffs
and skipping mismatched voxels, a changed region recomputes the whole
event instead: a skipped voxel would leave the rest of the result
computed from a world that no longer exists, and a replay would then
need the issue-time world. Recomputing keeps "the command applied at
step s against the world at step s" the only rule.

## Wear stages and fading

Damage is stored as per-voxel wear rather than separate damage-variant
materials: a hit never changes a voxel's palette id, so code checking a
material compares the voxel's material directly. The rules are in
"Hits to break" above; the contract in short:

- Wear is `World::wear`, wear points per level 0 voxel. A voxel breaks
  when its wear reaches its material's `toughness`; it shows stage
  `ceil(3 w / toughness)` of three, the same for every material, drawn
  as cracks on solid materials and chips on loose ones.
- A voxel not hit again for its tool's fade time (2 s by default) drops
  to the top of the stage below, stage by stage, until it is clean.
  `World::step_wear` does it in the simulation tick; it writes no voxel.
- Wear is persistent: saves and join snapshots keep it (a load
  parks it until its chunk streams in, `World::install_wear`), undo
  patches hold the wear of their bricks, and it is in the state hash; a
  joiner without it would differ from the host until it faded. A chunk
  that leaves the world drops its wear. Any change of a voxel's
  material drops its wear, so fire and brushes need no calls into it, and a destroy that lands on a worn voxel
  recomputes if a fade changed the region since the copy.
- Without a simulation (`--no-sim`) wear does not fade.

## Floating pieces: delete, slump or fall

After the fill, every supporting voxel that touches
the hole seeds a search over face-connected supporting voxels (solid,
not foliage, not liquid). A piece is **anchored** as soon as any of these
is true:

- it reaches an unloaded chunk (a missing slot of the copy);
- it reaches the edge of the event's search box (the reach plus 4 m);
- it spans an object's size (64 voxels, 4 m) on any axis, or holds more
  than 65 536 voxels;
- it reaches a voxel an earlier search found anchored.

Treating "too big to search" as anchored keeps natural overhangs standing
even on a thin strand. Trees are the exception: felling below follows them
past the box.

**Tree wood past the box.** A tree's wood is a material flagged `tree`
(what the generator writes) or a voxel carrying a stored grain. When a
search stops on the box's edge, the 4 m span, the size cap or an unloaded
slot while every voxel it reached is tree wood (a supporting voxel of a
`tree` material or with a stored grain axis, and no piece colour), the
component is *unresolved*: the event cannot see whether the trunk was cut
through. The plan keeps its seed (`DestroyPlan::tall`), and on the main
thread, right before the plan is applied or snapshotted (`World::fell_tall`,
`destruct/fell.rs`; `plan_destroy`, `apply_destroy` and
`EditHistory::destroy` all run it once), the component is followed in the
world, the plan's own writes laid over it. It is anchored as soon as it
reaches a supporting voxel that is not tree wood (the ground, a stone, a
placed piece), an unloaded chunk, a 16 m span (the largest object) or 2^18
voxels; otherwise the whole of it becomes **one** debris object, of up
to 4³ chunks ([objects-physics.md](objects-physics.md#objects-larger-than-4-m)).
The bound that replaces the search box is therefore what holds the tree
plus two size caps: 16 m so a falling tree is always one object, and
the voxel cap for main-thread work (a follow costs a few 512-bit mask
operations per storage brick). Cut trees fall whole while rock overhangs
stay standing. Leaves are not part of the component (they hold nothing):
the history's foliage check after the destroy ([simulation.md](simulation.md)
§9 "Foliage falls") finds them without wood and they fall as leaves over
the next ticks, in the same undo step. Inside a brick the search floods
512-bit masks with shifts and ANDs; a uniform brick is one node.

Floating pieces are classified
largest first (ties by the seed's voxel key), so the result is
deterministic:

| Piece | Result |
|---|---|
| Fewer than 16 voxels (a 2x2x4 crumb) | Removed; its granular voxels join the settle's deposits, the rest fall as remnants |
| More than half granular (sand, gravel, dirt, turf, snow, mortar) | Removed and re-deposited by the granular settle |
| More than half `Vanish` (foliage, bark) | Removed; falls as remnants |
| Otherwise, while fewer than 1,024 objects were made and the command has serials | New rigid `VoxelObject` |
| Otherwise | Removed (granular voxels deposited, the rest fall as remnants) |

New objects come from `World::object_from_voxels(&[(voxel, material)],
serial)`, split out of `World::object_from_region` in `object/cut.rs`
(cuts use it too). Debris is fresh rubble: an object's voxels carry no
wear (for debris and cuts). Mass and inertia use per-material density. At most 1,024 new
objects per event (`MAX_DEBRIS_OBJECTS`, so a blasted
wall of a thousand bricks becomes separate bodies), named
`serial + i` in plan order so undo deletes them and redo recreates them.
They are made in plan order against the world limit of 4,096 objects
(`MAX_OBJECTS`): a piece the world has no room for (the cap, or a
full pool) is refused and its voxels join the event's remnants, so past
the cap the rest of the event's debris falls as particles. The plan does
not read the object count, so a replay computes the same plan and
refuses the same pieces. Debris
that comes to rest is stamped back into the world and stays as rubble.
Foliage left hanging next to the
hole (the leaves of a fallen branch) falls as leaves through the
foliage checks the event issues when its material detaches by reach,
as remnants otherwise; standing foliage (grass blades, flowers, saplings: foliage without the
`tree` flag) is held only by a supporting voxel directly below it, so a
blade stub on a crater wall goes too. See
[objects-physics.md](objects-physics.md).

**Brittle debris** (a `broken = "chunks"` tool only; a digging tool's
broken volume is gone, as chips). For stone, wood, plank and crystal,
part of the broken volume becomes chunks:

- Chunk sizes are drawn from a Rosin-Rammler distribution, the standard
  model for crushed rock, until they cover the material's chunk fraction
  of its broken voxels (stone 25 %, wood and plank 30 %, crystal 50 %);
  the largest are kept while the event's object budget lasts (at most 64
  draws per material). Pieces under 16 voxels vanish as dust (crystal
  shards: under 8).
- The voxels are split by nearest seed (a voxel Voronoi diagram). Seeds
  sit in the outer half of the crater. The crater's skin, the broken
  voxels touching what stays, is never part of a chunk, so chunks start
  clear of the walls.
- Cells are stretched along the grain for wood (distance along the grain
  counts a quarter: splinters), laid out in shells and wedges around the
  charge for crystal, and for stone each cell keeps a hashed box around
  its seed (blocky rubble of varied shape).
- A tool with throw (a blast) throws its debris up and out of the crater
  (63° to 90° above the horizon, speed `F x 200 N s / mass`, at most
  20 m/s, a hashed spin); a chunks tool without throw drops them at rest.
  Digging tools remove broken voxels cleanly as chips rather than
  dropping chunks.

**Grain for wood: stored, then inferred.** A voxel whose
structure byte stores a grain axis uses it: placed planks carry grain
along their length. Every other grained voxel takes its storage brick's
inferred axis: the fill fits an axis to the unstored grained voxels (wood,
bark, plank) in the surrounding 3×3×3 bricks: vertical in trunks, along
the limb in branches and logs. The estimate is snapped to one of 13 axes.
A log about 1.5 m thick or more reads as isotropic there and falls back
to vertical. The choice is per voxel, so a storage brick holding a
generated trunk and a placed plank prices each by its own axis, and the
planks stay out of the trunk's estimate. A floor of planks laid along x
splits along x; a second layer laid across it splits along z. Debris
splinters stretch along the same per-voxel axis. Worlds without stored
grain destroy identically. Grain stays CPU data: nothing draws
it; the structure inspector reads it out.

**Granular settle.** Displaced granular voxels (over the event's hole, and
the deposits) fall down their columns. Then column heights relax: one
voxel at a time slides downhill while the slope exceeds the material's
angle of repose plus its cohesion (sand 34°, gravel 38°, dirt 40° with a
0.5 m lip, turf 45° with 0.8 m). Only the columns the event touched start
unstable; a move wakes the columns that look at the one it lowered, so a
slump spreads as far as it really goes, and steep slopes it never reaches
are left alone. The settle box reaches out to 6 m from the hole (as far as
a 30° slope from its floor) and up over any granular column that reaches
its ceiling, so a sand tower dug out at its base comes down whole. The
settle is part of the event's plan (one command, one undo step, an exact
replay), not an animation over ticks. Afterwards a second connectivity search drops
what the slumped material held up.

### Falling remnants and the burn-out settle

Nothing an event cuts loose is deleted silently in place or left
floating:

Particle positions are anchored: the store
(`lithium_sim::particles`) keeps them in level 0 voxels from the camera's
presentation anchor (`lithium_core::particle::presentation_anchor`, the
1,024 m lattice point nearest the camera; zero within 512 m of the
origin) and moves them by whole lattices when the camera crosses one;
spray throws arrive in `f64`, flames and smoke are built in the same
frame, and the spray pass adds the anchor back. A blast 10,000 km out
flies and stamps exactly as at the origin (`lithium-sim/tests/particles.rs`
`far_remnants_fly_as_at_the_origin`). The impact material probe works in
the frame of the nearest lattice point too.

- **Remnants.** The voxels a plan removes because nothing holds them
  (pieces under 16 voxels that are not granular, `Vanish` pieces, the
  rest of a piece past the object budget, the pieces the second
  connectivity search drops, and hanging or unsupported foliage) are its
  *remnants* (`DestroyPlan::remnants`, at most 4,096 by an even stride,
  each voxel once). Pieces the world refuses as objects at apply (its
  object cap or a full pool) are added to the batch, again at most
  4,096 voxels by an even stride. The world removes them through the command
  and records them for presentation (`Observer::record_remnants`, a
  `RemnantBatch`: origin, force, throw, step, voxels).
- **The particles.** `lithium_sim::particles::Particles` (one store, shared
  with water spray, falling leaves and dust; presentation only;
  foliage no wood holds falls as leaf plates, not cubes:
  `ParticleSources::leaves`, every voxel by `detached_share`, through
  the foliage still hanging; over the cap what lies goes first)
  drops each remnant as a spinning voxel cube: an explosive throws it up
  and out of the crater (the debris throw's cone; 3 m/s per force unit at
  throw 1, at most 9 m/s), other events drop it. It bounces (30 % of its
  speed), comes to rest, lies 3 s and vanishes, or, when the pack's
  deposit table names its material (`particles.toml`: stone, limestone
  and mortar land as gravel, sandstone and sand as sand, gravel and dirt
  as themselves; foliage never lands as voxels), asks the world to stamp
  that material where it lies: the client issues one
  `CommandKind::Deposit` per frame for what landed, which writes
  each voxel that is air and rests on a supporting voxel, so a replay
  and every peer write the same rubble whatever their particles did. At
  most 4096 particles fly at once (the oldest recycled); the spray pass
  draws them as turned cubes ([water.md](water.md), "Spray").
- **Chips.** A digging tool's broken voxels
  (`DestroyPlan::chips`, recorded as a `ChipBatch`: origin, tool
  direction, force, step and the sample) are knocked out of the face:
  `[chips]` in `particles.toml` (at most 48 per hit, 0.35 to 0.8 voxel
  cubes of the voxel's colour, thrown back toward the tool at about
  2.5 m/s with a 0.6 sideways spread and a lift, tumbling up to 12 rad/s;
  they bounce, lie 0.8 s and vanish) and 10 dust puffs of their colours.
  They never land as voxels: the broken voxels are removed cleanly.
  Presentation only, like every particle: nothing about them is saved,
  hashed or replayed, and a world without particles (`--particles off`)
  digs the same voxels.
- **Leaves shaken loose.** A hit whose first voxel is tree wood
  (`ChipBatch::struck`; recorded even when the hit only adds wear) probes
  `[leaves] shake_columns` columns (40) from points within
  `shake_radius_m` (2 m) of it, each walked up `shake_up_m` (4 m) to the
  first leaf over air, and drops a purely visual leaf plate from under
  each leaf found. The world keeps its leaves.
- **Dust.** Blasts throw 48 puffs of their remnants' colours and every
  hard impact of a debris object raises 6 of the struck material's
  (`Observer` impacts; `[dust] color`, a warm soil, when no voxel was
  struck), short-lived small cubes (0.75 voxel) that tumble at up to
  4 rad/s from a hashed orientation and axis (`TUMBLE_RAD_S` in
  `particles/dust.rs`).
- **Steam** ([heat.md](heat.md#6-reactions)). A reaction row
  with `emit = "steam"` (water on lava) records a puff in the observer's
  particle sources; 3 pale tumbling cubes (1.5 voxels) rise from the voxel and fade
  (`[steam]` in `particles.toml`; they count with the dust).
- **The burn-out settle.** When fire burns out a fuel that holds things
  up or is a tree's foliage (`Fuel::settles`), the simulation issues
  `CommandKind::Settle` of the burnt voxel as a consequence (never
  logged; a replay regenerates it; the tick merges its settles into one,
  applied after its other commands). The world runs the event's
  connectivity search around the seeds without a fill (the seeds' bricks
  plus 4 m, per group of seeds within 16 bricks (2 m) of each other, so a
  burning tree's burn-outs across a chunk border share one copy; a group
  reaching an unloaded chunk splits per chunk; the region takes the loaded chunks of
  the level 0 window, as a player's destroy does): supporting pieces that no longer reach
  anything that holds them become debris objects (largest first, at most
  1,024, serials of the applied range (`crate::serial`, the same on a
  replay whatever the authority reserved), at rest; refused ones become
  remnants) or remnants, and foliage left hanging becomes remnants,
  except foliage that detaches by its reach: the settle leaves it to the
  foliage checks it queues, and it falls as leaves (a destroy event does
  the same through the check its history issues). Burning voxels
  (`ember`, `ember_dying`) support, so a burning log holds what it held
  until it burns out. Placed pieces that lose support this way also get
  the load check (see "Structural load per piece"). A burnt tree leaves
  its charcoal skeleton standing; its unburnt leaf clusters and the
  branches only leaves held fall. Standing foliage issues no settle (a
  meadow fire would settle every blade).

Without particles (`--particles off`) remnants vanish where they broke
off and nothing is deposited.

### Pieces, seams and fracture

The structure layer gives a voxel a piece colour (1-7; 0 for terrain and
mortar), and the event's copy of the world carries those pages, so a plan
depends on them and a plan whose pages changed is recomputed.

- **Seams in the fill.** Two neighbouring voxels with different
  non-zero colours form a seam. Force entering a voxel across a seam
  pays the weaker of the two materials' entry costs, so a
  hard stone laid against soft sandstone gives way at the sandstone's
  price. Mortar is its own weaker material, so a mortared wall already
  breaks at its joints; a same-material dry seam is no weaker in the
  fill, but its pieces still come apart as debris.
- **Splitting.** A loose component that holds a piece voxel is split
  before it gets a fate. Its mortar (a material flagged `mortar`) leaves
  it as remnants: the particles land as gravel through the deposit table
  (`particles.toml`). The rest splits into face-connected regions of one
  colour, each its own piece, so a wall blasted at its base frees whole
  bricks as separate objects. Support is unchanged: a brick
  still joined to the ground through intact mortar is part of an
  anchored component and stays. A component without pieces keeps its
  mortar and splits only by fracture cells, as below.
- **Voronoi fracture.** A material with `fracture_cell_m` has cells from
  a jittered integer grid (one point per grid cell of that edge, hashed
  with the world's fracture seed). A natural voxel lies on a cell wall
  when its second-nearest point is nearly as near as its nearest; its
  entry cost is multiplied by `fracture_weak`, so a crater in stone
  follows cell faces. Loose natural rock splits into its cells, and a
  fracture material's brittle chunks are whole cells (the parts of
  cells in the broken volume, taken in hashed order until they cover the
  chunk fraction), so rubble is angular. Nothing is stored; the fill
  caches each storage brick's cells once per event.
- **Bytes on the move.** Landed granular material is natural: when a
  destroy turns a voxel into another solid material (sand the settle
  slides into a broken voxel's place), its byte goes; remnant deposits
  write into air, which has none.
- **Limits.** An event makes at most 1,024 objects, the
  largest pieces first; past that, or past the world's 4,096, the rest
  fall as remnants, the same on every peer. They do not stay in place:
  a piece the connectivity search has already freed would float.
- **Cost.** The job packs and measures its debris objects off the main
  thread (`DestroyPlan::prepared`), so applying a 1,000-piece blast takes
  about 3 ms of the main thread (down from 11 ms when packed on the main
  thread). A pickaxe on fracture stone fills in about 0.07 ms (0.02 ms
  without).

## Structural collapse: generated cave-ins, trees and pieces

Natural overhangs survive unsupported, while cut trees fall whole and
placed structures are checked against their material load limits:

- **Generated collapsed caverns** (`lithium-gen` `terrain::collapse`, on
  in the default world). Where caves form, at most one site per 64 m cell
  is a cavern whose roof fell in: a steep-walled pit 3-9 m across and
  5-12 m deep (an irregular wall: two shape harmonics and value-noise
  wobble), a slumped lip, and a cone of gravel with 0.5 m stone blocks on
  its floor at 35°, under gravel's 38° repose, so digging into it slides
  naturally. Trees and props are not placed in pits; the rubble plugs
  caves that run under the floor. It costs nothing at run time. The
  parameters are a `serde` struct in `TerrainConfig` (`collapse:
  CollapseConfig { per_km2, radius_min_cm, radius_max_cm, depth_min_cm,
  depth_max_cm, cone_permille, cone_slope_permille, stone_permille,
  shaft_permille, shaft_radius_min_cm, shaft_radius_max_cm,
  shaft_depth_min_cm, shaft_depth_max_cm, rubble, blocks }`, integers and
  material names so the config hashes exactly; default 40 per km² of cave
  region; `CollapseConfig::OFF` turns it off), hashed into
  `TerrainConfig::stable_hash`. A share of the sites (`shaft_permille`)
  are narrow, deep shafts that drop into the deep cave floors.
- **What falls at run time**: pieces cut loose (connectivity above), a
  cut tree as one object (felling, "Tree wood past the box" above), and
  placed pieces past their load limit (below). Natural overhangs stand,
  and the piece load check governs player-built structures.

### Structural load per piece

Pure connectivity keeps any placed piece that is joined to support, which
would allow a 20 m brick cantilever to stand forever. The load check
gives each piece a limit counted in pieces, over the *seam graph*:

- **Nodes** are pieces: 6-connected regions of built voxels of one piece
  colour. **Edges** join two pieces when a straight line along an axis
  goes from one to the other through at most two joint (mortar) voxels:
  they touch, or a joint one or two voxels thick lies between them. A
  vertical line means the upper piece *rests* on the lower one.
- A piece is **grounded** when such a line reaches supporting solid that
  is neither a piece nor a joint (natural terrain, a brush's voxels) or
  an unloaded chunk. Grounded pieces and, through resting, every piece
  standing on one are **supported**: standing on support costs nothing.
- Every other piece counts the fewest hops back to a supported piece:
  one beside, two hanging below, none resting on top. The count is kept
  per **sector**, the horizontal direction (`+x`, `-x`, `+z`, `-z`) the
  path left its support in. A piece of material `m` holds while some
  sector is within `cantilever_pieces(m)`, or two opposite sectors are
  both reached and the pieces between the two supports are within
  `span_pieces(m)`. A piece resting on a held piece holds; a piece with
  no path at all falls whatever its limits.
- Pieces that fail are taken out and the rest checked again (a path
  through a fallen piece holds nothing) until nothing more fails. They
  fall **outermost first** (most hops, then key order: pieces are
  numbered by their first voxel in sorted storage-brick order) as
  debris: rigid pieces of 16 voxels or more become objects at rest under
  serials of the applied range (`crate::serial`), at most 1,024 per check;
  the rest, and mortar left touching no piece that stays and no ground,
  fall as remnant particles.

**When it runs.** Never per tick. The authority's history
(`EditHistory::place`, `remove_piece`, `apply` for brushes, `destroy`)
asks `World::load_check_for(bricks the step wrote)` after each step; if
pieces lie in or next to those storage bricks and some would fall, it
issues `CommandKind::CheckLoad(LoadCheck { min, max })`, a logged
command, in the same undo step: undo puts the
fallen pieces back and deletes their objects. The check reads the whole
structure connected to those pieces, not a box, so a cantilever built
brick by brick is judged from its root: a flood over storage bricks
holding piece or joint voxels, capped at `MAX_LOAD_BRICKS` (32,768) and
`MAX_LOAD_PIECES` (131,072), past which nothing falls ("too big to
tell"). A world without pieces never issues
it. Commands applied without the history (a script's `World::issue`)
are not followed by a check unless the caller issues one. The placement
preview runs the same check on the would-be structure
(`PlacePreview::falls`; [building.md](building.md)).

**After rules and the burn-out settle.**
The simulation tick notes the storage bricks where a rule write (fire
burning out, a data rule's decay, matter the partitioned passes move)
turns a voxel that held things up into one that does not
(`World::write_removes_support`: air, foliage, liquid, or a piece voxel
turning into another material such as ember or charcoal) while a
structure page lies within one brick.
After its settle it asks `World::load_checks_near` for those bricks:
sorted, deduplicated, grouped in key order into boxes of at most
`SIM_CHECK_BRICKS` (16) per axis, kept where pieces or joints are near,
and applies one `CommandKind::CheckLoad` per box as a consequence (never
logged; a replay regenerates it, the same on any thread count). A beam
on a post that burns out falls. **Residue**: a piece voxel a
rule turns into another material (a burnt plank's embers and charcoal)
becomes residue, built with colour 0 and grain field 15
(`StructureByte::RESIDUE_BYTE`), not a brush's solid. The graph sees
residue as air: it is not ground and carries nothing, so a beam whose
posts have burnt to charcoal falls as soon as its path to ground runs
through residue only, while a beam on natural stone beside a burnt post
stands.

**Cost**: the graph is built from bit masks per storage brick
(per-colour components joined across faces, contacts by mask shifts per
component pair) and run once per step that touches it. A castle of
thousands of bricks takes a few to ten milliseconds
(`crates/lithium-core/examples/castle_load`).

Tests: `destruct/load/tests.rs` (cantilever, wall, bridge within and
past its span, pillar removed by `RemovePiece` and by a brush, a piece in
the air, panes on a held deck, undo and redo, 1 and N threads, replay
from the log, a world without pieces) and `tests_graph.rs` (the mask
graph against a voxel-by-voxel reference on random structures).

## Undo, LOD, streaming, saves and determinism

A fixture (a torch; `attached` material) whose support the event removes is removed with it, in the same undo step: `EditHistory::destroy` ends with the fixture check ([lighting.md "Torches"](lighting.md#torches)), so undo brings the torch back with the ground.

- **Undo.** Destruction writes an arbitrary voxel set, not a brush shape.
  `EditHistory::apply_bricks(world, &BrickWrites)` snapshots exactly
  those level 0 bricks and the coarse bricks above them, using the
  existing `coarse_brick_ranges` and `seen_bricks` bookkeeping, then writes
  with `store_brick` and brick-granular propagation. Created objects are
  recorded by serial, as `EditHistory::cut` does. One event, including
  its slump and its debris, is one stroke: undo restores the voxels and
  deletes the pieces, redo recreates them under the same serials. Memory is about the same as a brush of the same size, around
  250 KB for 2 m. Undo needs the event's level 0 chunks loaded, as it does
  for brushes.
- **LOD.** Nothing new. All writes are level 0 bricks propagated with the
  any-rule. Wear is level 0 only and does not show at coarse levels.
- **Streaming.** Events whose reach touches unloaded level 0 chunks are
  refused. The connectivity search treats unloaded chunks as anchors,
  meaning it never detaches what it cannot see. A pending event's reserved
  box is not evicted until the event lands.
- **Structure bytes.** Debris objects take their voxels'
  structure bytes ([objects-physics.md](objects-physics.md#what-an-object-is)):
  `apply_destroy` and the settle read them (`World::structure_of`) before
  the event's writes, build the objects with
  `World::object_from_structured_voxels`, and clear the world's bytes at
  the debris voxels after the writes, so a voxel that slumps into a
  debris voxel's cell in the same write does not inherit its byte.
  Remnant particles and voxels the settle moves do not carry bytes.
- **Saves.** Wear is saved, loaded or parked. Edited chunks
  and debris objects persist as usual. Placed voxels carry the
  structure layer's built bit, saved with their chunk.
- **Determinism.** Force is fixed-point, noise is a hash of the voxel and
  the event seed, neighbour order is fixed, buckets are exact, and pieces
  are classified largest first. So the command, applied to the same world,
  gives the same voxels on every machine and thread count. Clients replay
  a `Destroy` command instead of receiving voxel diffs. In a networked
  game the authority decides refusals and stamps the tick at which the
  result applies; a slow machine slows simulation time, never the render
  loop. See [networking-readiness.md](networking-readiness.md).

## Interaction with water

- **Force through water.** Water voxels carry force with their own
  drain (0.3 per metre) and damping (0.7 kept per metre), but never break
  and never take damage. A charge dropped into a lake breaks the bed, and
  the water simulation floods the crater.
- **Holes wake water.** Every level 0 brick the event changes wakes the
  water bricks within one voxel, so a crater next to a lake floods and a
  breached dam drains. See [water.md](water.md).
- **Debris in water** gets buoyancy and drag from the water system. Wood
  chunks (600 kg per cubic metre) float; stone sinks.
- **Granular slump under water** uses the same angle of repose as in air.

## Design choices and what was rejected

| Choice | Rejected alternative | Why |
|---|---|---|
| Max-path 3D force fill | Fixed three-radius spherical cutout | A fixed-radius cutout is the zero-propagation special case and cannot produce cracks, grain splitting or jagged rock edges. |
| Max path (best single path wins) | Sum over paths | Predictable for players and has a unique, order-independent optimum. |
| Coarse lower bound, then voxel fill | One voxel fill everywhere | The coarse pass skips the voxels of fully broken uniform bricks. It is a monotone max-path pass over voxels, a proven lower bound, so its result is a subset of the exact one ([maths §9](destruction-math.md#9-coarse-brick-pass)). It runs only from a 4 m reach (`COARSE_MIN_REACH_M`); below that the plain fill is faster. |
| Foliage does not conduct | Foliage with near-zero drain that passes force on | A meadow becomes a fuse: one explosive breaks hundreds of thousands of soil voxels along the surface. |
| CPU on worker threads | GPU compute | The CPU is the source of truth. A GPU pass needs a readback and adds portability risk. |
| Local capped connectivity search | Global dynamic connectivity | Only pieces touching the hole can change. Fully dynamic connectivity is impractical for a billion voxels. |
| Damage as wear points per voxel, drawn as cracks or chips | Damage as palette variants | Variants needed a second and third material per base and a heal rule, and showed only on materials that had them; wear leaves the material alone and one shader path serves every material. |
| Fading wear | Permanent un-fading micro-damage | Prevents permanent visual clutter from incidental hits while remaining persistent in saves and joins until it fades. |
| Heuristics from fracture physics (Rankine damage, jittered thresholds, confinement) | MPM or peridynamic solvers | Those solvers are 10,000 to 100,000 times over budget. |
| Break noise jitters the entry cost | Noise multiplying force | One exact answer, testable against brute force ([maths §6](destruction-math.md#6-why-the-fill-has-one-exact-answer)). |
| Falloff applied once, on straight-line distance | Falloff re-applied at every voxel | Otherwise reach depends on voxel size ([maths §5](destruction-math.md#5-distance-falloff)). |
| A changed region recomputes the whole event | Per-voxel diffs with mismatches skipped | One rule for replays: the command applied against the world at its apply step. |
| The granular slump runs inside the event's plan | One sweep per tick | One command, one undo step and an exact replay. |
| Wear is stored per voxel and undo restores it | Undo restoring base materials only | Undo and redo hash identically. |
| Debris thrown straight away from the charge | An ejecta cone | Thrown sideways, crater chunks hit the walls and stopped. |
| Stone chunks as hashed boxes around the seeds, crater skin excluded | Voronoi balls | Balls looked like pebbles, and chunks touching the walls stuck there. |

## Extension points for game developers

- **Materials.** `MaterialRegistry::register(name, GpuMaterial,
  MaterialPhysics)` registers a material's look and physics in one call;
  a `toughness` in the physics sets the hits a voxel takes and its wear
  shows as cracks or chips with no further data. Or ship a
  `materials.toml` (content packs, `--content DIR`,
  `MaterialRegistry::from_toml`). Examples: a `BRICK` and `MORTAR` pair
  for walls, `GLASS` with `Shatter`, or `IRON` with a high
  toughness, brittleness 0 and a high drain.
- **Tools.** A `ToolPreset` in the `ToolRegistry` is data: force, bias,
  throw, per-class strength and `broken` (`BrokenAs::Particles`, the
  default: what it breaks is removed and chipped; `Chunks`: rigid
  rubble); it fires once per click (or repeats at `swing_s`). A content
  pack lists its presets in `tools.toml` (`[[tool]]`, strengths by tool
  class name, `broken = "particles"` or `"chunks"`;
  `lithium_core::destruct::tools_from_toml`), so games add presets
  without code; the example pack adds a trowel. The fill's internals (the
  bucket-queue fill, the coarse pass, connectivity, support, settle) are
  private modules of `destruct`; `DestroyJob`, `DestroyPlan`,
  `DestroyReport` and the scratch types are the public API.
- **Events from gameplay.** Any system can issue
  `CommandKind::Destroy(DestroyCommand)`, for example a falling rock whose
  impact exceeds a threshold, or a trap; `EditHistory::destroy` makes it
  undoable. Large events: `World::destroy_job` then `DestroyJob::run` on
  any thread, applied with `World::apply_command_planned`.
- **Pieces and fracture.** Piece colours in the structure layer
  (`World::set_structure`) make seams and split debris; `mortar`,
  `fracture_cell_m` and `fracture_weak` in `MaterialPhysics` (or
  `materials.toml`) mark joint materials and brittle rock;
  `WorldConfig::fracture_seed` seeds the cells.
- **Configuration.** The generator's
  collapsed caverns are `TerrainConfig::collapse` (`CollapseConfig`,
  serde, hashed). Budgets (voxel caps, object cap per event, search box
  margin, settle moves) are constants in `destruct`.
- **Remnants and particles.** The pack's `particles.toml`
  (`ParticleSettings`: the cap, the remnant throw, bounce, rest and
  deposit table, the chips, leaves, dust) tunes the particles; a game replaces the
  deposit table to land other materials, or drives its own particles
  from `Observer::take_particle_sources` (remnant and chip batches and
  impacts).
  `CommandKind::Deposit` and `CommandKind::Settle` are ordinary commands
  a game may issue too (a crumbling wall: settle its bricks).
- **Hooks.** `DestroyReport` carries the broken voxel count per material
  (`broken_by_material`), worn count and timings, for sounds,
  particles and drops, plus the piece counts (floating, detached voxels,
  objects, chunks, deleted, deposited, settle moves) and `plan_ms`;
  `DestroyPlan::removed` gives the broken voxels per brick and
  `DestroyPlan::debris` the objects (`DebrisPiece`: voxels, velocity,
  spin, `DebrisKind::{Floating, Detached, Chunk}`).

See [extending.md](extending.md) for registration patterns.

## Read next

- [destruction-math.md](destruction-math.md): every formula, constant,
  complexity bound and test for this page.
- [objects-physics.md](objects-physics.md): what happens to the pieces.
- [editing.md](editing.md): brushes, strokes and undo.
- [simulation.md](simulation.md): the tick scheduler that fades wear.
- [water.md](water.md): flooding and force through water.
- [networking-readiness.md](networking-readiness.md): commands and
  determinism.
- [README.md](README.md): index of all system pages.
