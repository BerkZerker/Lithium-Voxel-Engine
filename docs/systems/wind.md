# Wind

How the wind works, in plain words. The formulas are on
[wind-math.md](wind-math.md).

## Contents

1. [The short version](#1-the-short-version)
2. [Where the wind comes from](#2-where-the-wind-comes-from)
3. [What the wind is made of](#3-what-the-wind-is-made-of)
4. [What the wind drives](#4-what-the-wind-drives)
5. [Gusts: the gust tool and other local wind](#5-gusts-the-gust-tool-and-other-local-wind)
6. [How foliage moves](#6-how-foliage-moves)
7. [What it costs](#7-what-it-costs)
8. [Switching it off](#8-switching-it-off)
9. [Configuring and extending](#9-configuring-and-extending)
10. [Where the code is](#10-where-the-code-is)
11. [Tests](#11-tests)
12. [Rejected designs](#12-rejected-designs)

## 1. The short version

There is one wind for the whole world. It blows from one direction at
a base speed, and two patterns of noise roll across the land with it:
big soft **gusts** (about 20 m across) and small quick **turbulence**
(about 2 m). Everything that needs "how hard is the wind blowing here,
now?" asks the same field: the grass and trees, the light shading on
foliage, falling leaves, the sound of wind and rustling leaves, the drag
on loose objects and the sea's waves. Clouds and fire read a rounded
copy of the base wind instead (§3), so the simulation stays exact. The
wind's strength and direction also **wander slowly** (calmer and
stronger spells, the direction drifting a little). Short local puffs
(**emitters**) can be added on top, which is what the gust tool does: it
bends the grass in a ring around where it hits.

The world stores only the wind's settings. The field is a formula of
position and time, so it takes no memory of its own.

## 2. Where the wind comes from

`World::wind.settings` (`WindSettings` in
`crates/lithium-core/src/wind.rs`) holds the numbers: direction, base
speed, gust strength, size and travel speed, turbulence strength and
size, and a noise seed. They are a world setting: every player shares
them, saves keep them by name and recordings replay under them.

A new world takes them from:

- the content pack's **`wind.toml`** (the default pack's:
  `crates/lithium-content/pack/wind.toml`): speeds, gust and turbulence sizes
  and the slow cycle (§3); keys the file leaves out get the engine's
  defaults (3 m/s, gusts of 3 m/s, turbulence 0.8 m/s, the cycle off,
  which is what `content/example/wind.toml` writes out);
- the generator for the direction and the seed
  (`GeneratorPipeline::default_wind`): the wind blows along the way the
  generated grass is combed at the origin, so gusts bend the grass the
  way it already leans (a pack can name `direction_deg` instead);
- the command line on top (`--wind-dir`, `--wind-speed`,
  `--wind-gust`).

A world keeps its wind in its saves, so a change to `wind.toml` shows
in new worlds. The file's `[sea]` table is the sea that wind raises
(`World::sea`, [water.md](water.md) "Waves"): a world setting kept the
same way.

## 3. What the wind is made of

The wind at a point is the sum of three parts:

1. **The prevailing wind**: the direction times the base speed.
2. **Gusts and turbulence**: two layers of smooth noise that slide
   downwind. The gust layer makes the wind along the direction stronger
   or weaker by up to the gust strength (with the defaults the speed
   swings between calm and 6 m/s, never backwards); the turbulence layer
   wobbles it sideways a little, moving a bit faster and slightly off
   the main direction so the small detail changes inside a gust.
   Because the pattern travels, you see a gust roll across a meadow.
3. **Emitters**: local sources added on top (§5).

**The slow cycle** (`[cycle]` in `wind.toml`, `WindCycle`): the
prevailing wind's strength wanders over spells of about `period_s`
(the default pack: 40 s, with gentler swells a third as long on top) by
up to `strength` of itself either way (0.45: from about half to one and
a half times), and its direction by up to `veer_deg` (15°) over twice
the period. Speed, gusts and turbulence all scale together, so a strong
spell has stronger gust waves and livelier grass, and a calm spell
lets the meadow settle. It is a smooth noise of the world clock's step
in integers, so every machine and every replay sees the same cycle.
The gust and turbulence patterns keep sliding along the settings'
direction at their own speed (turning them would make them jump); the
cycle turns the push. `strength = 0` and `veer_deg = 0` turn it off.

**Storms** (`[cycle]` `storm_every_s`, `storm_s`, `storm_strength`): each spell
of `storm_every_s` seconds holds one storm of `storm_s` seconds,
starting where a hash of the world's seed and the spell puts it, so
storms come irregularly, between `storm_every_s - storm_s` and
`storm_every_s + storm_s` apart. A storm multiplies the cycle's
strength by up to `storm_strength`, rising by a smoothstep over its
first quarter and dying down over its last (`WindCycle::storm_at`).
Everything that reads the wind of the moment follows: the waves (their
height goes with the wind), the sway, the glider, drag and the wind's
sound; the simulation's rounded wind does not. The default pack has one
storm in every 10 minutes, 2 minutes long, 4.5 times the wind (3 m/s
to 13.5 m/s, the cycle's wander on top). The engine's default is none
(`storm_every_s = 0`). A world keeps every wind setting in its saves
by name; a name a save lacks keeps the loading world's value (its
pack's).

**Weather by command** (`crates/lithium-core/src/wind/weather.rs`): `/weather storm [seconds] [ramp]` blows a
storm for a while, `/weather clear [seconds] [ramp]` stills the wind
for a while (a scheduled storm included), and `/weather` reads the wind
of the moment and what blows it. Both lengths default to the pack's
storms (`storm_s`, its first quarter); the ramp is at most half the
length. The console issues a `SetWeather` command (`CommandKind`), so the weather is logged, recorded, replayed and sent to
every client; the server's policy refuses it from clients unless
`--allow-weather` (as the time of day, `--allow-time`). The world keeps
the last command's weather (`WindField::weather`: its kind, steps and
the storms' multiplier it started from) and saves it with the wind
settings (`weather*` names). While it lasts it blends from the wind of
the moment it was issued into its own (the pack's `storm_strength`, or
1 for a calm) over the ramp, and back into the schedule's over the ramp
before it ends, so a command never jumps the wind, even over another
command. A pack without storms (`storm_strength = 1`) refuses
`/weather storm`.

The time is the world clock (plus the fraction of a step the frame is
drawn at), never the computer's clock, so a replay shows the same wind.

There are two copies of the noise, by design:

- a **floating-point** one (`WindField::sample`, and its GPU twin
  `wind_gust` in `frame.wgsl`) for everything cosmetic or physical:
  shading, sound, leaves, drag;
- an **integer** one (`lithium_core::sway::noise`, GPU twin in
  `foliage.wgsl`) on the same lattice and seed, for the foliage
  sway, which must come out bit for bit the same on the CPU (picking)
  and every GPU.

The fire rule needs a wind that is exactly the same on every machine,
so it reads only a rounded version of the settings: one of 16
directions and the speed in quarter metres per second
(`PrevailingWind`). Gusts and the slow cycle never reach the simulation;
the clouds drift with the rounded wind too.

## 4. What the wind drives

| What | What it reads | Where |
|---|---|---|
| Grass, flowers and trees bending | the field at each 0.5 m patch with the cycle and the four strongest emitters, as integers (§6) | `lithium_core::sway`, the "sway" GPU pass |
| Light rolling over foliage (brighter tips in a gust, darker in a lull) | the gust layer at the pixel, stronger in a strong spell | `material.wgsl` `wind_albedo`, in the primary pass |
| Far grass shimmer (past 10 m the grass colour flickers with the sway) | the base speed and the blades' swing | `foliage.wgsl` `sway_shimmer` |
| Falling leaves (how many shed near the camera, how they drift) | the whole field, emitters too | `lithium_sim::particles` (`leaves.rs`) |
| Sound: the open-air wind, leaves and grass rustling, shore lapping | the whole field at the listener and each sound cluster; the grass swell follows the visible gust | `lithium_audio` layers |
| Loose objects pushed by drag | the whole field at the object | `object::drag`, the physics' `WindDrag` force |
| The sea's waves on still water (smooth; the drawn sea matches the simulated one) | the settings' direction and their speed times the storms' multiplier set the sea's direction, height and length (`SeaSettings::params`, `wind.toml` `[sea]`); `WindField::sea_speed` (the same without the slow cycle's lulls) the crests' white | `lithium_core::sea`, `lithium-app` `water.rs`, `ocean.wgsl`, `wave_map.wgsl`, `water_waves.wgsl` |
| Spray off the sea's crests | the sea's wind and direction (`WindField::sea_speed`) | `passes/spray/water.rs`, `spray_water.wgsl` |
| Cloud drift | the rounded wind (no cycle) | `CloudDrift` |
| Fire spreading downwind | the rounded wind | `lithium_sim::rules::fire` |

## 5. Gusts: the gust tool and other local wind

An **emitter** is a puff of wind with a centre, a radius, a peak speed
and an envelope (it builds up, holds, then fades, counted in clock
steps). Four shapes: **blast** (outward, an explosion's breath),
**vortex** (round a vertical axis), **updraft** (straight up) and
**directional** (one way, like a fan). At most 64 live at once; each is
dropped when its envelope ends (`lithium_sim::wind::Emitters`).

The **gust item** (hotbar, right click) issues the content pack's gust
preset (`tools.toml` `[[gust]]`; the default pack's `blast`: 6 m reach,
12 m/s, a quarter-second build-up, half a second strong, a second to
fade) at the crosshair. It goes through the command path
(`CommandKind::Gust`), because it pushes objects and so must reach
replays and other players. It also raises the pack's `gust` sound event
(silent when the pack has no samples for it).

What a gust moves: loose objects, falling leaves, the rustle sound and
the foliage. The four strongest live emitters (blast, vortex or
directional; an updraft pushes nothing sideways) bend the grass and
trees within their radius, a blast outward in a ring (strongest about
half way out, nothing right under the centre), a vortex round its
centre, as the envelope builds and fades (`sway::SwayEmitter`).

## 6. How foliage moves

Materials flagged `blade` (grass, flowers) or `tree` (trunks, branches,
leaves) in `materials.toml` sway; everything else stays put.

- **Every 0.5 m patch of ground** (a brick column) gets one sway amount
  per frame from the wind at its centre: the gust bends things
  downwind, the turbulence wobbles them, and a steady **swing** (a
  back-and-forth of about 1.4 s for grass and 4 s for trees, out of step
  from patch to patch) keeps every blade moving whenever the wind
  blows. All three follow the slow cycle, and the strongest gusts from
  the gust tool add their push (§5).
- **How far a voxel moves** depends on its height above the ground:
  the foot of a blade stays put, the tip moves most (up to 3 voxels for
  grass, 4 for a tree's crown). Moves are whole voxels, so foliage stays
  crisp.
- **Leaves flutter** one voxel back and forth on top of the tree's bend,
  neighbouring leaves in opposite phase.
- **Far away** (level 1, 60-120 m) grass moves a whole coarse voxel at a
  time, and past 10 m its colour shimmers with the swing (shading only).
- **The rest lean**: the generator combs the grass (each blade leans up
  to 2 voxels along a slowly turning direction, `Fields::wind_angle`);
  the sway only adds to that lean, and only relative to the prevailing
  wind, so a steady breeze shows the generated meadow as it is.
- **No flicker**: a voxel that sits on the edge between two positions
  would flip back and forth every frame, so the GPU holds each patch's
  sway until the wind has moved a quarter voxel past the edge.

**How it is drawn.** The tracers never move anything. A compute pass
(`passes::sway`, shaders `sway_field.wgsl` and `sway_rewrite.wgsl`)
rewrites the GPU copy of the foliage bricks near the camera (levels 0
and 1) so they hold the swayed voxels, and every ray then walks the
world as usual. It keeps an untouched copy of each foliage brick (the
rest copy) to rewrite from, works out per patch whether anything
changed since last frame, and rewrites only the bricks and rows that
did. A voxel swaying into an empty brick gets a GPU-only brick so it is
not cut off.

The CPU can compute the same swayed world (`World::swayed_voxel`), so
picking with the brush hits the blade on screen. The swayed voxels are
presentation only: never written to the world, saved or hashed.

The light pages hold the world at rest: a swaying voxel reads its rest
face's baked light, and its samples trace from where it is shown
([lighting.md](lighting.md), "Light pages").

Motion vectors carry the sway (and the leaves' flutter), so the denoiser
and TAA follow a leaning blade instead of smearing it.

## 7. What it costs

| Part | Cost |
|---|---|
| The sway pass | one field pass per brick column and one check thread per brick slot; only bricks whose signature changed are rewritten (§6). It does not run with the wind or the sway off. |
| Gust shading on foliage | a few integer-lattice hashes per foliage pixel in the primary pass (the turbulence layer is left to the CPU sway) |
| The light pages' rest places of swaying voxels | lookups and the samples' forward map ([lighting.md](lighting.md), "Light pages") |
| The slow cycle | three one-dimensional noise values a frame on the CPU |
| Emitters in the sway | up to four distance tests per brick column in the field pass, and the bricks within a gust's radius rewritten while it lasts |
| CPU | the sway's per-frame numbers, a few hundred field samples for sound and leaves, drag per awake object |

The sway pass has its own GPU timing entry (`sway`), shown with the other
passes in the timings and `--bench` output.

Memory: a rest copy is 272 bytes for a foliage brick (a 4-bit palette),
with slots for half the brick pool's size. GPU-only receiving bricks are
a quarter of the pool's slots, fixed with the other GPU buffers
(ARCHITECTURE §6.3). The bench reports those in use (`sway_receivers`).

## 8. Switching it off

- **"draw the wind"** (F1 overlay) or `--wind off`: no gust shading and
  no sway; the frame is byte for byte the one without wind. The world's
  wind still blows for fire, leaves, sound and drag.
- **Settings > Video > "foliage animation"** (a per-machine choice
  saved in `prefs.toml`; `--sway off` for one session): keeps the gust
  shading and stops the sway; the sway pass stops running.
- **Calm air**: a pack or game that sets the speeds to 0
  (`WindSettings::calm`) has no gust shading and no wind-driven sway.
  Emitters still bend foliage.

## 9. Configuring and extending

All but `seed` are keys of the pack's `wind.toml` (`WindPack`); the
world keeps them in `WindSettings`, saved by name.

| Setting | Default | What it does |
|---|---|---|
| `direction_deg` (`--wind-dir`) | the grass comb at the origin | where the wind blows to, degrees from +x towards +z |
| `speed` (`--wind-speed`) | 3 m/s | base speed |
| `gust` (`--wind-gust`) | 3 m/s | gust strength (0: calm, no gust waves) |
| `gust_scale_m`, `gust_speed` | 20 m, 3 m/s | gust size and travel speed |
| `turbulence`, `turbulence_scale_m` | 0.8 m/s, 2 m | small wobble |
| `seed` | from the world seed | noise seed |
| `[cycle]` `period_s`, `strength`, `veer_deg` | 40 s, 0, 0 (off; the default pack 40 s, 0.45, 15°) | the slow wander of strength and direction |
| `[cycle]` `storm_every_s`, `storm_s`, `storm_strength` | 0 (none), 120 s, 1 (the default pack 600 s, 120 s, 4.5) | storms: one a spell, the wind that many times as strong |
| `sway.toml` | per class gains, bend height, largest move, swing, leaf flutter, level 1 and far shimmer | how foliage answers the wind (the pack's look) |
| `tools.toml` `[[gust]]` | `blast` | gust presets the gust item can issue |

How a game uses it:

- **Change the wind**: set `World::wind.settings`; fire and everything
  else follow on the next frame or tick.
- **Add local wind**: issue `CommandKind::Gust` (anything players cause)
  or, for cosmetic effects the simulation never sees,
  `lithium_sim::wind::Emitters::spawn`.
- **Read the wind**: `world.wind.sample(position, time)`, or
  `world.wind.at(time)` for many samples at one moment.
- **Make something sway**: flag its material `blade` or `tree` and tune
  `sway.toml`.

## 10. Where the code is

| Piece | Where |
|---|---|
| The field, settings, emitters, the rounded wind | `crates/lithium-core/src/wind.rs` |
| The slow cycle; storms and weather commands; the pack file | `crates/lithium-core/src/wind/cycle.rs`, `weather.rs`, `pack.rs` |
| Emitters in the sway | `crates/lithium-core/src/sway/gusts.rs` (WGSL `sway_gust` in `sway_field.wgsl`) |
| The sway: definition, integer noise, per-frame numbers, settings | `crates/lithium-core/src/sway.rs`, `sway/` |
| Emitter lifetimes | `crates/lithium-sim/src/wind/` |
| The gust command and presets | `crates/lithium-core/src/command/gust.rs` |
| The GPU wind uniform | `crates/lithium-render/src/wind.rs` (WGSL `WindUniform` in `common.wgsl`) |
| The sway pass and its bookkeeping | `crates/lithium-render/src/passes/sway.rs`, `gpu_world/sway.rs`, `gpu_world/sway/` |
| Shaders (`crates/lithium-render/shaders/`) | `frame.wgsl` (float noise), `material.wgsl` (gust shading), `foliage.wgsl` (integer noise, shimmer, sway motion vectors), `sway_field.wgsl`, `sway_rewrite.wgsl` |
| The app: flags, the gust item, per-frame wiring | `crates/lithium-app/src/wind.rs` |

## 11. Tests

| Test | What it proves |
|---|---|
| `wind_tests.rs` (core) | the field is pure and seeded, gusts scroll downwind, precision holds after 10^6 s, emitters fall off and fade, the rounded wind matches its table, settings round-trip by name, the sea follows the storms and not the slow cycle |
| `wind::cycle::tests::*`, `wind::weather::tests::*`, `wind::pack::tests::*` (core) | the cycle is off by default, smooth, bounded, swings both ways over ten minutes, scales and turns the push but not the scroll or the rounded wind; a commanded storm or calm rises, holds and falls without jumps, also over another command; `wind.toml` round-trips and refuses bad values |
| `sway::gusts::tests::*` (core) | a blast pushes grass outward in a ring and nothing under its centre, a vortex turns it, faded or updraft emitters push nothing, the strongest four are kept in a fixed order |
| `sway::tests::*` (core) | the integer noise follows the float one, moves are bounded and keep blades whole, feet stay, every blade swings, the hold stops flicker, leaves flutter |
| `raycast::tests_sway::*` (core) | the CPU picking walk against a brute-force stepper over the swayed world |
| `crates/lithium-render/tests/gpu_sway.rs` (GPU, `--ignored`; runs on lavapipe too) | the GPU's rewritten bricks equal the CPU's swayed world, with the slow cycle on and a fading blast and a vortex over the meadow, also while windows move and bricks change |
| `rules::fire::tests`, `tests/fire.rs` (sim) | fire spreads downwind of the world's wind |
| `object::drag::tests::*` | the drag table of wind-math §11 |

## 12. Rejected designs

| Rejected | Why |
|---|---|
| Moving voxels inside the trace (every tracing pass displaces) | exact, but every ray pays for it; the rewrite pays per changed brick instead |
| Re-leaning blades on the CPU near the camera | main-thread cost while streaming and invalidated light caches; the GPU rewrite replaces it |
| Tilting foliage normals downwind in gusts | changes few pixels by little, and unequal foliage normals stop the denoiser's edge test |
| A thin all-air brick kept in the CPU world beside foliage | presentation state in the world model; GPU-only receiving bricks instead |
| A terrain-aware wind grid | wind shadows behind hills for a small visual gain |
| Gusts in simulation state | floating-point noise in lockstepped state; fire reads the rounded wind |
