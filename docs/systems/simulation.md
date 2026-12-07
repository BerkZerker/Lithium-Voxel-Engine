# Simulation (world ticks)

Sparse, deterministic world ticks in the `lithium-sim` crate: fire spread
and burn-out, grass regrowth (carpet and cut blades), flowing and cooling
lava, and heat-driven reactions. The simulation runs in the loaded level 0
window (§8). Generated trees burn and shed unsupported foliage when cut
("Foliage falls" in §9).

The built-in rule set covers fire, grass regrowth
(both ground carpet and cut blades), lava flow and cooling
([fluids.md](fluids.md)), and heat-driven material reactions including snow
and ice melt around heat sources ([heat.md](heat.md)); [§9](#9-the-first-rules)
lists every built-in rule. Water ([water.md](water.md)) runs as its own
system, `WaterSim`: bodies, columns and fall streams whose step runs on the
engine's work pool between ticks (the `Water` class) and whose world
write-back runs in the tick (see §5).

The maths, constants and tests are on
[simulation-math.md](simulation-math.md). Code:
`crates/lithium-sim/src/` (`lib.rs` the driver, `water_api.rs` its
water API, `state.rs` and `state/freeze.rs` (freeze and thaw),
`tick.rs`, `exec.rs`, `rule.rs` and `rule/registry.rs`, `rules/`, `wheel.rs`, `growth.rs`,
`view.rs`, `mask.rs`, `rng.rs`), with the plain-data parts
in core (`journal.rs`, `packed.rs` `SimRecord`, `save/sim.rs`, `session.rs` `TickSystem`) and the app driver in
`crates/lithium-app/src/sim.rs`.

## Contents

1. [Where it sits](#1-where-it-sits)
2. [Principles](#2-principles)
3. [Data structures](#3-data-structures)
4. [Rules and the rule registry](#4-rules-and-the-rule-registry)
5. [Execution modes and the order of a tick](#5-execution-modes-and-the-order-of-a-tick)
6. [Threading](#6-threading)
7. [Time and slow-down](#7-time-and-slow-down)
8. [Where it runs: the loaded window](#8-where-it-runs-the-loaded-window)
9. [The first rules](#9-the-first-rules)
10. [How results reach the world and the screen](#10-how-results-reach-the-world-and-the-screen)
11. [Undo and the command log](#11-undo-and-the-command-log)
12. [Saves, eviction and freezing](#12-saves-eviction-and-freezing)
13. [Configuring and extending the simulation](#13-configuring-and-extending-the-simulation)
14. [Rejected designs](#14-rejected-designs)
15. [Tests](#15-tests)

## 1. Where it sits

The CPU `World` (`crates/lithium-core/src/world.rs`) is the source of
truth; the GPU mirror re-uploads what `DirtyTracker` marks. The simulation
is one more writer of that world, next to the player's brushes, object
cuts and stamps, and the destruction system. It reads the world through a
read-only view, decides what changes, and the main thread writes the
changes with the same brick writes and coarse-level propagation edits use.

```
 player input ──► Command ─┐
 destruction ───► Command ─┼─► World::apply_command ──► store_brick ──► bricks, edited set, dirty set
 physics ───────► Command ─┘                               │
                                                           ▼
                                         World::changes (level 0 change journal)
                                                           │ read at the next tick
 Simulation::tick ◄─ SimView (read only) ◄─────────────────┘
      │ writes (one edit_brick per brick), Settle and CheckLoad consequences
      └──────────────────────────────────► store_brick (journal source: Simulation)
```

How the simulation learns what changed: **every** level 0 content change
goes through `World::store_brick`, so core keeps a **change journal**
(`World::changes`, `crates/lithium-core/src/journal.rs`) of brick writes
with the changed-voxel mask, the clock step and who wrote it (a command or
the simulation). Recording is off until a simulation enables it, so a
world without one pays nothing. The simulation drains the journal at the
start of each tick; nothing in the edit, destruction, undo or stamp code
calls it.

Crate boundaries: `lithium-sim` depends on
`lithium-core` and `lithium-gen`; core knows only plain data
(`SimRecord`, the journal) and one trait, the session's `TickSystem`. The app
never reaches into rules; it installs a `Simulation`, anchors it, and saves
what `Simulation::save_data` returns (which settles the water first so a
save holds no water step in flight).

In a window (`crates/lithium-app/src/app/mod.rs`, `App::frame`, and the
simulation thread, `crates/lithium-core/src/session/host.rs`):

```
the frame                                  the simulation thread
---------                                  ---------------------
acquire the swapchain image                sleep until a step is due
host.take(world, session)  <- the shelf -> take world and session
streamer.update(&mut world, camera)        session.update_while(&mut world, dt):
commands, picks, sound                       per step: commands due,
renderer.render_frame(&mut world, ...)       sim.tick at a tick step
the GUI's actions                              (journal -> work -> compute -> apply),
host.lend(world, session)  -> the shelf <-   the water's per-step work,
present                                      the players, physics, the clock,
                                             proposals
                                           publish the beat, put them back
```

The simulation runs **inside the session's step loop** as a `TickSystem`
(`crates/lithium-core/src/session.rs`), so the authority and a replay run
it at exactly the same point relative to commands and physics. A step
always runs in place on the thread that holds the world. In a
window that is the simulation thread, which steps the world by its own
clock between the frames' work on it ([§6](#6-threading)); offscreen
runs, `--simulate`, replays and tests step it themselves, between
streaming and the upload. Both give the same step hashes.

A placing edit fills (a solid into air, ground cover and liquid, a
liquid into air only) and carries that mode in the recording
([editing.md](editing.md#brushes)). Rules that write voxels on purpose
through the edit command ask for a replace.

## 2. Principles

Every rule, including rules a game registers, keeps these invariants:

1. **Generated terrain is a fixed point of every rule.** A world nobody
   touched never changes, so it stays "unedited": saves stay small,
   coarse levels keep the generator's own bricks, and clients can
   regenerate it. Only bricks a command disturbed, or a rule reacting to
   one, are awake; the active set starts empty. Each rule states why it
   holds this (`Rule::fixed_point`), and a test checks it on generated
   regions ([§15](#15-tests)).
2. **Integer tick time.** One clock for the engine, `WorldClock { step }`
   at 120 steps per second; a simulation tick starts every `120 / tps`
   steps (6 at the default 20 ticks per second). Wall-clock time only
   decides how many steps run this frame, never what a step does.
3. **Hashed randomness.** Every random choice is a pure hash of world
   seed, tick, voxel, rule and draw index (`rng.rs`). There is no
   generator state whose call count could drift.
4. **Integer maths inside rules.** Probabilities are 32-bit thresholds,
   fire hazards are Q16. No `exp`, `ln`, `sin` or `powi` at run time.
5. **Thread-count independence.** Workers only read; the main thread
   applies their outputs in work order. One thread and eight give the
   same bytes (tested).

## 3. Data structures

All keyed by global coordinates, never pool indices
([networking-readiness.md](networking-readiness.md)).

| Structure | Where | What it holds |
|---|---|---|
| `WorldClock` | core `clock.rs` | `step: u64` at 120 Hz; the simulation's tick is `step / steps_per_tick` |
| Change journal | core `journal.rs` | per level 0 brick write: global brick, 512-bit changed mask, the changed voxels that held water before it (`water_before`), clock step, source (command, simulation or water); drained each tick |
| `SimState` | `state.rs` | config, the active set, the timing wheel, the rule registry, anchors, the running hash `H_t`, a digest of the frozen records' entries |
| `ActiveChunk` | `state.rs` | per level 0 chunk being simulated: 512-bit **awake** mask (bit `x + y*8 + z*64`, the occupancy layout), per-brick **quiet** counters, the **tickable index** (per brick, which rule classes its materials have: random, periodic; recomputed when a brick changes), per-brick **disturbed** masks, the count of its wheel entries, attribute pages, the command writes it held while frozen (until the next prepare hands them to the on-place rules); in a `BTreeMap` keyed by (z, y, x) |
| Disturbed mask | in `ActiveChunk` | 512 bits per brick: voxels a command or rule changed, and their 26 neighbours; what confines grass regrowth to the scar it heals |
| `TimerWheel` | `wheel.rs` | scheduled ticks `Scheduled { due, prio, voxel, rule, payload }` in 256 slots by due tick plus an ordered overflow map; a tick's due entries come out sorted by `(prio, voxel z, y, x, rule, payload)` |
| `SimRecord` | core `packed.rs` | per frozen chunk: the tick it froze, awake mask, quiet counters of awake bricks, disturbed masks, the voxels commands wrote that no on-place rule has seen (e.g., a command into a chunk within one chunk of the window edge; the rules run at its thaw, as at the thaw tick's first step), scheduled entries with relative delays, attribute pages; plain data core stores and saves without knowing the rules |
| `Scratch` | `tick.rs` | per-tick buffers (touches, due entries, work list, outputs, writes, commands), kept between ticks so a tick allocates nothing once they have grown |

A brick goes back to sleep after `sleep_after` = 40 quiet ticks (2 s), but
only after a **probe**: every random and periodic rule is evaluated on the
brick with every random draw passing, and the brick sleeps only if none
would act. Scheduled entries do not keep a brick awake (they run whether
or not it is awake); a chunk leaves the active set when it has no awake
brick, no entry, no disturbed mask and no attribute page.

The scheduled-tick **payload** (16 bits) carries what a voxel was before
it changed. A burning voxel is plain `EMBER`; its burn-out entry's payload
says it was `LEAVES`, so the burn-out knows to leave air. Fire needs no
per-voxel attribute pages.

## 4. Rules and the rule registry

A rule is registered per material as an active-block modifier:
which materials it runs on, how it is triggered, and a pull-form function
that decides a voxel's fate from a read-only view (`rule.rs`).

```rust
pub trait Rule: Send + Sync {
    fn id(&self) -> RuleId;               // stable u16, persisted (saves map by name)
    fn name(&self) -> &str;               // stable name, written to saves
    fn triggers(&self) -> MaterialSet;    // 256-bit set of materials it runs on
    fn mode(&self) -> RuleMode;
    fn fixed_point(&self) -> FixedPoint;  // Triggered, NeedsForeign(set), NeedsDisturbed
    fn tick(&self, view: &SimView, v: IVec3, cause: Cause, rng: SimRng,
            out: &mut ChangeSink) -> Activity;
    fn catch_up(..) -> Activity { .. }    // default: one step with P = 1 - (1 - q p)^n
}

pub enum RuleMode {
    Random { threshold: u64 },                              // sampled draws, pass below threshold
    Periodic { every: u16, near: MaterialSet, reach: u8 },  // staggered, near-filtered
    Scheduled,                                              // only through wheel entries
    OnNeighbourChange { delay: u16 },                       // a face neighbour changed
    OnPlace,                                                // a command wrote the material
}
```

The registry provides five modes: `Random`, `Periodic` (fire is a
neighbour filter, run on a stagger), `Scheduled`, `OnNeighbourChange`, and
`OnPlace` (embers react to commands). `Cause` tells the rule why it runs (`Random`, `Periodic`,
`Scheduled { payload }`, `Placed { tick }`, `Probe`). Any rule also runs
when a wheel entry addressed to it falls due, whatever its mode. `SimView`
gives the level 0 world at the start of the tick (`get`, foliage and
openness tests, the brick's disturbed bits, and a `Window` of unchecked
reads around the voxel for periodic rules). `ChangeSink` collects voxel
writes, scheduled entries, wakes and commands.

`RuleRegistry` keeps rules sorted by id and indexes them per material, so
a voxel's rules are one lookup; registration fails on a duplicate id or
name, a rule that triggers on air, or bad periodic parameters. Rule ids
0-999 are the engine's (`rules::BUILTIN_RULES`), 1000 and up a game's.
`RuleRegistry::version()` is a hash of the `(id, name)` table, written to
saves. The built-in rules know their materials only by **role**: the
pack's `rules.toml` `[roles]` table (`rules::RuleRoles`: `ember`,
`ember_dying`, `ash`, `charcoal`, `grass`, `dirt`) names the material of each, and
the rules resolve the names in the world's registry
(`rules::Palette::resolve`), so a content pack may name and number its
materials as it likes; a rule whose role names a material the pack
lacks fails with `RuleError::MissingMaterial` (the rule and the material
named). Per-material fire numbers are the pack's `[[fuel]]` rows
(`rules::FuelRow`: material, ignition chance per million, burn ticks,
product; resolved into `rules::Flammability`), so a game retunes fire
without writing a rule; the registry keeps the resolved ember and fuel
(`RuleRegistry::ignition`) for whatever else sets fires (a game's). Writing a rule:
[extending.md](extending.md).

## 5. Execution modes and the order of a tick

Two ways work runs:

1. **Pull on a snapshot (default).** Workers read the world as it was at
   the start of the tick; each rule writes its own voxel (rules may write
   others, such as a blade above a grass voxel; a later write in work
   order wins). No locks, any thread count, any completion order.
   Water does not register a rule: `WaterSim` keeps its own state and
   runs its steps on the pool with private scratches gathered in key
   order, so its results do not depend on the thread count
   ([water.md](water.md)).
2. **Serial commands.** Multi-voxel outcomes (the burn-out's
   `Command::Settle`) are applied one at a time on the main
   thread through `World::apply_consequence` (the command path without
   logging), sorted by `(origin voxel z, y, x, rule)`; a tick's settles
   are merged into one, applied last. After it, rule
   writes that took support from near placed pieces
   issue `Command::CheckLoad` per cluster of storage bricks
   (`load.rs`, [destruction.md](destruction.md#structural-load-per-piece)).
   A write that changes a voxel's material also rewrites its structure
   byte in the store (only built is kept; [world-model.md](world-model.md)).

One tick (`tick.rs`, `Simulation::run_tick`), run whole as one unit on the
work pool's front tier (`Priority::Rules`; its serial stages on one pool
thread, so the parallel ones start without waking a pool thread each;
"main thread" below means that one serial thread): inline in the
world's flight in windowed play, else as a job the calling thread waits
for:

1. **Prepare** (main thread): drain the journal into per-brick *touches*
   (wake the brick and the neighbour bricks a change spills into, mark the
   changed voxels and their 26 neighbours disturbed, record the
   face-neighbour mask for on-neighbour-change rules and the command
   writes for on-place rules; a brick's touches merge into one as they
   come, through a lookup-only index, and only the distinct bricks are
   sorted. The written bricks' own touches go first,
   then their spills, and a spill into a touch already full in both
   masks is skipped before it is computed; a journal whose bricks fill
   their box — an edit's or a body's write-back — indexes a dense grid over
   the box padded by one brick, a scattered one a hash map), and beside them on
   the pool, with a heat field ([heat.md](heat.md)), its
   tick: sources counted where the journal wrote, the due hot bricks'
   step, and the bricks a near-heat reaction row could act in (both read
   only the journal and the world); freeze active chunks whose neighbourhood
   unloaded, thaw frozen ones whose neighbourhood is loaded again (§8); drain the wheel's
   due entries; wake the heat's bricks; build the work list: per active chunk in key order, its awake bricks
   and bricks with due entries, in brick order.
2. **Compute** (simulation pool): per work brick, in this order: due
   entries, on-place rules (each voxel once, with its last write's tick),
   on-neighbour-change scheduling, random draws, periodic rules whose
   stagger hits, and the sleep probe. A
   periodic rule runs (and the probe tries it) only in a brick holding
   one of the materials it may act on there (`Rule::brick_triggers`,
   by default its triggers where `Rule::brick_gate` passes; the
   reactions narrow them to the rows the brick's heat, temperature and
   disturbed bits allow): a brick of nothing else copies no
   neighbourhood and makes no per-voxel call. The outputs are those of
   the full run, since an excluded material's voxels would have done
   nothing.
3. **Apply** (main thread, work order): pull writes grouped per brick
   (each brick read, noted for the load and foliage checks if its writes
   take support or wood away, rewritten and diffed on the pool, then
   stored in key order with its materials, `World::store_edited_brick`),
   then the **water** (`WaterSim::tick`: the substeps of the span still
   missing, settling, the write-back through `ChangeSource::Water`, wakes
   from the tick's journal entries that are not its own, objects and
   blasts, basins, foam, the walls for the next span), one
   `propagate_changed` for all of them (the water's coarse rebuilds are
   throttled), new schedules, then the serial commands, the load checks,
   fixture pops and presentation (the world's) beside, on the pool, the
   sleep bookkeeping, the tickable index and the rules' wakes (the
   state's). After the water and before the propagation: **falling
   foliage** (`World::step_foliage`: on a check's tick the
   foliage checks queued since the last check, then each falling crown's
   share of voxels; see "Foliage
   falls" in §9), then the **wear fades** due by the tick's step
   (`World::step_wear`: each worn voxel past its fade loses a wear
   stage; [destruction.md "Hits to break"](destruction.md#hits-to-break)).
   After the settle and the load checks, the bricks whose
   rule writes took wood away queue their foliage checks
   for the next tick.
4. **Hash**: `H_t` over the voxels written this tick, the water's
   included, with the water's digest (the core's bodies, columns and
   streams, the absorbed-water budget)
   folded into `World::sim_hash`
   ([simulation-math.md §15](simulation-math.md#15-determinism-argument-and-state-hashes)).

External commands are applied before the tick in the same step (a
replay's commands due; the player's between frames), so a tick sees them
through the journal.

**Substep pacing.** `TickSystem::step(&mut World)` runs every
clock step, after the tick when one is due and before physics. The water
runs its substeps for that step there (one per step by default), so
moving water advances at 120 Hz and renders at the frame rate; a tick
first runs any substeps of the span before it that the step hook had not
(a replay, `Session::simulate`), so the result never depends on when
frames ran them. Substeps read only state frozen at the tick (walls,
still-water maps, object bodies).

## 6. Threading

- **The engine's work pool** (`lithium_core::work`, ARCHITECTURE §3.1),
  shared with physics, terrain and every other
  kind of CPU work. The tick runs as a `Rules` unit and the water's step
  between ticks as a `Water` unit. The front tier (the world's
  steps, the tick) has physical cores less two threads by default (at
  least one; e.g., 4 on a 6-core CPU), the back tier (the water's step, terrain) logical
  cores less two below the front's OS priority (`SCHED_IDLE` on Linux);
  `--sim-threads N` sizes both (a machine
  setting: results do not depend on it). Terrain generation runs on
  the other tier, so it does not delay a short tick, and within a tier a
  free worker starts the highest class's unit first.
  `Simulation::new(.., threads)` with `threads` 0 runs on the engine's
  pool, otherwise on a private pool of that size (tests, tools).
- Work items are batches of `GRAIN` = 48 bricks in key order
  (`par_chunks_mut` over a reused output `Vec`, zipped with the work
  list), so the output order is the work order whatever thread finished
  first.
- Each worker keeps a 14^3 neighbourhood copy (`view::Hood`, built only
  when a periodic rule can act in the brick) in a thread-local; nothing in compute allocates once the per-brick sinks
  have grown.
- The world is never written from a worker.
- **One simulation thread** (ARCHITECTURE §4.5). In windowed play a
  dedicated thread (`crates/lithium-core/src/session/host.rs`) steps the
  world, ticks, water steps, players, physics and all. The world and the
  `Simulation` (in the session) are handed between it and the frame, never
  shared: nothing reads the world while a step writes it, so no lock
  around the world and no half-written state. A frame that finds a step
  still running after 4 ms is drawn without the world (ARCHITECTURE §9,
  held frames): the GPU mirror stays as the last frame with the world left
  it, and its actions wait. The tick waits for the water's step on the
  pool before its rules (`work::Task::wait`, which runs a step no worker
  has started on the tick's own thread, so a one-thread pool cannot
  deadlock).
- **The players step with the world**: `EntityStep::step` reads the
  world at its step, on the thread that steps it
  ([characters.md §4](characters.md#4-moving-walk-swim-fly)). The frame
  places the camera from the player's last steps by the thread's beat
  (ARCHITECTURE §4.5).

## 7. Time and slow-down

A tick starts at every clock step that is a multiple of `120 / tps`
(`SimConfig::tps`, `--sim-tps`, default 20). The simulation and physics
share the steps, so they slow down together.

**Never discard simulated time** (`Session::update`): the steps real
time has reached come from the `StepPacer`, at most twelve in one
update, and a started step always finishes. There is no tick budget:
a slow tick slows the world, players included. Steps an update
could not run (a network step limit, or in a window a frame waiting for
the world, `Session::update_while`) go back to the pacer
(`StepPacer::give_back`) and run in the next. Past the pacer's one-second
backlog cap, wall time is dropped and the world runs slower than real
time; no tick is skipped or half run. Offscreen `--destroy wait:S` and the
tests use `Session::simulate`, which runs every step.

**In a window**, the simulation thread runs the steps when they
fall due, whatever the frame rate (maintaining 120 steps per second
independently of render frame rate). A slow
tick, water step or physics step holds the whole world, players and
objects included, while the frames go on; the world catches up
afterwards, and only a world slower than real time for longer than the
one-second backlog runs below real time.

Periodic rules are staggered per brick, `(t + phase(brick)) mod every =
0`, so each brick runs them on a fixed subset of ticks and the per-tick
load is flat by construction.

**Time of day.** The world clock carries the
hour: `WorldClock::day` is a `DayCycle` (an anchor step, the `DayPhase`
at that step, and the steps a day lasts), and `WorldClock::hour()` is
derived from the step with integer arithmetic
([maths §15.1](simulation-math.md#151-the-time-of-day)), so every machine
and replay computes the same hour. A day lasts `day_length_s` seconds of
simulated time (the content pack's `sky.toml` `[time]`, default 1440: 24
real minutes) and a world starts at `start_hour` (default 09:00;
`--time-of-day` overrides both for a session). Only two commands change
it: `CommandKind::SetTime { hour }` and `CommandKind::SetDayLength {
seconds }` (0 stops the clock of the day), each re-anchoring at the
current step so the hour never jumps except when set. They are logged,
recorded and replayed like every command; the cycle is in the state hash,
in saves and in recordings (the start's cycle). The
hour slows down with the rest of the world when the world falls
behind, since it follows steps, not wall time. Rules may read
`world.clock.hour()` (growth by day, fire visibility); no built-in rule
reads it. The renderer and the sound engine read it every frame and
never write it.

## 8. Where it runs: the loaded window

The simulation runs only in the level 0 chunks the streamer keeps
loaded. There is no hold, no residency and no chunk
made resident on demand: what the window has loaded is what simulates,
and everything else waits where it is.

**The simulation distance.** Level 0's window is
wider than what is drawn: `WorldConfig::sim_margin` chunks on each
horizontal face are loaded like the rest of the window (same streamer,
same generation, same pool), and only the tracers skip them
(`Level::trace_margin`: rays, the beam pre-pass, the light reach, the
light pages and the ray-query structures read the *traced box*, the
window less the margin; the GPU table holds the margin as `UNLOADED`).
Everything in this section applies to the whole window, so the rules,
the water and physics run in the margin exactly as in a drawn window of
that size (test `a_simulation_margin_runs_the_water_like_a_drawn_window`),
and frames are the same with or without it (`raycast::tests_margin`). The machine setting is metres, `ViewSettings::sim_distance_m`
(Settings > Video "simulation distance", applied live by Apply;
`--sim-distance`): the smallest margin whose reach,
`(min(dims.x, dims.z) - 1) / 2 + margin - 1` chunks past the camera's
chunk (`lithium_core::config::sim_reach_chunks`), is at least the
distance. 96 m by default (10 chunks: a 51 x 31 x 51 window), 64 m in
the `low` preset; 56 m or less adds nothing at the default window.
Vertically the window stays the cube's. It is a machine setting but it
changes what the world does, so recordings keep level 0's window as a
`(step, window)` track and a replay changes it at the same steps
([settings.md](settings.md)). The pool grows with the window's columns
(`LevelConfig::worst_bricks`: level 0 budgets 7.0 mixed bricks per brick
column), so a larger margin costs memory in the CPU pool and in the GPU's
brick buffer, which mirrors the pool by index; generation at start and
streaming per crossed chunk grow with it. It adds no GPU pass time.

- **The rules** (fire, grass, reactions, the heat
  field) run in a chunk whose 26 neighbours are loaded too
  (`state::region_loaded`, `SimState::in_region`: rules read up to 3
  voxels across a face and blades write up to 13 above). The outermost
  ring of the window's chunks never qualifies, nor does a chunk next to
  one the streamer has not brought yet. `state::loaded` (the chunk is
  loaded, `World::level0_resident`) is what the water core and the
  rules' reads test: a chunk that is not loaded reads as a wall. In a
  replay "loaded" is what the recording's load track says the original
  run had (`crates/lithium-core/src/residency.rs`), so the rules
  run in the same chunks however far the replay's streaming got.
- **The water** runs in the chunks of the window one chunk in from its
  faces (`state::window`, `state::in_window`; the window includes the
  simulation margin): the bodies read and take
  in water there, and moving water that reaches the window's outer ring
  parks while that chunk is still loaded (below). In a world without a
  chunk base (nothing streams: hand-painted test worlds and examples)
  there is no ring; the whole window counts.
- **Physics** follows the same rule: an object whose box is not all on
  loaded chunks is frozen
  ([objects-physics](objects-physics.md#sleeping-stamping-freezing-and-falling-out)).
- **Anchors** (`Simulation::set_anchors(&[Anchor])`: the
  camera in single player, `Scene::note_anchor`; the anchor track in a
  replay) order shared budgets (the
  water's far-wake budget, the bodies' first sight and take-in) nearest
  them first, then in key order.

**A chunk that is not simulated is frozen and its time stands still.**
When a chunk's neighbourhood unloads (the window moved on, or a chunk
next to it is not streamed yet) its rule state becomes a `SimRecord` in
the world's edited store, and it rides with the chunk's stashed delta
when the chunk leaves the window ([§12](#12-saves-eviction-and-freezing)).
Its scheduled entries keep the delays they had when it froze: when the
chunk is loaded again (and its neighbours) it thaws, and each entry runs
that many ticks later; its awake bricks carry on. Nothing is caught up:
a fire outside the window stops where it was and burns on from there
when you come back, grass waits. An entry scheduled into
a frozen chunk (a rule's write reaching across into it) keeps its delay
from the tick it was scheduled. A chunk a command writes while it
cannot simulate but its region is loaded thaws for that one tick, so
its on-place rules (ember burn-outs) schedule before it
freezes again; a change in a chunk whose neighbourhood is not loaded
only wakes and marks bricks in its record.

**Water at the edge parks** (`water/core/park.rs`). Still water is
voxels (the bodies') and resting or baked column tiles: it is not
touched and waits in the chunk's voxels and the core's tiles until the
chunk loads again. Moving water (the columns' wet spans) in a chunk
outside the window's inner chunks is drained into the park store at the
end of the tick, before the next step is prepared: per chunk, the first
entry voxel (the drained span's floor, key order), the fill and the most
fill it took in one tick (its rate). The ledger books it
(`Ledger::parked`), so the mass is exact, the store is hashed and saved.
When that chunk is inside the window again its
water pours back at its entry voxel at its rate a tick (`pour_at`) and
runs on. Walking away slowly parks moving water in the outer ring while
its chunk is still loaded; a jump of more than a chunk in a frame parks
the moving water of chunks already gone, which is the same (the
columns' water is not in the world's voxels). Column tiles built while
a chunk they read was not loaded (they read it as a wall) are built
again once it loads (`Columns::touch_loaded`).

**What this costs in determinism.** Integer ticks, key-ordered
iteration and key-ordered merges are unchanged, and 1 and 12
threads give the same bytes. But what a tick reads depends on what
the streamer has loaded, so two runs agree only when they stream the
same way: a replay streams in around each recorded anchor before it
runs on (`Scene::stream_in`, blocking), which loads the same window.

## 9. The first rules

**What is registered.** The built-in rules are
the nine below: fire (`fire_ignite`, `fire_burn`, `ember_place`),
grass, its carpet (`grass_spread`, `grass_death`) and its blades
(`blade_sprout`, `blade_regrow`), and lava
(`lava_flow`, `lava_cool`; left out in a pack without
lava, so the example pack does not run them). A pack with a
`reactions.toml` adds `reactions` (id 50): in the default pack, its rows
are lava quenched by water and generated snow and ice melting inside a
heat source's sphere, and
its heat field takes fire's embers, lava and torches as sources. Data rules (`[[rule]] kind = "transform"`) are
an engine feature available to content packs. Sand and gravel falling, collapse and
support are not tick rules: the destruction system's settle and the
physics run them ([destruction.md](destruction.md)), and fire's
burn-out reaches them through its `Settle`.

Materials 30-36 (`EMBER`, `EMBER_DYING`, `ASH`, `CHARCOAL`, `SAPLING`,
`SAPLING_1`, `SAPLING_2`) are defined in the packs' `materials.toml`.
Numbers are on the maths page.

| Rule (id) | Triggers | Mode | What it does |
|---|---|---|---|
| `fire_ignite` (1) | fuel (blades, dry grass, flowers, leaves, dark leaves, ground grass, bark, wood, plank, mushrooms, saplings) | Periodic, every 2 ticks, within 2 voxels of a burning voxel; at most `[fire] budget` (32) candidates per brick a run, a share drawn from (brick, tick) whose odds scale by candidates / budget (so spread keeps its pace while work per brick is bounded) | Ignites with a hazard summed over the burning voxels within 2, weighted up when the flame is below (fire climbs) and downwind of the world's quantised prevailing wind (`WindField::prevailing`, read every evaluation). Becomes `EMBER`, schedules dimming and burn-out with the fuel as payload, wakes the bricks within 3 |
| `fire_burn` (2) | `EMBER`, `EMBER_DYING` | Scheduled | Three quarters of the way, `EMBER` becomes `EMBER_DYING`; at the end the fuel's product: foliage to air, ground grass to `ASH`, wood and bark to `CHARCOAL`. A flame burning out over grass scorches it to `ASH`. A burn-out of a fuel that holds things up or is a tree's wood (`Fuel::settles`), or of tree foliage touching something solid that is not foliage or flame (`Fuel::foliage`), issues a `Settle` of its voxel: what it held falls (debris objects, or remnants that fall as particles; [destruction.md](destruction.md#falling-remnants-and-the-burn-out-settle)) |
| `ember_place` (3) | `EMBER` | OnPlace | An ember a command wrote (brush, the ignite item, undo) burns out in about 3 s, leaving air: igniting is placing embers |
| `grass_spread` (10) | `DIRT`, `ASH` | Random, p = 1/20 (`[growth] spread_one_in`) | Disturbed, exposed (air or foliage above) dirt or ash with grass within 2 voxels horizontally (`spread_reach`) and 1 vertically becomes `GRASS`; ash waits while an ember burns in that window (`ash_waits_for_fire`); schedules a blade sprout in 30-90 s (`sprout_min_ticks`, `sprout_span_ticks`); wakes the bricks it now reaches. A 4 m crater greens over in 5-10 minutes |
| `grass_death` (11) | `GRASS` | OnNeighbourChange, 100 ticks (`death_delay_ticks`) | Grass under an opaque voxel becomes dirt |
| `blade_sprout` (12) | `GRASS` | Scheduled | With air above, grows the blade the `GrowthSource` says grows on the column (the generator's blade hash), into air only, so regrowth looks like generated meadow (flower heads included) |
| `blade_regrow` (13) | `GRASS` | OnNeighbourChange, 2400 ticks (`[growth] regrow_min_ticks`) | Grass whose blade was cut, burnt or dug (air above at the check) schedules `blade_sprout` up to `regrow_span_ticks` (3600) later, so a mown meadow grows back blade by blade 2-5 minutes after the cut; nothing where the generator grows no blade |
| `lava_flow` (60) | lava (`[roles] lava`) | Periodic, every `[lava] flow_every_ticks` (1), within 1 voxel of air or fuel; at most `[lava] budget` (128) per brick a step | One world-wide direction per step (down, a side, down, ..., rest): lava falls into air below, or moves along the step's side to the first air voxel over air within `level_reach` (4), sliding over a lava surface; onto ground only where its surface stands more than `rest_depth` (2) above the landing's floor. Conserves lava exactly (one source per target). Lava touching anything that flows waits (the quench reaction). Disturbed lava ignites fuel on its faces through the fire's ember and burn-out ([fluids.md](fluids.md), [fluids-math.md](fluids-math.md)) |
| `lava_cool` (61) | lava | OnPlace, then Scheduled | Placed or moved lava is scheduled `[lava] cool_ticks` (1200) later on a rest step; then lava with a face that is not lava becomes basalt (`[roles] basalt`), lava inside waits once more |
| `reactions` (50) | the `a` materials of the pack's `reactions.toml` rows | Periodic, every `[reactions] every_ticks` (4), with a per-brick gate (`Rule::brick_gate`) and per-brick triggers (`Rule::brick_triggers`: the `a` of the rows the brick allows) | The first passing row per voxel: `a` (and its contact `b`) become the row's products, with steam as presentation; rows without `near_heat` act only on disturbed voxels, `near_heat` rows only on voxels inside a heat source's sphere, temperatures per voxel ([heat.md](heat.md#6-reactions)) |

**Trees.** The generator's trees are generated terrain: no rule grows
them, they burn like any fuel, and when cut they fall (the next two
items). Rule id 40 (`damage_heal`) is retired and never reused: a save that
names it loads without it (`save::RETIRED_RULES`).

- **Felling.** A tree under 4 m cut at its base falls whole as one
  debris object; a taller one falls whole too
  (`World::fell_tall`: the floating search follows a cut-off component
  past an object's 4 m), and detached leaves fall rather than hanging in
  the air (next item).
- **Fixtures pop** (`lithium_core::fixture`, [lighting.md "Torches"](lighting.md#torches)). The tick clears the world's fixture marks before its writes; rule writes, the settle and the other consequences mark the bricks where ground became non-ground, and after the foliage queue the tick asks `World::fixture_pops` and applies each removal as an unlogged `Edit` consequence (a replay regenerates it). A torch on a block that burns out goes with it; a torch on stone beside it stays. Free when the pack has no `attached` material or the tick took no ground away.
- **Foliage falls** (`lithium_core::foliage`, `lithium-sim/src/foliage.rs`;
  maths in [simulation-math.md §9c](simulation-math.md#9c-foliage-reach)).
  Foliage no wood holds falls, generated trees and placed wood alike, whatever
  took the wood: a foliage voxel more than its material's
  `foliage_reach` (content data; 24 steps, 1.5 m, for the example pack's
  leaves and needles) from wood, counted in steps through foliage, is
  detached. Wood is a material flagged `tree` and not `foliage`; foliage
  with a reach of 0 (grass, flowers, saplings) never detaches. A
  **foliage check** reads the foliage around the storage bricks
  something wrote, never the whole world. The authority's history
  issues it (`CommandKind::CheckFoliage`) after each step: brush, cut,
  destroy with a felled tree, place and piece removal, in the
  same undo step. The tick queues it for the bricks whose rule
  writes turned wood into something else (fire, a pack's
  rot) and a burn-out settle queues it for the bricks it cleared and the burnt voxels', one
  check per storage brick. Queued checks run in **batches** every
  `SimConfig::foliage_check_every` ticks (5, a quarter second): one
  search seeded from every queued brick, so a crown whose trunk burns
  voxel by voxel is walked once per batch, not once per ignition, and the
  ground between scattered bricks is never scanned. If the batch's search passes its cap (a canopy
  grown together), or the batch holds more than
  `lithium_core::foliage::UNION_BRICKS` bricks (2,048), the checks run one
  by one, oldest first, under
  `SimConfig::foliage_search` (131,072 foliage voxels, the batch's own
  search not counted; the first runs whatever its size). The
  searches only read the world, so the oldest check runs beside the
  batch's search and the next ones in groups of 2, 4, 8 ... on the
  pool, taken in order (identical to serial execution). What a check detaches splits by **support**
  (`foliage/drop.rs`): its
  26-connected parts that touch nothing holding them (a crown cut off
  from its trunk) each **fall** as one debris object at rest where it
  hung, under an applied serial (as the burn-out settle's pieces), and
  burst into leaves where they strike something (`Shed`,
  [objects-physics.md](objects-physics.md)). A part that touches
  anything that holds it (ground, rock, attached foliage, anything
  built, a chunk not loaded), one under 16 voxels or one longer than an
  object may be **dies**: it becomes a **falling job**, its voxels, in
  a hashed order, leaving the world over 60 ticks (3 s) whatever its
  size, each job taking `ceil(n / 60)` a tick, the jobs sharing
  `SimConfig::foliage_writes` (4,096) in serial order. A voxel that is
  no longer foliage when its turn comes is skipped. Each voxel that
  goes becomes air and a leaf particle source; the particles drop a
  share of them (`particles.toml` `detached_share`: the example pack
  1, the default pack 0.1, so a 40,000-voxel crown stays within the
  particle cap) as a leaf plate where it hung, which falls and turns
  like a wind-shed leaf but through the foliage still hanging, and
  lies four seconds where it lands, then goes (no ground litter); over
  the particle cap, what lies goes before what flies. **Placed
  foliage** (the structure byte's built bit: a brush or a placement put
  it there) never detaches and never dies (it is not wood: generated leaves
  near it still go), and a felled
  tree's own crown goes with its object (`destruct/crown.rs`): the
  leaves nearer its wood than any wood that stays. Queued checks and jobs
  are world state: saved, hashed while not empty; undo of
  the step that detached a crown brings back every leaf, fallen or not,
  and stops the fall, redo restarts it where undo found it. Burning wood (an ember)
  holds no foliage: a crown falls once the fire has taken the wood
  within its reach, and burns as it falls where the fire reaches it
  (leaves are fuel); the burn-out settle leaves foliage that detaches to
  the foliage checks, so none of it drops as remnants. Tests:
  `lithium-core/src/foliage/tests.rs`, `lithium-sim/tests/foliage.rs`.

**Why grass needs the disturbed mask:** generated terrain has exposed dirt
next to grass on slopes. If spread ran on every awake voxel, a brick woken
by a nearby fire would start converting the generator's slopes. Spreading
only onto disturbed voxels confines regrowth to the scar it heals. Fire
needs no mask: its precondition is a burning neighbour, which the
generator never produces.

## 10. How results reach the world and the screen

- **Batched brick writes.** Apply groups a tick's writes by level 0 brick
  and writes each brick once (`World::edit_brick`), so uniform
  materialisation, collapse and the edited set behave as for edits.
  Simulation writes are real state: they persist and are saved.
- **Coarse levels.** One `World::propagate_changed` per tick for every
  changed brick (rule writes), so a burnt clearing shows from afar.
- **GPU upload.** Unchanged: `DirtyTracker` and the budgeted upload.
- **Light.** `EMBER` and `EMBER_DYING` are emissive, so GI and direct
  emissive lighting pick up fire automatically; the dying step dims a
  voxel before it goes dark. Flicker belongs in the shader as
  presentation, never in voxel state.
- **Wind.** Fire reads the world's wind (`World::wind`, a
  `lithium_core::WindField`) through its quantised prevailing term only:
  `WindField::prevailing` rounds the direction to one of 16 sectors and
  the speed to 0.25 m/s (`PrevailingWind`, `crates/lithium-core/src/wind.rs`).
  The fire rules read it every tick; the gusts, turbulence and emitters that animate grass never reach a rule.
  The wind settings are a session setting saves keep
  by name, and loading a save builds a new simulation, so
  a loaded world's fire follows the saved wind.
- **Water record.**
  `Simulation::settle_water` brings the water core up to date before a save
  ([water.md](water.md) "Saves and determinism"); the save's simulation header
  carries a `WaterRecord`, which `Simulation::load_water` restores after
  a load: the absorbed-water budget; the core's bodies (id, volume, level, sea flag, seeds) and the journal
  entries its settle booked before the save, and each journal entry's
  `water_before` mask, so a load finds the bodies' voxels again at once
  ([water-math.md §22](water-math.md)); the fall streams (lip, exit,
  delay line by absolute water step; arcs traced again at the next tick)
  and the serials of the objects in the water ([water-math.md §25](water-math.md));
  the bakes: each one's id, step, tiles and bodies, the tiles
  built again from the world at load ([water-math.md §27](water-math.md)); the columns as
  they are: every tile's bands, spans (fill, level, quiet clock, anchor,
  fed), faces (flux, carry, open area and width), dry count and
  frozen flag, the body links, the solver's carried counters and the
  pending wakes; and the water parked at the loaded window's edge. The
  settle moves no water, and a load builds the tiles again from the world
  and lays the state on ([water-math.md §28](water-math.md)).
- **Sound** ([audio.md](audio.md)). The change journal is the
  simulation's; the sound engine reads a separate presentation-only copy
  of the same brick changes (`World::observe`, recorded at the same
  `store_brick` point, also without a simulation, never consumed by a
  tick), so fire, regrowth and water writes patch its sound map: ember
  counts drive the fire's roar and crackle, and `sounds.toml` rules play
  a sound where a rule's materials appear (`fire_ignite`: ember;
  `fire_burn`: ash). Nothing the sound engine holds reaches a rule.

## 11. Undo and the command log

- Simulation changes are **not undoable** and not in `EditHistory`. An
  undo restores the pre-edit snapshot of the brush footprint, overwriting
  whatever the simulation did there since: undo wins (documented
  behaviour). Undo is a forward `Restore` command, so the simulation sees
  it in the journal like any command: restored bricks wake, on-place rules
  reschedule the embers it brought back, and stale entries find
  another material and do nothing.
- The **command log** records external commands only. Simulation outputs,
  including the `Settle`s rules emit, are consequences a
  replay regenerates (`World::apply_consequence` applies without
  logging). The `Deposit`s the client issues for landed remnants are
  external commands and are logged.
  `--replay` runs the simulation in the replaying session with the anchor
  track as its anchors.

## 12. Saves, eviction and freezing

**Saves** (`crates/lithium-core/src/save.rs`, `save/sim.rs`) hold, besides the
edited chunks and the objects: the generator version and `TerrainConfig`
hash and the content pack name and version (another generator or pack is
refused), the clock step, the object serial counter and every object's
serial, the command-log position, the material table by **name**
(chunk and object bytes are remapped on load; a missing name is refused),
the simulation's tick rate, registry version, running hash and rule table
by **name** (record rule ids are remapped; a missing rule is refused), the
pending change journal (writes the simulation has not read yet), and
every `SimRecord`: the frozen ones in the edited store and the active
chunks' (`Simulation::save_data`). Each
edited level 0 chunk, live or stored, is written as its delta from the
generator's chunk (`save/deltas.rs`: the touched
bricks and their content, with the chunk's content hash, so a load
generates nothing) and no coarse chunks, which are derived from level 0
when they stream in; a chunk whose edits all restored the generator's
voxels is not written; a chunk whose bases are not known is generated
once at save and encoded against the generator's chunk, so the file does
not depend on residency or history ([editing.md](editing.md)). Records
are written in chunk key order with sorted entries, so the same world
always writes the same bytes. Wear is saved in its own section. A load
restarts the simulation on the save's running hash
(`Simulation::reset`); every record waits in the edited store and thaws
when its chunk and its neighbours are loaded.

**Eviction.** An edited level 0 chunk is kept in memory as its delta
too (`ChunkDelta`): when it leaves the window
(`World::stash_leaving`), its touched bricks are encoded against
their generated content (against air in a world without a generator)
and a frozen chunk's `SimRecord` rides in the delta. A restore (a
stream worker generates the chunk) patches the delta on
(`World::restore_stored_with`), putting the record back where the
simulation finds it (`EditedChunks::frozen`). A record of a chunk that
was never edited stays in the store's own map (the generator remakes
its voxels). The records are the only place a frozen chunk's rule state
lives, so none is lost to eviction, and the store is bounded by the
edited chunks and the chunks rules touched.

**Thawing resumes, nothing is caught up.** A record keeps its
entries' delays from the tick it froze; a thaw at tick `t` puts each
back at `t + delay`. Entries due at once (a delay of 0 or less) all run
at `t`. The awake bricks resume their random draws at the thaw tick. So a chunk
outside the loaded window for any time ends where it would have after
its frozen ticks were skipped (test `a_chunk_outside_the_window_pauses_and_resumes`).

## 13. Configuring and extending the simulation

| Knob | Default | What it does |
|---|---|---|
| `--no-sim` | off | No simulation (no fire or regrowth, wear does not fade); the world stays as edited |
| `SimConfig::tps` (`--sim-tps`) | 20 | Ticks per simulated second; divides 120; saves keep it |
| `--sim-threads` | physical cores less two | Simulation pool size (machine setting; results do not change) |
| `SimConfig::random_draws` | 4 | Random positions per awake brick per tick (at most 16) |
| `SimConfig::sleep_after` | 40 | Quiet ticks before a brick's sleep probe |
| `SimConfig::water` | `WaterConfig::default()` (the pack's `[water]` table) | The water simulation and its fluid's settings ([water.md](water.md#the-water-settings)) |
| `rules.toml` `[roles]` (`rules::RuleRoles`, required in the file) | the default pack's names (`ember`, `ember_dying`, `ash`, `charcoal`, `grass`, `dirt`, `lava`, `basalt`) | The material of each role the built-in rules use |
| `rules.toml` `[[fuel]]` (`rules::FuelRow`, required in the file) | one row per fuel material: blades, flowers, leaves, grass, bark, wood, ... | What burns, how readily (`ignite_ppm`, per evaluation), how long (`burn_ticks`) and into what (`product`, empty: air); a row naming a material the pack lacks refuses the file (without a file such rows are dropped) |
| `rules.toml` `[growth]` (`rules::GrowthConfig`) | `spread_one_in` 20, `spread_reach` 2, `sprout_min_ticks` 600, `sprout_span_ticks` 1200, `regrow_min_ticks` 2400, `regrow_span_ticks` 3600, `death_delay_ticks` 100, `ash_waits_for_fire` true | How fast grass comes back: the spread rate and reach, the blade sprout delay after a spread, how long a cut blade takes to grow back, the death check delay, and whether ash waits for a nearby fire. Hashed into the rule registry's version (`Rule::hash_params`), which saves record |
| `World::wind.settings` (`--wind-dir`, `--wind-speed`) | along the grass comb at the origin, 3 m/s | The world's wind; fire reads its quantised prevailing term every evaluation ([wind.md](wind.md)); recordings keep it and a replay uses it over the flags |
| `SimConfig::never_sleep` | off | Tests: bricks never sleep |

The tick rate and every rule parameter are world or session settings
shared by all participants; the thread count is per
machine. Where the simulation runs follows the level 0 window and its
simulation margin, machine settings (§8; `--sim-distance`, Settings >
Video "simulation distance", `WorldConfig::sim_margin` for a game
building its own `World`) that recordings keep.

Extension points (details in [extending.md](extending.md#writing-a-tick-rule)):

- **Rules from the content pack**: `rules.toml` lists the
  built-in rules a pack runs (`builtins = [...]`, all of them when absent;
  each is checked for its own materials, so a pack without dirt can still
  run fire; `rules::builtins_with` builds them with the file's roles,
  fuel and settings, and `Simulation::with_rules` runs them) and adds data **transform** rules
  (`[[rule]] kind = "transform"`: `from` becomes `to` with probability
  `1/one_in` per random draw, optionally only with a `near` face
  neighbour, without an `away` one, or only on `disturbed` voxels;
  `rules::RulesFile`, `rules::DataRule`). `ContentPack::rules` builds
  the registry; `Simulation::with_rules(config, world, rules, growth,
  threads)` runs it.
- **Rules in Rust**: implement `Rule`, register it in a `RuleRegistry`
  (ids from 1000) next to the pack's, then `Simulation::with_rules` (or
  `Simulation::new(config, rules, threads)` and
  `Simulation::attach(&mut world)`); remove a built-in with
  `RuleRegistry::remove`. The simulation owns the registry once built, so
  registration ends there; saves record the rule table by name and its
  version.
- **Material roles and tables**: `rules.toml` `[roles]`
  (`rules::RuleRoles`), `[[fuel]]` (`rules::FuelRow`, resolved into
  `rules::Flammability`: ignition chance, burn time, product per
  material; `rules::builtins_with` takes a `RulesFile` for both) and
  the destruction system's `MaterialPhysics`.
- **`GrowthSource`**: what grows where (the grass blades, and the
  rivers' flows and ground water the water reads). `TerrainGrowth` wraps
  the terrain generator; a game with other flora supplies its own.
- **Anchors**: `Simulation::set_anchors(&[Anchor])` (budget order
  only, §8).
- **Waking terrain**: `Simulation::wake_bricks(world, lo, hi)` wakes
  bricks no command touched.
- **Heat and reactions**: the pack's `reactions.toml`
  (`rules::ReactionsFile`): `[heat]` builds the field
  (`Simulation::set_heat`), `[[reaction]]` rows the `reactions` rule;
  `Simulation::heat_at` reads a brick's temperature; `SimView::temperature_mc`
  gives a rule its brick's ([heat.md](heat.md)).

## 14. Rejected designs

| Rejected | Why |
|---|---|
| Random ticks over every loaded voxel (unscaled) | Lithium voxels are 4096 times smaller than 1 m blocks; the samples over the level 0 window would land almost all on stone and air |
| Simulating unvisited terrain | Turns generated chunks into edited ones: big saves, LOD seams, and no client-side regeneration |
| Hooks in every edit, destroy and undo path to wake the simulation | The change journal at `store_brick` sees every level 0 write, including any path that writes |
| A per-voxel temperature field | Excessive per-voxel CPU overhead. Fire's heat stays implicit (fuel next to embers ignites), and the accepted form is a **sparse per-brick** field that exists only near heat sources ([heat.md](heat.md)) |
| Wall-clock `dt` and dropping time when slow | Two machines diverge; replay breaks |
| Stateful RNG | Call counts drift between machines and depend on evaluation order |
| Simulation state in `AttributeLayer` keyed by pool index | Pool indices change on evict, restore and collapse, and differ per machine |
| Merging worker results in completion order | Thread-count-dependent results |
| Spontaneous ignition in a rule | Would make generated terrain non-static; rules ignite only from embers |
| Dropping a saved rule's entries with a warning when the registry lacks it | A save from another rule set is refused (no shims) |
| A coarse simulation tier on LOD chunks | A coarse voxel is a downsample of 8 finer ones; rules are one voxel thick, so a rule run coarse gives another world and its result cannot be handed back to level 0 (nothing says which child burned). Water bodies are the only aggregate form |
| A separate CPU-only simulation map past the level 0 window with on-demand residency and catch-up | High complexity and memory overhead, with a second generator pool; the level 0 simulation margin (§8) covers the same need inside the loaded window |

## 15. Tests

All headless (`cargo test -p lithium-sim`), `crates/lithium-sim/tests/`:

| File | Tests |
|---|---|
| `determinism.rs` | `thread_count_independent` (per-step state hashes, 1 vs 8 threads, fire, a crater, a placed sapling voxel and a pickaxe hit in generated forest), `replay_from_save` (record, save with the simulation's records, load into a fresh world, replay the log tail: equal hashes every step) |
| `fixed_point.rs` | `fixed_point_rules` (every non-triggered rule on every generated voxel with every draw passing produces nothing; generated materials are disjoint from every foreign set), `generated_region_is_bit_identical_after_10000_ticks` (two regions, all 512 bricks force-awake) |
| `rates.rs` | `random_tick_rate` (E[T] = 1/(q p) within 3 standard errors, median 89), `stagger_flat` |
| `save_sim.rs` | `save_v3_round_trip` (entries, quiet counters, attribute pages in active chunks and a frozen record; byte-identical resave), `save_identity_and_names` (pack, generator, rule names, a renumbered material table), `a_chunk_outside_the_window_pauses_and_resumes` (nothing runs while it is away; its entries keep their delays) |
| `grass.rs` | `grass_front_speed`, `a_crater_greens_over_in_five_to_ten_minutes`, `ash_waits_while_a_fire_burns_nearby`, `cut_blades_grow_back_slowly`, `nothing_but_grass_grows` |
| `water_park.rs` | `water_parks_at_the_window_edge_and_pours_back` (a pour down a ramp ending in the window's outer ring parks there with the mass exact every tick; the window moves on a chunk and it pours back); `a_simulation_margin_runs_the_water_like_a_drawn_window` (a 5-chunk traced cube with a 2-chunk margin gives the 9-chunk drawn window's hashes every tick and parks at its far ring; without the margin the water parks sooner) |
| `fire.rs` | spread downwind and upwind, burn-out, scorch to ash, regrowth and blades; a burn-out drops what leaves held (`burnt_out_leaves_drop_the_branch_they_held`) |
| `deltas.rs` | what fire and the water write stashes as deltas and restores to the same bytes and hashes, on 1 and 4 threads |
| `bench.rs` | `burning_copse_cost` (ignored; `--ignored --nocapture` prints the CPU table) |

## Read next

- [simulation-math.md](simulation-math.md): the maths, constants, measurements and tests for this page.
- [extending.md](extending.md): writing a rule.
- [water.md](water.md): the water simulation the tick and the step hook run.
- [destruction.md](destruction.md): the wear whose fades the tick runs (`World::step_wear`).
- [networking-readiness.md](networking-readiness.md): the determinism constraints these principles serve.
- [editing.md](editing.md): commands, undo and the brick write path.
- [README.md](README.md): all systems.
