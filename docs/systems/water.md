# Water

Still water lives in **bodies** of plain `WATER` voxels with an exact level.
Moving water lives in **columns** on floors and in caves, and water in the
air lives in **fall streams**; no particles are simulated. The renderer draws
water as a refracting, light-absorbing liquid with smooth surfaces: still
water as a height field over its columns under the waves of one sea that
the simulation evaluates too, moving water as a surface between cell
corners, falls as slabs along their arcs. Spray is drawn as voxels.

Water enters the world only from generated terrain or explicit commands;
there are no implicit sources. Rivers are still water whose surface flow is
drawn visually. Porous ground soaks water into the ledger and the
absorbed-water budget ([Porous ground](#porous-ground)).

The maths behind every rule is in [water-math.md](water-math.md).

## Contents

1. [What the player sees](#what-the-player-sees)
2. [Where it sits in the engine](#where-it-sits-in-the-engine)
3. [The `[water]` settings](#the-water-settings)
4. [Porous ground](#porous-ground)
5. [Generated seas, lakes, outlets and rivers](#generated-seas-lakes-outlets-and-rivers)
6. [Water at coarse levels](#water-at-coarse-levels)
7. [Saves and determinism](#saves-and-determinism)
8. [Rendering](#rendering)
9. [Foam](#foam)
10. [Sound](#sound)
11. [Objects, players, blasts and water](#objects-players-blasts-and-water)
12. [Cost](#cost)
13. [Design choices](#design-choices)
14. [Implementation notes](#implementation-notes)
15. [Extension points for game developers](#extension-points-for-game-developers)
16. [The water core](#the-water-core)
17. [Drawing columns and streams](#drawing-columns-and-streams)
18. [Falling water's look](#falling-waters-look)
19. [Spray, white rings, finer edges and waves](#spray-white-rings-finer-edges-and-waves)
20. [Scheduling and budgets](#scheduling-and-budgets)
21. [Bounded refreshes, seas and the frontier](#bounded-refreshes-seas-and-the-frontier)
22. [Falls off lips and ledges](#falls-off-lips-and-ledges)
23. [Covered necks and tunnels](#covered-necks-and-tunnels)
24. [The flat solver form](#the-flat-solver-form)
25. [Resting sheets and bakes](#resting-sheets-and-bakes)
26. [Column windows and caches](#column-windows-and-caches)
27. [Face speed clamping](#face-speed-clamping)
28. [Rest and settling](#rest-and-settling)

## What the player sees

- Seas, lakes and rivers are there from the start, still, and cost nothing
  to simulate (a fresh world has no moving water).
- Dig a pit beside a lake and the lake pours into it through the opening
  as a jet that falls, splashes white and sloshes; the lake's level falls as
  it drains.
- A lake with an outlet in its rim feeds a waterfall, a curved sheet
  streaked white that lands in spray; the fall stops when the lake has
  drained to its lip (nothing refills it).
- Drop a stone block into a lake: the water is thrown up and aside, and
  rings spread over the surface.
- A blast under water throws the water outward.
- A log floats, a river carries it downstream and a surge shoves it.
  Floats ride the sea's waves, and a storm carries them and a swimmer.
- Water poured on sand soaks away into the ground.
- The sea rolls with the wind, from a calm chop to storm swells, with
  smaller waves in shallow water and surf along beaches. Rivers' surfaces
  stream downstream.
- Looking into water: the surface reflects the sky at grazing angles and is
  clear when you look straight down; the bed is bent by refraction and turns
  blue-green with depth; sun shadows reach the bottom, dimmed.

## Where it sits in the engine

| Piece | Lives in | Page |
|---|---|---|
| The liquid material (the pack's first `flows` material, `MaterialRegistry::first_liquid`: `water` in the default pack; `FLAG_LIQUID`), uniform water bricks and chunks | `lithium-core` palette and world | [world-model.md](world-model.md) |
| `WaterSim`: the water core, the absorbed-water budget, the rivers' flow layer | `lithium-sim/src/water/` | this page |
| The water step between ticks (`WaterSim::launch_step` at the end of a tick, joined by the next) | `lithium-sim/src/water/run.rs`, `lithium-sim/src/tick.rs` | [simulation.md](simulation.md) |
| Display levels, river flow (`World::water_levels`, GPU layer `water_level`) | `lithium-core/src/water.rs` | this page |
| Moving water's height and fall pages (presentation) | `water/present.rs`, `water/core/present.rs`, `core/heights.rs`, `core/sheets.rs` into `lithium_core::water::MovingWater` | [Drawing columns and streams](#drawing-columns-and-streams) |
| The walks of moving water and falls | `crates/lithium-render/shaders/`: `water_surface.wgsl`, `water_moving.wgsl`, `water_falls.wgsl`, `primary.wgsl` (`WATER_VOXELS` variants), `water_view.wgsl` for the lighting's view rays; CPU twin in `lithium-core/src/water/walk.rs` | [Drawing columns and streams](#drawing-columns-and-streams) |
| The sea: its spectrum, transforms, the sea at a place | `lithium-core/src/sea.rs`, `sea/` | [water-math §39](water-math.md#39-the-sea) |
| Still water's waves: the ocean, the water columns, the wave maps and their walk | `lithium-render/src/water/{ocean,columns,wave_map}.rs`; `ocean.wgsl`, `water_columns.wgsl`, `wave_map.wgsl`, `water_waves.wgsl` | [Rendering](#rendering) |
| The water's GPU spray, in the spray pass | `lithium-render/src/passes/spray/water.rs` and `water/`, `water_spray.wgsl`, `spray_water.wgsl`, drawn by `composite.wgsl` | [Spray, white rings, finer edges and waves](#spray-white-rings-finer-edges-and-waves), [destruction.md](destruction.md#falling-remnants-and-the-burn-out-settle) |
| Fresnel, refraction, absorption, scattering, foam, reflection, shadows | `translucent.wgsl`, `lighting.wgsl`, `material.wgsl` | [lighting.md](lighting.md) |
| `FlowSampler`, buoyancy and drag | `lithium-core/src/flow.rs`, `object/buoyancy.rs` | [objects-physics.md](objects-physics.md) |
| Blasts (`World::take_blasts`) | `lithium-core/src/destruct/` | [destruction.md](destruction.md) |
| Generated seas, lakes, outlets, rivers, ground water | `lithium-gen/src/terrain/{water,rivers}` | [streaming.md](streaming.md) |
| Splash events, flow and foam for sound | `lithium-core/src/observe.rs`, `lithium-audio` | [audio.md](audio.md) |

Data flow per simulation tick (20 Hz), with the core's water steps (30 a
second by default) on the pool between ticks:

```
change journal (commands, rules) ──▶ WaterCore::tick: bodies (still WATER voxels, exact level)
                                      ◀──wake / snap──▶ columns (spans in 0.25 m cells) ──▶ fall streams
tick writes through ChangeSource::Water / WaterLevel ──▶ World bricks, water_level display pages
                                         ├─▶ propagation, DirtyTracker ─▶ GPU upload
                                         └─▶ flow snapshot (CoreFlow): buoyancy, swimming, sound, rules
the tick, once a frame has drawn moving water: the snapshot ──▶ height and fall pages (MovingWater)
every frame: the sea at the frame's hold ──▶ ocean transforms ▸ wave maps ──▶ primary walk, view rays
```

## The `[water]` settings

`WaterConfig` is the `[water]` table of a pack's `rules.toml`, a world
setting every participant shares. Unknown keys are refused.

| Field | Default | What |
|---|---|---|
| `enabled` | true | run the water simulation at all |
| `blast_reach_cm`, `blast_speed_cm_s` | 100, 250 | a blast's impulse: its reach and speed per force unit |
| `object_wake_mm_s` | 500 | an object entering water faster than this strikes it (an impulse) |
| `[water.fluid]` | the core's defaults | the liquid's column settings, by the names of `FluidParams::NAMES` |

The core's own settings (water steps, CFL, the settle rules) are its
`FluidParams`. A pack sets them in a `[water.fluid]` sub-table, every key
optional, a missing one at its default:

```toml
[water.fluid]
steps_per_second = 30      # divides the clock's 120
cfl_per_mille = 700
critical_cap = true        # switches take true / false
rest_reach = 5             # voxels per voxel of depth
```

An unknown key (`cell_voxels` too: the tiles' layout fixes it) or a value
out of range is an error, as anywhere in the pack. The table is part of
`WaterConfig` (`WaterConfig::fluid`), so it is a world setting whose
equality and hash `SimConfig` sees, and `WaterSim::new` hands it to the
liquid's fluid. `--water-steps` and `--water-set fluid.NAME=VALUE` override
its keys ([Consumers](#consumers)). `--water-report` runs the reference dam
break on `FluidParams::default()` and the flags, not the pack's table, so
its digest compares across packs.

| `FluidParams` field | Default | Meaning |
|---|---|---|
| `steps_per_second` | 30 | water steps per world second; divides the clock's 120 |
| `cfl_per_mille` | 700 | CFL number for the substep count |
| `theta_per_mille` | 800 | q-centring weight of the local-inertial update |
| `manning_e4` | 200 | Manning's n (0.02 s/m^(1/3)), per ten thousand |
| `depth_floor_voxels` | 1 | friction's flow-depth floor |
| `critical_cap` | true | cap flux at the critical flux (Froude 1) |
| `advect_speed_mm_s`, `advect_conservative` | 500, true | upwind momentum advection above this speed, along-face term conservative |
| `dead_band` | 1/64 voxel | head difference under which a face is pushed by nothing |
| `equalise_per_mille` | 0 | cap on how much of a level difference one step closes (off) |
| `reversal_per_mille_s` | 3000 | damping of flux running against the surface slope |
| `film` | 1/8 voxel | the film left over a sill, and the quiet clock's band |
| `snap_quiet_ms`, `snap_min_spans` | 500, 64 | how long a span must be still, and the span count at which a quiet part snaps on its own |
| `wake_head`, `wake_drop`, `wake_tiles` | 1/4 voxel, 1/2 voxel, 1 | when a body is woken beside column water and over how many tiles |
| `seam_per_mille` | 125 | share of the way to a body's level a span in contact with it moves each step |
| `wave_cap_per_mille` | 940 | wave cap on a span's stiffness (0 off) |
| `fall_min_drop` | 4 voxels | drop over a sill from which water falls as a stream |
| `settle_depth` | 1/4 voxel | depth under which a sheet settles into voxels (at least 1) |
| `rest_reach` | 5 | voxels searched for lower ground per voxel of depth (0 off) |
| `bake_ms`, `rest_freeze_ms` | 5000, 1000 | how often still water leaves the solver (0 never) |
| `classes_from` | 4 | least substep count split into per-tile time classes |
| `budget_work`, `budget_near_m` | 24000, 32 | the columns' work budget and the radius that always wakes |
| `dry_ms`, `dry_budget`, `stray_voxels`, `stray_depth` | 0, 0, 1024, 2 | drying of stray water (off by default; [below](#stray-water-dries)) |

## Porous ground

- **`porous`** is a `[material.physics]` field (fill units absorbed per step
  per wet face). The default pack marks `sand`, `dune_sand`, `red_sand` and
  `gravel` (2), and `grass`, `dirt`, `dirt_loose`, `grass_torn`, `limestone`,
  `sandstone` and `dripstone` (1); everything else is watertight.
- **Soaking.** Column water lying on porous ground soaks into it at that
  rate (`column/soak.rs`), and stray water drying over it soaks in too
  (below). Soaking is on where the generator's `GrowthSource::soaks` says
  so (`TerrainGrowth`: a world with any generated water). Soaked water
  leaves the world into the ledger's `soaked`. Only water lying on the
  ground soaks: a pool's water (a connected group with a member over 4
  voxels deep, or touching a body) is sealed, as the body it snaps into is.
  Water under a voxel deep stays awake until it has soaked away.
- **Absorbed-water budget** (`absorbed.rs`): every soaked fill unit also
  adds to one saved, hashed integer a game can read, spend and set a
  threshold on (`WaterSim::absorbed`, `Simulation::{spend_absorbed,
  set_absorbed_threshold, take_absorbed_crossings}`); it moves no water.
- There are no per-region groundwater stores: soaked water is tracked in the
  ledger and the absorbed-water budget.

### Stray water dries

Small stray puddles and lone leftover voxels dry or soak away under a small
per-tick budget, and lakes, rivers and seas stay untouched. Four
`[water.fluid]` settings control it; the engine default is off, and the
default pack enables it in `rules.toml`:

| Setting | Default pack | Meaning |
|---|---|---|
| `dry_ms` | 7500 | World ms a lone voxel lasts: each of a voxel's faces open to air (top, four sides) dries a fifth of a voxel in this time. 0: nothing dries. |
| `dry_budget` | 2 | Voxels of stray water a tick may dry or soak away, bodies and columns together; the columns' soak shares it (0: no budget). |
| `stray_voxels` | 1024 | The largest body that is stray water (voxels). |
| `stray_depth` | 2 | The deepest: its level over its lowest layer, voxels. |

- **Stray bodies** (`body/dry.rs`, `core/dry.rs`): finite, at most
  `stray_voxels` voxels and `stray_depth` deep, with no held water, no
  outlet, not a bed, a merge or restored. Each keeps a drying clock (its
  open faces times the clock steps); a voxel goes when the clock has a
  voxel's worth (`5 x dry_ms` face-ms). The voxel going is the most open
  one: the top layer's first, then the most open faces, ties by a hash of
  the place, so the rim recedes everywhere at once and a peninsula goes
  before a bay; seed voxels last. It is written to air through
  `ChangeSource::Simulation` before the tick books its writes, so the
  intake takes it out of its body that tick as it does a rule's write. Over
  porous ground (the voxel under it) its water soaks in
  (`WaterCore::soaked`, the ledger's `soaked`), else it goes to the ledger's
  `evaporated`. The clocks are derived: not saved, and a save's settle
  starts them again.
- **Column water lying on the ground** (`column/soak.rs`): the spans the
  soak already picks (no member deeper than 4 voxels, none touching a body)
  dry over sealed ground too: an open floor sub-column over a solid without
  a porous rate (`SpanGeom::dry`) loses a voxel's top face, `F` per
  `5 x dry_ms`, exact over steps (the share due by a step's end less the
  share due by its start). Awake and frozen tiles both; a drying span's
  quiet clock is left alone, so a drying sheet still freezes. With a
  budget, spans take turns from a span that moves on every step. Column
  water spreads a placed voxel over its cell's 16 sub-columns (1/16 voxel
  deep, never drawn), so such a film is gone quickly.
- **Never touched:** seas, lakes and rivers are far past the size and depth
  limits; a pool's column water is sealed as its body is.
- **Cost:** the bodies' test is a few fields a body a tick; a stray body's
  faces are counted again only when it is indexed again, and its order is
  sorted only in a tick a voxel of it is due (at most `dry_budget` bodies).
  Nothing scans the world.
- `dry_ms` is read at the first tick and at a load, like the porous table:
  tiles built before it turned on keep no sealed-ground count until rebuilt.

## Generated seas, lakes, outlets and rivers

From the generator's `water` stage (`lithium-gen/src/terrain/water`,
`rivers`):

- **Seas** fill every column whose ground is below the sea level; lakes sit
  in hollows with a flat surface at a whole voxel, a sand bed and a bank.
- **Outlets**: `outlet_percent` of the lakes whose land falls away get a
  lip in the rim facing the lowest ground beyond it, `outlet_head_cm` below
  the surface and `outlet_width_cm` wide, with a dry sand channel carved
  down from it. The land must fall away, so not every lake gets one.
- **Rivers** are flat still water at the level of the sea or lake they flow
  into, one body with it, in a carved channel from an inland head
  ([generation.md](generation.md)). The river's surface flow direction and a
  slow drift (0.4 m/s) are written into the display layer for the shader's
  flow scroll (presentation only; none past the mouth). The generator's
  river flows are asked once per chunk column of the level 0 window and
  cached; past twice the window's columns the caches are trimmed to those in
  the window, never cleared, so the window moving one chunk asks only for
  the new row.
- All generated water is born still: bodies, nothing moving. `--no-water`
  generates the world without the stage, byte for byte.

## Water at coarse levels

A coarse voxel is solid if any child is a non-liquid solid, water if at
least 4 of the 8 children are water, otherwise air (`lod.rs`,
`coarse_material`; water-math §12). The water's writes propagate to the
coarse levels with the tick's other changes, once a tick.

## Saves and determinism

- `Simulation::settle_water` runs before every save and moves no water: the
  core books the journal's pending writes, brings every body up to date,
  takes placed water and spills in as a tick does and builds again the
  column tiles the world changed in ([Consumers](#consumers)), then
  `World::sim_hash` is recomputed, so the hash is the one a load of the
  save computes.
- **The save** (format 50) keeps a `WaterRecord` in the simulation header
  (`lithium-core/src/save/water.rs`): the bodies and the still water per
  chunk as pieces, the journal entries the settle booked, the fall streams,
  the columns (every tile, the body links, the solver's counters), the
  objects in the water with their ticks out, the bodies woken for the next
  tick, the baked flows, the water parked at the window's edge and the
  absorbed budget. A load builds the tiles from the world and lays that
  state on ([Bodies](#bodies), [Consumers](#consumers)).
- The water's digest (`WaterCore::digest`: the bodies, columns, streams,
  baked flows and parked water) folds into `World::sim_hash`, so
  `--record`/`--replay` checks it. The columns part is a wrapping sum of a
  mix per tile and per body link, each seeded with its key, mixed on the
  pool, so it does not depend on completion order.
- Results are identical on any thread count (the scenes on 1, 2, 4 and 8;
  the reference dam break on 1 and 3). `--water-report` runs the 600-tick
  reference dam break and prints its digest, `0x3dd8a3d07ff2cdec`
  (`CORE_DAM_BREAK_600`); compare it on every machine.
- The sea is a world setting saved by name beside the wind (`World::sea`,
  `wind.toml` `[sea]`); the step's waves (`World::waves`) are derived, never
  saved or hashed.

## Rendering

Water is a liquid material, and any material flagged `translucent` shares
the optics. No water is drawn as cubes except spray (white rings still
whiten whole voxel columns): still water is the wave maps' height field
([Waves](#waves)), and moving water and falls are the height and fall pages
([Drawing columns and streams](#drawing-columns-and-streams)).

- **The world's still voxels.** A body's part-full top voxel is in the
  world's trace whole from half full and not below (`liquid_drawn`,
  `liquid_top` in `primary.wgsl`); wherever the wave maps are drawn the
  surface met is their patch, at level 0 at the body's level to an eighth of
  a voxel. The display level stays exact for buoyancy.
- **Foam** of moving water goes to the lighting pass through the G-buffer
  albedo's alpha (1 - foam; binding 10 of the lighting pass):
  `translucent.wgsl` mixes white water over the translucent light. Foam of
  at least half is lit on the surface by the sky ambient and the sun through
  a shadow ray, in place of the transmitted ray; thinner foam by the sky and
  the unshadowed sun.
- **Spray** is the GPU's drops ([below](#spray-white-rings-finer-edges-and-waves)).
  The spray pass draws them with the kernels it draws the particle system's
  points with (`lithium_sim::particles`: falling remnants, leaves and dust,
  [destruction.md](destruction.md#falling-remnants-and-the-burn-out-settle)):
  every point a box, drawn in three kernels. `light` runs one thread per
  point: sun with a shadow ray, sky ambient plus a ground bounce estimate
  with albedo 0.25, so faces turned from the sun are not sky blue; a flame
  its own light. `splat` runs one workgroup per point over its screen
  rectangle, at most 128 pixels a side, with a ray-box test per pixel and
  `atomicMax` on the inverted distance bits in a per-pixel `u32` depth
  buffer (Metal-safe, no 64-bit or texture atomics). `resolve` matches the
  depth within 1e-5 relative, because the two pipelines round the hit
  differently, and writes the index with `atomicMax` so a tie resolves the
  same way every frame. Composite draws the winners. The water's kernels
  are `water_light`, `water_splat` and `water_resolve` (`spray_water.wgsl`).

### Waves

Still-water waves come from one FFT wave model at all view distances; it
scales with depth, so shallow water naturally has smaller waves.

- **The ocean** (`water/ocean.rs`, `ocean.wgsl`): an FFT sea (Tessendorf) of
  three cascades of 256² modes, tiles of 10, 67 and 421 m, each its own band
  of wavelengths (0.25-2, 2-16, 16+ m), from a JONSWAP spectrum spread
  around the wind. It is the world's shared sea: `World::sea`
  (`SeaSettings`, the pack's `wind.toml [sea]`, in metres; a world setting
  saves keep by name beside the wind and the `SetSea` command changes), the
  one `lithium_core::sea` evaluates for what floats and swims. Each frame the
  app takes its `SeaParams` at the frame's hold (`Sea::hold_of`) and
  `ocean_uniform` builds the spectrum from `SeaParams::parts()` with core's
  seed, tiles, bands and period, so the waves drawn are the waves that push.
  `tests/gpu_ocean.rs` holds them together: the GPU's transforms equal
  `Sea::sample` within 0.5 mm at the texels the two grids share, and
  `ocean_sample` reads the fields where they are (half a texel in: a sampler
  has texel `i` at `i + 0.5`). `look.toml [water.waves]` keeps only how the
  waves look (`whitecaps`, `foam_light`, `surf`, `spray`, `trough_shade`).
  - The sea's significant height is `height_per_ms * wind^height_power`
    metres up to `height_max_m` (at most 4). Its peak wavelength is that
    height over `steepness`, so storms and calm have the same shape at
    different sizes. The wind is the settings' speed under the storms
    (`WindField::sea_speed`), without the slow cycle's lulls. `swell` is the
    share of the height that is a swell rolling under the wind sea: a
    narrower band (gamma 7) of longer waves (`swell_steepness`) spread
    little around the wind (`swell_spread`), so long, parallel crests travel
    across the sea as rolling hills of water. `choppiness` leans crests in
    over the troughs (sharp crests, broad troughs), and `spread` sets how
    closely the waves follow the wind. Modes come from a seeded hash and
    their frequencies are whole cycles per hour, so the sea is a function of
    the column and the hourly wave clock alone: the same at any distance and
    after hours of play. The default pack's values are in its `wind.toml`.
- **The water columns** (`water/columns.rs`, `water_columns.wgsl`): per
  column of each of the first five levels, the open surface (the topmost
  liquid voxel with air over it), the depth under it and how open the water
  is around (probes 1, 6 and 24 m out), baked on the GPU only for the chunk
  columns the upload changed: table entries the GPU got a new chunk for
  (streaming, a window step) and chunk columns with changed bricks (edits,
  the simulation), nearest the camera first, at most 64 chunk columns a
  frame. A pond's openness keeps only the short cascade (chop, no swell).
- **Shoaling** (`[sea]`): water shallower than `shoal_depth_m` shrinks the
  waves in proportion, a crest stands at most `shoal_ratio` per voxel of
  water under it (real waves break near 0.78) and a trough leaves a voxel of
  water over the bed; a crest near its cap is white. **Surf** (foam where
  waves meet beaches and rocks): a column's top voxel is white water where
  the sea runs into shallows (the waves' shrink, squared) or against land
  within a metre (its openness probe), times `surf`, the sea's height (full
  from 6 voxels) and the wave there (strongest as a crest comes in, a
  quarter between them), speckled by a hash of the column: a band of white
  along beaches and round rocks that comes and goes with the waves.
- **The wave maps** (`water/wave_map.rs`, `wave_map.wgsl`): whenever the
  world holds water, for the first two levels (`RenderSettings::wave_levels`;
  a level past the first only while the sea stands two of its voxels high or
  more, `SHAPE_MIN_VOXELS`: a lower one is a few pixels at the level's near
  edge, and the flat water's shading shows the same for neither map nor
  walk), the height of the surface at every column's corner: the water
  columns' surface, at level 0 the level of a part-full top voxel (a body's
  level, in the eighths of a voxel the GPU mirrors), and the ocean's height
  there, the cascades sampled at the level's mip (waves shorter than about
  four of its columns average out instead of aliasing), plus at level 0 the
  ripple rings and a river's flow scroll; and a pyramid bounding the surface
  per square of columns, to an eighth of a voxel (whole voxels cannot tell a
  calm sea's ripples apart). Over a column the surface is the bilinear patch
  between its four corners: no voxel of still water is drawn as a cube.
  Corners outside a level's ring of the view stay at rest, and the second
  level's waves come down to rest over the last quarter of its distance. A
  cascade too low or too short to show in a level's columns is not sampled
  there. A tile of 32² texels is drawn again only when its water columns
  were baked again or its level has waves to draw (a calm lake costs nothing
  until its water changes), and only while it lies within 48 columns of the
  view and of its level's ring; a tile due out of them is drawn when it
  comes in. The ocean transforms only the cascades a level shows (none for
  still water).
- **The walk** (`wave_hit`, `water_waves.wgsl`; CPU twin
  `lithium-core/src/water/walk.rs`): every primary ray walks the levels'
  maps over their rings of the view, from the squares its way between the
  highest and the lowest surface spans down the pyramid to the columns whose
  patches it may meet, and stops where it first meets the surface (the root
  of a quadratic inside the column), so a crest hides the sea, the shore and
  the sky behind it. The G-buffer takes the surface's own normal, from the
  corners' slopes. The world still holds the water flat: a crest stands in
  voxels the world holds as air, so its transmitted ray counts its path
  outside the world's water as water; a point in a trough marks the G-buffer
  albedo's alpha with the water over it, so its reflection ray starts where
  it rises out of the world's water; a crest that stands beside a column
  without water shows its side, and a ray in a trough that leaves the water
  meets the world's voxel there (the bed).
- **In a trough.** A trough's air is water voxels the world holds under its
  flat level. What floats there is drawn on the waves: in the object
  pipelines the primary ray traces the objects over the stretch between the
  flat surface and the waves' (where the world's trace stopped), marks the
  water the world holds over the hit in the albedo's alpha as a trough's
  floor does, and the lighting starts that pixel's rays over it, at the flat
  surface (`load_surface`, so a float in a trough does not appear sunk). A
  camera there is not under water: the app tests it against the sea at the
  frame's time (`Sea::trough_over`, the world's sea while the frame is in
  its hold, else the scene's `view_sea`) and hands the renderer the water
  over it (`WaterWaves::over_m`, the water uniform's `over_m`); the primary
  pass looks through that water as through air and finds the waves by their
  walk, and the veil's depth is zero. A camera inside a crest still sees out
  of it without the veil. Frames without objects, and from over the water,
  are the same bytes.
- **The sea at a place** (`lithium_core::sea` `SeaPlace::at`, `Sea::surface`,
  `sea/place.rs`; [water-math §39a](water-math.md#39a-the-sea-at-a-place)):
  the CPU twin of the columns' bake and the wave map's rule at level 0. A
  column has waves when its water lies open to the sky; they shrink with the
  depth under it, the longer cascades are weighted by the 6 m and 24 m
  openness probes, the crests lean in by one fixed-point step of the
  displacement (`Sea::displaced`), and the height is capped by `shoal_ratio`
  times the depth, a voxel over the bed and the sea's reach. So what floats
  and swims, the pick, the sound and the camera meet the surface that is
  drawn (`sea::waves_over`, `sea::in_liquid`; [Objects, players, blasts and
  water](#objects-players-blasts-and-water)). Three things are not twinned:
  the wave pattern a river's flow scrolls, the ripple rings, and the last
  level's fade. The drawn (bilinear, 256²) and simulated (cubic, 128²) reads
  of the same fields differ by centimetres in a storm.
- **Past the maps** (`wave_far`): beyond the last level with a map, to level
  4's 960 m, the water stays flat and is shaded as the waves there would be:
  the ocean's slope at the point as its normal, its height as the trough's
  depth, its whitecaps as foam.
- **Light** (`translucent.wgsl`): reflection, refraction and Fresnel by the
  surface's normal (a reflection that would dive into the water shows the
  horizon); a face turned to the sun takes more of the scattered sun in, one
  turned away less; a trough is `e^(-trough_shade d)` darker for a depth `d`
  in metres under the flat surface, its reflection included; whitecaps (from
  the displacement's Jacobian, from 4 m/s up, `whitecaps`) and surf are white
  water lit on the surface, giving back `foam_light` times a lit face's
  light; a storm blows spray off white water (the GPU drops' crest spray
  below). Shadows, bounce and the light pages still see the flat surface. A
  reflection of the water in other things and the view of it through glass
  see the flat surface under the waves' own normal and foam ([What else sees
  the surface](#what-else-sees-the-surface)).
- The water simulation's state stays flat (bodies and columns hold the rest
  level), while the waves are shared between rendering and simulation:
  floats and swimmers ride them and are carried by them, and the water's
  entry test, the pick, the sound and the camera in a trough meet them.
  Moving water carries no waves. Waves work offscreen without `--live-sim`.
  The sea's values and its look are A/B panel sliders, saved to `wind.toml`
  `[sea]` (through `SetSea`) and to `look.toml` `[water.waves]`
  ([settings.md](settings.md)).

### Optics

- **Optics** (`translucent.wgsl`): Schlick Fresnel, one refracted
  transmitted ray (Snell's law), Beer-Lambert extinction with scattering into
  the body colour, one reflection ray, foam, tinted sun shadows and bounce
  light. Red is absorbed fastest (producing a turquoise-blue depth
  gradient), a shallow bed is lit `1 + shallow e^(-d/1.4 m)` times (the
  sunlight a rippled surface focuses), shaded water drops the sun from its
  scattered light (canopy shadows show on water; a bed shaded only by its
  own steps under the water keeps it, decided by a second sun ray from the
  surface traced through `sun_light` in `translucent_light_at`), and the
  scattered sun takes no cosine. Moving water's transmitted ray counts its
  path under the surface as water, though the world holds air there
  ([Drawing columns and streams](#drawing-columns-and-streams)).
- **Clarity and the depth cutoff.** `look.toml` `[water]` `clarity` divides
  every liquid's absorption and scattering on the GPU's copy of the palette
  (`UploadState::palette`, sent again when it changes; every ray through
  water sees it). `depth_cutoff_voxels` (0 off) is how deep below a still
  surface seen from above its transmitted ray is traced (a depth, not a
  length: the ray runs `X / -t_y`, at most `TRANSMIT_DISTANCE`, 96 m, so a
  shallow bed seen at a grazing angle is still traced): a ray that runs out
  there with at least half its length in water stops as the deep water does
  under a wave's side (no bed, the transmittance and scattered light of the
  water it crossed), so deeper water keeps the colour it has at `X` and
  nothing past it is traced. Both are A/B panel sliders saved to the pack.
- **Under water.** `primary.wgsl` asks which material holds the camera (a
  point query, `camera_medium`, which also knows a still surface's level
  inside its top voxel). Inside one, the view crosses the medium to its first
  opaque surface; a view that leaves the medium first stops where it leaves,
  and that pixel is the surface seen from inside: `translucent.wgsl` shades
  it with the light through it (straight, or by Snell's law with total
  internal reflection outside the 97 degree window when bent) and a
  reflection that stays in the water. Every pixel carries the transmittance
  of its water path in its albedo and minus the medium's material id in the
  albedo's alpha, and `shade.wgsl` adds the light the water scatters along
  the view (`water_veil`, the surface term's single scattering) in place of
  air, fog and clouds (water-math §15b). From inside, the surface always
  refracts, so it reads as Snell's window (the sky and clouds in a 97 degree
  cone, total internal reflection of the water around it), and the veil dims
  with depth below the surface (the renderer scans the world column above the
  camera each frame, `water::camera_depth`): bluer and darker looking down
  and deeper, brighter toward the surface. The surface pixel's normal is the
  face of the last water voxel that opens onto something else, and a
  crossing runs through a brick's water voxels at once, so a grazing view
  just under the surface does not run out of crossings. Still water's
  surface seen from below takes the waves' own normal there
  (`wave_surface_at`), and a camera in moving water, which the world's
  voxels do not hold, is under water too ([From under
  water](#from-under-water)).
- **Caustics** (`caustics.wgsl`, water-math §15c). The sun on surfaces under
  water carries a moving network of bright lines, the light a rippled
  surface focuses: procedural (two layers of animated cells), sampled per
  level 0 voxel where the refracted sun ray through it left the surface,
  mean-preserving, fading in over the first 25 cm and out over 6 m. From
  above it scales the bed's sun term in the transmitted ray; from inside the
  composite scales the denoised direct light (full resolution, after the
  half-resolution lighting). The cells are fixed to the world: the renderer
  passes the render origin in whole cells and the fraction
  (`FrameUniform::caustic`, computed in `f64`), so the pattern holds still as
  the origin steps. `look.toml` `[water]` `caustics` (strength, 0: off),
  `caustic_size_m`, `caustic_speed`; `--caustics off`.

## Foam

A wet span foams from the liquid's `foam_threshold` (2 m/s for the packs'
water), graded, and at a steep drop; a film by its depth; falling water is
white and streaked as it falls (`span_foam` in `core/present.rs`; [Drawing
columns and streams](#drawing-columns-and-streams), [Falling water's
look](#falling-waters-look)). Still water's foam is the waves' whitecaps and
surf ([Waves](#waves)). Foam is presentation only: never read by the
simulation, not hashed or saved.

## Sound

The sound engine reads the water at the acoustics rate, never writing it
([audio.md](audio.md)):

- `WaterSim::for_each_flow`: per brick with moving water, the summed
  horizontal speed of the flow snapshot's wet spans and stream voxels, in the
  flow unit (`FLOW_UNIT_M_S`) ([Consumers](#consumers)).
- `WaterSim::for_each_foam`: per brick the white water of the snapshot's
  fast spans and streams.
- Splash events (`observe::Splash`, position and energy) from impulses
  (objects striking the water, blasts) and from landings that woke a tile
  (water-math §25); the audio engine turns them into `SoundEvent::Splash`,
  sized from the energy.
- Under water the sound is muffled by `sea::in_liquid` (the drawn surface,
  moving water included).

## Objects, players, blasts and water

- **Not solid.** Liquid is not solid to `sample_solid`, object contacts and
  walking.
- **Buoyancy and drag** (`WaterForces`, `object/buoyancy.rs`, [water-math
  §16](water-math.md#16-buoyancy-drag-and-flow)): a 4×4×4 lattice of cells
  per object; each cell's submerged fraction pushes up at its centroid; drag
  and spin damping oppose motion relative to the local water, the
  submerged-volume mean of the world's `FlowSampler` at the wet cells, and a
  heave damping (3 a second, `WATER_HEAVE_DAMPING`) opposes a float's rise
  and fall through it. A cell whose own voxels are dry also probes the liquid
  beside the object's box at its height, when any liquid touches the box.
- **On the sea's waves.** Where the object's column is open still water and
  the sea is up (`World::waves`, the step's sea, prepared before the
  entities and the physics), a point is in the water when it lies under the
  drawn surface of a column that holds water: a crest lifts an object and a
  trough lets it down. An object up to 2 m across reads the surface once, as
  a plane through its centre; a wider one (a raft) at every cell. The drag
  also works against the waves' orbital velocity, its rise whole and its to
  and fro times the sea's `push` (`wind.toml` `[sea]`; 1 is full lateral wave
  drift that carries floats), and the dry check's margin grows by the sea's
  reach.
- **`FlowSampler`** (`lithium-core/src/flow.rs`, `World::flow`): the water
  simulation installs the core's `CoreFlow` (the wet spans' and the streams'
  velocities, [Consumers](#consumers)), falling back to the river surface
  flow of the column (`SurfaceFlow`, the core default). Moving water is not
  in the world's voxels: `lithium_core::flow::liquid_at` asks the sampler's
  `moving_liquid` where the world holds air, and buoyancy first asks
  `may_hold_moving_liquid` for the object's box (`CoreFlow` answers from the
  snapshot's wet spans and stream voxels), so dry debris costs no samples. A
  sleeping object wakes when water flows past it faster than 0.25 m/s.
- **Entries** (`lithium-sim/src/water/objects.rs`). An awake object whose box
  holds water now and held none for the last half second (`LEFT_TICKS`),
  moving faster than `object_wake_mm_s`, strikes the water as an impulse,
  with a ripple ring and a splash. Under the sea's waves the box is taken as
  far under the rest level as it is under the drawn surface, and the speed
  must pass the wake speed both by itself and against the surface: a float
  riding the swell never leaves the water, and a wave washing over something
  that stands still is no entry. The objects in the water and their ticks out
  are saved with it.
- **Blasts.** Every `Destroy` command leaves a `Blast` record (origin,
  force, step; at most 64 pending, `MAX_PENDING_BLASTS`) that the water takes
  each tick as an impulse (`objects::blast_impulse`, water-math §17): the
  columns within half of `force × blast_reach_cm` are thrown outward at up to
  `force × blast_speed_cm_s` (at most 15 m/s), the body there woken first.
- **Placements displace water.** The core displaces a placement's water
  itself from the journal, like any solid a command puts in a body (the body
  keeps its volume and its level rises), so the water is booked once. Each
  tick marks the placements before it as seen
  (`World::mark_placements_taken`): undo of such a placement writes air where
  the world holds no water now, and neither undo nor redo writes over the
  water the simulation moved in the placement's bricks since
  ([building.md](building.md), "Displaced water").
- **Holes wake water.** A crater by a lake gives the lake's body an outlet
  that feeds the columns; a breached dam drains through it.
- **The swimmer** (`lithium-entity/src/walker.rs`,
  [characters.md](characters.md)) swims while its chest is in a liquid by the
  same surface, and the water carries it: `PlayerState::water` eases toward
  the flow's and the waves' velocity at its chest (the waves' fading with
  depth), times `player.toml` `[walker] water_carry`, so a river and a storm
  take a swimmer along and one holding up rides the swell. The walker leaves
  ripple rings where its body crosses a liquid surface (presentation only,
  `PlayerRings` in `lithium-app/src/water.rs`).
- **"In the water?"** has one answer, `lithium_core::sea::in_liquid`: under
  the sea's waves by their surface, else the voxel or the moving water the
  flow sampler knows. The audio's under-water test and the walker's chest use
  it.
- **The pick** (`World::raycast_drawn`) meets still water at its waves: a
  hit on its top face moves along the ray onto the drawn surface. A crest
  standing in the ray's way before the water at rest is not met.

## Cost

A still world costs nothing on the CPU, and a world without moving water
renders the same bytes at the same cost. Work is bounded by explicit budgets
rather than by the size of the water:

- **Bodies.** Bodies hold water only in the level 0 window. Water outside it
  keeps only a small piece record per chunk whose level was not whole when it
  left. A window step adds a box test per body brick, sheds leaving sea
  bricks at 4,096 per tick and dissolves leaving bodies once they exit.
- **Columns.** The columns' work is counted in span-substeps a water step
  and capped by `budget_work` ([Scheduling and
  budgets](#scheduling-and-budgets)); tiles that rest leave the solver.
- **First sight and wakes** of large water are spread over ticks by the
  per-tick budgets in [Bounded refreshes, seas and the
  frontier](#bounded-refreshes-seas-and-the-frontier).
- **GPU.** The FFT ocean computes 32² tiles per workgroup with the first
  pyramid levels in workgroup memory, skips cascades that round flat, keeps
  tiles cached while their water and waves stand still, bounds the pyramid
  in eighths of a voxel and transforms only visible cascades. The moving
  water's store is a fixed size ([Drawing columns and
  streams](#drawing-columns-and-streams)).

`--bench` prints the water's stage times, and `--water-trace` the moving
water per world second.

## Design choices

| Choice | Alternative | Why |
|---|---|---|
| Bodies, columns and fall streams on the CPU (`water/core/`) | Particle simulation; voxel fill automata; GPU solvers | A lake at rest costs nothing, mass conservation is exact in integers, authority stays on the CPU and the GPU is dedicated to rendering. |
| Still water as `WATER` voxels in bodies with an exact level | Still water in the solver | A lake costs nothing; only disturbed water pays, and every reader of the world sees still water directly. |
| Integer masses, balances and fluxes | Float mass | Exact ledger; mass conservation is verified by exact integer equality. |
| Moving water drawn as a smooth surface between cell corners, interpolated between ticks; falls as slabs along their arcs | Voxelized column or particle drawing | No stair-stepping or 20 Hz jumping, with smooth normals across cells. |
| Waves as an FFT height field from place and clock, shared with buoyancy and swimming | A simulated wave height field | Cheap, stable and stateless: water state and hashes hold only the rest level, while floats and swimmers evaluate the same surface the renderer draws (`lithium_core::sea`, a pure function of settings, wind and step). |

## Implementation notes

| Detail | Implementation | Why |
|---|---|---|
| Spray depth testing | `atomicMax` on inverted distance bits | Equivalent to `atomicMin`, and clears to zero. |
| Splash ripples | 64 shared slots (`MAX_RIPPLES`): simulation rings plus up to 8 presentation walker rings | Keeps player presentation ripples out of simulation state. |

## Extension points for game developers

- **Liquids are materials.** The flowing liquid is the material with
  `flows = true`; tint, absorption, refraction, reflectance, density,
  scattering, body and foam colours and `foam_threshold` come from
  `materials.toml`. One liquid flows per world; the core's fluid registry
  (`core/fluid.rs`) holds one fluid per material ([fluids.md](fluids.md)).
- **The water's settings** are `WaterConfig` (the pack's `[water]`, a world
  setting: blasts and object wakes) and its fluid's `FluidParams`
  (`[water.fluid]`: steps, CFL, settle rules); a fluid's face update is a
  `FluxLaw` ([The `[water]` settings](#the-water-settings)).
- **Porous ground** is a material field (`porous`).
- **No implicit sources**: a game that wants a tap or a spring pours water
  with commands each tick. Lips are carved terrain; a `GrowthSource`
  controls whether porous ground soaks through `soaks` and provides river
  surface flow through `river_flows`.
- **Generated lakes** are plain water: their bodies are discovered as they
  stream in like any other body.
- **Currents.** Replace `World::flow` with your own `FlowSampler`
  (whirlpools, conveyor water); the water simulation installs its own each
  tick, so a game that wants both wraps the sampler `WaterSim::flow_sampler`
  gives.
- **Forces.** `WaterForces` is one `ExternalForces`; replace or add to it.
  How strongly the sea's waves carry what floats and swims is set by the
  pack's `wind.toml` `[sea]` `push` and `player.toml` `[walker]`
  `water_carry`; `sea::waves_over`, `sea::in_liquid` and `World::waves`
  answer where the drawn surface is for game systems.
- **Hooks.** `WaterSim::core` (the bodies, columns and streams; [The water
  core](#the-water-core)), `for_each_flow`, `for_each_foam`, `ripples`,
  `ledger`, `absorbed`, `flow_sampler`; `Simulation::water_core_mut`;
  `World::take_blasts` for other systems that want force events;
  `observe::Splash` for sound.

See [extending.md](extending.md).

## The water core

The water core models water in three coupled representations: **bodies**
(still water with an exact analytic level), **columns** (moving water on
floors and in caves), and **fall streams** (water in the air, modelled as a
delay line).

- **Architecture.** `WaterSim` owns `WaterCore` (`WaterSim::core()`),
  providing its tick, ledger, digest, `is_owned` and flow snapshot. The
  fluid registry (`core/fluid.rs`) defines per fluid a material,
  `FluidParams` and a `FluxLaw` (`WaterLaw` for water), so additional fluids
  can plug into the column solver.
- **The scene suite** (`water/scenes/`, `tests/water_scenes.rs`): reference
  scenes, play-feel scenes and behaviour scenes (a pit dug beside a lake, a
  flood on a hillside, a 12 m channel, a U-tube, a siphon, a thin-walled
  tank, a one-voxel gap, a pit under a fall). Each scene lists invariants as
  checks (a level lake, a wall that stays dry, water that gets through, two
  surfaces at one level, a surface at a height, water arriving within a tick
  window); the harness reports cost, rest time in world seconds, mass drift,
  state hashes and check results (`water_core_table`; [water-math
  §21](water-math.md#21-the-water-core-units-and-the-scene-harness)).

### Bodies

All still water on the water core is in **bodies** (`water/core/body/`;
[water-math §22](water-math.md#22-the-water-core-bodies)). A body is a
connected set of still water voxels: the world keeps them as `WATER` voxels,
so every reader works as before, and the core keeps an index of them (the
voxels it owns, its volume to the fill unit, its level, its shape). A lake
at rest costs nothing; a body is looked at again only when a write reaches
its water or the open voxels its level would fill, or its volume changes.

- **Found** when their chunk loads inside the window's inner chunks (so
  generated seas and lakes become bodies at stream-in) and when a write
  places water: a flood of the connected water, then the shape. The **pool**
  is the water the surface reaches going down or sideways; water above a
  bottleneck (a full tube over a crest, a flooded passage above its entry)
  is **held**: it stays full while the pool layer it hangs from is wet. The
  **region** is the pool and the air its level fills as it rises, found layer
  by layer upward from the surface (a priority flood in y): it stops where
  water would spill, where it would touch another body (a sill), at a sealed
  ceiling, at the frontier, or once it holds the volume. Pockets under an
  overhang fill with the level (trapped air escapes).
- **Level from volume.** The level is the volume walked up the region's
  voxels per layer (exact integers). Every layer the level is inside of is
  written whole; the difference to the volume is the body's balance
  (`WaterCore::fill`), so the mass stays exact. All free surfaces of a body
  share its level: the arms of a U-tube rise and fall together.
- **Display levels** (`body/display.rs`). The share of its partial top layer
  the level reaches is that layer's display level in `World::water_levels`
  (`q / 256` of a voxel, 1-255; 0 is full): the wave maps draw the surface
  over those voxels at the level to an eighth of a voxel, and buoyancy counts
  the voxel as partly submerged. At the end of each tick a body whose top
  layer, level byte, voxels or index changed writes the bricks of that layer
  and clears those it left; a brick's page is built from every body in it.
  Presentation: derived, never saved or hashed, and a lake at rest costs one
  comparison a tick.
- **Events**, in body-id order each tick: a body over its cap **merges** at
  a sill with the body there, or **spills**: its excess is routed straight
  down from the spill point and along the floor it lands on to the body or
  hollow it reaches (fall streams carry it in; excess with nowhere to land
  goes to the columns at the spill point). A body whose water no longer
  connects **splits** (a level drained below a saddle; a siphon whose intake
  surfaced, whose tube is then its own body). Where open air sits beside or
  below a body's water under its level, it has an **outlet**, with its head
  and the orifice flow the faces use; every outlet feeds the columns
  ([Columns](#columns)).
- **Writes and solids.** The journal says which voxels held water before
  each write (`BrickChange::water_before`). A solid placed in a body (a
  command, a resting object stamped into the world) displaces its water: the
  volume stays and the level rises, the excess past the spill point spills,
  and only a sealed body full to its ceiling has the displaced water removed,
  booked as the ledger's `displaced`. Water a command digs out is booked as
  `commands`; placed water joins the body it touches (booked negative); a
  rule's writes are booked by the rule (only writes of water and writes to
  bricks that may hold it, by their material ids). The core books every write
  the world holds when its tick starts, the rules' of the same tick too (they
  run after the tick took its journal), and the next tick skips them. A
  refresh that meets an owned voxel that is not water drops it from the body
  (counted, with a warning), and its split floods read at most `MAX_CELLS`
  voxels in all.
- **Seas** are bodies that reach a chunk not loaded or more than `MAX_CELLS`
  (2^24, 16,777,216) voxels: their level is fixed and the ledger's `sea`
  takes what they give and get. Writes beside a sea never re-flood it: the
  journal books them and placed water joins it.
- **Still water per chunk** (`body/still.rs`). A body in reach is one level,
  so its volume is one integer and how it splits over its chunks follows from
  the level. Water that stops following a level keeps its still volume with
  its level 0 chunk as **pieces** (a seed voxel and the balance beyond a full
  voxel each; a chunk at whole voxels keeps none): the part of a finite body
  whose chunk unloaded, found at its next refresh, and every body with no
  water left in the level 0 window, which dissolves into pieces at the window
  step. A sea lets go of its bricks out of the window over ticks (4,096 a
  tick, their chunks joining its frontier) and goes once none is left. A body
  taking water in claims the pieces whose seeds it took (a sea books their
  balance to `sea`), so water that comes back is exact. Seas of one level
  that meet fold into the lowest id (`Bodies::merge_sea`).
- **Saves** keep each body's id, level, sea and bed flags and seeds, its
  volume as its pieces chunk by chunk beside the pieces no body holds, and
  the journal entries the settle before the save booked. A load finds the
  voxels again from the seeds and claims the pieces there; a body that finds
  no water (the app loads into an emptied world) goes, and its water is found
  again as its chunks stream in. The digest covers the bodies in id order and
  the pieces by chunk. Results do not depend on the thread count.
- **Hooks.** `Simulation::water_core_mut()` gives games and tools the core:
  `bodies`, `body_at`, `add_fill` (water into or out of a body; the caller
  books where it came from), `bed` (a dry body on a hollow), `settle`. The
  scene harness prints each scene's bodies after its row.

### Columns

Water that moves on the water core is in **columns**
(`water/core/column/`; [water-math
§23](water-math.md#23-the-water-core-columns)): sim-only state, not world
voxels, so the harness and `is_moving` read it from the core and the
renderer draws it from the core's snapshot as a smooth surface ([Drawing
columns and streams](#drawing-columns-and-streams)).

- **Cells and spans.** A water cell is 4 x 4 voxel columns (0.25 m), in
  tiles of 8 x 8 cells aligned to bricks, each tile built from the world over
  its own vertical window. A window is whole bricks; it grows where the
  tile's wet water reaches its ends, the tiles beside a wet edge cover that
  water from its band's bottom, and a stream's tiles cover it from its lip to
  its landing in bands of at most 64 m each: water too far under or over
  every band gets a band of its own, and water taken in is covered per run
  of brick layers holding it, so two pours far apart get two bands, not one
  tall hull. A cell's open voxels (not solid, not a body's water) are joined
  bottom up, layer by layer, into **spans**: parts never connected below stay
  separate spans until a layer joins them, so a wall one voxel thick standing
  inside a cell keeps its two sides apart, and the joined part above is a
  span whose children are the parts below. Per layer a span keeps its open
  sub-columns, so its volume under a level, `V(η)`, and every face's open
  area under a level, `A(η)`, are exact: a ditch one voxel wide holds its
  level and a slot one voxel wide passes water in proportion to its width.
  Tiles are rebuilt when the world changes in them; their water goes to the
  new span holding one of its voxels.
- **The step.** 30 water steps a second by default (2, 1, 2, 1... per 20 Hz
  tick), each split into CFL substeps by an integer rule (`Δt ≤ 0.7 Δx /
  max(|u| + √(g h))` over the faces and the wet spans, each face's speed from
  its own flux and open area at the last substep, kept with its flux, at most
  16; one count for all tiles until time classes). Per substep: the levels,
  every face's new flux from the old state through the fluid's `FluxLaw`
  (water's: local inertial, q-centred, upwind momentum advection on faces
  faster than 0.5 m/s, the along-face term conservative, semi-implicit
  Manning friction over a one-voxel depth floor, a dead-band and reversal
  damping, the critical-flux cap on slow faces), the three-pass limiter (no
  span gives more than it holds, no closed span takes more than its room;
  integer transfers gathered per span) and the in-cell settle (water over a
  full span's top goes to the span above, water over a span's children falls
  into them). Jacobi throughout: the same result on any thread count.
- **Hand-offs with the bodies.** Water placed where it reaches no body (a
  block placed in the air, a ball dropped) leaves the world for the columns
  at once and falls to the floor under it (fall streams add the flight time).
  A body's outlets link it to the spans beside and below them: side outlets
  by the face law in both ways (the body's level against the span's),
  openings under the body by the orifice law; the body's volume follows
  (`add_fill`), a sea's goes to the ledger. Column water over a body's level
  where it rests on the body's surface joins the body. Spill excess with no
  body or floor to land on goes to the columns at the spill point. Columns
  that stop moving stay columns until snap.
- **Limits.** A full span under a ceiling holds its top as its level, so the
  columns carry no pressure; a flooded tunnel is part of its body instead
  ([Flooded passages and pressure](#flooded-passages-and-pressure)). The
  equalisation cap is off by default.
- **Hooks.** `FluxLaw` and `FluidParams` per registered fluid
  ([extending](extending.md)); `WaterCore::{column_fill, column_level,
  is_moving}` and `CoreStats::columns` (tiles, spans, faces, wet tiles,
  steps, substeps).

### Hand-offs and settling

Quiet columns become bodies again and disturbed bodies become columns
([water-math §24](water-math.md#24-the-water-core-hand-offs-and-settling)).
Order in a tick: intake (stream-in, the journal), wakes, body refreshes,
placed water and spills, the columns' steps, the snap (and the new bodies'
refresh), the tiles' upkeep.

- **Quiet.** A span is still over a water step when its level stays within a
  film (1/8 voxel) of where its still time began and its faces give nothing:
  it rests by the reach rule, or no face of it runs faster than 25 mm/s; its
  clock counts still steps. A band, not a rate: a slow creep cannot keep it
  awake. The snap, the group bake and the frozen boundary all read this one
  clock ([Rest and settling](#rest-and-settling)).
- **Snap** (`column/snap.rs`, `Bodies::adopt`). Looking every 4 ticks, a
  connected group of wet spans whose every span has been quiet for
  `snap_quiet_ms` leaves the columns: its lake level is solved over its own
  open voxels, those voxels under the level are written as world water and
  its fill, exactly, becomes a new body's volume, which the refresh in the
  same tick merges with the bodies it touches. A quiet part of moving water
  (a lake calm away from the stream running in) snaps on its own when it has
  `snap_min_spans` spans, but leaves a **collar**: its spans beside water
  standing more than half the wake head over its lake level, or stacked on
  moving water, stay columns, so what it leaves beside the moving water
  cannot wake it at once (the hysteresis between snap and wake). A sheet up
  to 1/4 voxel deep settles into whole voxels (below); a thicker one still
  spreading (its partial top layer open to dry cells) waits.
  `WaterCore::settle` snaps every wet group before a save. A group snaps only
  when it has a free surface: some member span has open room directly over
  its highest wet layer (`SpanGeom::free_at`), both at the group's lake level
  and at the member's own level. A group without one (a shaft one voxel wide
  under a lid, a pocket under an overhang) stays columns and counts as a
  resting group for the freeze, so it leaves the solver when it rests, exact;
  written as a body it would have no free surface and its intake would
  surface at once. A save's settle snaps as usual. The snap's groups and its
  peel join two spans across a face only where water crosses it: the lower
  side's water reaches the opening, or the higher side stands at least a film
  over its sill, so two still pools a sill apart snap apart.
- **Sheets settle into voxels** (`column/step_end.rs`, `column/snap.rs`,
  `body/shape.rs`). Thin sheets do not evaporate (unless the fluid dries
  stray water). Column water no deeper than `settle_depth` (1/4 voxel) that
  nothing outside it feeds (no stream landing from a moving lip, no spill
  pouring in, no water from a span still moving) counts as quiet whatever
  its speed, and may fall while quiet: a sheet draining off a roof or down
  terraces settles instead of running out for minutes. When it snaps away
  from a body its water gathers, mass exact, into whole voxels at its
  deepest spots, away from the lips it pours over and under open air (the
  last voxel partial, written whole), and the sheet's spans dry. The voxels
  rest as a **puddle**: a body whose water is one free layer holds its voxels
  (the floor beside it is not its level's, and none of its openings pass
  anything, over a drop included). A sheet beside a body too thin for a fill
  unit a sub-column joins that body. A group under half a voxel (a fringe
  left where its sheet ran thin, `column/gather.rs`) does not stand as a
  whole voxel of its own: it joins the nearest sheet gathering in the same
  pass, no higher than it, else the nearest body with room for it in its
  voxels, within 4 m; water too thin for a voxel goes likewise only to a body
  with room. Two settling sheets a lip apart snap as groups of their own.
  Less than a voxel with no open spot to stand in (under an overhang, in
  plants) evaporates. Water a body spills into a plant leaves over it. A
  fringe a body's own sheet-thin top layer pours into (through a side outlet)
  does not join that body: it stands in its voxels. A sheet resting on a
  body's water settles like any other, and a sheet beside a body gathers into
  whole voxels as one alone does. A settling sheet under open sky does not
  pour off a lip (`column/solve.rs`, beside the fall test): it gathers on the
  ledge top; a fed one (a stream landing in it, a span still moving
  upstream) still pours. Column water open to the sky on a body's water joins
  the body only as far as its region holds it when the body's excess would
  wait for good at its contact; any other body, and water in a closed span (a
  siphon's down leg), joins whole. A sheet over a brim-full pool so stays a
  sheet and gathers beside it, never in a voxel on a body's water, which
  would join the body and spread its top layer over the plain.
- **Rest on gentle ground** (`column/rest.rs`, water-math §36). Water no
  more than 4 voxels deep over its floor that runs slower than 250 mm/s looks
  for lower ground (a neighbour cell with a lower floor and a lower level, a
  body under its floor, an opening under it) within `rest_reach` voxels per
  voxel of its depth (at 5: 1 voxel deep looks 5 voxels, 4 deep 20) across
  ground of its own floor. With none in reach the span rests: its X and Z
  faces pass no water out (water still runs in), it wakes no body beside it,
  and the snap neither joins it to water lower than it by more than the snap
  band nor counts its open top as spreading. A group open only at spans at
  rest snaps one layer deep as a puddle; over a closed hollow as two waters
  (the hollow full to the brim, the sheet a puddle beside it); thicker on
  open ground it stays columns. A group whose spans are all quiet, with no
  momentum on its faces, freezes as a bake at the next bake check (costs
  nothing until something thaws it).
- **Wake** (`body/wake.rs`, `column/wake.rs`). A command's write in or beside
  a body's water, column water standing over a body's level beside it by more
  than `wake_head`, or joining it from above faster than `wake_head` per
  sub-column a step, turns the body's water in the tiles within `wake_tiles`
  of the place back into columns (their fill at the body's level plus their
  share of the body's booked water). Column water standing under the body
  beside it by more than `wake_drop` in a trough on the body's own floor
  (woken tiles draining into a pit, a plug's drawdown) wakes it too, so the
  step between them moves out with the trough instead of standing on the
  woken tiles' edge; water leaving the body over a sill or spreading from it
  as a sheet does not. Seas never wake. The wake head is well over the snap's
  band: waves of less than a quarter voxel end at the seam instead.
  **Bounded waking:** the tiles of the places themselves (each changed brick
  beside the body) wake whole in the command's tick; past them a tick wakes
  at most `WAKE_PER_TICK` (131,072) body voxels, the tiles nearest the
  players first; the rest wait in `Columns::wakes` (exact tiles, saved with
  the columns) for the next ticks. As a guard, a body's spill into a closed
  hole takes no more than the hole holds, once a tick, and a lake standing
  over such a hole stays standing until the hole is full (`body/patch.rs`
  `spill_room`). A lake drained through a hole leaves for the columns over
  two ticks, and a deep sea a few tiles a tick.
- **A placement joins.** A command that only placed water on or beside a
  body's water does not wake it when that water would raise the body's level
  by less than a voxel (`JOIN_RISE`, `body/wake.rs` `Bodies::join_placed`):
  the placed water connected to the place leaves the world, its fill joins
  the body's volume (the refresh moves the level the same tick), and a
  splash (spray and a white ring, `columns.splashes`) shows the drop. A
  bigger placement (a dam's worth) wakes the body. Judged in the tick that
  books the command (or a save's settle), so nothing is saved for it.
- **A level redraw disturbs nothing.** A body whose level crosses a layer
  redraws its region to the level (the refresh's step 7, the patch's step 4)
  through `body/write.rs::redraw`, journalled as `ChangeSource::WaterLevel`:
  rules' bricks wake, but no voxel is marked disturbed, so reactions that
  need a disturbance (freezing) see a lake whose level moved as they see a
  generated one. Water that really arrives or leaves (the columns'
  write-back, wakes, joined placements, water over the cap) stays
  `ChangeSource::Water`.
- **Seam.** A span in water-to-water contact with a body moves
  `seam_per_mille` (1/8) of the way to the body's level each step, the fill
  exchanged with the body: an absorbing border. The side face itself lets a
  small wave out: a span whose head against the body is under a quarter of
  its depth runs the outgoing-wave face `c (η_body − η_span) w`, `c = √(g h)`,
  instead of the face law against a level that cannot move (which would
  reflect every wave), moving at most the water that brings the span to the
  body's level in a substep, in whole fill units. A span on a body's partial
  top layer gives all its water to the body and stands at its level; the wake
  counts only the part over the body's level as water joining it.
- **Films.** No film evaporates in the columns but stray water's drying
  (`dry_ms`); sheets gather into voxels at the snap. A body keeps the last
  film over an outlet's sill, and a column face over a drop keeps it too.
- **The columns' room is the columns'.** A body's refresh treats every voxel
  of a wet span (its air too) as held: never region, open for outlets; a
  spill route that reaches it hands the excess to the columns.
- **Level-only updates.** A body whose volume alone changed (the columns'
  bookings) moves its level without a re-flood while the level stays inside
  its layer (`Bodies::relevel`).
- **Hooks.** `FluidParams` (`film`, `snap_quiet_ms`, `snap_min_spans`,
  `wake_head`, `wake_tiles`, `seam_per_mille`; `quiet_steps()`),
  `Fluids::of_mut` and `WaterCore::fluids_mut` to change them;
  `CoreStats::stages` (wall ms per stage) and `ColumnStats::{snapped, woken,
  wet_spans, ready}`.

### Fall streams and impulses

Water in the air is a fall stream and an impact is an impulse; no particle is
simulated ([water-math
§25](water-math.md#25-the-water-core-fall-streams-and-impulses)).

- **Lips** (`solve::falls_over`). Water crossing a face falls where the far
  side's level stands under the face's sill by more than `fall_min_drop` (4
  voxels, a cell edge) and by more than the water's depth over the sill; so
  do a body's outlets over such a drop, its floor openings and a span's water
  falling into a lower span of its cell (a ledge into a cave). The fallen
  water skips the receiver and pours into the stream of its lip after the
  step (`column/fall.rs`).
- **Streams** (`fall/`). One per lip voxel and direction, in key order: the
  exit point and velocity, the arc traced through the voxels in fixed point
  (cached: traced again when a write touches a brick on its path or the exit
  moves the landing a voxel), and a delay line of the water in flight by
  landing step on the water's step clock. The fall time is the arc's,
  `√(2h/g)` for a drop of `h`, shortened to the landing span's surface; water
  in flight counts in the core's fill and the ledger. A lip whose own voxel
  is shut when its arc is traced (a plant grown into it, a block written
  there) lands its water back behind it, on the donor's side; an unloaded lip
  waits. A fall arc that reaches the edge of the loaded world, or flies past
  its limits, runs down from its last open voxel as down a wall and lands
  there, timed by the fall (`fall/arc.rs`).
- **Jets.** A hole under head between columns, and a body's outlet whose
  level stands over the opening's top, run by the orifice law and leave at
  `√(2 g H)`: a holed tank's jet arcs out and lands away from the wall.
  Every lip's speed is bounded by `√(2 g h)` over its sill, and an in-cell
  ledge pours forward ([Falls off lips and ledges](#falls-off-lips-and-ledges)).
- **Landings.** Into the column span holding the landing voxel, with the
  stream's horizontal momentum on the face ahead, or into the body it meets,
  waking it where it lands faster than the wake head.
- **Impulses** (`fall/impulse.rs`, `column/kick.rs`). The struck cells' water
  moves to the ring around them, exactly, with outward speed on the ring's
  faces; the column solver carries the wave. Blasts strike as impulses
  (`objects::blast_impulse`); an awake object faster than `object_wake_mm_s`
  whose box holds water now and held none for the last half second
  (`LEFT_TICKS`) strikes with its box's water at its downward speed
  (`WaterSim::object_impulses`, the serials and their ticks out in a
  `BTreeMap`); under the sea's waves its box and speed are taken against the
  drawn surface.
- **Sound.** A splash (`World::observe`) for every impulse that moved water
  and every landing that woke a tile, its energy the struck water's
  (`WaterCore::splashes`).
- **Saves**: every stream (lip, exit, delay line by absolute step; the arc
  traced again at load) and the objects in the water. A settle lands every
  stream first, so an app save holds none.
- **Thin water** keeps the weir law and the film rule: a tank draining
  through an opening level with its floor takes minutes over its last
  centimetres.
- **Hooks.** `FluidParams::fall_min_drop`, `WaterCore::{impulse, streams,
  stream_fill, splashes, water_in}`, `Impulse`, `Splash`,
  `CoreStats::{streams, traced}`.

### Flooded passages and pressure

Water keeps its pressure in flooded tunnels; air has none, so trapped air
escapes ([water-math
§26](water-math.md#26-the-water-core-flooded-passages-and-pressure)).

- **Thin sheets flow.** No face passes water out of a side standing under its
  sill. The face law runs in Q16 to its end and each face keeps its flux
  below the fill unit as a carry, so a sheet a few millimetres thin builds up
  flow over substeps instead of freezing as a dome (gravity's push there is
  under one fill unit a substep). Transfers stay whole fill units: the mass is
  exact. The carry is momentum, not water, and a save settles the columns
  first, so it is saved directly with the column fluxes.
- **A flooded passage is part of its body** (`column/snap.rs` `joining`). A
  span closed above, wet and opening (side or floor) to a body whose level
  stands over its ceiling joins the body whatever it is doing, and so do the
  full spans joined to it through open faces under that level: the columns
  carry no pressure (a full span stands at its top), the body does, so its
  outlet moves to the passage's far side. A U-bend through a tunnel and a
  sealed cave beside a lake reach one level with the outside.
- **Held water.** A body's water reached from its free surface only by going
  up (a full tube over a crest, a flooded chamber over its entry) is held: it
  stays full while the pool layer it hangs from is wet, a wake leaves it with
  the body, and its open end under the level is an outlet, so a siphon runs.
  When air touches it over the level (the siphon's intake surfaced) the next
  wake gives it to the columns, which drain it: down the far leg and back to
  the tank (`shape::surfaced`, `Bodies::wake_held`). A body with no free
  surface measures that against the water at its intake (`shape::pressed`).
- **Pressurised mouths** (`solve::submerged`). A body's side link whose higher
  side stands over the opening's top runs at most as a submerged orifice
  under the head to the far side, row by row (C_d 0.6).
- **Not built:** a Preissmann slot (every pressurised passage is a body) and
  a cap on holes under pressure between two column spans.
- **Hooks.** `FluxLaw::flux` returns Q16 fill units a substep and
  `Face::carry` holds the face's own flux below the fill unit (a custom law
  adds it to its momentum); `Body::held_voxels`; `WaterCore::is_at_rest` also
  waits for held water to drain.

### Lips, rivers and still bakes

Generated outlets and rivers on the water core, and still water frozen out of
the solver until something changes ([water-math
§27](water-math.md#27-the-water-core-lips-rivers-and-still-bakes)).

- **No implicit sources.** Water enters the world only by commands. A game
  that wants a tap or a spring pours water with commands each tick. Water
  parked at the window's edge is poured back at its entry by `pour_at`
  (`core/park.rs`).
- **Lips and lake outlets.** A body finds its outlets and spill points from
  the world, so a generated lake standing over its lip drains to it by the
  weir law and keeps its last film; the fall stops. There are no lip or lake
  markers.
- **Rivers** are still water at one level, part of the sea's or a lake's
  body. Nothing feeds them, so they stand still; the surface flow the
  generator gives them is presentation only, written to the display layer for
  the shader's flow scroll (`water/flows.rs`, again when an anchor changes
  chunk).
- **Still bakes** (`core/bake/`, `column/frozen.rs`). Every `bake_ms` of
  water time the wet tiles are cut into groups (wet tiles, streams, the
  bodies they link). A group with no streams and no busy bodies whose wet
  spans are all quiet (the quiet clock, [Rest and
  settling](#rest-and-settling)), with no momentum on its faces, freezes: its
  tiles leave the solver with their water (the queries, the renderer and the
  flow see them as they were) and its bodies keep their volume. Each resting
  tile also freezes alone every `rest_freeze_ms`. Nothing feeds a bake, so it
  moves no water and costs nothing. A write in or beside it, an impulse, a
  stream landing in it, wet columns beside it, active water above its level,
  a body's opening into it, its bodies' volume changing or its water soaked
  away thaws it where it was.
- **Saves** keep the bakes: the frozen tiles' spans and faces over each
  tile's window, and every bake's id, step it froze at, tiles and bodies; a
  load builds the tiles again from the world.
- **A save replays exactly**: held water whose intake surfaced is found from
  each tick's end state; a held group whose anchor dried stays with water it
  still meets; a settle's spill becomes a body under its spill point instead
  of a pillar in one cell. A save while a siphon runs snaps both pools and
  the tube into one body with one level.
- **Hooks.** `FluidParams::bake_ms` (0 turns the still check off),
  `rest_freeze_ms` (resting tiles alone, 0 off), `WaterCore::baked` (each
  bake's tiles and bodies) and `bake_counts` (bakes made and thawed).

### Consumers

All engine consumers read the water core directly ([water-math
§28](water-math.md#28-the-water-core-consumers)).

- **Saves.** The record keeps the columns as they are: every tile (frozen or
  not) with its spans' fill, level, quiet clock, anchor and fed flag, its
  faces' flux, carry, open area and width, its dry count; the body links; the
  solver's carried counters; the pending wakes. The settle before a save
  moves no water: it books the journal's pending writes, refreshes the
  bodies, takes placed water and spills as a tick does, builds again the
  tiles the world changed in and refreshes the bodies beside the columns. A
  load builds every tile from the world, lays the state on and finds the
  bodies again with the columns' room left out; a tile that no longer matches
  the world is left out and its water booked `displaced`. A dam break or a
  siphon saved mid-flow replays alike.
- **The flow sampler** (`core/flow.rs`, `column/flow.rs`). The core publishes
  a snapshot at the end of every tick, settle, restore and reset: every wet
  span with its level and velocity (its faces' flux over their open area, per
  axis), and the voxels of every stream's water in flight. `CoreFlow` is the
  world's `FlowSampler`, so buoyancy, drag and swimming read the columns and
  streams; `WaterCore::is_moving` (`SimView::is_moving` for rules and
  reactions) reads it. Objects striking the water push impulses and a ripple
  ring: a crate dropped into a pool splashes, a log drifts down a river.
- **Soaking** (`column/soak.rs`). Column water on porous ground loses the
  porous rate of the voxel under each open sub-column of its floor, a clock
  step, into the ground (the ledger's `soaked`); see [Porous
  ground](#porous-ground).
- **Sound and heat.** The sound's flow and foam per brick come from the
  snapshot (wet spans brick by brick up their height, stream voxels), in the
  flow unit, so the audio keeps its calibration; each brick's sums run in the
  snapshot's order through a map, then the bricks are sorted. Heat ignores
  the core's writes (`ChangeSource::Water` and `ChangeSource::WaterLevel`,
  `ChangeSource::is_water`).
- **The front.** The substep count is the shallow-water CFL on each face's
  full characteristic speed, from the open areas kept per face by key; the
  advection's along-face term is conservative; a step whose substep count
  changed rescales the faces' momentum first.
- **The app** (`lithium-app/src/water_core.rs`, `water_trace.rs`).
  `--water-set fluid.NAME=VALUE` sets one of its `FluidParams`
  (`FluidParams::set`, which the scene harness's `SCENE_FLUID` also uses) and
  `--water-steps` its water steps (a divisor of 120 from 5; default 30), over
  the pack's `[water.fluid]` table (`WaterArgs::apply` writes them into the
  world's `WaterConfig`). `--water-report` runs the v2 reference dam break
  (`water::reference::v2`: the dam scene's box, the dam opened by a command,
  600 ticks of the whole simulation tick) on 1, 2, 4 and 8 threads and prints
  its digest ([Saves and determinism](#saves-and-determinism)). The
  performance overlay (F6) and the F1 line count bodies, awake tiles and
  streams; `--water-trace`, the water bench table and `--edits-at` read the
  core.
- **Hooks.** `FluidParams::set` and `FluidParams::NAMES` (a setting by name),
  `advect_conservative`, `WaterCore::flow` (`CoreFlow`: `is_moving`,
  `velocity_at`), `bed`, `add_fill`, `set_porous`, `soaked`, `loud_spans`,
  `water::reference::v2::dam_break`.

## Drawing columns and streams

(`lithium-sim/src/water/core/present.rs`, `core/heights.rs` and
`core/sheets.rs`, `water_moving.wgsl` and `water_falls.wgsl`; water-math §29.)
Bodies draw as still water: they are world `WATER` voxels under the wave
maps. The columns' and the fall streams' water is not in the world, so the
simulation hands the renderer a picture of it once a tick
(`lithium_core::water::MovingWater`) and the primary pass draws it. The
reflection rays, the ray through glass and the pick meet it too ([What else
sees the surface](#what-else-sees-the-surface)), and a camera inside it sees
it from below ([From under water](#from-under-water)). Shadow, bounce and
cache rays never see it: moving water casts no shadow, though beds darken
under moving water.

- **Source.** The flow snapshot the core publishes at the end of every tick,
  settle and restore (`CoreFlow`, what swimming and buoyancy read), so what
  is drawn is what a player swims in. The snapshot counts its publishes;
  `WaterSim::present_gen` adds that count to `state_gen`, so the frame after
  a tick draws again and other frames keep the pages.
- **Columns: a smooth surface.** The simulation keeps one level per 0.25 m
  cell. The drawing is a height at every cell corner, the mean of the levels
  of the connected cells around the corner, and over a cell the surface is
  the bilinear patch between its four corners. Connected cells share their
  corners, so the surface has no steps and no gaps; a front thins toward its
  dry side; water at rest against a wall stays level. Each corner also
  carries the surface's slope (the shading normal is smooth across cells) and
  its foam (white water fades across cells instead of ending at a cell's
  edge).
- **It moves every frame.** Each corner holds its height at this snapshot and
  at the one before, and the renderer draws the surface part way between them
  by the share of a tick gone since it first drew the snapshot
  (`WaterUniform::tick_blend`). So the drawn water runs a tick behind the
  simulation and moves at the frame rate, not 20 times a second. A new span
  rises from its floor, a span that is gone is drawn once more sinking to its
  floor. Offscreen, where the clock holds still, the snapshot is drawn as it
  is.
- **It draws down to a fall's lip** (`heights/lips.rs`). Where a fall sheet
  pours over a cell edge now (its newest water has fallen less than a voxel),
  the two corners of that edge are lowered to the sheet's top there,
  `min(corner, sill + the sheet's thickness at its exit)`, and their slope
  along the stream steepened by that drop over one cell: the lip cell's patch
  runs down from its inner corners to the brink. The cap belongs to the
  corner point, so every cell sharing it agrees; a lip that starts or stops
  pouring blends like any other change. A pool that is still a body at its
  lip (its water world voxels) is not drawn down.
- **Height pages.** A brick (two cells a side) holds 3 x 3 corners: a
  `HeightPage` of 19 words. A span has a page in every brick of its column a
  ray can see its water in: from its lowest corner (or the level of a lower
  neighbour, for the face of a drop, or its floor at a side with no
  neighbour) up to its highest. A brick's cells share one page while their
  corners agree; water over and under a ledge in one brick chains a second
  page. The pages are found as the voxel pages are, through a grid of chunks
  and their tables of bricks, so there is no distance at which moving water
  stops being drawn.
- **The ray.** The primary ray walks the grid's chunks and bricks; in a brick
  with a page it crosses at most three cells and meets a cell's patch at the
  first root of a quadratic, as still water's surface is met. A ray that
  enters a cell under its surface and over its floor has met the water's side
  (the face of a drop, or a front seen from the side).
- **A sheet covers the ground's bumps.** The surface is a plane over each
  cell and the ground under a thin sheet is steps of voxels, so on a slope the
  steps would poke through the plane and the sheet would show as dashes.
  Ground in a wet cell that stands a little over the surface (half a voxel on
  level water, up to three on a slope) is drawn as water, a quarter voxel in
  front of the ground, with the sheet's foam fading up the bump so its edge
  does not show.
- **Fall streams.** The snapshot records each stream with water in flight
  (`core/flow/arcs.rs`, `ArcFlow`): its exit point, exit velocity and
  gravity, its width across its direction, the stretch of the arc its water
  is on (seconds from the exit, its newest water's place to its oldest's,
  never past the landing; a pour landing short on the columns' water is
  placed by its own shorter flight), and its water's thickness at both ends
  of the stretch (a step's fill over width times speed; a vertical pour is a
  square). The drawing (`core/sheets.rs`) cuts the stretch in time into
  pieces short enough to be straight (the chord within a quarter voxel of the
  parabola, at most 8 voxels long). A sheet's piece is a slab: half the
  stream's width to either side across the flow, its inner face the chord,
  its outer face through the outer edges of its two ends (each end's
  thickness out from its point, square to the arc there), its ends cut square
  to the arc's direction at each end, so consecutive pieces share their end
  plane and the sheet has no gap or step where they meet. A stream falling
  straight down is a round rod of half its square's side. Between the
  stretch's ends a sheet's thickness goes by its flux, thickness times speed,
  linear along the stretch, over the speed there, 1 to 12 voxels: it thins as
  it speeds up. The pieces sit where the swimming voxels stack the stream (a
  sheet's axis half a voxel under the arc's point, at the face of the voxel
  the arc is in; across the stream centred on a voxel boundary for an even
  width, a voxel's middle for an odd one). A piece goes on the `FallPage` of
  every brick the box of its corners reaches into (a quarter voxel out, for
  the page's rounding and the ends' lap), four a page, further ones on a
  chained page. A brick's first height page names its first fall page (a
  brick with only falling water gets an empty height page). A stretch shorter
  than a voxel of travel (a first pour, a block of placed water starting to
  fall) is drawn a voxel long, back toward the exit. The swimming and
  buoyancy voxels (`Snap::falls`) use the same stretch, so the drawing and
  the readers agree.
- **The falls' walk** (`water_falls.wgsl`, CPU twin
  `lithium-render/src/water/falls_walk.rs`). In a brick whose height page
  names a fall page, the primary ray meets each piece of the brick's chain (at
  most 12 pages, 48 pieces) as a convex shape: the last plane it comes in by
  before the first it goes out by (a round piece's side is a quadratic). A
  ray that came into a piece before its stretch in the brick met it in the
  brick before, so it is not met again. The nearest piece wins, if it lies
  before the brick's surface hit. A slab's wide faces shade by the arc's own
  normal at the point met, so a fall shades as one curved sheet across its
  pieces; the end planes and that normal need the arc's gravity
  (`MovingWater::fall_gravity`, uniform `fall_gravity`). The ends of a
  stream's stretch move only with the snapshot, so a new fall's leading edge
  steps 20 times a second. At a lip the surface draws down to the sheet's top
  and a stream pouring now is drawn from its exit, so the two meet; a pool
  that is still a body at its lip (world voxels) keeps a wall over the sheet.
- **Foam.** A span foams from the liquid's `foam_threshold` (2 m/s for the
  packs' water), graded smoothly: a thin veil (96 of 255, under the
  renderer's half, so the water shows through) at the threshold, full white
  from twice it. A span whose surface drops two voxels or more (`FOAM_DROP`)
  to a neighbouring span it shares an open face with is white (rapids). A
  film under a voxel deep foams in proportion to its depth, drop or not.
  Falling water is white. A liquid without foam has none. The threshold and
  the drop are `MovingWaterLook`'s defaults (presentation only; the A/B
  panel's "Water" group changes them live).
- **Depth.** A moving water pixel is shaded like a still surface
  (`translucent.wgsl`), but the world holds air under it, so its transmitted
  ray would cross no water. Primary marks the pixel (`MOVING_ALBEDO_ALPHA`
  added to the albedo's alpha) and the lighting pass counts what the
  transmitted ray crossed outside the world's translucent voxels as water: a
  span stands on its own water down to its floor. A still liquid surface's
  transmitted ray counts the same.
- **The sun on a bed, a fall's own tint.** The sun on a bed seen through
  moving water's surface crosses that water, which the world holds as air, so
  its shadow ray crosses none: it is dimmed by the depth over the bed along
  the sun (the surface's height less the bed's, divided by the sun
  direction's height, at least 0.1). A fall's piece gives the lighting how
  far the view runs through it (the albedo alpha's trough steps, unused on
  moving water), and the view is tinted by that sheet and no more.
- **Fixed sizes.** `MovingWater` holds at most 65,536 chunks in its grid
  (`MOVING_MAX_CHUNKS`), 4,096 chunks with a table, 131,072 height pages and
  65,536 fall pages, and the renderer's store is made once for that: one
  buffer at binding 8 (`WaterGpu::store`), the grid and tables, the height
  pages and the fall pages at fixed offsets, packed into one buffer so the
  lighting pass can bind it too. The walk reads up to 12 fall pages of one
  brick. Over a limit the layout keeps what lies in the level 0 window, then
  what fits in key order (a brick's chain of fall pages cut short where the
  fall pages run out), and counts what it left out (bench meta
  `water_draw_clipped`, which should stay 0). The bench also prints the most
  each snapshot asked for since the start: `water_height_pages_peak`,
  `water_fall_pages_peak` and `water_fall_chain_peak` (one brick's fall
  pages).
- **Unchanged.** A world at rest has no wet span and no stream, so its pages
  are empty and the plain pipeline runs.
- **Where the work runs.** The pages are built in the tick, off the frame in
  play (`WaterSim::present_in_tick`), on the tick's pool, once a frame has
  drawn the moving water: the neighbours (`present/adjacent.rs`), the foam,
  the corners, then the pages in runs of whole tiles, one run per pool task
  (a brick lies in one tile), merged in brick key order. The tick also lays
  them out as the grid, into a second `MovingWater` the frame swaps in whole;
  the frame builds them itself only when the tick did not for the snapshot it
  draws (the first frame, a reset, a new look from the A/B panel). The
  renderer sends the pages to the GPU only when `MovingWater::generation`
  moved.

### What else sees the surface

(`water_view.wgsl`, `lithium-render/src/water/bind.rs`,
`lithium-core/src/water/walk.rs`; water-math §15d.) Only the primary ray
draws water directly. Every other ray goes through `trace()`, where still
water is voxels up to its flat rest surface and moving water is air. The
view rays below put the water's surface back.

- **Reflection rays.** The reflection off water and glass (`translucent.wgsl`)
  and off a glossy floor (`reflect.wgsl`) pass their hit through
  `view_water(o, d, h)`. A hit on a liquid's up face takes the waves' own
  normal and foam at that column (`wave_surface_at`: the wave maps the
  primary pass reads); the face stays at the rest level, the waves' shape is
  not walked. With moving water bound, `water_moving` is walked up to the hit
  as in the primary pass: the surface's patch or a fall's piece before it
  becomes the hit, with its normal and foam. A water hit is shaded as water
  without a further ray (`view_water_light`): Fresnel at that normal, the
  clouded sky in the mirrored direction (the horizon where the mirror image
  would dive under the water), the hit's own lit colour for the share that
  goes in, the material's foam colour where it foams. The reflection of a
  surface seen from inside stays in its medium and skips this.
- **The ray through glass** (a solid's transmitted ray in `translucent.wgsl`)
  passes its hit through `view_water` too, so a river or a fall behind a
  window is there.
- **Still water a ray crossed.** The ray through glass and a glossy floor's
  reflection cross translucent voxels and take their tint, so they go through
  still water to its bed. The surface they crossed is put back without a ray
  of its own: in the lighting's pipelines (`TRACE_LIQUID_ENTRY`) the trace
  notes the first liquid the ray entered from the air (not one it starts in,
  within a quarter voxel of its start, nor one under a pane lying on it), its
  material and level and what the ray had crossed before it. `liquid_entry()`
  takes the note right after the trace and `view_through` shades with it: the
  light from beyond takes the water's tint and the light its body scatters
  over the path under the surface, then shares with the mirrored sky by the
  surface's Fresnel term, at the waves' normal and foam where the ray came
  down through an up face, at the voxel face's normal otherwise. The ray runs
  on straight (not bent). Moving water met before the entry stands in front
  of it. Behind a pane, the pane's own share of the path ends at the entry.
- **Pipelines.** `lighting.wgsl` includes the water's shader files, which
  bind in the lighting pass under the primary pass's numbers
  (`water/bind.rs`). The moving walk is behind the `WATER_VOXELS` override as
  in the primary pass: variants of the `specular` entry and of the deferred
  translucent entry only (`specular_water`, `deferred_water`, built by
  `passes::water_variant`; a driver's refusal keeps the plain pipeline with a
  warning), run in place of the plain ones while there is moving water
  (`LightingPass::set_moving_water`, from `WaterGpu::active`). A world
  without moving water runs the plain pipelines.
- **The pick stops at it.** `MovingWater::raycast` (core `water/walk.rs`)
  walks the same grid, pages and pieces as the shader, with the heights now;
  the app's pick takes the nearer of it and the world's hit
  (`World::raycast_drawn`, given the renderer's `WaterInput::moving`). A hit
  on a column's surface, its side or a fall is a level 0 hit on the moving
  liquid (`first_liquid`, as the renderer draws) at the voxel of the meeting
  and the axis face nearest its normal, so placing, breaking and tools act on
  it as on still water's face. The sheet over the ground's bumps, foam and the
  tick's blend are not part of the pick. Without moving water the pick is
  `raycast_shown`'s; still water's waves are in the pick too ([Objects,
  players, blasts and water](#objects-players-blasts-and-water)).
- **Limits.** Moving water casts no shadow (beds darken only, avoiding an
  extra walk on every sun ray). A reflection ray does not reflect a
  reflected water hit. A pane's ray ends at 96 m, and a lake's bed through
  glass and water shows rings at grazing angles.

### From under water

(`primary.wgsl` `camera_medium` and `under_exit`, `water_moving.wgsl`
`water_leave`, `lithium-core/src/water/walk/inside.rs`; water-math §29 "The
walk from inside".) The camera's medium cannot be read from the world's voxel
alone, because a woken body is not held there, so the camera is also tested
against the moving water's pages.

- **The camera's medium.** On upload the renderer tests the camera against
  the pages (`MovingWater::depth`): in moving water it sets
  `WATER_FLAG_UNDER` and keeps the depth under the surface
  (`WaterGpu::under_m`), which the frame takes as the veil's depth when it is
  the greater (`look.water_depth`; the world's column scan reads air there).
  `camera_medium` answers the moving liquid when the flag is set and the
  world's voxel at the camera is not translucent.
- **Which bricks have pages.** A span has pages only in the brick rows its
  surface can be seen in from outside: the rows of its surface, and at a side
  without a neighbour every row down to its floor (at most the top 32). Deep
  in a lake most bricks have none. So a point is in the water when, in its
  cell's column, the first span at or over it reaches down to it
  (`MovingWater::held`, `moving_held`: a walk up the column's bricks; a span
  whose floor stands over the point ends it, the ground or air under a
  ledge; past 64 bricks, 32 m, without a span the point counts as in).
- **The walk out** (`water_leave`, CPU twin `MovingWater::leave`, checked
  against a marched ray). The ray is followed brick by brick. In a brick with
  a page that holds it, the page's cells are walked (`moving_leave`): the ray
  leaves by the surface where it rises through a cell's patch (the first root
  of the same quadratic as the walk from above), or comes to a cell that does
  not hold it. Through bricks without a page it goes on as it was, in the
  water: it cannot leave a body sideways without passing a brick of the
  body's edge, which has pages to the floor. Where a brick's pages stop
  holding it the column is asked whether it is out. A brick the one above
  reaches down through whole (all four cells wet, their floors a brick or
  more below) is passed without reading its page (`moving_full`).
- **A point on a brick's face** counts in the brick the ray moves into, as a
  cell's side does, so a view along a face (a camera on a brick boundary)
  cannot stay in the brick behind it until the walk's 128 steps run out.
- **Still and moving water in turn** (`under_exit`). The crossing trace goes
  through the world's still water and, in the moving water's primary
  pipelines (`TRACE_RUNS`), notes the first two runs of translucent voxels it
  crossed. The view goes through a run where one starts within half a voxel,
  then asks `water_leave` from the run's end, up to six stretches: so a view
  from a woken part of a pond into a part still asleep, and out again, is one
  way through water. It ends at the surface from below (the patch's normal,
  turned down), at a side (the nearest cell or brick plane), where a run of
  the world's water ends in air (the world's exit face, under the waves' own
  normal for a top), or at the trace's hit. The veil takes the water the view
  ran through: the trace's own for the runs, the moving liquid's extinction
  times the pages' stretches for the rest.
- **The surface from below** is shaded as still water's is from inside
  (`translucent.wgsl`: Snell's window, total internal reflection around it)
  with the patch's own normal.
- **Cost and limits.** From under a pool the primary pass costs about twice
  the view from above, because the under-water branch traces every pixel
  twice. A fall above the surface is not seen from under water, and where a
  woken region meets still water the step between the two surfaces shows from
  below; spray shows unattenuated; a camera exactly on a chunk's corner beside
  still water shows a strip without its veil (in the crossing trace). A
  camera in a trough of still water's waves is not under water, and one
  inside a crest has no veil.

## Falling water's look

Each fall stream is drawn as pieces along its parabolic arc ([Drawing columns
and streams](#drawing-columns-and-streams)), shaded by the arc's normal with
motion-streaked foam so falls read as flowing sheets rather than flat slabs.
Presentation only. Primary rays, reflections and views through glass see
falling water; shadows, bounce and the cache do not (falls cast no shadow).

- **Streaks ride with the water** (`fall_foam` in `water_falls.wgsl`). Each
  piece carries its water's flight time at its two ends; the pattern's
  coordinate is that flight time less the clock, so a band belongs to the
  water poured in one stretch of time and falls with it, longer where the
  water falls faster. Across the fall the bands are in lanes two voxels wide,
  each lane hashed by the stream's 7-bit hash with its own phase and length
  (0.75-1.25 of `fall_streak_s`, 0.35 s by default: how long a streak takes
  to pass a point): two in three white, the rest clear (`fall_clear`, 0.3
  foam) or between. Clear bands show the water's transmitted light, so the
  sheet reads as white water with blue streaks running down with it.
- **Settings.** `WaterSurfaceLook::{fall_streaks, fall_streak_s,
  fall_clear}`, the A/B panel's "Water" group ("fall streaks", "fall streak
  time", "fall clear streaks"). Off, a fall is all white. A brick without
  falling water reads no fall page.

The spray's drops stay near the water: a span's flow velocity is capped at a
Froude number of 3 for its depth (a film's flux over its tiny open area
would otherwise read very high), and a drop running up a wall rises at most
4.5 m/s.

## Spray, white rings, finer edges and waves

Presentation effects layered on top of the water core (water-math §30). All
of this is presentation only: the simulation's state is read after a tick and
never written, and nothing the GPU does is read back.

- **Presentation events** (`core/events.rs`,
  `lithium_core::particle::SprayEvent`, `Simulation::water_spray_events`).
  After each published tick the core lists, in key order: every stream with
  water on it (an *arc*: exit point and velocity, width, the stretch of the
  arc its water is on, flux), its *landing* once its oldest water arrives,
  the tick's splashes as *impacts* (impulses, landings that woke a body),
  *fast* surfaces (wet spans at the liquid's foam speed or with a steep drop
  to a neighbour, at most 1,024 a tick, `MAX_FAST`) and *white rings*: a tile
  whose cells went dry since the last snapshot (a snap into a body, a drain)
  rings once at their middle; every impact rings. At most 2,048 events and 16
  rings a tick. The events are built from the flow snapshot alone: the frame
  asks for them while the next water step has the streams and columns away on
  the pool, so the tick writes into the snapshot, beside each stream's arc
  record, what the spray takes of it beyond the arc (`flow/arcs.rs`
  `ArcSpray`: width, flux, landing) and copies its splashes there.
- **GPU visual spray** (`lithium-render/src/passes/spray/water.rs`, its look in
  `water/look.rs`, the spawn shares in `water/spawn.rs`; `water_spray.wgsl`,
  `spray_water.wgsl`). Drops live only on the GPU, in a ring of 40,960 slots
  by default (32 bytes each; `WaterSprayLook::cap`, `--water-spray-cap`, the
  A/B panel's "spray drop cap", 8,192 to 40,960: a change makes a new ring
  and drops the spray in flight). A big fall fills any ring: at the frame cap
  of 8,192 spawns a frame a 40,960 ring is five frames of spawns, so in a big
  fall the oldest drops (an arc's live up to 0.42 s) are overwritten early.
  Each frame the CPU turns the events into spawn groups (continuous kinds at
  a rate times the frame's water seconds, bursts once when their tick is first
  drawn; at most 8,192 drops a frame, every group scaled down past it) and
  the spray pass, before its splats, runs `fly` (gravity and drag on the
  water's clock; a drop that enters a solid voxel sideways turns its
  horizontal speed upward and runs up the wall (splash run-up), at most three
  times; one that meets a floor or still water is gone; it lists itself in
  view with a 32-bit atomic count), `draw_args` (the indirect sizes) and
  `spawn` (the frame's new drops, overwriting the oldest slots). Arcs throw a
  sheet of short-lived drops along the arc where its water is, landings throw
  drops up and out, impacts a crown (a fraction of the strike's speed, at
  most 4.5 m/s), fast surfaces drops along the flow.
  - **Crest spray.** A storm also blows spray off the sea's white crests: the
    CPU reserves `spray` (`look.toml [water.waves]`) times 96 samples a frame
    in a full storm (none under 8 m/s, the most from 14 m/s), 4 ring slots
    each, after the groups' spawns; `spawn` takes each sample's column of
    level 0's wave map in front of the camera (within 32 m, nearer ones
    likelier, 0.9 rad either side of the view), and open water with foam of
    0.4 or more (a white crest, surf) throws its 4 drops off its surface
    downwind (a third to two thirds of the wind, up 1-2.5 m/s, 0.5-1.2 s); a
    sample that finds none leaves its slots dead.
  - **Drawing.** The spray pass draws the list as voxels, never flat
    sprites: axis-aligned cubes of one voxel, at the centre of the voxel
    holding the drop, with the box kernels' lighting (the sun with one shadow
    ray, the sky and a ground bounce estimate) and ray-box splats, indirectly
    dispatched (`water_light`, `water_splat`, `water_resolve`). The drops'
    point slots start at `DROP_BASE` after the voxel particles and the flame
    ramp slots; `SPRAY_POINTS` sizes the whole point list for the largest
    ring, under the index word's 2^16 slots. `draw_args` clamps the list's
    count to the ring's slots, the length the draw kernels read.
  - **Ties resolve by ring slot** (`spray_water.wgsl`). The draw list's last
    word carries each drop's ring slot (bits 16-31), the drop's colours live
    at that slot, and `water_resolve` writes the pixel's index with
    `atomicMax`, so the highest slot wins every tie and a frame is the same
    on every run (`spray_index` is `atomic<u32>` in `spray.wgsl`; composite
    and bloom read it plain).
  - **Bench.** `--bench` reports the drops spawned, those the frame cap cut,
    and the spawns that overwrote a drop that may still have lived (each drop
    counted alive for its kind's longest life, `LIVES`: arcs 0.42 s, fast
    surfaces 1.2 s, the rest 3 s) with the most such drops at once
    (`water_spray` meta). Nothing runs until an event throws a drop, and
    three water seconds after the last spawn the pass is idle again.
- **Finer edges** come from the smooth surface itself ([Drawing columns and
  streams](#drawing-columns-and-streams)), which keeps this rule for a side
  without a neighbour: the slope continues from the opposite side, never
  above the span's own level.
- **White rings** (`WhiteRings` in `lithium-render/src/water.rs`, `water_white`
  in `water_surface.wgsl`). Each ring event starts a ring at the presentation
  time it is first drawn (32 kept, `MAX_WHITE_RINGS`). A ring whitens the top
  faces of the water voxels, still or moving, whose centre lies within half
  its width of its front, so it is snapped to whole voxel faces; its
  whiteness fades over its life. The foam goes through the G-buffer albedo's
  alpha like a moving voxel's.
- **Ambient waves** are the FFT ocean height field ([Waves](#waves)).
- **Settings.** `--water-spray on|off`; every look is a field of
  `WaterSprayLook` (`Renderer::water_spray_look`: rates, size, snap, drag,
  run-up, distance) or `WaterSurfaceLook` (`Renderer::water_surface_look`:
  ring speed, width, life, whiteness; the falls' streaks), and the columns'
  drawing is `MovingWaterLook` (`Simulation::set_water_draw_look`: the foam
  speed, default the liquid's `foam_threshold`; the foam drop, 2 voxels). The
  moving water's pages and the presentation events read it (a fast or steep
  span throws fast-surface spray where it foams), the simulation never does,
  so the state and settings hashes do not change. The flags set the starting
  values; the A/B panel's "Water" group tweaks every one of them live
  ([settings.md](settings.md)).
- **Unchanged.** A world without moving water throws no event: no drop is
  spawned, the spray pass's water kernels never run, no ring is kept and the
  white-ring flag stays off, so the frame is the same bytes at the same cost.

## Scheduling and budgets

How the water core schedules work and enforces per-step budgets:

- **The step off the frame.** A tick prepares the columns' water step from
  the state it leaves; the step itself (landings, the solver, the lips'
  pours, films, soak) touches only the core's state and runs on the engine's
  work pool between ticks (a `Water` unit on its back tier), joined by the
  next tick (which runs it itself if no worker has started it), which
  completes it (landings into bodies, snaps, bakes) before it takes its own
  writes. With `LITHIUM_WATER_ASYNC=0`, and in tests that read the water
  between ticks (`Simulation::set_water_off_frame(false)`), the next tick runs
  it first: the same bits. A save's settle completes it. Readers between
  ticks see the columns' and streams' fill as the step left and the flow
  snapshot of the last tick.
- **The form's build in the step** (`column/form.rs`). The tick only decides
  whether the solver's flat form is built again in full, linked again in its
  body part or kept, and copies what that build reads of the bodies: the
  owner of every voxel a span may rest on, the body nodes' volumes and levels
  (`BodyView`). The step then builds the form, sizes the arrays, loads the
  tiles' state and starts its water steps, so the build leaves the frame. The
  spans' copies and each tile's faces are made on the pool, added in tile
  order. The step starts from the bodies the tick left in either case, so the
  form and the bits are the ones a build at the tick makes. A tick with
  impulses builds the form at once (their kicks report this tick's splashes).
- **Time classes and sleep.** From `classes_from` substeps a step, each tile
  takes the fewest its own CFL allows (`K / 2^j`), a face the finer of its
  two tiles'; a tile whose faces would all give nothing sleeps at any count.
  Mass stays exact (every transfer is one face's).
- **The budget.** Work is span-substeps a water step. Every half second of
  water time over `budget_work`, the wet groups farthest from the players
  snap to bodies, whole, every fill unit kept; while the work is over half
  the cap, wakes farther than `budget_near_m` wait. When a flood near the
  player exceeds the budget with no far groups left to hold, the simulation
  runs full steps rather than slowing water time, and the frame rate absorbs
  the peak. Finer per-span time classes (each span at its own CFL count) are
  not used: the substep passes cost what their entries cost, idle or not.
- **A still world costs nothing**: a refresh whose flood stopped at the cap
  keeps the sea whole; a body full to its cap that the columns feed spills or
  keeps its excess without being found again. Tests in `core/still_tests.rs`
  count the work once water rests.
- **Extension:** `FluidParams::{classes_from, budget_work, budget_near_m}`
  per fluid; a game sets them through `--water-set` or `fluids_mut()`.

Every column tile runs at the 0.25 m cell resolution; there is no coarser
column level of detail.

## Bounded refreshes, seas and the frontier

The body side of scheduling and budgets. None of these changes what the water
does: each is a way to avoid reading or rebuilding what did not change, and
the scene table and `--water-report` digest are the same with or without them.

- **Bounded refreshes** (`body/patch.rs`, `body/window.rs`). A body of at
  least `PATCH_MIN_BRICKS` (256) bricks remembers the brick columns whose
  water or open voxels changed since its last refresh. Its refresh finds
  again only a window of those columns plus one column of margin: the
  window's water in parts, the pool, held water and region from seeds inside
  it, checked on the window's outer ring against what the body stored there.
  The new rows are spliced in, the cap is explored again only when it no
  longer holds, and only the window and the layers the level crossed are
  written. Anything the window cannot prove (a ring that disagrees, a
  possible split of the body itself, another body met, seas, beds, the
  frontier, a save's settle) falls back to the full refresh. A small body
  that meets exactly one large body is taken in without a flood of the large
  one. A committed patch clears the changed columns it found, so the next
  patch starts from what changed since. When the window's changed columns lie
  in several islands, each island may have its own part reaching outside
  (every path between an island and the outside crosses its unchanged ring),
  and its size is measured in brick columns.
- **A level drop inside a bounded refresh** (`body/layer_drop.rs`). A patch
  whose level falls out of a layer clears that layer over the whole body. The
  patch settles the drop itself when it can show what a full refresh would
  find: the water beside the cleared voxels is one part (a flood over its own
  layers), no held group touched them, and the immersion climbed again from
  the lowest layer the drop changed (`shape::Climb`) gives the stored rows
  for every layer the level wets. Otherwise (a lowered surface parting two
  basins, side air the new partial layer takes in) the full refresh runs.
  The result is bit-identical.
- **A level crosses a layer's boundary without a refresh** (`body/mod.rs`). A
  full top layer that starts to drain, its voxels still wet, is only a
  relevel, unless air beside the top layer's pool would join the region of a
  partial layer; the body is marked for a save's full refresh. A level rising
  to a boundary is still a refresh.
- **Seas** (`body/sea.rs`). Water found at the frontier or past 2^24 voxels
  is a sea: a fixed level, booked to the ledger's `sea`. A sea lists outlets
  where the columns hold water beside it, and a command that opens a voxel in
  or beside its water wakes it there, so a trench dug beside a sea fills to
  its level. Its outlets are kept by column tile and a tile is searched again
  only when the sea's water in it or one brick round it, the world's bricks
  in it or its chunks' loading changed; the list and its revision change only
  when an outlet does. A sea under the cap that takes streamed water is found
  again (a lake whose chunk came back is a lake). A sea keeps its frontier
  (`Body::frontier`): the unloaded chunks its last full refresh's flood
  reached, less those loaded since, with those reached by the floods of
  water joining it. While the list holds a chunk its water still reaches the
  frontier, so it stays a sea without a flood; empty, it is found again. A
  sea indexes only the bricks it did not have (`Bodies::index_more`), and a
  merge into a sea past the cap reads ahead only for a flood that can go on,
  merges the smaller sets into the larger and grows the index by the new
  bricks (`Bodies::index_grown`). A sea whose refresh meets only seas of its
  level is found as a sea of its own water and folded into the lowest id with
  `merge_sea`, keeping both seas' seeds and frontiers.
- **The frontier freezes.** A finite body never becomes a sea at the
  frontier. Its water past the cut stays until its next refresh, which keeps
  it with its chunks as still pieces ([Still water per chunk](#bodies)), its
  region treats unloaded chunks as walls, and an excess there waits. A body
  may retain disconnected water where residency limits prevent a complete
  reflood; every retained loaded component contributes a canonical seed to
  its save record, so a fresh loader sees the same volume and level. Finding
  these anchors walks only the retained sparse masks.
- **Moving water parks at the window's edge** (`core/park.rs`). The water runs
  in the level 0 window's chunks one in from its faces (`state::in_window`;
  the whole window in a world without a chunk base). At the end of each tick
  the core lists the chunks outside them its moving water is in (wet spans of
  unfrozen tiles) and drains that water per chunk into the park store (entry
  voxel, fill, rate; `Ledger::parked`; hashed and saved); it pours back at its
  entry at its rate (`pour_at`) once that chunk is inside the window again.
  Frozen columns (resting and baked tiles) with water outside the window thaw
  first and park with it. Tiles built while a chunk they read was not loaded
  are built again when it loads (`column/park.rs::touch_loaded`). A pour down
  a mountainside runs while it is in the window and parks at its edge
  ([simulation.md](simulation.md#8-where-it-runs-the-loaded-window)).
- **Sills and spills** (`body/sill.rs`). The immersion's air flood stops at a
  spill once it covers 4x the body's volume. In the layer where the region
  stops, a spill wins over a contact. The spill point is the first spill the
  layer's flood reaches from the water (the first column visit in its FIFO
  order holding one, its lowest voxel in z then x), the same in a bounded
  refresh: a spill found inside a patch's window floods that one layer whole
  up to its first spill. At a sill the excess runs into a body standing under
  it; when every body there stands at or over the sill, the body merges with
  all of them at once and keeps their seeds until the level joins them. A
  merge at a sill keeps the parts' seeds while the level stands at the sill or
  inside the layer under it (`Body::keeps_parts`); a whole layer under the
  sill they are separate basins and the next refresh is a full one, which
  splits them. A small body at a sill with one large body standing exactly at
  it is taken in as a part without a full refresh of the large one. A body
  not yet levelled stands at the level its volume fills its voxels to when
  the sill rule asks whether it stands under the sill. Pool water at or over
  the cap layer (except held water) is cleared, so no voxel stands over the
  rim without volume behind it.
- **Splits of new bodies** (`body/cells.rs`). A body not yet levelled (a
  snap's, a split's or discovery's, level 0) shares a split at the level its
  volume fills its own voxels to, so the parent never goes negative.
- **A body's sheet snaps into it** (`column/step_end.rs`). A body feeds a
  sheet of column water across its floor (the seam keeps the spans beside it
  at its level). A span is still when its level holds the snap band and it is
  a body's sheet: fed by a body, not open below, not soaking, no face falling,
  passing water only to wet spans, and no face carrying more than one cell's
  film loss a step. The sheet then snaps into the body (it touches it, so its
  open top does not wait), and the body's refresh spreads it over the floor or
  finds the lip. Water that really runs (a stream over a lip, a pit filling,
  water into a lower body) is not a sheet.
- **A big spill spreads** (`column/intake.rs`). A body over its rim spills its
  excess at one voxel. When the span there cannot hold it under a brick (8
  voxels) above the spill point (or above the span's level, for a spill that
  falls), the fill spreads breadth first over the spans beside it, none
  raised above that height, making the tiles at its edge. A spill the spread
  cannot place under its mound lifts the mound 8 voxels and spreads again, up
  to 8 times, before the rest goes to one span; when the last walk reached no
  edge (an enclosed basin), the rest stands at one level over every span that
  walk reached, not in one span. The window grows to the room a level needs
  at once (never past the tallest window over its bottom).
- **The wave cap** (`column/wave_cap.rs`). The columns' step is explicit: it
  damps a ripple one cell wide only while the waves stay under a stiffness
  bound, and q-centring puts that bound (a Courant number of 0.63) under what
  the substep rule allows (0.7). Once a step, each span's stiffness (its
  faces' areas over its surface) is measured and, where it passes the bound,
  the gravity of its faces is cut down to it: those waves run a few percent
  slower, nothing else changes. `FluidParams::wave_cap_per_mille` is the
  share of the damping bound at which the cut starts (default 940, leaving a
  margin because the stiffness is measured once a water step; 0 off). Without
  it, water 2.2-2.8 m deep at one substep, and cells cut by a wall off the
  cell grid, grow a checkerboard that never comes to rest.
- **A span on its own body's water** (`column/solve.rs`). Column water resting
  on a body's water stands at the body's level (what rises over it joins the
  body). The face between that body and the span carries nothing while the
  two stand within the dead band, so a flux a wave started cannot coast on.
- **Ice skins a lake in place** (`body/skin.rs`). A rule's write that turns a
  free-surface voxel of a body solid (a freezing rule) leaves the body in
  place when the loss cannot change anything beyond the voxel: its fill,
  region voxel and outlets go, the level follows from the volume. A voxel
  whose loss could cut the body's water apart, touches held water, a seed or
  another body's bricks books as usual. Water under the ice stays the lake's
  pool. A bounded refresh whose window the ice cut into several parts
  reaching outside joins them when the body's water just outside the window
  connects them. Any rule that turns surface water solid uses this path, so
  the still-water body stays in place rather than being re-discovered.
- **The tiles' builds on the pool** (`column/rebuild.rs`). A rebuild builds
  its pending tiles in parallel (each reads only the world) and takes them in
  key order; the water tick runs on the simulation's pool so those threads are
  its own. The bodies' brick reads classify a brick 64 voxels at a time.
- **A body found after a dig wakes there** (`body/dug.rs`). A command's
  openings are kept (`commanded`) while water in no body is beside them
  (loose, held back, or in a chunk whose water waits); a body discovery finds
  beside one is woken there at the next tick's wake, and a finite body's
  first refresh waits for it (`again`), as a body found before the dig is
  woken and then refreshed. Settling (a save) refreshes at once.
- **Streaming in** (`body/intake.rs`, `body/discover.rs`). The bodies read the
  window's inner chunks, not its outer ring: that ring is a body's frontier
  (`flood::body_loaded`, the readers of discovery and of every refresh). The
  scan takes the waiting chunks' water in nearest the anchors first, at most
  `TAKE_IN_PER_TICK` (2,048) bricks of water and `SCAN_PER_TICK` (4,096)
  chunks a tick, chunks without water always; it walks a nearest-first order
  of the waiting chunks made when the window's chunks are listed or the
  anchors move, and tests at most `SCAN_LOOK_PER_TICK` of its front. The scan
  reads its chunks' water on the thread pool, merged in key order, and below
  `TAKE_IN_POOL_MIN` (64) chunks holding water it reads them on the tick's
  thread. A chunk whose water waits is a wall to discovery's floods, and
  water whose flood meets waiting water or held water and no body is held:
  out of the loose water and a wall, until no chunk its floods met waits,
  then found in one flood. Water still waiting holds still, as water outside
  the window does; a save's settle takes everything in at once, so a load is
  unchanged. The nearest-first order is a stable radix sort on the distance
  over the waiting chunks, and the first-sight front is found without walking
  all the loose water (`body/sight.rs`).
- **First sight in turns.** When new water would not fit a tick's budget
  (`body::SIGHT_PER_TICK`, 4 M voxels of work: its flood and its first
  refresh a voxel each, a scanned chunk 128), the first sight is spread over
  ticks, nearest the anchors first: the scan takes in the nearest chunks up to
  a quarter of the budget, discovery finds placed water first and then the
  streamed water nearest first while under half of it, and a body whose first
  refresh would not fit is shaped at the start of the next tick. Until its
  turn, water is loose (not found) or a body found but not shaped: it holds
  still, as water beyond the reach does. A world whose new water fits (every
  scene of the table, a chunk step) is found in key order and in one tick. A
  body holding streamed water and taking the tick's first-sight work past
  `SIGHT_PER_TICK` waits for its first refresh as a body found in turns does:
  the flood in one tick, the refresh in the next. Never while settling. The
  budget is `Bodies::sight` (tests lower it).
- **A large first refresh in steps** (`body/steps.rs`, `body/finish.rs`). From
  `STEP_MIN_BRICKS` (4,096 bricks, about 2 M voxels) a body's first refresh (no
  shape yet) takes a step a tick: its flood; the flood's water checked again,
  the bodies beside it, merges and the loose water it takes (a sea's refresh
  ends here; a finite body is kept found and not shaped); its shape; its level
  written, held water, outlets and index. Until the last step the body acts as
  it did (a sea stays a sea, a found body holds still as water beyond the
  reach does). A step resumes only while what the last one found holds (the
  body unchanged, its water and halo in reach, no command or rule write in or
  beside the shaped water or region); otherwise the flood runs again, twice at
  most, then the refresh runs whole. One body steps at a time, the others wait
  their turn; a save's settle runs everything whole. With nothing changing
  between steps the body and its writes are the one-tick refresh's
  (`body/steps_tests.rs`). The shape is one step, so a finite body at the cap
  still pays for its shape in one tick.
- **Discovery floods carried over ticks** (`body/discover.rs`,
  `flood::Flood3`). Discovery's floods read at most `FLOOD_BRICKS_PER_TICK`
  (2,048 bricks, about 1 M voxels) a tick over the settle's rounds: a flood
  past them stops (`Flood3::run` with a read limit; its per-brick map, queue
  and order kept) and goes on at the next tick, placed water alone before it.
  Placed water's own flood, within the same budget, stops at water in no body
  that is not placed or that the carried flood reached, and the placed water
  waits for that flood only when it touches such water. A carried flood of
  placed water takes no turns. A write edits the carried flood
  (`Flood3::remove`: the water a write took leaves what it holds and reaches);
  it floods again from its seed when an unload met a brick it read, a body
  took some of its water, or a chunk of it left the bodies' reach (twice; then
  it runs whole). A flood stopped beside a sea's water joins what it reached
  to the sea at once (the rest joins it in the next ticks); water past the cap
  that met waiting chunks becomes a sea at once; a sea found whole past the
  cap and off the frontier skips its first refresh; the nearest-first order
  lists only its front (`SIGHT_FRONT`, 8,192 bricks). Settling (a save) runs
  every flood whole.
- **A sea's first sight in a tick's time** (`body/join.rs`, `body/discover.rs`,
  `body/index.rs`). A flood's halo owners are looked for only where its reads
  met a body's, held or waiting water, or a write met it, and in the bricks
  it has not read (`Bodies::halo_owners`); a sea past `JOIN_BRICKS_PER_TICK`
  (4,096 bricks) is made of its first bricks and the rest joins it that many a
  tick, discovery waiting (`Joining`); a flood stopped beside a sea joins what
  it reached since its last stop and goes on from there next tick
  (`Flood3::told`), so no order is sorted again while a sea streams in; a
  flood beside a body that is no sea stops joining as it goes (`mixed`). The
  floods' buffers (per-brick map and masks, queue, lists and `told`) are kept
  between floods in one pool for all threads, `KEPT_FLOOD_BYTES` (256 MB) at
  most, the smallest sets going first, and a flood takes the largest kept; its
  masks and `told` grow in fixed blocks (`blocks.rs`), never moved. Its
  brick-to-slot map is a page of 512 slots per chunk (`Slots`), found by the
  chunk's key, so only the chunks' map grows and no brick is rehashed. Water
  held back is merged the smaller set into the larger (`union_owned`).
  `CoreStats::body` (`BodyStats`) times the bodies' stages and counts their
  work; the water bench prints them. The bench reports the readers' caches
  kept (`MASK_MAPS`, per thread) and the floods' mixed bricks read and their
  read time.
- **Floods and shapes read words, not voxels.** The floods fill a brick's x
  runs a word at a time, take a full brick whole, and keep their working sets
  in hashed maps (lookups only) with the order kept in a list; layers and side
  rings are built from sorted lists. A full refresh and a discovery read their
  bricks on the thread pool first (`Reader::prefetch`). The shape skips the
  rows under and over the body's own water when it looks for free surface and
  openings, and a layer whose seeds cover it is its own pool. The journal
  books loose and placed water a word at a time: the bodies a write touches
  by masks of their water and region around the brick, and the water a
  command removed per body owning it. The outlet search runs a layer a task
  on the thread pool and lists the layers' outlets in layer order. A body
  found by this settle's discovery whose water is still a whole component is
  not flooded again by its first refresh. A group's refresh merges a large
  lake itself when the group's brick columns would be over half of the lake's,
  its water taken as it is (only the water beyond it flooded).
- **The core's tick** is cut without changing its result. Placed water is
  walked as a woken body's is (each voxel column reached once, from its first
  voxel), its falling voxels summed per brick; the floor under a reached
  column is searched a brick's column word at a time; a woken body's or
  placed water's fill goes to its spans in runs of a cell row
  (`column/take.rs`, the same integers as a voxel at a time); tiles' faces
  are relinked on the pool; the flow snapshot's stream voxels, a body's
  outlets and the body links are ordered by packed integer keys (an unstable
  sort of key and index gives a stable sort's order). Placed water's bricks
  are sorted into falling and staying on the pool, the floors under its voxel
  columns searched there, and the arcs of new and stale streams traced there
  (`column/placed.rs`, `Columns::reach_each`, `Streams::retrace`). A snap
  gathers its voxels a brick at a time, and a wake's intake marks its voxel
  columns per brick column and sets each span's level once.
- **Cold start and moving.** The river flow cache keeps each chunk column's
  flow pages; the generator's `river_flows` scans, for each 8 x 8 block of
  columns, only the segments whose channel can reach it, its lake queries take
  each cell's lake from a cache (`Terrain::lakes`) and its caches take read
  locks. The stream-in scan skips bricks without water by their materials
  (`BrickPool::holds`) and takes a chunk without water in on its own thread,
  sending only chunks with water to the pool. Flow pages a cold start misses
  (128 columns or more) are built on the pool; a chunk step's row stays on the
  main thread.
- **Tracing.** `--water-trace` with `LITHIUM_TRACE_BODIES` prints each world
  second the finite bodies' volume, the ledger, the bodies whose volume moved
  most (level, cap, outlets) and the snaps, wakes and refreshes, and every
  100 s the balance (the window's loose water and the core's fill, plus the
  ledger: constant); `LITHIUM_TRACE_BOX=x0,y0,z0,x1,y1,z1` (metres) prints the
  wet voxels in that box and their lowest and highest layer each second, and
  the ground along its middle row once.
- **Constants.** `body::PATCH_MIN_BRICKS` (the size from which refreshes are
  bounded) and `body::MAX_CELLS` (the sea threshold) are the engine's
  constants.

## Falls off lips and ledges

Exit-speed clamping and ledge-drop handling keep holes from throwing
unphysically fast jets and let flowing sheets detach cleanly off ledges
(water-math §34):

- **No lip runs faster than its head** (`column/fall.rs::lips`). Every exit
  speed (the step's flux over the open area, a jet's orifice speed, a body
  outlet's, a floor opening's) is bounded by Torricelli's `√(2 g h)` for the
  donor's level over the sill (`torricelli`). A shallow pool's hole spouts
  weakly and its throw shrinks as the pool drains; a deep reservoir's throws
  far. A jet leaves from the hole's own sub-row (the sub-columns open on both
  sides of its face), not the middle of the receiving span's row. A hole in a
  wall thinner than a cell and off the grid drains as if the wall were gone
  over the cell's width unless it is a covered neck ([Covered necks and
  tunnels](#covered-necks-and-tunnels)). The test
  `a_jet_throws_as_far_as_its_head_drives_it` checks the throw distance
  against the head.
- **Water off an in-cell ledge leaves forward** (`column/fall.rs::brink`). A
  ledge inside a cell (a parent span over a drop past 4 m into a child of the
  same cell) leaves the brink (the child's first open sub-column along the
  flow, on every row across it) in the direction of the parent's flow (the sum
  of its X and Z face fluxes), at the critical speed `∛(g q)` of the step's
  discharge per unit width, the speed water leaves a free overfall at. The
  parent drains through the child's top as fast as it fills, so its level over
  the ledge reads no head. A parent with no flow drops straight down. The test
  `water_runs_off_a_ledge_forward_on_and_off_the_grid` covers ledges on and
  off the cell grid, including the brink past `LEDGE_DROP`.
- **A drawn fall is a sheet** (`core/flow.rs::publish_flow`). Each sample of
  a horizontal stream's arc is drawn as thick as its water: the fill its
  delay-line entry holds over the sheet's width and speed (continuity), 1 to
  12 voxels (`MAX_SHEET`), stacked across the flow in its vertical plane
  toward the sheet's upper, later outer, face. So the sheet's top at the lip
  continues the surface flow, and it thins as it speeds up falling. Every
  fifth water step of the stream's delay line (`SHEET_BAND`) draws a voxel
  thicker: a band that runs down the sheet with its water, so a steady fall
  shows motion from frame to frame. A vertical stream (no horizontal speed)
  spreads over a square of its open sub-columns. These voxels are what
  swimming, buoyancy and `is_moving` read, not what is drawn: the renderer
  draws the arc's pieces, as thick by the same continuity rule ([Drawing
  columns and streams](#drawing-columns-and-streams)).
- **Hooks.** `FluidParams::fall_min_drop`; `geom::LEDGE_DROP`, `MAX_SHEET`
  and `SHEET_BAND` are the engine's constants.

## Covered necks and tunnels

Sub-cell topology rules for thin walls, holes and tunnels (water-math §34
"Covered necks and tunnels"):

- **A hole in a thin wall is a neck, not a join.** A water cell is 4 x 4
  voxels, and its open voxels are grouped into spans that each hold one level.
  A wall thinner than a cell and off the grid (one or two voxels inside a
  cell) with a hole at its foot would join the cell's two sides into one span
  at the hole's layer, so the outside would stand at the pool's level and the
  pool would drain through the cell's whole outside face, as if the wall were
  gone. Parts of a cell that meet only through voxels closed above (a *covered
  neck*: the hole, or the gap under a hanging baffle) stay separate spans
  (`geom::layer_parts`, top down), and an in-cell link between them
  (`SLink::neck`, an X or Z link by the axis most of its faces face) runs the
  orifice law row by row under the head between the sides, never more than
  half of what levels them in a substep. A neck whose far side stands under
  its sill falls as a lip, from the hole itself.
- **A tunnel carries its head.** A hole through a wall exactly a cell thick is
  a closed span of its own; full, its level is capped at its ceiling. A
  closed span with its top layer wet drives the jet of a hole it feeds by the
  highest level pressing into it through a submerged face (`solve::head`,
  through up to `PRESS_HOPS` such spans).
- **Snaps.** A snap group joins two spans through a neck only when both
  sides' water reaches the hole (`snap.rs` `joins`); a pool resting at the
  hole beside a chamber standing under its sill is a lake of its own, as the
  orifice law holds it.
- **Coarse levels.** A neck lies inside a fine cell; a coarse block whose span
  would level water on both sides of one is refused (`cell::narrow`), so necks
  stay at the finest level.
- **Presentation.** The neck's sides are drawn at their own levels; its jet is
  not counted as either side's surface flow (`column/flow.rs`).
  `present/adjacent.rs` pairs spans across cell faces only, so a neck's sides
  are not each other's neighbours there (their levels differ by design: a wall
  stands between them).
- **Hooks.** `geom::MAX_NECKS` (16 splits a cell) and `solve::PRESS_HOPS` (4)
  are the engine's constants; the law reads `FluidParams::fall_min_drop` as a
  body outlet does.
- **The `neck` scene** (the scene set's behaviours): a pool drains through a
  one-voxel hole in a thin off-grid wall, under a baffle and through a
  one-voxel tunnel in a wall a cell thick, into a pit. Correct water rests
  with the pool at the hole's level and the chamber at the tunnel's, one
  level across the baffle, mass exact.

## The flat solver form

The solver runs on a flat form of the columns (`column/layout.rs`): the spans
as nodes, the faces as links, their adjacency. It is built again whenever
tiles, blocks or body links change, which is on most ticks of a pour.

- **Rebuilt in place.** The build clears and refills the last form's arrays
  and keeps its own buffers, so it allocates nothing once they have grown;
  the faces beside a face are found through per-tile slots instead of a map,
  and the span copies keep their shared tables when the span is the same. A
  face's per-layer table is shared (`Arc<[u8]>`) between the tile's or body
  link's own face and the form's link, so a build copies none. Construction
  omits stored faces owned by frozen tiles, whose span nodes are absent, and
  batches the fine-face parallel-neighbour lookup by tile.
- **Only the body part when only the body links changed.** When no tile's
  spans changed since the form was built (`Flat::reshaped`, set by the tiles'
  rebuild) and there are no blocks, the tick rebuilds only the body nodes,
  the spans resting on bodies, the body links and the adjacency
  (`layout::relink`). A body made since the form last read the owners under
  its resting spans makes it read them again, and a moved owner makes the form
  stale (a split writes no voxel, so no tile builds again and the span would
  keep resting on the body it split from).
- **Kept across unchanged rebuilds.** A tile is built again whenever a write
  lands in it or beside it, and many such writes are the core's own (a body's
  spill, a snap or wake writing water voxels) or a rule's ground turning into
  ground. The build comes out with the same spans (`same`), and the solver
  loads every span's water and clocks each step, so only a change of shape
  needs a new form: a tile's spans, a face (link endpoints, axis, neck,
  floor, faces), a body link's span key, or a span resting on another body
  than the form linked it to (a body split under it, `rest_alike`).
  `rebuild.rs` marks the form stale only for those. Water added to or taken
  from a span (a body's spill, a spread, a woken body's water) does not mark
  it stale. The core's bake upkeep thaws the bakes of every brick the core
  wrote in the tick, and sees only the core's own writes: a rule that only
  turns ground into ground leaves a still bake frozen (`thaw_changed`).
- **Same form.** Every relink gives exactly the form a fresh build gives; the
  unit tests compare every relink with a full build, and a form built over the
  last one with one built fresh. A span's level is searched outward from where
  it stood (`SpanGeom::level_near`, water-math §37) instead of from the table's
  ends.

## Resting sheets and bakes

Water that has come to rest leaves the solver without becoming a body per
puddle.

- **Resting sheets without puddle creation.** An isolated depth-rested sheet
  open to dry ground, without advected feed, retains its exact span fills and
  local heads until the still bake sees identical volumes at successive
  checks (`column/snap.rs`, `bake/check.rs`). It then leaves the solver
  without creating a body for each puddle. Closed basins still snap into
  bodies; fed sheets still gather into voxels. Unfed films at or below
  `settle_depth` also keep their depths rather than creating puddle bodies.
  Across a head gap larger than the snap band, either depth-rested endpoint
  separates snap groups, which protects a resting lower terrace as well as a
  higher one, while a nonrested fringe can follow its ordinary gather path.
  The face solver still permits incoming water. The existing column and bake
  records preserve these resting sheets through saves. With freeze-over
  enabled, ice-supported sheets stay on the snap-to-body path so they remain
  eligible to freeze; the still check separately rejects ice-supported
  candidates, including deposits whose snap clock has not matured. Both
  checks share the same fine-column support predicate, inspected only after a
  candidate passes the steady check.
- **Receipts.** Accepted body spills keep receiving voxel receipts until the
  first snap look after a completed water step judges them (looks run every
  fourth tick; the ticks between keep theirs), including across zero-step
  ticks and work off the frame. Queued positive fall landings also count as
  feed. The exact fine cell, sub-column and height select which groups retain
  flow; unrelated quiet water can rest. Receipts use reused scratch, stable
  coordinate order and the state digest. Settle consumes and clears them, so
  saves need no field for them.
- **What a bake needs.** No busy body or active stream, and zero flux and
  fractional carry on its tile, incoming and body faces. Fractional carry out
  of an empty column span (its donor: `a` for a positive carry, `b` for a
  negative one) is inert and does not prevent sleep, whether or not the other
  end is wet; it stays in the frozen state for a later thaw. Identical
  volumes alone can hide circulating water.
- **The frozen boundary.** A quiet or disconnected neighbouring wet tile does
  not thaw a whole sheet by tile adjacency. The stored boundary links must
  contain an open wet face reached by newly active water
  (`column/frozen.rs`). External fill near a frozen boundary resets the quiet
  clock, including when the configured quiet interval is shorter than a tick.
  Edits, impulses and stream landings retain their invalidations; body spills
  thaw their receiving bake before inserting water. An edit (any write but the
  water's own) thaws every bake whose tile lies within the farthest reach any
  resting water looks for lower ground (`rest_reach` x 4 voxels, at least a
  brick) of the edited brick: a pit dug in the next, dry tile can unrest a
  baked sheet no water touches (`bake/mod.rs` `bakes_touched`).
- **Resting sheets out of the solver.** The group bake joins wet tiles by
  adjacency and waits for all of them to stand still, so one draining pool
  could keep a meadow of resting puddles in the solver. The water is instead
  grouped by water: the wet spans joined by their links. A group that would
  leave to the bake (every member at rest, unfed, nothing moving about it,
  open to dry ground at a resting edge) puts its tiles out of the solver,
  each tile on its own (`column/rested.rs`, `bake/check.rs` `freeze_rested`),
  in batches every `rest_freeze_ms` (0 off; each freeze rebuilds the solver's
  form). Closed basins still snap into one body. A frozen tile keeps soaking
  into porous ground on its stored spans, as the solver would, and goes back
  to the solver once dry, which then drops the dry tile. It thaws when water
  stands higher beside it across an open face and that water does not rest
  itself (the step records it, so the thaw lands a tick after the water
  arrives; a resting neighbour higher on a terrace gives nothing), when a
  body's opening with head over it lies in it (the solver links no frozen tile
  to a body), when its ground is dug within the rest reach (a rule turning
  ground into ground, grass dying or spreading, does not count), or when a
  stream or a spill reaches it. The rest rule looks for lower ground over the
  solver's spans only, so water resting beside a frozen tile only because its
  lower ground lies beyond that tile waits.
- **Puddles on porous ground and inert body links.** A tile is held in the
  solver by a body link only when the link carries water or the outlet's body
  stands the film deep over its open voxel ("pours"); a puddle body lists
  every open voxel beside its water under its level as an outlet, and a body
  standing less than the film over an outlet's sill gives nothing through it.
  The thaw for a body's opening uses the same test. Water less than a voxel
  deep on porous ground, in no pool, has its quiet clock reset at every soak
  (`soak.rs`), so a closed resting puddle there counts as a resting sheet and
  freezes like an open one; frozen tiles keep soaking.
- **Full pockets stay columns.** A group snaps only when it has a free
  surface (see [Hand-offs and settling](#hand-offs-and-settling)); capped
  groups stay as columns unconditionally and freeze when at rest.

## Column windows and caches

- **Growing the window.** A band grows down by half its height at once, whole
  bricks, within `MAX_WINDOW` (1,024 layers; `grown_bottom`), instead of a
  brick at a time as water runs down a slope; each growth rebuilds tiles, so
  growing in larger steps means fewer rebuilds. The extra layers are bounded
  by half a band; underground they are mostly solid. A growth does not build
  every tile in full (`tile.rs::changed_from`): a brick column whose new rows
  and old floor brick are all closed (ground, or a body's water) builds
  exactly the cells it had, so such a column keeps its old cells. The capture
  reads only the new rows' solids when every chunk of the tile was loaded
  before and after (`capture_since`).
- **Tile geometry reuses unchanged vertical brick columns.** For each pending
  tile, the complete solid and body-owned voxel masks are compared with the
  previous build, including the layer under every band. Only changed columns
  rebuild their four water cells. Body ownership can change without a world
  write, so write notifications alone cannot validate this cache. Unchanged
  cells retain shared geometry tables, with dynamic fields reset before the
  original water and momentum transfer. Window bounds are part of the key; new
  tiles build in full and dropped tiles discard their keys. Porous floor
  rates are refreshed for all cells. A tile's solid masks change only when the
  world writes something other than water or air into its bricks, or when one
  of its chunks loads or unloads; every such write names its brick column
  (`Columns::note_writes` at the step's completion, and `touch`), and the
  capture reads the world again only for columns named since the tile's last
  build (`tile.rs::capture_since`). Test builds compare each partial result
  with a full tile build, and `LITHIUM_VERIFY_WATER_CACHE=1` runs that
  comparison in a release game run too (its extra full builds are for
  verification, not timing).
- **A rebuild's faces are found again only where they can change**
  (`rebuild.rs`): for a cell the build took again, or whose next cell along +x
  or +z was taken again or whose next tile came or went. The other cells keep
  their faces, their momentum carried over as a full build carries it (flux
  and carry from the Q16 sum).
- **A tile's build** (`geom::spans`, `tile::build_columns`) shares parts
  between layers: a layer whose open mask is the one above it, when that
  layer's parts are its components unsplit, shares their parts
  (`layer_parts`). A brick all ground or all air with no water owned reads
  alike in every layer. The capture reads a chunk's loaded state and kind once
  for its bricks (`Reader::solid_column`), and the bodies' owned water by one
  search of their index for each brick row that holds any
  (`Bodies::owned_rows`, through `tile::Owned`).
- **Link and CFL caches.** The body-to-column links keep each body's outlet
  revision and the tiles those outlets depend on (`column/body_links.rs`).
  Unchanged bodies reuse exact link tables and momentum. An outlet-list change
  or a rebuilt or dropped dependency tile rebuilds that body's links in stable
  key order. Missing mappings remain dependencies, so loading a formerly
  absent tile cannot leave an outlet disconnected. Closed bodies have no cache
  entries. These caches are derived, cleared on restore, and neither saved nor
  hashed. Test builds compare every relink with the full algorithm.
- **CFL needs** are computed once per water step for both the global substep
  count and the tile classes (`Classes::needs`, `plan_prepared`). Adjusting a
  partial body-top level visits only spans actually supported by bodies
  (`Flat::supported_spans`), using the owner probes refreshed by both full
  builds and relinks. Each span caches its geometry-only height and wet
  surface for its last volume; if a changed volume remains in the cached
  height's voxel layer, its exact linear inverse avoids searching the whole
  height table. A changed volume recomputes the answer, and every full layout
  build or body relink invalidates the cache. Faces with depth-rested water on
  both sides skip the integer flux law (either possible donor would block the
  result). The tile planner treats a zero-momentum face between two
  depth-rested spans as asleep, even when their static heads differ, and a
  face whose higher side holds no water is asleep. Body and stack contacts
  keep their wake rules.
- **Flow snapshots** sum the awake tiles' faces on the pool, each span's sums
  by integer atomic adds (the order cannot change them); they reject
  zero-flux and neck faces before endpoint lookups, use the current tile and
  index table directly for same-tile faces and search the tile map only for
  crossing faces (`column/flow.rs`). A frozen tile's links carry no flux and
  stay outside the solver, so the snapshot skips them. Tests compare every
  published snapshot with the original lookup implementation, including
  velocity bit patterns. The snapshot's wet spans (`flow_into`) are gathered
  on the pool by runs of 16 tiles and appended in key order.
- **The look** (`take_snaps`) judges whether each face joins its spans, and
  whether both are quiet, on the pool; the unions still run in face order. The
  upkeep's pass over the awake tiles (`maintain`) runs on the pool per tile;
  the bands' growth is a least and a most per band and the tiles wanted are a
  set, so any order gives the same result.
- **A tiny group's nearest body** (`gather::nearest`): bricks are read ring by
  ring around the group, nearest first, and a voxel is visited once no unread
  brick can hold a nearer one. The order of visits and the 4,096-voxel cap are
  the full sort's. For larger neighbourhoods the search partitions the prefix
  it probes before sorting, avoiding sorting points it never probes
  (`column/gather.rs`); a full-sort reference test covers the cutoff and
  equal-distance ties.
- **Writing back** the step's fluxes looks up each tile once instead of once
  a link; the budget hold returns before its union-find when no wet span lies
  in a far tile, and judges which faces join their groups on the pool; the wave
  cap skips faces with no stiffness; the thaw's face scan skips frozen tiles
  with no solver tile beside them.

## Face speed clamping

When a large volume of water is dropped onto a steep slope, it lands as tall
columns. Without a velocity cap, a high-head narrow face (one voxel deep and
two sub-rows wide at the foot of a tall column under a 16 m head) could move
72 voxels per substep (18 cells) and pump water up into a closed span faster
than the 16-substep CFL limit could resolve, creating tall vertical spikes.

The law caps every face at the CFL fraction of a cell a substep once the
count is at its 16 (`law.rs` step 9, water-math §23): `|Q| <= 0.7 Δx A`, 84
m/s. Under 16 the count rises with the speed. A flat harness never shows the
spikes, so the test is the law's: a face one voxel deep under a 16 m head and
a fast flux stays under the cap at any substep count.

## Rest and settling

Moving water comes to rest through one set of rules:

1. **The reach rule** (`column/rest.rs`): water no deeper than `DEEP` (4
   voxels) with no lower ground within `rest_reach` voxels per voxel of depth
   passes nothing out of its sides. It is the one per-span rest test.
2. **The quiet clock** (`column/step_end.rs`) is built on it: a span is still
   over a step when its level stays within a film of where its still time
   began and its faces give nothing, either because the reach rule rests it
   or because no face runs faster than 25 mm/s (`rest::moving`; water too slow
   to see). It counts still steps; at `snap_quiet_ms`
   (`FluidParams::quiet_steps`) the span is quiet.
3. **Every consumer reads that clock or the marks under it**: the snap (quiet
   groups become bodies; leaves resting open sheets to the bake), the
   resting-tile freeze (the marks), the group bake (every wet span quiet and
   no momentum on its faces) and the frozen boundary (non-quiet water beside
   a bake thaws it).
4. **The last film** over a sill stays, at a body's outlet and at a column
   face over a drop: water's outflow ends.
5. **Hand-offs**: quiet groups snap into bodies (closed basins), sheets
   gather into voxels, resting open sheets freeze in place; a body wakes back
   into columns a bounded part a tick (`WAKE_PER_TICK`).

The snap's own band and speed are the film (1/8 voxel) and a constant next to
the reach rule's rest speed; neither is a per-fluid setting. A group bake
freezes at a check when its spans are quiet and no face carries momentum; the
checks keep only each touched body's volume (a body gaining more than a voxel
between checks is busy).

### Terraces coming to rest: the last film over a lip

When stepped pools feed one another over lips, weir outflow decays
asymptotically with head and would trickle for minutes without settling: each
pool drains over its lip at a weir's rate, which falls with the head and never
ends, so a few hundredths of a voxel over every lip keep running, the spans by
the lips never meet the snap's band and speed, and the class planner steps
the tiles under the bodies standing over their lips.

A column face over a drop keeps the last film as a body's outlet does
(water-math §36): water less than a film (1/8 voxel) over the sill of a drop,
flowing slower than the rest speed (250 mm/s), does not run off it, and the
planner counts that face, and a body link holding its film, at rest. A running
brink pours on (`water_runs_off_a_ledge_forward_on_and_off_the_grid`). The
headless terrace case (`core/terrace_tests.rs`: pools on steps behind
2-voxel lips, over a lake) comes to rest with no work after rest.

## Read next

- [water-math.md](water-math.md): every formula, bound, constant and test
  for this page.
- [simulation.md](simulation.md): ticks, substep pacing, the water record.
- [objects-physics.md](objects-physics.md): `FlowSampler`, buoyancy, moving
  boundaries.
- [lighting.md](lighting.md): optics, spray, waves.
- [traversal.md](traversal.md): the moving water's voxel walk.
- [audio.md](audio.md): the water's sound hooks.
- [destruction.md](destruction.md): blasts and craters.
- [README.md](README.md): index of all system pages.
