# Audio

The sound engine: an ambience that the voxels themselves drive, reverb and
occlusion traced through the same voxels, and event sounds from what the
world does. Presentation only: it reads the world after each frame's
simulation steps and never writes it.

Every sound is synthesised by a procedural voice. The packs in this
repository ship no sample files; a pack may bind recorded samples to
events and ambience categories, with the procedural voice of each sound as
its fallback (§9).

The equations, constants and tests are on [audio-math.md](audio-math.md).

## Contents

1. [Where it sits](#1-where-it-sits)
2. [One frame](#2-one-frame)
3. [The sound map](#3-the-sound-map)
4. [Aggregation: virtual emitters](#4-aggregation-virtual-emitters)
5. [Categories, layers and voices](#5-categories-layers-and-voices)
6. [Acoustics: the room and occlusion](#6-acoustics-the-room-and-occlusion)
7. [Events](#7-events)
8. [Output and mixer](#8-output-and-mixer)
9. [Content: sounds.toml and samples](#9-content-soundstoml-and-samples)
10. [Presentation only](#10-presentation-only)
11. [Diagnostics and the listen set](#11-diagnostics-and-the-listen-set)
12. [Configuring and extending sound](#12-configuring-and-extending-sound)
13. [Rejected designs](#13-rejected-designs)
14. [Tests](#14-tests)

## 1. Where it sits

```
 lithium-app ──> lithium-audio ──> lithium-sim, lithium-core
 lithium-content ──> lithium-audio (sounds.toml)
                     kira 0.12 (mixer, spatial tracks, cpal/CoreAudio/ALSA)
                     fundsp 0.23 (noise colours, state-variable filters)
                     hound (offline WAVs)
```

`lithium-audio` (`crates/lithium-audio/`) has no GPU code and runs
headless: its tests need no audio device. The app owns one
`AudioEngine` (`crates/lithium-app/src/audio.rs`), created with the scene
and updated once per frame right after `Session::update` returns.

Three threads take part:

- **The main thread** keeps the sound map current, aggregates it into
  virtual emitters, traces the acoustic rays at 10 Hz and writes levels
  and parameters.
- **A counting thread** (`lithium-audio-map`) counts the voxels of chunks
  as they stream in; the main thread only copies their bricks to it.
- **The audio thread** (cpal's, through kira) synthesises and mixes.

## 2. One frame

`AudioEngine::collect` takes what the world's observer recorded since the
last frame (`lithium_core::observe::Observer`: brick changes, applied
commands, physics impacts) by swapping buffers. `AudioEngine::update`
then:

1. patches the sound map with the changed bricks and queues newly
   streamed chunks (`soundmap.rs`): each changed brick and the one
   below it (whose surface it may open or close) recounted once, on the
   pool, and applied in the order of the changes;
2. every 0.1 s gathers the water simulation's flow and foam per chunk
   (`WaterSim::for_each_flow`, per brick with moving water the
   summed `(|vx| + |vz|) / FLOW_UNIT_M_S` times the water mass in
   voxels, in flux units of 0.00366 m/s per fill unit per
   step; `for_each_foam`, the
   summed foam of a brick's voxels);
3. aggregates every category into its virtual emitters and asks each
   category's layer for a level and voice parameters (`aggregate.rs`,
   `layers.rs`);
4. every 0.1 s traces the acoustic rays: the room around the listener and
   the occlusion of a third of the sounding emitters (`acoustics.rs`);
5. turns observed commands, impacts, rule triggers, objects entering
   water, the walker's footfalls and the cave's drips into events and plays
   them (`engine_events.rs`);
6. writes each voice's level and parameters (lock-free atomics) and each
   emitter's position, low-pass cutoff and reverb send (kira commands),
   pausing tracks that have been silent for half a second.

**The frame** (`frame.rs`). Every position the
engine keeps or computes (emitters, events, the room's drips and
detours, the acoustic and occlusion rays, the sound map's reach, the
water flux centroids) is `f32` metres in an
`AudioFrame`: from the lattice point nearest the listener
(`lithium_core::coords::lattice_anchor`), never from the world origin, so
panning, distances and occlusion keep their precision anywhere in the
world, so pan angles hold at 1,000 km. Within 512 m of the origin the anchor is zero. When the listener crosses into the next 1,024 m cell the frame
moves and `AudioEngine::reframe` carries every kept position by the
whole lattice step (exact); the backend gets the listener and the
emitters in the frame, so their glides stay consistent. Inputs are `f64`
world metres (`ListenerPose`, `Walker::feet`, `SoundEvent` positions,
`observe::Splash`); world reads go back through the frame
(`AudioFrame::voxel`, `to_world`, `ray`). `tests/far.rs`: 1,000 km out
the emitters are placed bit for bit as at the origin, and they glide
across a cell edge.

## 3. The sound map

For every level 0 chunk within 48 m of the listener the map holds how
many voxels of each *slot* it contains: one slot per category that counts
materials (leaves, grass, fire), one per `sounds.toml` rule (the
materials a rule makes appear), and two internal ones: **surface water**
(liquid voxels with open air above) and **dry ground** (solid voxels with
open air above). A 256-entry table maps each material to its slots
(`SlotTable`). Per brick the counts are kept sparsely (bricks that count
nothing take no room), so a changed brick is recounted alone and its old
counts subtracted.

Chunks enter the map when they stream in or come within reach: the main
thread compares the level 0 table's chunk references with a snapshot, copies
a new chunk's bricks into a reused buffer and hands it to the counting
thread (at most 24 chunks a frame; uniform chunks are counted directly,
and a uniform chunk under a closed one is skipped). Changes arrive from
the observer's brick changes, in application order. Offline runs and
tests wait for the counting thread (`AudioEngine::settle`), so they do
not depend on its timing.

The map is a `BTreeMap` keyed by chunk in column order (x, z, y): every
pass over it runs in a fixed order, so float sums are reproducible, and a
column's chunks are adjacent (the birds' canopy test reads the ground
height per column).

## 4. Aggregation: virtual emitters

Hundreds of sounding chunks become a fixed budget of voices (Tsingos et
al. 2004). Per category, four **quadrant
emitters** sit around the listener on the world's diagonals (north-east,
north-west, south-west, south-east; north is -z). Every chunk adds its
weighted count, attenuated with distance, to the two quadrants nearest
its direction, split by the square of the cosine of the angle: the
shares sum to one, so a chunk that crosses a diagonal as the listener
walks moves smoothly from one emitter to the next and an emitter never
swaps identity. Each emitter sits at the energy centroid of its share;
fire and flowing water add a **hero** emitter at their strongest chunk
within 24 m (kept unless another becomes 1.5 times stronger), taken out
of the quadrants. Positions glide (a quarter-second time constant);
levels glide in the voices. Listener categories (the open-air wind, the
cave bed) have one emitter around the listener.

## 5. Categories, layers and voices

| Category | Counts | Layer: level and parameters | Voice |
|---|---|---|---|
| wind | the listener | sky openness times the wind speed at the listener to the 1.5 | pink noise in a band that wanders with the gusts, a low body at high speed |
| glide | the listener, while the glider's wings are open | the airspeed over 20 m/s to the 1.5 (not gated by openness: the air at the ears) | the wind voice, its band rising with the airspeed |
| leaves | `leaves`, `dark_leaves` | square root of the energy times the wind at the cluster to the 1.5; brightness with the wind | band-passed noise with a texture of leaf ticks and gust swells |
| grass | blade and flower materials, within 14 m | as leaves, times the gust octave at the cluster (the swell rolls with the visible gust wave) | a brighter, softer rustle |
| fire (hero) | `ember`, `ember_dying` | roar from log(1+n), crackles per second from n^0.7 | a flickering low roar, crackle grains, a hiss |
| water_flow (hero) | the water simulation's flow (speed times mass, in flux units) | log(1 + flux) | mid-band noise with rising sine bubbles |
| white_water | the water simulation's foam | square root of the foam | broadband, high-passed churn |
| shore | surface water, full weight where the chunk has dry ground | moved by the wind | slow jittered swells of low noise with bubbles |
| birds | leaves in canopies (2000 voxels or more, 3 m above their column's ground) | the hour (dawn and dusk choruses, none at night), quiet for 20-60 s after an explosion or near a fire | a chirp synth; each emitter's seed picks a species |
| insects | grass and leaves, within 24 m | by night | a few crickets: narrow tones pulsed in chirps |
| cave | the listener | enclosed (above 0.75) and closed to the sky (openness under 0.12) | a low room tone and drips |

The *layer* (`AmbienceLayer`) is the driver: it turns an emitter's energy
and the world (wind, hour, openness, enclosure, startle) into a level and
up to six voice parameters. The *voice* (`Voice`) renders on the audio
thread, reading its level and parameters from atomics
(`VoiceControls`) and smoothing them, so a value written once per frame
never clicks. Voices are built by name from the `VoiceRegistry`;
every default voice is fundsp noise and filters plus fixed grain pools,
and skips its work while silent.

## 6. Acoustics: the room and occlusion

Acoustic rays cast through the voxel world feed diffuse-field
equations (`acoustics.rs`, maths on [audio-math.md](audio-math.md) §4-5):

- **The room**: 64 rays from the listener, a golden-angle sphere rotated
  by a hashed rotation each update, through `World::trace` up to 64 m.
  They give the visible volume and surface (escaping rays as Sabine's
  open windows), the mean free path, the mean absorption from the hit
  materials' `sounds.toml` values, Eyring's decay time, the critical
  distance, a pre-delay, **sky openness** (the wind bed's gate) and
  **enclosure** (the cave bed's gate), and drip points on downward-facing
  stone overhead. Smoothed over half a second.
- **Occlusion**: per emitter, four rays to points jittered around it. A
  blocked ray passes the wall material's transmission over the wall's
  thickness (a ray cast back from the emitter's side finds it); when all
  four are blocked, detour points above and beside the obstacle are
  probed and refined, and Maekawa's barrier formula gives the loss over
  the edge. The result is the direct path's gain and low-pass cutoff (20
  kHz open, 600 Hz closed). A third of the emitters are updated each time.
- **Reverb**: the decay time picks two of four fixed reverb slots (0.3,
  0.8, 1.8 and 4 s) and crossfades them on a log scale (§8); each emitter
  sends to it by its distance over the critical distance, times the
  enclosure (outdoors the send nearly vanishes, in a cave it is strong).

The CPU raycast costs about a microsecond per acoustic ray and an update
is on the order of a hundred rays, so the rays run on the main thread.

## 7. Events

One-shot sounds play on a fixed pool of event voices (16 by default, the
machine settings' voice budget; the oldest is reused). The main thread
writes a kind and its parameters into a voice's atomics and bumps its
trigger; the voice synthesises the event from a few parts (a noise burst
in a band that rises with hardness, a thump that falls with it, a
resonance that rings, grains for crunch and debris). Nothing is
allocated per event. Each event gets one occlusion ray and the room's
send. Silent event voices pause.

| Event | From |
|---|---|
| dig, place | applied brush edits (the observer records the material the region held before a dig) |
| break | a destroy's broken voxels, per material, sized by count |
| explosion | `SoundEvent::Explosion`, emitted by a game; startles the birds |
| tool | a destroy by a pack tool with a `[tool.NAME]` sound (pickaxe clink, shovel and trowel scrape), on top of its breaks; the destroy's tool is named by matching its parameters against the presets the engine was given (`AudioContent::tools`, `AudioEngine::set_tools`) |
| impact | physics contacts approaching faster than 1 m/s (a presentation-only report in the observer, the hardest per object per step, at most one per object per 0.15 s) |
| splash | objects and the walker entering water; the water simulation's `observe::Splash` events (impact wakes, objects striking still water, blasts under water), sized `clamp(0.7 cbrt(E / 1000 J), 0.2, 2)` from the energy |
| footstep | the walker's cadence (a beat that follows the body's own speed, [audio-math §7a](audio-math.md#7a-footsteps)), a landing after a real fall, softer and duller when slow, the material under the foot, a swish through foliage |
| rule | `sounds.toml` rules: the simulation (or a command) made a rule's materials appear in a chunk (fire catching, burning out), at most one per chunk per 2 s |
| drip | the cave layer's drip rate, at the room's drip points |
| gust, cut | the `Gust` and `Cut` commands, by the named events `[event.gust]` and `[event.cut]` |
| custom | a game's `SoundEvent::Custom { name, .. }`, by `[event.NAME]` |

## 8. Output and mixer

`AudioBackend` is the output: create emitters with their voices, move the
listener, place emitters (position, cutoff, send, active), set the room
and the volumes. The built-ins:

- `KiraBackend` (cargo feature `playback`, on in the `lithium` binary):
  kira 0.12 on the default audio device through cpal (CoreAudio on
  macOS, ALSA on Linux, which needs `libasound2-dev` to build). A machine
  without a device gets a warning and the null output, never an error.
  On Linux kira is handed the device opened, which turns off its check
  of the default device every 500 ms: each check opened the ALSA default
  PCM through PipeWire, spawning a new context with real-time threads
  twice a second and stalling the main thread. PipeWire's default PCM
  follows the default sink itself; a lost device still restarts on the
  default.
- `NullBackend`: accepts everything, plays nothing (`--no-audio` skips
  the engine altogether; offscreen frames run it on this).
- `CaptureBackend`: the same kira mixer on a kira `Backend` that hands
  the `Renderer` to its owner, who pulls frames into memory and writes a
  WAV (`--audio-render`).

The kira mixer gives each emitter a sub-track under an ambience or an
events group: spatial tracks pan with a strength of 0.7 (a cross-feed
that avoids harsh hard-panned stereo on headphones) and no
kira distance attenuation (the aggregation already applied it); a
low-pass filter per emitter for occlusion; a send to the reverb track,
whose `ReverbBank` effect holds the four fixed FDN slots; a peak limiter
on the main track (-1 dBFS). Kira spatialises every frame of every
running track, so tracks that have been silent are paused.

**Music.** A service inside the engine (`music/`): the pack's `music.toml`
lists tracks (`[[track]]` rows with a name and a file relative to the pack
directory; the packs here list none, so they play no music); `MusicService` waits (`first_delay_s`, then a gap of
`gap_s` between tracks), picks a track by weight (never the one just
played unless it is the only one), starts it through
`AudioBackend::play_music` (kira streams it, one pass, not a loop; its
own sub-track outside the emitters with a low-pass, an echo and a
reverb send, never spatialised), fades it in and out (`fade_in_s`,
`fade_out_s`) and waits again. While it plays the level swells between
near silence and a quiet peak and the balance wanders (`swell`, off
plays the track at its own level), the user's `music_db` and the
track's `gain_db` are added, and the place colours it from the acoustic
state the engine already holds (`MusicEnv`: enclosure, reverberation
time, sky openness, whether the head is in water, the wind and gust
wave at the listener):

- **Cave**: enclosed and ringing, the music is low-passed to
  `cave_cutoff_hz`, sent wetter into the room's reverb and echoes
  (`echo_s`, `echo_feedback_db`, `echo_mix`); a closed but dead room
  echoes much less.
- **Water**: head under water, the music is quieter and muffled to
  `water_cutoff_hz`, its cutoff wanders and its level wobbles (the
  burble).
- **Wind**: from `wind_mps[0]` the music breaks into patches, dips of
  `patch_db` in level and brightness that come and go, and each gust
  ducks it by `gust_db`; shelter from the wind keeps it whole.

The blends move over a second or two (a cave in 1.2 s, out in 2 s,
water in 0.35 s). Output without music (null, and the capture output
unless a test plays a file) refuses `play_music`: the track is skipped.
Offscreen frames and `--audio-render` have no music. A pack built into
the binary has no directory and so plays no music; the tracks are read
from the pack's directory. `M` mutes everything; `Shift+M` only the
music (the clock runs on; both also in the settings menu's Audio tab,
kept in `prefs.toml`). A track that fails to open is a warning and is
not tried again; a stream that ends early is silence until the next
pick.

## 9. Content: sounds.toml and samples

`<pack>/sounds.toml` (required; `SoundTable::from_toml`, keyed by names,
never ids):

- `[defaults]` and `[material.NAME]`: absorption and transmission in
  three bands (low, mid, high; the mid band sets an occluded sound's
  loudness, the high band how dull it gets, the low band is not read),
  and the footstep, impact, break, dig and place sounds.
- `[category.NAME]`: `materials` or `flags`/`not_flags`, or `from` other
  categories, or a `source` (`listener`, `water_flux`, `foam`, `shore`);
  the `driver` (a layer's name), the `voice`, `radius_m`, `gain_db`,
  `hero`.
- `[rule.NAME]`: `appears` / `disappears` materials and the `event`
  (fire catching, fire dying).
- `[tool.NAME]` (`tools.toml` names) and `[event.NAME]` sounds (the
  engine's `splash`, `swish`, `gust`, `cut`, `drip`; a game's own).
- `[footsteps]`: the footstep cadence and level (below).
- `[sample_set.NAME]`: `files`, `gain_db`, `gain_jitter_db`,
  `pitch_jitter`, `lowpass_hz`, `pick`, `loop`, `crossfade_s`,
  `layer_param`, `layer_range`.

A **sound reference** names its procedural voice with parameters and,
optionally, a sample set: `{ procedural = "step", hardness = 0.9,
samples = "step_stone" }`. The set plays when any of its files loaded;
otherwise (no file, a file that fails to decode, a pack without a sample
source, or `--audio-samples off`) the procedural voice plays, so a pack
that ships no files still sounds and nothing breaks. A missing or broken
file is logged once (`SampleBank` remembers the failure), and a set left
with no file once more. A reference with only `samples` is silent
without them.

**Adding samples to a pack.** Put the files under the pack (conventionally
`sounds/`), declare `[sample_set.NAME]` tables in `sounds.toml` and name a
set from a sound reference with `samples = "NAME"`. Every file a set names
must have a `[[sample]]` entry in `sounds/LICENSES.toml`:

```toml
[[sample]]
file = "sounds/step/stone_1.ogg"
source = "https://example.org/the-source-page"   # a URL, or "generated"
author = "who made it"
licence = "CC0"                                  # or "CC BY" (a version suffix is fine)
notes = "trimmed and normalised"                 # optional
```

Only CC0 and CC BY are accepted (`ACCEPTED_LICENCES`, `licence_accepted`:
never the NC, SA or ND variants, because games built on Lithium may be
sold). A pack whose sets name a file with no entry, or an entry under
another licence, is refused at load (`check_licences`,
`SampleError::Unlicensed` and `SampleError::Refused`). `LICENSES.toml` is
read only for a pack loaded from a directory and only when it names at
least one file; a pack with no sample sets needs none. Decoding does not
resample or normalise, so prepare files at the level they should play and
at their natural rate.

**Sets and picks.** Every set a reference names is decoded once when the
engine starts (Ogg Vorbis, WAV or FLAC through kira's symphonia, in
parallel, indices in file order) into 16-bit mono frames in a
`SampleBank`, mixing stereo down; `SampleLibrary` resolves the sets. Per
play an event set picks its file by `pick`: `shuffle` (the default: at
random, never the same file twice in a row), `random`, `round_robin`, or
`strength` (files ordered soft to loud, chosen by the event's strength:
an impact's speed, a break's size, a footstep's pace, with a neighbour
at random); then it varies the pitch by `pitch_jitter` and the gain by
`gain_jitter_db`, all from `lithium_core::hash` of the play count
(presentation only). The event voice reads the file with linear
interpolation at the file's rate over the mixer's (44.1 over 48 kHz)
times the pitch, and fades the last 3 ms.

**Footsteps.** `[footsteps]` in `sounds.toml` sets the cadence (steps per
second from speed, the first step of a walk, how long a pause keeps the
beat), the landing rule (a stair is not one), the level and brightness
by speed, a fade-in and a length cap. The beat is a phase that advances
with the player's own speed, not the distance a frame moved, so pushing
against a wall or climbing a stair stays silent. The ground is the
majority material under five points around the foot, and a set's
`lowpass_hz` takes the brightness off a recording (sand, stone).

**Levels.** A set's `gain_db` is added to the sound's own level. Setting
it to the difference from the procedural voice's level
([audio-math.md §8](audio-math.md#8-samples-picks-variation-loops),
"Calibration") keeps the mix balanced whether or not the files play.

**Loops.** A category voice with a set plays `SampleLoop`
(`voices/sample_loop.rs`) at the level and parameters its layer writes,
on the same quadrant and hero emitters and with the same occlusion
low-pass and reverb send as a procedural voice. One lane runs through
the files (by the set's pick), handing each file to the next over
`crossfade_s` with an equal-power crossfade (at most a third of a file);
with `pick = "layers"` every file plays at once on its own lane and the
lanes crossfade by one of the layer's parameters across `layer_range`
(a wind bed from a breeze to a strong wind by the wind speed, a stream
from a trickle to a river by the flow). Each emitter starts at a seeded
file and offset with a seeded pitch, so the four quadrants of a category
never play in phase.

**Where the files come from.** A pack loaded from a directory reads them
there; the built-in pack (`ContentPack::builtin`, a binary run outside
the workspace) embeds any `ogg`, `wav` and `flac` files under its
`sounds/` directory at build time (`lithium-content/build.rs`). The
default pack has none.

**No built-in table.** Every pack ships its `sounds.toml` and the engine
keeps no Rust copy. `content/example/sounds.toml` is the engine's
procedural table, the one the audio tests play;
`crates/lithium-content/pack/sounds.toml` is the default pack's own file.
Both are edited by hand. `content/example` also binds a `crystals`
category to a procedural noise band as a worked example of a pack's own
category.

## 10. Presentation only

The audio engine never issues a command, never writes the
world and never touches the session; it reads after `Session::update`, so
always at a tick boundary. The observer it reads is presentation state:
not saved, not recorded, not in state hashes, never read by a rule.
Random numbers (grain timing, bird calls, ray rotations, voice seeds)
come from `lithium_core::hash` of stable data. A test runs 600 ticks of a
burning copse with the engine on and off and compares the state hashes
and the save bytes (`crates/lithium-audio/tests/presentation.rs`).

## 11. Diagnostics and the listen set

`--offscreen --audio-report` streams the view in, runs the session for
`--audio-seconds` on a fixed clock and prints the categories with their
counts and levels, every sounding emitter (azimuth from the view,
distance, energy, gain, occlusion, cutoff, send) and the room estimate;
timings go to stderr. The report is the same bytes for the same world,
tick and camera. `--audio-render PATH` writes
the same run as a 48 kHz WAV. `LITHIUM_AUDIO_SOLO=<category>` plays one
category alone for tuning.

The listen set, 10 s each (`--audio-render ... --audio-seconds 10`,
seed 1, cameras from [WORLD_SEED.md](../WORLD_SEED.md),
wind 3 m/s, 14:00 unless noted), with the procedural voices (the packs ship
no samples):

| Camera | Flags | RMS dBFS | <300 Hz | 300-1.5k | 1.5-5k | >5 kHz | centroid Hz |
|---|---|---|---|---|---|---|---|
| meadow | `--camera 0,7.1,0,270,-6` | -44.7 | 0.21 | 0.33 | 0.29 | 0.17 | 2394 |
| forest | `--camera -180,5.1,20,60,4` | -41.5 | 0.12 | 0.19 | 0.48 | 0.21 | 3313 |
| lake | `--camera 186.6,25.8,355.2,315,-16` | -38.8 | 0.31 | 0.43 | 0.15 | 0.10 | 1543 |
| river | `--camera 133,20.5,345,95,-20 --simulate 10` | -36.5 | 0.06 | 0.87 | 0.06 | 0.01 | 986 |
| lake-outlet fall | `--camera 1763.6,4.5,-639.1,157.5,-10 --simulate 10` | -30.0 | 0.04 | 0.90 | 0.06 | 0.01 | 965 |
| carved cave | `--camera 0,-4.3,0,270,0 --edits "box:-8,-6,-8,8,-1.5,8,air"` | -38.0 | 0.84 | 0.06 | 0.10 | 0.01 | 77 |
| generated cave | `--camera 176,34,-228,200,15` | -38.1 | 0.83 | 0.05 | 0.11 | 0.01 | 78 |
| burning forest | forest camera `--edits "place:-176,9,24,1.5,ember" --simulate 8` | -24.4 | 0.73 | 0.06 | 0.14 | 0.07 | 413 |
| meadow at night | meadow `--time-of-day 23` | -42.6 | 0.12 | 0.20 | 0.49 | 0.19 | 3314 |

Meadow and forest put 0.17 and 0.21 of their energy above 5 kHz (target
0.1-0.3), both caves' centroids are under 500 Hz, and the river and the
fall are mid-dominated (0.87-0.90 between 300 Hz and 1.5 kHz) and louder
than the meadow and forest. No camera clips.

An example meadow report:

```
listener 0.00,7.10,0.00 yaw 270.0 pitch -6.0
sound map: 1250 chunks within 48 m

counts (voxels within reach):
  grass             4544722 in  534 chunks
  leaves            4028875 in  363 chunks
  surface_water      255386 in   83 chunks
  ground            2022830 in  933 chunks

categories (level dB = 20 log10 of the summed heard level):
  grass        id    2   4 active  level   -41.3 dB
  leaves       id    3   4 active  level   -26.5 dB
  shore        id    4   2 active  level   -30.0 dB
  wind         id    7   1 active  level   -43.0 dB
  birds        id    8   4 active  level   -36.9 dB

room (smoothed): V 489936 m3, S 26326 m2, mean free path 74.70 m, alpha 0.893,
T60 1.31 s (Eyring 1.31 s), pre-delay 14.7 ms, critical distance 75.6 m,
openness 0.95, enclosure 0.57

virtual emitters (azimuth: degrees from straight ahead, positive left):
  emitter             azimuth   dist m    energy  gain dB occlusion   cutoff  send dB
  leaves.ne                40     21.3   42983.6    -33.7      1.00    20000    -21.9
  leaves.se               -24     19.2   33837.0    -39.9      0.52     7611    -22.8
  shore.se                -72     29.6     288.0    -50.0      0.09     1712    -19.0
  wind                      0      0.0       1.0    -43.0      1.00    20000    -48.4
  birds.ne                 38     17.2   26954.3    -39.7      0.94    18048    -23.7
  ...
```

(silent categories and some emitters left out here; the cave's room
estimate reads V 1156 m³, S 808 m², mean free path 5.75 m, alpha 0.030,
T60 6.0 s clamped from Eyring's 7.6 s, openness 0, enclosure 1, two drip
points).

**What to listen for** (on headphones): the meadow is a
quiet, bright wash of leaves and grass with distant birds by day; the
grass swells as a gust wave crosses the field; under the forest canopy
the wind bed drops while the leaves get louder; turning the head moves
sources between the ears without ever leaving one ear silent; walking
into a carved cave the bed darkens, the open-air wind goes, and digging
or a footstep rings for seconds; a burning tree crackles from where it
burns, the birds go quiet near it and come back a while after; the river
is loud and mid-heavy and occluded behind terrain; footsteps get louder
with speed and change with the ground.

## 12. Configuring and extending sound

- Machine settings (`[audio]` in `settings.toml`): master, ambience,
  event and music volumes, the event voice budget, the panning strength
  and the acoustics rate. M mutes for a session.
- `sounds.toml` in a content pack (§9).
- `AmbienceRegistry` and `AmbienceLayer`: a game's own categories (ids
  from 1000) with their own drivers, or removing built-ins.
- `VoiceRegistry`: procedural voices by name.
- `Acoustics`: replace the ray estimator (Steam Audio over `World::trace`,
  a cheaper model). It gets the engine's `AudioFrame` and positions in
  it; trace with `frame.ray(origin, dir)`.
- `AudioBackend`: replace the output and mixer (FMOD, Wwise, a console
  SDK). Listener and emitter positions arrive in the engine's frame
  (metres from a lattice point near the listener).
- `SoundEvent::Custom` and `AudioEngine::emit`: a game's own sounds through
  the same pool, occlusion and reverb.

See [extending.md](extending.md) "Sound" for the code.

## 13. Rejected designs

- **Samples instead of procedural voices**: loops repeat and a recording
  cannot follow the wind and the simulation continuously. Samples sit *on
  top of* the procedural voices: each sound keeps its procedural voice as
  the fallback.
- **Inline sample lists per sound**:
  the same footsteps serve five stone materials; named sets keep the
  files, picks and variation in one place.
- **One emitter per sounding voxel or chunk**: unbounded voices and
  popping as chunks cross the reach; the fixed quadrant budget is bounded
  and stable.
- **OpenAL Soft, FMOD, Wwise, Steam Audio as the default**: LGPL or
  closed licences that every game would inherit, or a native library in
  the build; kira plus our reverb provides spatial mixing and room decay
  in pure Rust. Steam Audio can be put behind `Acoustics` and
  `AudioBackend`.
- **Re-tuning one reverb's decay** with the room: a running FDN pumps when
  its feedback changes; fixed slots crossfade instead.
- **A concurrent acoustics worker on a world snapshot**: the rays are
  cheap enough on the main thread that snapshotting the world for a
  background acoustics thread is unnecessary overhead.

## 14. Tests

Headless, no device (`cargo test -p lithium-audio`): aggregation (a leaf
block is one emitter in its quadrant, energy falls with distance, two
clusters are two emitters, a walking listener moves emitters smoothly,
edits patch the map); acoustics on voxel rooms (a closed cube's mean free
path within 10 % of 2L/3 and decay within 15 % of Eyring, an open meadow
open and dry, a tunnel enclosed with drip points, a wall's transmission,
a wall with a gap partial, a wall of 3 m within 1 dB of Maekawa); events
(dig, place, footsteps by cadence, a falling stone's impact and splash,
a tool's own sound); presentation only (600 ticks of a burning copse,
equal hashes and saves); the report's bytes across runs; the audio thread
rendering the full mix with events and a looping sample set under
`assert_no_alloc`'s allocator; every voice bounded and silent at level 0;
the limiter and the reverb slots' decay; `sounds.toml` round trips, licence
refusal, a game category with id 1000; sample sets (picks and crossfades,
a played file correlates with the capture, missing files and
`--audio-samples off` fall back to the procedural voices, a looping set
is placed like any emitter). The sample tests generate their own files, so
they need none from a pack. Details on [audio-math.md](audio-math.md) §9.

## Read next

[audio-math.md](audio-math.md) for the equations;
[extending.md](extending.md) "Sound" for the API;
[wind.md](wind.md) for the field the rustle reads;
[simulation.md](simulation.md) and [water.md](water.md) for the fire and
water state the ambience follows.
