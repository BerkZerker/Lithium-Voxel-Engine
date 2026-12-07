# Characters: the player entity

The player is an **entity**: a stable serial with a transform and a
movement state, spawned by a command, moved at the fixed physics step
by a **controller** from its recorded input, saved with the world and
folded into the state hash. `lithium-entity` provides the player
controller and entity API.

The equations are on [characters-math.md](characters-math.md). This page
has none.

## Contents

1. [The design in one picture](#1-the-design-in-one-picture)
2. [Content: player.toml](#2-content-playertoml)
3. [Entities and the system](#3-entities-and-the-system)
4. [Moving: walk, swim, fly](#4-moving-walk-swim-fly)
5. [Commands, determinism and recording](#5-commands-determinism-and-recording)
6. [Saves](#6-saves)
7. [Extension points](#7-extension-points)
8. [The player in the app](#8-the-player-in-the-app)

## 1. The design in one picture

```
keys + look ──► PlayerInput ──lithium.player_input──► EntitySystem (each 1/120 s step)
                                                        │  take in spawns, despawns, inputs
                                                        │  Controller::step (Walker)
                                                        │    sweep_aabb, pushes, weight
                                                        └► World::entity_hash
camera ◄── feet interpolated between steps + eye_m, eased over steps
```

`lithium-entity` depends on `lithium-core` only; core knows nothing of
it. The session runs the system through its `EntityStep` hook
(`Session::entities`), so core never names the crate.

## 2. Content: player.toml

A pack's `player.toml` (every number a serde field with a
default) names the controller, the walking box and the default
controller's numbers:

```toml
controller = "walker"   # a ControllerRegistry name
width_m = 0.6           # the box across x and z
height_m = 1.8

[walker]
speed_mps = 4.5
eye_m = 1.62
push_n = 2000.0
mass_kg = 75.0
# ... every WalkerParams field, all optional
```

`lithium_entity::PlayerConfig::from_toml` reads it; unknown fields and
impossible numbers are refused. Every pack ships one, so every
session has a player (`ContentPack::player`); flying is the free camera.

## 3. Entities and the system

- **`Entities`** (`store.rs`): each entity's `EntityId` (a `u64` serial
  from the authority, never a slot index), its `Transform` (the
  feet and the heading) and its `PlayerState`, in vectors sorted by
  serial, so every pass runs in serial order and nothing iterates a
  hash map. `set_transform` moves an entity (the teleport command's
  work: the speeds cleared, the box put down again at the next step).
- **`EntitySystem`** (`system.rs`): the store, the pack's
  `PlayerConfig` and the controller it names. Each step it takes in the
  queued spawns, despawns and inputs, runs the controller for every
  player in serial order and writes `World::entity_hash` (0 without
  players, so a world without them hashes as before). It keeps CPU
  stats (`EntityStats`, wall time, presentation only).

## 4. Moving: walk, swim, fly

The default controller, **`Walker`** (`walker.rs`), is the walking
player of ARCHITECTURE §9 at the fixed step (1/120 s), in the authority
and every replay:

- **Walking**: the box (`width_m` by `height_m`) is swept through the
  level 0 voxels and the objects with `core::sweep::sweep_aabb` (x, z,
  then y), climbing up to `step_m` while grounded, then snapped down a
  slope; the box is anchored near the player, so a far walk
  equals the walk at the origin to the bit. Grass blades and
  foliage never block it; unloaded terrain holds it still.
- **Swimming**: with the chest (35 % of the height) in a liquid, the
  player moves at `swim_mps`; Space rises, Ctrl dives, neither sinks
  slowly; step climbing stays on so it climbs out at a bank. Under the
  sea's waves the chest is in the water when it lies under the drawn
  surface of a column that holds water (`lithium_core::sea::waves_over`,
  the step's `World::waves`; [water.md](water.md) "Objects, players,
  blasts and water"), so a swimmer is not in air in a trough nor on
  dry feet in a crest. **The water carries it**: `PlayerState::water` eases over
  `swim_tau_s` toward the water's velocity at the chest (a river's
  flow, and under the waves their motion, the to and fro times the
  sea's `push`, less the deeper the chest lies) times `[walker]
  water_carry` (1: all of it; 0: none), fades once out of the water and
  is gone on dry ground; its horizontal part adds to the walk and the
  vertical speed eases toward the water's own rise, so a swimmer holding
  Space rides the swell.
- **Gliding**: falling, Space opens the glider's wings (below).
- **Flying**: F flips the input's mode; the player
  moves along the look through everything, inside the world's edge.
- **Objects**: a blocked horizontal move pushes the object in the way
  (at most `push_n`); standing on objects the player weighs on them
  (`mass_kg`). Both are impulses the step returns (`lithium_core::session::Push`)
  and the session applies at that step before physics, so a replay
  pushes the same.
- **What it reads**: the world at its step (ARCHITECTURE §4.5),
  the world's flow sampler and the step's sea (`World::waves`, prepared
  by the session before the entities).

`PlayerInput` (`player.rs`) is what the player holds (W A S D as two
axes, Space, Ctrl, Shift, walk or fly), where it looks (yaw and pitch
at 2^-16 turns), the glider's steering and the mouse as a stick (two
`i8`). `PlayerState` is the last input, the mode, the anchored box, the
vertical speed, the ground and liquid flags, the water carrying it
(`water`), the velocity, the previous
feet (for the camera) and the glider's state.

### Gliding

The glider flies with aerodynamic lift and drag (`glider.rs`, maths in
[characters-math.md](characters-math.md) §1.1):

- **Open and close**: Space while falling (walking, in the air, not
  swimming, vertical speed below zero) opens them facing the look,
  keeping the body's velocity. Space again or Ctrl closes them; so do
  landing and water. Closed in the air the body keeps its horizontal
  speed (`carry`), fading over `carry_tau_s` until it lands.
- **Flight**: lift and drag from the angle of attack between the
  attitude and the relative wind (the velocity minus the world's wind,
  `WindField::sample` at the clock's step, so a replay meets the same
  gusts). Lift is linear to the stall (`stall_deg`), then falls to a
  flat plate's: too slow or pulled too hard, the glider drops and its
  nose falls. The wing is derived from `glide_ratio` at `best_mps` and
  `stall_mps`; nose down it dives to about 80 m/s.
- **Attitude**: a quaternion turned by a body angular velocity that
  chases the pilot's commands over `response_s`, scaled by airspeed
  (sluggish when slow). The pitch command sets an angle of attack
  (hands off: the best glide's); the nose turns into the airflow
  (weathercock), so a bank turns the flight path. With the aim steering
  (the default) the camera keeps the mouse's look and takes only the
  glider's bank as its roll (the mouse controls the glider, and the
  glider never overrides the mouse aim); with the two stick
  steerings it shows the attitude, roll included. The mouse runs at
  half the look's sensitivity while gliding (the A/B panel's "glider
  mouse sensitivity").
- **Steering** (`Steering`, carried by every input; the A/B panel's
  "glider steering"): *mouse aims* (the input's yaw and pitch are an aim
  the glider banks, up to `max_bank_deg`, and pitches to follow; A / D
  bank harder), *A / D bank* (A / D roll at `roll_dps`, the bank turns;
  the mouse stick pitches) and *mouse stick* (stick x rolls, y pitches,
  A / D yaw at `rudder_dps`). W / S pitch down / up in all three.
- **Boost**: Shift held provides continuous thrust along the nose at
  `boost_mps2`, fully until 10 m/s under `boost_top_mps` and fading to
  nothing at it.
- **Hits**: the box sweeps with the walk's sweep; a blocked axis loses
  its speed (the glider slides along the surface) and a speed into it
  over `crash_mps` closes the wings and stops the body.

The numbers are `player.toml`'s `[glider]` (`GliderParams`); the A/B
panel changes them live with the `lithium.glider_tune` command, so a
recording replays the tuning (a save keeps `player.toml`'s). One number is the
camera's, not the flight's: `shake_rad`, the shake in a 10 m/s wind at
the best glide speed (engine default 0.006 rad, the default pack 0.003; no more
in a stronger wind), an A/B slider ("glider shake") the app applies
without a command, saved to the pack.

## 5. Commands, determinism and recording

Existence and input are commands, game-defined
(`lithium_core::command::custom`), so they are logged, recorded and
replayed like every world change (`command.rs`):

- `lithium.spawn_entity`: the serial and the transform (1/4096 m,
  2^-16 turns), so the authority's player stands exactly where a
  replay's does.
- `lithium.despawn_entity`: the serial.
- `lithium.teleport_entity`: the serial and the feet's new position
  (1/4096 m as `i64`, so any point of the world; refused past the
  world's edge), issued by `EntitySystem::teleport` (the console's
  `/tp`, [console.md](console.md)). The system moves the feet at its
  next step through `Entities::set_transform`, which clears the speeds
  and puts the box down again; the heading and the input stay.
- `lithium.player_input`: the serial and the input, sent whenever it
  changes; the entity holds it until the next one.
- `lithium.glider_tune`: the glider's 12 numbers as their bits, for
  every player from the next step (the A/B panel's "Glider" fields).
- `lithium.player_state` (networking, `correct.rs`): the serial, the
  transform and the whole movement state as the entity save section
  writes them (every float as its bits), the input left as it is. A
  server issues it for each player about once a second
  (`EntitySystem::correction`); where every machine agrees it changes
  nothing, where a walker drifted (x86 against ARM) it puts the player
  back ([networking.md](networking.md) §9).

`EntitySystem::step_detached` runs one controller step on copies of a
player's transform and state, changing nothing else: a networked
client's prediction of its own player ([networking.md](networking.md) §9).

The handlers queue the change; the system takes it in at its next step.
The app's input and `/tp` are commands through the world like any other
(`player::issue_entity`), logged at the step they apply at, so a replay
applies them at the same step.
Motion is world state: the transform and `PlayerState` are saved and
hashed, so a recording carries the player's path and `--replay` must
end in `(match)`.

## 6. Saves

The entity system writes the save section `lithium.entities`
(`save.rs`, version 7; any other version is refused): the serial counter,
the last step's `World::entity_hash`, and per player its serial,
transform and `PlayerState`, every float as its bits, so a loaded world
continues bit for bit. `check_section` validates a section before the
app replaces its world; `load_section` installs it after
`World::apply_save`. A spawn queued between steps is taken in before
saving, as the next step would.

## 7. Extension points

| What | API | Default |
|---|---|---|
| Movement | `trait Controller { fn step(&self, c: &mut Control) }`, `ControllerRegistry::register(name, Arc<dyn Controller>)`, `EntitySystem::with_controllers`, `player.toml` `controller = "NAME"` | `walker` (`Walker`: walk, swim, glide, fly) |
| The player's numbers | `player.toml`, or a `PlayerConfig` built in code | the pack's file |

See [extending.md](extending.md) "Characters".

## 8. The player in the app

`lithium-app/src/player.rs`: `install` puts the entity system in the
session for the pack's `player.toml` (before the first step);
`PlayerView` spawns the player at start (after `--load` and `--record`)
or takes over a loaded save's, sends the input when it changes, and puts
the camera at the eye each frame: the feet between the player's last
steps by real time, half a step behind the simulation thread's beat
(`PlayerView`'s trail, ARCHITECTURE §4.5,
[simulation-math §13.1](simulation-math.md#131-the-camera-between-the-steps);
on a frame drawn without the world, along the position the thread
publishes, `PlayerView::follow_held`), `eye_m`
above them, the eye height eased over steps up and down while walking
on the ground (Settings > Camera "step smoothing", `prefs.toml`
`[camera] step_smoothing_s`, default 0.1 s, 0 snaps; never more than
one step `step_m` behind; jumps, falls, swimming and flight are not
eased). First person is the only view. `--fly` and the A/B frozen view keep a
detached camera. Offscreen runs have no player unless `--demo-player
stand|walk|fly` (a scripted input), so reference frames are unchanged.
The building tool refuses a placement over a player's box.

## Read next

[characters-math.md](characters-math.md),
[objects-physics.md](objects-physics.md) ("The player and other
boxes"), [networking-readiness.md](networking-readiness.md),
[extending.md](extending.md).
