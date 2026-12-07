# Networking readiness

The constraints Lithium enforces across the world, the edit path and the
simulation so that several machines can share one world without any
subsystem assuming it is the only one. The multiplayer implementation
built on them is [networking.md](networking.md) and
[networking-math.md](networking-math.md). The arithmetic these constraints
need (hashing, tick rates, freezing) is in
[simulation-math.md](simulation-math.md).

## Contents

1. [Why the constraints matter](#1-why-the-constraints-matter)
2. [The model](#2-the-model)
3. [The fifteen constraints](#3-the-fifteen-constraints)
4. [One mutation entry point: the call sites](#4-one-mutation-entry-point-the-call-sites)
5. [One camera-centred window](#5-one-camera-centred-window)
6. [The bandwidth argument](#6-the-bandwidth-argument)
7. [Rejected models](#7-rejected-models)
8. [Tests](#8-tests)
9. [Object sync](#9-object-sync)

## 1. Why the constraints matter

Multiplayer retrofitted onto an engine usually means rewriting whatever
assumed one machine: who may change the world, what time it is, and how
things are named. The constraints below are structural rules (one way to
change the world, integer time, stable ids, deterministic iteration) that
are cheap to hold from the start and expensive to add after the tick
simulation, destruction and water sit on top of the edit path.

## 2. The model

Server-authoritative and semi-deterministic:

- **Voxel changes travel as commands.** The server totally orders every
  world-changing command and stamps it with the step at which it applies.
  Clients run the same generator, the same command application and the same
  tick simulation, so a brush stroke, an explosion or a forest fire costs
  only the bytes of the commands that started it.
- **Players and objects.** Players move from their replicated input
  commands on every machine, with a low-rate state correction
  ([networking.md §9](networking.md#9-players-inputs-prediction-corrections)).
  Each client runs object physics locally from the deterministic command
  stream while the authority issues stamps that carry an explicit pose
  ([§9](#9-object-sync), [networking.md §12](networking.md#12-objects-and-physics)).
- **Divergence is detected, not assumed away.** Per-chunk content hashes
  find a client that drifted; the server sends that chunk's delta again.
- **Clients generate terrain.** The world is a deterministic generator
  plus edited chunks, so a client receives only edited chunks and commands.
  That requires a generator that is bit-exact on every platform.

## 3. The fifteen constraints

| # | Constraint | Why |
|---|---|---|
| 1 | **One mutation entry point.** Every world change is a `Command` (`Edit`, `Cut`, `Stamp`, `Despawn`, `Destroy`, `Restore`, `Gust`, `Custom` through a registered `CommandHandler`, `SetTime`, `SetDayLength`, `SetWeather`, `SetSea`, `Place`, `RemovePiece`, `Deposit`, `Settle`, `CheckLoad`, `Shed`) applied by `World::apply_command`; app code calls only that ([§4](#4-one-mutation-entry-point-the-call-sites)) | Server ordering, replay, join and prediction all hang off one path |
| 2 | **Integer, self-describing commands.** Brush centres and radii are quantised to fixed point at construction (1/4096 m); commands carry `origin: ClientId` and `seq: u32` | Integers are exact and compact (about 20 B per edit); sequence numbers let a client match its predicted edits to the server's answers |
| 3 | **Ordered, step-stamped command log.** `CommandLog` of `(step, Command)`, appended by `apply_command`; `--record` writes it, `--replay` plays it | Replays serve as regression tests and mirror the network stream |
| 4 | **Integer step time, never wall clock.** One `WorldClock { step: u64 }` at 120 Hz, simulation tick = step / 6; the time of day is derived from the step with integers, so peers and replays compute the same sun; object physics counts steps for `sleep_after` and `stamp_after` (`crates/lithium-core/src/object/physics.rs`). `Instant` is used only for profiling and input pacing (`PAINT_INTERVAL`, `crates/lithium-app/src/editing.rs`) | Replay and server-client agreement |
| 5 | **Stable ids only, outside core.** Chunks and bricks by global coordinates; objects by authority-assigned `serial`; rules and materials by persisted names. Pool indices and `ObjectId` slots stay process-local | Pool contents differ per machine because streaming order differs |
| 6 | **Bit-exact generator across platforms** (`lithium_gen::math`, the `clippy.toml` files of `lithium-core` and `lithium-gen`, `crates/lithium-gen/tests/golden.rs`). Pure-Rust trigonometry instead of platform libm; `r * r` instead of `powi(2)`; no `mul_add`, fast-math or `target-cpu=native`; golden chunk hashes checked on x86 and ARM | Clients generate terrain themselves; one ulp in a branch angle moves voxels |
| 7 | **Versioned generator identity** (`GENERATOR_VERSION`, `GeneratorPipeline::stable_hash`, covering every stage's name and parameters). Stored in saves and recordings and checked in the handshake (`LoadedSave::check_identity`) | A client with another generator or pack must be refused, not silently diverge |
| 8 | **Deterministic iteration.** No iteration over std `HashMap`/`HashSet` where state is produced or serialised: `BTreeMap`, sorted `Vec`s or sorted keys (as `DirtyTracker::sorted_bricks` does). `EditedChunks` is ordered; saves write chunks in key order and objects in serial order | Std `RandomState` reorders per process; ordered output allows state hashes and byte-identical saves |
| 9 | **Thread-count independence.** Parallel work that changes the world merges in key order (`par_iter().collect()`), never in completion order; tested with 1 and N threads (`thread_count_independent`) | Prevents thread-count-dependent desyncs |
| 10 | **Undo as a forward command.** `EditHistory::undo` emits `CommandKind::Restore { bricks }` through `apply_command` instead of writing state behind the log; in multiplayer the server owns each player's history | Rewinding state behind the log breaks replay and ordering |
| 11 | **All non-derivable state is serialisable.** Edited chunks and objects, the clock, object serials and the serial counters, pending scheduled ticks, simulation records and attributes, the pending change journal, the command-log position, the generator version, material and rule names | Joining a game in progress is a snapshot plus the command tail |
| 12 | **State hashes and replay checks.** `World::chunk_hash` and a per-step `World::state_hash()` over edited chunks, quantised object poses, the simulation hash and the clock; `--sim-checksum`; replay tests with 1 and N threads | Finds nondeterminism immediately; per-chunk hashes drive the resync protocol |
| 13 | **Anchors, not the camera.** Residency APIs take a list of anchors; commands address global coordinates; `apply_command` refuses commands on unloaded level 0 chunks (`World::edit_region_loaded`, `CommandError::Unloaded`) instead of treating them as air | Mitigates the single-window camera assumption ([§5](#5-one-camera-centred-window)) |
| 14 | **Presentation stays out of state.** Colour hashing, grass sway, denoiser history, cosmetic debris and object interpolation are client-only and never feed commands or the simulation | Cosmetics may differ per client without effect on the world ([wind.md](wind.md#12-rejected-designs)) |
| 15 | **Objects: authority-issued lifecycle.** `Cut` and `Stamp` are commands; the authority decides when an object is stamped and the command carries the pose; cosmetic debris stays client-side and never stamps | Stamping depends on the final pose, so every peer must write identical voxels |

## 4. One mutation entry point: the call sites

Every place that mutates world state routes through `apply_command`; app
code does not call the inner mutation functions directly.

| Call site | Command-routed path |
|---|---|
| `crates/lithium-app/src/editing.rs` (brush) | `EditHistory::apply` quantises to a `FixedEdit`, snapshots, issues `CommandKind::Edit` |
| `crates/lithium-app/src/editing.rs` (Ctrl+Z, Ctrl+Y) | `CommandKind::Restore` built from the snapshot, issued through `apply_command` |
| `crates/lithium-app/src/carry.rs` (the objects item's cut) | `CutCommand::at_rest` with a serial from `World::allocate_object_serial`, through `EditHistory::cut` |
| `crates/lithium-app/src/carry.rs` (carry, throw, drop) | The `lithium.carry_object` entity command (object serial, distance or throw speed in fixed point): the player's state holds the object, and each player step's `Push::Hold` / `Push::Release` drives it at that step ([objects-physics.md](objects-physics.md#carrying)) |
| `crates/lithium-app/src/objects.rs` (`--demo objects=N`) | `CommandKind::Cut` carrying the velocities |
| `crates/lithium-app/src/carve.rs` (`--carve`), `crates/lithium-app/src/demos/glow.rs` (`--demo glow`) | `CommandKind::Edit` |
| `crates/lithium-app/src/edits_cli.rs` (`--edits`, `--edit-bench`) | `CommandKind::Edit`, and `Restore` through the history; the bench still times the inner functions directly |
| `crates/lithium-core/src/object/physics.rs` | `ObjectPhysics::proposals`; the `Session` (the authority) issues `Stamp { serial, pose }` and `Despawn { serial }` |
| `crates/lithium-core/src/save/load.rs` | A snapshot load is the start of a log (join = snapshot + tail). Saves keep object serials, the serial counters, the clock and the command-log position so a log's tail replays onto a loaded save |
| Streamer inserts, evictions, restores | Not commands: derivable state, local to each machine |
| Force digging (`destroying.rs`, `destroy_cli.rs`) | `CommandKind::Destroy(DestroyCommand)` through `EditHistory::destroy` / `World::apply_command_planned`. The command is integer and self-describing (origin voxel, Q10 force, quantised direction, the tool's integer parameters, seed, and the first of the debris serials the authority reserved via `World::allocate_object_serials`). A result computed ahead on a worker is used only if the event's region is unchanged, so the logged command recomputed at its step gives the same voxels and debris objects, under the same serials, on any machine and thread count. Wear is part of the state hash and fades deterministically in the tick (`World::step_wear`); it is not logged. The collapse mode (`WorldConfig::collapse`) is a session setting every participant must share; recordings store it |
| `crates/lithium-core/src/object/far.rs` (parking) | Not a command: objects asleep or frozen outside the loaded level 0 window move into `World::far_objects` and back, local to each machine like the edited-chunk store; the state hash, saves and commands by serial see parked and live objects alike |
| `crates/lithium-entity/src/player.rs` (the player) | The player's input is the custom command `lithium.player_input`, sent when it changes; the player entity moves at the physics step from it, and its pushes (`World::apply_impulse`) happen inside that step, so a replay pushes identically. Player state is entity state: saved, hashed and replicated |
| Simulation rules and water | Simulation writes and the commands rules emit (`Settle`) are deterministic consequences of commands, applied through the same brick writes (`World::apply_consequence`) but not logged; a replay runs the simulation in its session and regenerates them ([simulation.md §11](simulation.md#11-undo-and-the-command-log)) |
| Custom commands (`CommandKind::Custom`) | A game's own change: a `CommandHandler` registered in `World::commands` before the first step, applied through `apply_command` like every kind, refused whole, logged and recorded. Recordings carry the handler table and replays map ids by name. The handler must be deterministic in the world and its integer payload. Registration of materials and handlers closes at the first step (`World::close_registration`), and saves record both registry versions |
| Time of day (`CommandKind::SetTime`, `SetDayLength`) | The hour is world state: `WorldClock::day` advances with the integer step, and only these two commands change it. The renderer and the sound engine read `world.clock.hour()`; the cycle is in the state hash, saves and recordings, so every peer draws the same sun |
| Wind (`CommandKind::SetWeather`, `SetSea`) | `World::wind` and `World::sea` settings are session settings every participant shares (saves keep them by name); the simulation reads only the integer prevailing wind term. Weather overrides (`SetWeather`), sea adjustments (`SetSea`) and gust emitters (`Gust`) go through the command path so every peer agrees |
| Placement (`CommandKind::Place`, `RemovePiece`) | A placement is integer and self-describing: pattern id (recordings carry the `(id, name)` table and replays map by name; saves name the pattern), `i64` fixed-point anchor, `u16` yaw (integer trigonometry, so every peer writes the same voxels), integer extent, material ids, seed, overlap mode and the placement record serial the authority allocates (`World::allocate_placement_serial`). The check against physics objects and players' boxes runs on the authority before accepting (`World::place_preview`, `EditHistory::place`), while `apply_command` applies unconditionally so peers match whatever the authority accepted. Placement records are world state (hashed, saved, undone with their voxels) ([building.md](building.md)) |
| Particles, deposits and settles | Falling remnants, leaves, dust and spray are presentation (`lithium_sim::particles`, constraint 14): each client may fly them differently. What a landed remnant stamps is a `CommandKind::Deposit` the authority issues (logged, replayed; on a server only the authority's own landings are issued and a client's are dropped). The burn-out's `CommandKind::Settle` is a consequence of the fire rule, regenerated by every participant |

`apply_command` returns a `CommandOutcome` with what the wrapped functions
returned (`Edited(Option<ChunkRange>)`, `Cut(Option<serial>)`,
`Spawned(serial)`, `Custom(value)` and so on) or a `CommandError`. The
internals (`apply_edit_propagated`, `cut_to_object`, `stamp_object`,
`add_object`) stay `pub` for tests, tools and benches.

## 5. One camera-centred window

`World::levels` holds one toroidal window per level, re-centred on one
camera every frame (`World::recenter_all`,
`crates/lithium-core/src/world.rs`; `Streamer::update(&mut World, camera:
DVec3)`, `crates/lithium-stream/src/streamer.rs`). A server therefore
simulates one level 0 window; players far from the window's centre cannot
change the world there.

- **API discipline.** `Anchor { pos, radius }` exists
  (`crates/lithium-core/src/anchor.rs`) and residency APIs take
  `&[Anchor]` (`World::level0_loaded_around`). Recordings keep an anchor
  track so a replay streams in what the original run had, and a load track
  (`crates/lithium-core/src/residency.rs`) so the replay's players, objects
  and simulation hold still wherever the original had not streamed in yet.
  `Streamer::update` takes a single camera position. Commands address global
  coordinates and are refused (`CommandError::Unloaded`) on unloaded level 0
  chunks for the whole brush, not just the part inside the window. Limits
  such as the object fall-out floor are world-absolute rather than
  window-relative.
- **Window-scoped simulation.** The simulation runs in the loaded level 0
  window; chunks outside it freeze and resume where they stopped when they
  load again ([simulation.md §8](simulation.md#8-where-it-runs-the-loaded-window)).
  This works across eviction because frozen and stored chunks carry their
  pending ticks (`SimRecord` in the edited store and in `ChunkDelta`).

## 6. The bandwidth argument

| What travels | Size | Notes |
|---|---|---|
| One radius 2 m sphere edit as a command | about 20 B | fixed-point command |
| The same edit as resulting bricks | about 155 KB uploaded; about 250 KB of undo snapshot | estimate |
| A forest fire front changing 1,000 bricks per tick, as state | 576 KB per tick, about 11.5 MB/s at 20 TPS | estimate |
| The same fire as commands | the one command that lit it | deterministic simulation |
| A join | the edited-chunk save plus the command tail: each edited level 0 chunk is written as its delta from the generator's chunk | [editing.md](editing.md) |
| One divergent chunk, re-sent | its `ChunkDelta`: the touched-brick mask and each touched brick as empty, uniform, sparse (a 64-byte mask and the differing materials) or full (512 bytes), with structure pages, frozen simulation record and content hash | [editing.md](editing.md) |

Ratios of about 10^4 between a command and its result are why voxel
changes replicate as commands, and why everything that turns commands into
voxels (generator, edits, destruction, simulation) must be deterministic.

**The chunk delta is the resync unit**
(`crates/lithium-core/src/edited/delta.rs`). Every client generates the
same base chunk (constraint 6), so a chunk whose hash differs
(`World::chunk_hash`; a delta carries the whole chunk's content hash, so
it is compared without restoring the chunk) can be repaired by sending its
`ChunkDelta` against the generator's chunk. That is the same record the
edited store keeps for a chunk out of its window and saves write for every
edited level 0 chunk. The receiver patches it onto its own generated chunk
as a restore does. A join is the same records for every edited chunk, plus
the state outside chunks and the command tail.

**Debris.** With `MAX_OBJECTS` at 4,096 and one destruction event freeing
up to 1,024 objects (`MAX_DEBRIS_OBJECTS`), debris creation travels as one
`Destroy` command (every peer computes the same pieces under the same
serials), and a resting piece leaves the set through an authority `Stamp`
command carrying its pose (at most `stamps_per_step` per step). Objects are
addressed by serial, and the serial index makes lookups by serial cheap.

## 7. Rejected models

| Model | Why not |
|---|---|
| State replication of voxels | Lithium voxels are 4096 times denser than 1 m blocks; resulting states for big edits and fires are megabytes per second ([§6](#6-the-bandwidth-argument)) |
| Strict lockstep waiting on every peer | One slow peer stalls everyone |
| CRDT merging of voxel edits | Edits alone would converge as last-writer-wins registers, but the tick simulation reads neighbours, so results depend on the order of concurrent edits; fire and growth do not commute |
| Peer-to-peer without an authority | Same ordering problem, plus no central validation against invalid or malicious clients |

## 8. Tests

| Test | What it proves |
|---|---|
| `golden_chunk_hashes` | Generated chunks at fixed coordinates hash to checked-in values across platforms |
| `command_quantisation` | A command built from `f32` metres rounds to the documented fixed point; on-grid brushes keep their voxel sets |
| `record_replay_matches_every_step` (core), `replay_matches_with_1_and_8_threads` (stream) | A recorded session replays from a fresh world with the same state hash at every step, into worlds streamed with 1 and 8 threads; `--record` / `--replay` do the same from the command line |
| `generation_is_thread_count_independent` | The generator streamed with 1 and 8 workers gives identical chunk hashes |
| `save_byte_identical` | Two saves of the same world are identical files |
| `undo_is_a_command` | Undo and redo appear in the command log as `Restore` and replay to the same state |
| `physics_step_counts_do_not_depend_on_frame_rate` | Object sleep and stamp timing is the same at 30, 60 and 144 fps for the same step count |
| `hashes_follow_content_not_storage` | State hashes see voxels, objects and the clock, never pool indices or how a chunk is stored |
| `thread_count_independent` | 1 vs 8 simulation threads give equal per-step state hashes ([simulation.md §15](simulation.md#15-tests)) |
| `replay_from_save` | A save made mid-run (with the simulation's records and pending journal) plus the log tail replays to equal hashes at every step |
| `replay_from_save_at_sea` (sim) | The same over open sea (water bodies, the far-wake budget) |
| `a_replay_freezes_where_the_recording_had_not_loaded` (core), `a_replayed_load_track_refuses_the_sweep` (core) | An object frozen over ground the recording had not loaded freezes for the same steps in a replay that has it loaded; a walker's sweep stops where the track says the chunk was not loaded |
| `save_v3_round_trip`, `save_identity_and_names` | Byte-identical resaves; another pack, generator or rule set is refused; a renumbered material table is remapped by name |
| `checks_replay_whatever_the_authority_reserved`, `a_settle_names_its_object_whatever_the_authority_reserved` | Serials a load check or a settle allocates do not depend on what the authority reserved ([§9](#9-object-sync)) |

`no_pool_indices_escape` stays a review rule: commands, logs and the
recording format carry serials, global coordinates and material ids only
(`command::codec` writes no pool index; the brick refs inside packed
chunks are local to the record).

## 9. Object sync

Objects are not state-replicated. Each client runs the object physics on
the objects in its world, from their deterministic creation, and the
authority's commands settle what must be identical everywhere.
[networking-math.md §8](networking-math.md#8-cross-platform-physics-determinism)
covers where that agreement holds and where it does not.

### 9.1 What travels how

| Kind | Travels as | Examples |
|---|---|---|
| World changes | commands on the reliable ordered stream, step-stamped | `Edit`, `Destroy`, `Place`, `RemovePiece`, `CheckLoad`, `Stamp`, `Despawn`, `Deposit`, `Restore` |
| Physics decisions that change world state | authority commands built from physics proposals (`Proposal`, `object/physics.rs`; issued by `Session`) | `Stamp` (asleep long enough), `Despawn` (fell out), `Shed` (struck while holding generated foliage) |
| Consequences | nothing: every peer regenerates them from the commands | the tick simulation's writes, burn-out `Settle`, rule-issued load checks |
| Presentation | nothing | remnant particles in flight, dust, leaves, render smoothing of corrections |

### 9.2 How the lifecycle rides the command stream

| Event | Command | Who issues it | What every peer derives |
|---|---|---|---|
| Debris creation | `Destroy` (origin, Q10 force, direction, tool, seed, first of the reserved serials) | the authority | the same pieces under the same serials with the same starting velocities |
| Stamping | `Stamp { serial, pose }` | the authority, from a physics proposal, at most `stamps_per_step` (64) a step | the voxels at the command's pose, whatever the local object did |
| Fell out of the world | `Despawn { serial }` | the authority, from a proposal | |
| Leaves burst on impact | `Shed { serial }` | the authority, from a proposal | the object without its generated foliage, the leaves as particles |
| Placement | `Place` (pattern, anchor, yaw, extent, materials, seed, overlap, record serial) | the authority after its dry run, which alone checks objects and players (`place_preview`) | voxels, structure bytes, the record, water displacement |
| A felled tall tree | part of the `Destroy` that cut it | | `World::fell_tall` follows the grown wood in each peer's world before applying, so every peer makes the same object under the same serial |
| Piece removal | `RemovePiece` | the authority | the piece's voxels, the record update |
| Load check | `CheckLoad { min, max }` after a step that touched pieces | the authority's history; rule writes issue it as a consequence everywhere | which pieces fall, as objects at rest |
| Landed remnants | `Deposit` (at most `MAX_DEPOSIT_VOXELS` voxels an event) | the authority only: a client's remnant particles are presentation, and their landings are dropped | the voxels |
| Undo, redo | `Restore` | the authority's history | |

Never sent as state: voxels and structure bytes; an object's voxels
(debris, cuts, spawns and fallen pieces are made by commands); placement
and plant records; serial counters; remnant particles. Sending any of
these would give peers a second way to change the world beside the command
stream.

### 9.3 Deterministic code that reads physics state

A command's result must depend only on deterministic state, or peers
diverge. Three coupling points:

1. **Serials allocated inside `apply_command`.** `CheckLoad` and the
   burn-out `Settle` allocate object serials during application while
   `Destroy` reserves blocks on the authority. To keep them independent,
   the object serial space has two ranges (`crate::serial`): below
   `APPLIED_SERIAL_BASE` (2^48) the authority reserves; from it up,
   commands allocate serials during `apply_command` from a counter that
   only applies advance, so every peer assigns identical serials and never
   collides with pending authority reservations. The state hash folds the
   applied counters, not the authority's; saves keep both. An applied
   command also consumes the full block it names (`Destroy`: `serial +
   MAX_DEBRIS_OBJECTS`; `Cut`: its serial, made or not). Tests:
   `checks_replay_whatever_the_authority_reserved`,
   `a_settle_names_its_object_whatever_the_authority_reserved`.
2. **The water reads object poses and velocities** each tick
   (`lithium-sim/src/water/objects.rs`: moving boundaries, wakes;
   [objects-physics.md](objects-physics.md)). Water is deterministic world
   state, so peers whose objects differ by a few millimetres get different
   water. On one machine it is deterministic.
3. **The state hash folds physics state**: object poses, sleep flags,
   object rest and still counters, and contact warm-start impulses
   (`state_hash.rs`). That is right for same-machine replays; across peers
   with non-bit-exact physics it would report a desync every step. For
   networking, per-chunk content hashes cover deterministic voxel state.

### 9.4 What a client does with objects

- **Its own player is predicted**: the client moves its player from its
  input at once and keeps the inputs the authority has not applied yet
  ([networking.md §9](networking.md#9-players-inputs-prediction-corrections)).
  The player's contacts in the prediction are with the client's local
  objects.
- **Objects are simulated locally, not owned.** The client runs the object
  step on every awake object it holds, starting from the same
  deterministic creation (a debris object starts at the same pose and
  velocity on every peer).
- **Building commands are not predicted.** `Place`, `RemovePiece`,
  `Destroy`, the objects item's cut (`Cut`) and carry orders
  (`lithium.carry_object`) take effect when the authority's command
  arrives, one round trip later. Only brush edits are predicted.
- **Proposals on a client are dropped.** A client's physics still proposes
  stamps and despawns; a client never issues them.
- **When the authority's stamp disagrees with the client's object**, the
  client applies the `Stamp` as given: the voxels go in at the authority's
  pose and the client's object is deleted, wherever its local copy lay. If
  the client's copy was still moving, it jumps to the authority's pose and
  turns into voxels; nothing in the world is wrong afterwards.

## Read next

- [networking.md](networking.md): the multiplayer implementation built on these constraints.
- [simulation.md](simulation.md): the deterministic tick simulation these constraints protect.
- [editing.md](editing.md): commands, the command log and undo in the edit path.
- [objects-physics.md](objects-physics.md): objects and rigid-body physics.
- [streaming.md](streaming.md): windows, anchors and the edited store.
- [wind.md](wind.md): presentation kept out of state.
- [README.md](README.md): all systems.
