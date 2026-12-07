# Heat and reactions

A sparse heat field and a data-driven reaction table in the `lithium-sim`
crate: temperature lives only in level 0 bricks near something hot (a
torch, a fire, lava a write disturbed), each heat source reaches a
**sphere** of voxels around it, and the content pack's `reactions.toml`
says what happens when materials meet or get hot or cold: water on lava
makes obsidian and steam, and generated snow and ice melt inside
a torch's, a fire's or lava's reach.

The field is **sparse per brick** (16 bytes per hot brick; bricks exist
only near a heat source, so a cold world pays nothing), which avoids a
per-voxel temperature field.

The maths and constants are on [heat-math.md](heat-math.md). Code:
`crates/lithium-sim/src/heat/` (`mod.rs` the field, its step, ambient
and counters; `reach.rs` the spheres the rules feel, their wakes and
`HeatRead`; `settings.rs` the `[heat]` table and the source table),
`crates/lithium-sim/src/rules/reactions.rs` (the rows and the rule),
`crates/lithium-core/src/save/sim.rs` (the save section), data
`crates/lithium-content/pack/reactions.toml` (the example pack's file is
empty: no heat field).

## Contents

1. [What the player sees](#1-what-the-player-sees)
2. [Where it sits](#2-where-it-sits)
3. [The field](#3-the-field)
4. [Sources and the fixed point](#4-sources-and-the-fixed-point)
   - [4a. Reach: a sphere per source](#4a-reach-a-sphere-per-source)
5. [The step: diffusion, loss, sleep](#5-the-step-diffusion-loss-sleep)
6. [Reactions](#6-reactions)
7. [Budget and cost](#7-budget-and-cost)
8. [Saves, hashes, replays](#8-saves-hashes-replays)
9. [Configuring and extending](#9-configuring-and-extending)
10. [Rejected designs](#10-rejected-designs)
11. [Tests](#11-tests)

## 1. What the player sees

- A torch beside the generator's snow melts it voxel by voxel in a ball
  half a metre round the flame (`reach_voxels` 8), a fire's embers
  within half a metre of each burning brick, lava within 0.75 m; ice in
  that reach turns to water, which flows. The melted hollow is round,
  not a stack of cubes.
- With a row that freezes water and an `ambient_c` below freezing:
  poured or dug water skins over with ice in about ten seconds a voxel
  (the top layer only: a voxel under ice is not open to the air).
- Water touching lava: the lava it touches becomes obsidian at once and
  a puff of steam rises; the water stays.
- A world nobody touched shows none of this: generated snow, lakes and
  lava stay exactly as generated, and cost nothing.

## 2. Where it sits

```
journal (writes since the last tick)
   │
   ▼
Simulation::run_tick
  1 prepare: touches, and beside them on the pool
  1h heat:   recount sources in touched bricks, step due hot bricks,
             spread, sleep; list the source bricks' spheres and the
             sim bricks in them a hot row could act in
  1  then:   thaws, due entries, the heat's bricks woken
  1w work list (awake bricks, now including the ones heat woke)
  2 compute: rules on the pool; the `reactions` rule reads the field
             through SimView (the temperature each voxel feels)
  3 apply:   writes, water, commands; reaction steam goes to
             the observer (presentation)
  4 hash:    H_t; the heat digest folds into World::sim_hash
```

The field is part of `Simulation` (`heat::HeatField`), stepped inside
the tick at a fixed point (beside the touches, which it shares nothing
with), so the authority and a replay run it at
the same point. Rules never write it; it reads the world and the
journal. The `reactions` rule is an ordinary registered rule (id 50)
that reads the field.

## 3. The field

| What | Where | Holds |
|---|---|---|
| `HeatField` | `heat/mod.rs` | `BTreeMap<u64, HeatCell>` keyed by the packed level 0 brick coordinate in (z, y, x) order (deterministic key order everywhere), the settings, the source table, scratch |
| `HeatCell` | `heat/mod.rs` | 16 bytes: temperature (i32, milli-degrees Celsius), the tick of its last step (u32), its wake threshold (i32, m°C), its source weight (u16, per mille), its hottest source (u8), flags (u8) |
| `HeatSettings` | `heat/settings.rs` | the pack's `[heat]` table: step period, conduction, loss, drive, spawn, sleep, ambient, budgets, the `[[heat.source]]` rows |

Memory: 24 bytes of key and value per hot brick, under 48 with the
B-tree's node overhead (asserted by `memory_per_hot_brick`,
[heat-math §6](heat-math.md#6-memory-and-cost)). A world with no hot
brick holds an empty map.

**Ambient.** A brick with no entry is at the ambient temperature,
`[heat] ambient_c`; every hot brick relaxes towards it.

## 4. Sources and the fixed point

A source is a material with a `[[heat.source]]` row: a temperature it
drives its brick towards and the voxel count at which the drive is full
(default pack: lava 1100 °C, embers 700 and 400 °C, the torch's flame
600 and 900 °C). A brick's weight is the sum of its source voxels over
their full counts, capped at 1; its drive temperature is its hottest
source's.

**Sources wake only through the journal** (like fire):
sources are counted in the bricks the change journal touched since the
last tick and, for writes that are not the water's, in their six face
neighbours. A brick that gets a source this way enters the field. So:

- a placed torch, a fire's embers, lava a command or a fluid wrote are
  sources at once;
- a dig beside generated lava counts the lava in the dug brick and its
  face neighbours, and that lava heats its surroundings from then on;
- generated lava nobody wrote next to stays passive: a lava sea in an
  untouched world costs nothing, and a dug-open lava floor heats only
  around the dig, not the whole sea;
- a brick the field reached by spreading (below) does not count its
  sources: the field grows around what a write disturbed, not along a
  lava lake's whole surface.

A fresh generated world has **no hot brick** (a fixed point): no
write, no source, no entry. `fresh_world_has_no_hot_bricks` checks this
at the spawn and at the nearest generated lava, with every brick awake,
for 10 000 ticks.

## 4a. Reach: a sphere per source

The cells hold one temperature per brick (8 voxels, half a metre): too
coarse for what a player sees, and a brick-shaped melt is a cube. So
what the rules feel is worked out per voxel ([heat-math §4](heat-math.md#4-reach-the-sphere)):

- every brick holding a source radiates from the **centroid of its
  source voxels** (kept per source cell, in sixteenths of a voxel);
- over a **ball** of its hottest source's `reach_voxels` (pack data: the
  default pack's torch flame core 8 voxels, lava 12; default 8, at most
  24);
- a voxel inside feels its source brick's excess over the ambient,
  falling smoothly as $(1 - d^2/R^2)^2$ to nothing at the edge, in
  integers; several sources: the hottest and the coldest count;
- outside every ball a voxel is at the ambient, whatever its brick's
  cell holds. The halo cells of §5 still make a source brick warm up
  and cool down realistically, but no longer decide where heat
  reaches.

A source colder than the ambient (a `[[heat.source]]` row below
`ambient_c`; the default pack has none) cools its ball the same way, so a
`below_c` row can act inside it. The radiants are listed in key order
each tick; a rule reads them through `SimView::temperature_at`, which
finds the few that can reach its brick once per brick.

## 5. The step: diffusion, loss, sleep

Each hot brick steps every `every_ticks` (5 ticks, 0.25 s): its
temperature moves towards its six face neighbours' (a neighbour with no
entry counts at its ambient), towards its own ambient (loss), and, if it
holds sources, towards its drive temperature. The coefficients satisfy
a stability bound (checked when the pack loads), so a step is a convex
combination: no overshoot, no oscillation, nothing hotter than its
hottest source ([heat-math §2](heat-math.md#2-the-step)). All due bricks
of a tick read the temperatures from before the tick's step (Jacobi),
in key order, so the result never depends on order or threads.

- **Spread.** A hot brick warms a face neighbour with no entry by its
  conduction share; when that would raise the neighbour by at least
  `spawn_c` (1 °C) it enters the field at ambient plus the share.
- **Sleep.** A brick with no source within `sleep_c` (0.5 °C) of its
  ambient leaves the field. A torch's halo ends a few bricks out; when
  the torch goes, its halo cools and is gone in seconds.
- **Out of the loaded window.** Bricks whose chunk or a neighbour is
  not loaded do not step and keep their temperature; they resume when
  it loads again (one step at a time: nothing is caught up).
- **Wakes.** Each time a source brick steps, it wakes the simulation
  bricks its ball touches that hold a material a `near_heat` row could
  change at the heat there (a cell's wake threshold, else the brick's
  material summary), so the `reactions` rule runs there (§6). Bricks
  outside every ball are not woken: nothing there can react.

## 6. Reactions

`reactions.toml` lists `[[reaction]]` rows; one rule, `reactions` (id
50, periodic every `[reactions] every_ticks`), evaluates them on the
awake bricks in key order, writing through the change sink like any
rule. A row:

| Field | Meaning |
|---|---|
| `name` | stable name, unique; errors name the row |
| `a` | the material that reacts (the voxel the rule runs on) |
| `b` | optional contact: a face neighbour of this material (first in the order +x, -x, +y, -y, +z, -z) |
| `a_becomes`, `b_becomes` | product materials, or `"keep"` (default for `b_becomes`) |
| `above_c`, `below_c` | optional temperature condition on the voxel `a`: what it feels from the sources' balls (§4a), else the ambient |
| `near_heat` | the row needs the voxel inside a source's ball (its reach) |
| `open_above` | the voxel above `a` is air (a surface) |
| `chance_per_tick` | parts per 65 536 per tick (default 65 536, at once) |
| `priority` | lower first; the first row of `a` whose conditions hold and whose draw passes acts |
| `emit` | presentation: `"steam"` puffs (the particle system; never saved or hashed) |

**The fixed point**: a row without `near_heat` acts
only on **disturbed** voxels (a command, rule or fluid changed them or a
neighbour; a still water body redrawing its top layer at a new level
does not disturb, `ChangeSource::WaterLevel`); a `near_heat` row
only inside the ball of a source a write woke. A generated
world has neither, so generated lava next to generated water, generated
cold lakes and generated snow by generated lava never react, even with
their bricks awake. The rule declares `FixedPoint::DisturbedOrHeat`.

**Water.** A reaction never writes a moving water voxel (air or water
the water's columns or streams hold; asked once a row could act). A
solid voxel never holds it, though a stream's drawn sheet may cross one:
ice under a falling stream melts all the same. Ice that melts is
written as a water voxel through the change sink like any rule write;
the water core takes it in from the journal and the tick books it
(`WaterSim::book_rule_write`). A brick runs the rule only for the
materials whose rows its heat, temperature and disturbed bits allow
(`Rule::brick_triggers`): warm water a body wrote back costs a lookup
per brick. Water a reaction removes or creates is booked in the water
ledger (`Ledger::reactions`), so the water's balance stays exact.

Rows (the default pack's `crates/lithium-content/pack/reactions.toml`
has the two melt rows and `lava_quenched`;
`crates/lithium-sim/tests/data/reactions.toml` has all four):

| Row | What |
|---|---|
| `snow_melts_near_heat` | snow inside a source's ball, above 0 °C, becomes air, about 2 s a voxel |
| `ice_melts_near_heat` | ice inside a source's ball, above 0 °C, becomes water, about 4 s a voxel |
| `water_freezes` | disturbed still water with air above, below 0 °C, becomes ice, about 10 s a voxel (the surface layer; the tests' file only) |
| `lava_quenched` | lava touching water becomes obsidian at once, steam rises, the water stays |

With the 15 °C ambient every voxel of a ball is above 0 °C, so the melt
reaches exactly `reach_voxels`; a row with a higher `above_c` (a pack's
"wood chars above 300 °C") acts only nearer the source, where the
falloff is still hot enough.

## 7. Budget and cost

At most `bricks_per_tick` (2048) hot bricks step per tick, in key order;
the rest stay due and step first next tick (carry-over, like a thaw's cap on
entries due at once). At most `max_bricks` (65 536) exist; past it a new
source or spread is refused and counted (`HeatStats::refused`). A world
without hot bricks pays one empty-map check per tick. The spheres (§4a)
cost one pass over the cells a tick to list the source bricks (32 bytes
each, plus a cached centroid), up to 27 brick tests per source each
time it steps for the wakes (343 at the 24-voxel cap; none without a
`near_heat` row), and for a reacting brick a few binary searches once,
then one distance per source in range per voxel. Details:
[heat-math §6](heat-math.md#6-memory-and-cost).

## 8. Saves, hashes, replays

The field is saved whole in the simulation header after the water
record: every cell in key order. The state hash folds in a digest of the
cells (integers, so exact; an order-free sum kept as cells change) when
the field is not empty, so an empty field leaves `World::sim_hash`
unchanged. Everything the step reads is the tick, the journal and the
world, so a replay and a load reproduce it bit for bit (tests).

## 9. Configuring and extending

- The pack's `reactions.toml`: `[heat]` (the field's constants and
  sources), `[reactions]` (the rule's period) and the `[[reaction]]`
  rows. Absent: no field, no rule. Details and an example:
  [extending.md](extending.md#reactions-and-heat).
- `[[heat.source]] reach_voxels`: how far a source's heat reaches (the
  ball's radius, 1-24 voxels, default 8).
- `Simulation::temperature_at(voxel)` (what a voxel feels and whether a
  ball holds it), `Simulation::heat_at(brick)` (a brick cell's store)
  and `Simulation::heat_stats()`: what a game's own systems read (a
  character's heat damage, a furnace). Rules read
  `SimView::temperature_at` and `SimView::brick_temperatures`.

## 10. Rejected designs

| Rejected | Why |
|---|---|
| A per-voxel temperature field | 4096 times the cells; prohibitive CPU cost |
| Sources counted in every brick the field reaches | A dig by a lava sea would wake the whole sea's surface; sources wake only next to writes |
| A float field | Integer milli-degrees keep every machine and replay bit-identical |
| Rows reading the brick's cell directly | A brick is half a metre: snow melted in cubes, and with the 15 °C ambient every brick of a torch's halo counted as warm; spherical per-voxel reach gives round melt hollows |
| Halo cells radiating too | Their balls sit on the brick grid along the field's face-to-face halo, so the reach would be a lumpy diamond again; only source bricks radiate |
| A per-voxel scan for source voxels within the reach | Thousands of reads a voxel at the 24-voxel cap; the per-brick centroid gives the same ball for a torch and a close one for a brick full of embers |
| A neighbour with no entry treated as a uniform source's temperature | Pins hot entries along every untouched lava surface |
| Reactions as a pass of their own outside the rule registry | The registry already gives key order, the sink, the probe and sleep; one rule with a per-brick gate costs nothing where no row can act |

## 11. Tests

`crates/lithium-sim/tests/heat.rs`: `fresh_world_has_no_hot_bricks`
(the spawn and the nearest generated lava, every brick awake, 10 000
ticks: no cell, world unchanged), `torch_halo_is_small_and_sleeps` (the
halo stays within six bricks of the torch, falls off with height, and is
gone after the torch is removed), `lava_dig_heats_only_near_the_dig` (a
shaft into a painted lava sea heats only around the shaft),
`heat_is_thread_count_independent`, `heat_save_continues_exactly` (save
at tick 150, load into a fresh world and simulation: equal state hashes
every tick); `heat_memory.rs` `memory_per_hot_brick` (under 48 bytes).
`crates/lithium-sim/tests/reactions.rs`: `rows_validate_and_name_the_row`,
`snow_melts_by_a_torch` (snow near a placed torch melts, snow far away
stays), `snow_melts_in_a_sphere_round_a_heat_source` (one source voxel
in a snow block: exactly the voxels closer than 8 melt, 7 on an axis and
(4, 4, 4) do, 8 and (5, 5, 5) do not), `ice_melts_to_water_inside_the_reach`
(every ice voxel inside melts, the one under the melt's own stream too;
the ice outside stays, the water balances against `Ledger::reactions`),
`water_freezes_in_the_cold_but_not_generated_lakes`,
`a_cold_lake_raised_by_a_pour_freezes_only_near_it`,
`lava_and_water_make_obsidian_once_disturbed` (painted contact stays with
every brick awake; a splash disturbs it: obsidian and steam puffs),
`generated_terrain_does_not_react`, `reactions_thread_count_independent`;
unit tests in `rules/reactions.rs` (the Q32 compounding), `heat/tests.rs`
and `heat/mod.rs` (keys, rounding) and `heat/reach.rs` (the ball against
a cube on an axis and a diagonal, the falloff, a cold source, brick
bounds, centroids).

## Read next

- [heat-math.md](heat-math.md): the step, its stability, the constants.
- [simulation.md](simulation.md): the tick the field runs in.
- [fluids.md](fluids.md): lava, whose flow and cooling are tick rules; its moved lava is a heat source here.
- [extending.md](extending.md#reactions-and-heat): writing rows and sources.
