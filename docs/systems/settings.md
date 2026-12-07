# Machine settings and quality presets

What one machine chooses for itself: how far and how finely it draws the
world, how it shades, and how much it keeps in memory. A preset picks
sensible values for the GPU, the first run checks them against the
machine's real frame time, and a small file remembers the result.

There is no maths page: nothing here needs derivations. Code:
`crates/lithium-app/src/settings/` and the overlay panel
`crates/lithium-app/src/overlay/settings.rs`.

## 1. The one rule: presentation only

Two players in one session may run very different machines, a high-end
desktop GPU and a laptop. They must compute the same world and differ
only in what they see. So machine settings may change:

- **what is drawn**: the number of clipmap levels and their window sizes
  and trace distances (view distance and detail), the LOD bias, the
  internal resolution, GI rays, interleave and bounce distance, the
  denoiser, the sun's softness, the beam pre-pass, the lighting share
  (1/4, 1/2 checker or 1) and the full-resolution sun, god rays, and the
  TAA upscale's sharpening;
- **what is kept resident**: brick and chunk pool capacities, the GPU
  upload budget, streaming worker threads, the edited-chunk store cap.

They never change what the world does: simulation reach, tick budgets,
the simulation step and every rule parameter are world or session
settings shared by all participants. The crate direction enforces it: the
settings module lives in `lithium-app`, and `lithium-core`, `lithium-gen`
and `lithium-sim` never read it. `WorldConfig` documents
which of its fields are machine fields (filled from these settings) and
where session fields go (`crates/lithium-core/src/config.rs`).

**Where the simulation runs follows the window.** The simulation and
physics run in the loaded level 0 window ([simulation.md
§8](simulation.md#8-where-it-runs-the-loaded-window)), so the level 0
window, a machine setting, also bounds what simulates. Level 0's window
is widened past its drawn cube by the simulation distance (§4): undrawn
chunks loaded for the simulation, a machine setting that recordings
keep. The window also bounds where player commands (destroy, felling,
placing) apply. The built-in presets keep the default 31-chunk cube
window and vary the level count and the simulation distance.

The content pack's `look.toml` is presentation in the
same sense, though it belongs to the pack rather than the machine.

## 2. The pieces

- **`MachineSettings`** (`settings/mod.rs`): the preset it started from
  plus `ViewSettings` (one cube side `window` in chunks for every level;
  per level an optional trace distance; the LOD bias), `RenderQuality` (the draw-time knobs, each the same as a
  `RenderSettings` field) and `StreamingSettings` (upload budget in MiB
  and in milliseconds, `upload_budget_ms`, 4 by default, 0 for none; worker
  threads, pool capacities, edited-store cap; the workers' OS priority is
  the work pool's, not a setting, ARCHITECTURE §3.1). It turns into a
  `WorldConfig` (`world_config`), a streamer config, an upload budget, and
  writes its draw-time knobs into `RenderSettings` (`apply_render`).
- **`PresetTable`** (`settings/presets.rs`): a registry of presets from
  the cheapest to the most expensive, each with a frame budget, plus
  ordered detection rules. `PresetTable::builtin()` is the engine's; a game
  builds its own.
- **Detection**: `detect_preset(&AdapterInfo, &Limits)` (or
  `PresetTable::detect` on `AdapterFacts`) matches the GPU's device type,
  backend, name and largest storage binding against the rules; the first
  match wins. The
  app probes the adapter before building the world, because the world's
  levels and pools come from the preset.
- **Calibration** (`settings/calibrate.rs`): on the first run on a GPU,
  once the view has streamed in, 30 frames of warm-up then the mean of
  120 frames by wall clock. Over 1.15 times the preset's budget, it steps
  down one preset and measures again; at most twice. Then it saves. A
  frame over 250 ms (`STALL_MS`) or a frame in which the renderer built
  pipelines (a shader reload, a new output format;
  `Renderer::pipeline_builds`) restarts the round's warm-up instead of
  being measured, so shader compile spikes (such as Metal kernel
  compilation) never step a machine down.
- **The file** (`settings/file.rs`): `settings.toml` in the OS config
  directory (`~/.config/lithium/` on Linux, `~/Library/Application
  Support/Lithium/` on macOS, `%APPDATA%\Lithium\config\` on Windows,
  from `directories::ProjectDirs`). It stores the whole
  `MachineSettings`, the GPU it was made for and whether calibration has
  run. A file made for another GPU, with another `SETTINGS_VERSION` (3) or
  that does not parse is ignored with a log line and detection runs again;
  the next save overwrites it. Saves never carry machine settings.
- **The settings menu** (Esc, Settings; [gui.md](gui.md#menus)): the
  Video tab sets the preset, the view distance (the number of levels,
  `ViewSettings::with_levels` at the window side kept; Apply reloads the
  world at it, like the simulation distance), the detail distance (the
  LOD bias, at once), the upscaler (`MachineSettings::upscaler`,
  `UpscalerChoice`: TAA, FSR 1, FSR 3, DLSS, DLSS Ray Reconstruction,
  MetalFX or `off`, no temporal anti-aliasing at the resolution set; at
  once), the resolution, the lighting quality, the full-resolution sun
  and god rays (machine settings), the Audio tab the volumes (master,
  ambience, effects and music, `AudioSettings::music_db`; the music box
  is greyed out for a pack whose `music.toml` lists no tracks); both
  apply at once and are saved to `settings.toml` when the settings
  screen closes. The upscaler is its own machine field: a preset, chosen
  or stepped down to by calibration, leaves it as it is; one this build
  or GPU cannot run is greyed out with the reason (`needs an NVIDIA GPU
  under Vulkan`, `needs macOS`, `not built with --features dlss`, the
  A/B panel's and the log's text too), and a saved one that cannot run
  here (another build, NGX refused) goes back to TAA and is saved so,
  with a warning in the log. `--upscaler` and `--taa` override it for
  their session without saving it.
- **The player's preferences** (`settings/prefs.rs`): `prefs.toml`
  beside `settings.toml`, written by the same menu: the look choices
  that are player settings (fog slices, torch flicker, brightness,
  clouds, foliage animation), vsync, the field of view, mouse sensitivity and invert, the step
  smoothing (`[camera] step_smoothing_s`, default 0.1 s), mute
  and music, and the key bindings (the Controls tab). A separate
  file because `settings.toml` is ignored when the GPU changes and a
  new GPU should not lose the player's keys. Each look field is `None`
  until set, so the pack's `look.toml` stays the default, and a flag
  for the same setting (`--fov`, `--clouds`, `--torch-flicker`,
  `--exposure-compensation`, `--vsync`) wins for its session. Like `settings.toml`,
  `--no-settings`, `--offscreen` and `--bench` never read or write it.
- **The overlay panel** ("machine settings", F1): the dev view: the
  preset's numbers, what was detected, calibration progress, "save" and
  "reset to detected".

## 3. Where a session's values come from

1. `--preset NAME`, else the file (if it was made for this GPU), else the
   detected preset.
2. Flags that belong to a preset (`--levels`, `--lod-window`, `--sim-distance`,
   `--stream-threads`, `--resolution-scale`, `--gi-rays`,
   `--gi-interleave`, `--gi-distance`, `--atrous`, `--sun-radius`,
   `--no-gi`, `--no-light-pages`, `--no-denoise`,
   `--lighting`) override single fields for this
   session and are never saved.
3. While the app runs, the overlay, the settings menu and calibration
   change the base settings and save them. Draw-time knobs apply at
   once. The streaming knobs (upload budgets, worker threads, the
   edited-store cap) apply when the player presses
   the Video tab's Apply or closes the settings screen, once per change
   set (`LiveSettings::apply`, `App::apply_machine`): the streamer's
   worker count its terrain lane's runner limit
   (`Streamer::set_worker_threads`). The simulation distance, the view
   distance and the chunk pool need windows and pools of another size,
   so Apply reloads the world at it (`crate::apply::needs_reload`,
   `App::reload_world`): the next frame draws a loading screen, then the
   world is saved to memory, made again at the new size
   (`World::resize`), loaded back and streamed in as a load does
   (`Scene::resize_world`; moving water resumes settled), and the
   renderer is made again for it, the old one dropped first so the
   change needs the GPU memory of one size (`Gfx::remake_renderer`). A
   size the GPU cannot hold leaves the old one running: the distances
   stay, the status line says why and Apply stays offered. Refused while
   recording and in a network game, as a load is. A finished calibration
   applies its preset the same way. The draw-time knobs that size the
   render targets (the resolution, the lighting resolution, the
   upscaler) are checked the same way from the other side: a frame that
   runs out of GPU memory with them puts back the last ones a frame
   fitted with, saves them and says why in the menu
   (`crate::apply::check_targets`, `App::targets_went_back`). With nothing to go back to (the window grew, another
   program took the memory) the frames are skipped and the warning
   stands.

`--no-settings` detects but neither reads nor writes the file.
`--offscreen` and `--bench` never read the file, detect or calibrate: they
run the `high` preset, which is exactly the engine's defaults, or
`--preset`. That keeps reference screenshots, the GPU-vs-CPU tests,
`--beam-check` and benchmarks reproducible on any machine.

## 4. The built-in presets

| preset | detected for | frame budget | levels | view | simulation | resolution | GI | bounce | à-trous |
|---|---|---|---|---|---|---|---|---|---|
| `low` | the fallback: integrated GPUs, CPUs, GPUs whose largest binding is under 512 MiB | 33.3 ms | 5 | 960 m | 64 m | 0.5 | every 4th pixel | 24 m | 2 |
| `medium` | Apple M3, M4 and M5, other discrete GPUs | 33.3 ms | 6 | 1.9 km | 96 m | 0.5 | every 2nd pixel | 32 m | 3 |
| `high` | RTX 30/40/50, Radeon RX 6000-9000, Arc B | 8.3 ms | 6 | 1.9 km | 96 m | 1.0 | every pixel | 48 m | 4 |
| `ultra` | RTX 4080/4090/5080/5090, RX 7900, RX 9070 (1 GiB binding or more) | 8.3 ms | 7 | 3.8 km | 96 m | 1.0 | 2 rays per pixel | 64 m | 4 |

Every preset sets `RenderQuality::wave_levels` to 2: the number of levels
at which still water's surface is displaced by waves (`RenderSettings::
wave_levels`). A change remakes the wave maps at the next frame.

The presets set distances, and the brick pool follows them: it has one
fixed size, sized for what their windows hold at worst (below).
`MAX_LEVELS` is 8, so `--levels 8` (7.7 km) is the farthest view;
no preset runs it. The coarse levels cost the most to generate per chunk,
so seven and eight levels are slower to stream in initially.

**The simulation distance** (`ViewSettings::sim_distance_m`,
Settings > Video "simulation distance", `--sim-distance`; Apply
reloads the world at it): how far around the camera the world simulates. Level
0's window is widened past its drawn cube by the smallest whole number
of 4 m chunks that reaches it on each horizontal face
(`WorldConfig::sim_margin`); the margin is loaded and simulated but never
drawn ([simulation.md](simulation.md#8-where-it-runs-the-loaded-window)).
96 m (10 chunks) by default, 64 m (2 chunks) in `low`. It is the one machine setting that
changes what the world does (how far water moves; the window size
always did), so a recording keeps level 0's window and a replay runs in
the same one (a replay with another window is refused; a recording
never spans a change, which reloads the world). It
is no command: each player of a multiplayer world keeps their own
([networking.md](networking.md)).

A larger simulation distance enlarges level 0's window, so the brick
pool (CPU and GPU) grows with it.

Every preset keeps `lighting_scale` at 0.5 and `taau_sharpen` at 0.25;
below resolution scale 1 (`low`, `medium`), TAA upscales into an
output-size history (TAAU) instead of nearest-neighbour upscaling.
`lighting_scale` 0.5 lights a quarter of the pixels, which costs a small
amount of sharpness and saves GPU time at high resolutions.

Every preset has the light pages on (`RenderQuality::light_pages`):
they bake the sky and the emitters' light per voxel face,
so the bounce rays carry only the sun and a settled scene costs almost
nothing; no preset is better off without them.

`high` targets mid-range discrete desktop GPUs and equals the engine's
defaults. `medium` targets Apple Silicon and lower-tier discrete GPUs at
half internal resolution.

**The brick pool and the windows** (ARCHITECTURE §4.5, §6.3). The pool
has one fixed size, CPU and GPU side, set by the view and simulation
distances: what their windows hold at worst plus the edit reserve
(`WorldConfig::worst_brick_pool`), inside one GPU storage binding with the
mirror's receiving bricks. A game whose terrain is denser sets
`StreamingSettings::brick_pool_capacity`. The memory is paid up front,
wherever the camera is. Sizing the pool for the worst case avoids running
full and evicting far chunks in dense forests and mountains. Past half the
VRAM or RAM, at the ceiling, or out of GPU memory, the world keeps running
and the HUD (under the top strip) and the Video tab advise lowering view or
simulation distance (`RendererStats::memory_warning`).

To see which preset a machine runs: the start-up log lines `machine
settings: preset P (Origin; detected D for GPU (backend), largest binding
B MiB)` (origin `File` means `settings.toml` chose it, `Detected` the
rules) and `world: seed 1, N levels, brick pool P entries` (the ceiling), the overlay's "machine
settings" panel (F1: the preset, what was detected, calibration), and
the `preset = "..."` line in `settings.toml` (macOS: `~/Library/Application
Support/Lithium/settings.toml`). `--preset medium` forces one for a run;
"reset to detected" in the panel re-runs detection and saves.

### Fog emitters and the sky probe are look settings

`[fog] emitters` and `[fog] sky_occlusion` (one extra ray per froxel
each; [lighting.md](lighting.md#volumetric-fog-and-god-rays)) live in the
content pack's `look.toml`, not here: they change what the air looks
like, which is the game's choice. Their cost knob,
`[fog] emitter_slices` (2 halves the pass), is a look value too.

## 5. The A/B panel (F3)

F3 opens an in-game tuning window listing live look and performance
controls, each with its widget, current value and measured cost; every
change shows on the next frame. F4 flips the last change back and forth.
`--ab-panel` starts with it open.

**One registry** (`lithium_app::ab`). An `AbField` is a
descriptor: name, group, kind (`Toggle`, `Choice(options)`, `Range {min,
max}`), hover help, the CLI flag that sets it at start, an optional
`accepts` check (a refused choice option is listed disabled with its
note), the pack key "save to pack" writes, and getter and setter
closures on an `AbTarget`. The `AbTarget` borrows the session for one
read or change: the render settings, the world (read, and changed only
through `World::issue`), the camera, the machine settings, the
water's live look (`ab::water::WaterLive`, below), the simulation and
the glider. The panel reads every value once a frame while
shown (into vectors it keeps) and applies the one change the window asks
for after painting.

**Built-in fields** (`ab/builtin.rs`). Player-facing quality and
preference settings live in the settings menu's Video tab (quality
preset, lighting quality, full-resolution sun, sharpness, god rays, fog
emitter slices, brightness, torch flicker, clouds, foliage animation)
and the pause menu's World tab (time of day).

| Group | Field | Takes effect |
|---|---|---|
| Quality | resolution scale 0.25-1 | live (targets resize) |
| Quality | LOD hand-over blend off / on (`--lod-blend`; on by default): primary rays hand each level over somewhere in the outer quarter of its trace distance by a per-pixel, per-frame noise, so the TAA ramps from fine to coarse instead of stepping | live: `RenderSettings::lod_blend`, `FRAME_FLAG_LOD_BLEND` (`trace.wgsl` `trace_lod_cut`, traversal.md §3a) |
| Sky and water | caustics | live (a uniform) |
| Sky and water | cloud coverage 0-1 (`sky.toml [clouds] coverage`, 0.45; `--cloud-coverage`), cloud reach 0.5-3 (`[clouds] reach`, 1: how far the cloud levels reach as a multiple of the terrain's, up to six levels; farther costs GPU time and memory) | live; pack fields |
| Fire | flame density 2-8 (`look.toml [fire] pixels_per_unit`, 4: internal pixels per flame unit of the budget; fewer draw far flames finer for more GPU), spark share 0-1 (`[fire] spark_share`, 0.1: the burning voxels whose spark flies at a time) | live (the slots resize); pack field |
| Trees | leaf transmission 0-1 (`look.toml [foliage] tree_transmission`, 0: the sun through tree leaves without a transmission of their own) | live (the palette is sent again; the lighting pipelines rebuild when it crosses 0); pack field |
| Smoke | fire's smoke volume, `look.toml [smoke]` (lighting.md "Smoke"): cell size 0.25/0.5/1 m (`cell_m`, 0.5), density 0-4 (1.2, extinction per metre), emission 0-8 (`emit`, 2), rise 0-6 m/s (`rise_m_s`, 1.5), lifetime 0.25-30 s (`lifetime_s`, 8), spread 0-16 (0.3), wind 0-2 (1), cutoff 0-0.5 (0.03), albedo 0-1 (0.3), far level (`far`, on), ground shadow (`shadow`, on), smooth light (`smooth_light`, off: the light field's 1 m blocks; on: trilinear between their centres) | live (a new cell size or far level starts the smoke over); pack fields |
| Water | still water's waves (the default pack's value in brackets): the world's sea, changed through the `SetSea` command and saved to `wind.toml` `[sea]`: wave height per (m/s)^power 0-0.0625 m (0.01325), wave height max 0-4 m (3.75), wave steepness 0.005-0.15 (0.06), swell share 0-1 (0.8), swell steepness 0.005-0.15 (0.05), swell spread 1-128 (48), wave choppiness 0-2 (1.3), wave spread 1-32 (6), wave shoal ratio 0.05-1 (0.45), wave shoal depth m 0.0625-32 (3); and its look, saved to `look.toml` `[water.waves]`: whitecaps 0-1 (1), wave foam light 0-8 (3), wave surf 0-4 (1), wave crest spray 0-4 (1), wave trough shade 0-8 per metre (1.1); clarity 0.25-4 (1; pack `[water] clarity`), depth cutoff voxels 0-256 (64; pack `[water] depth_cutoff_voxels`), water spray (`--water-spray`), spray density 0-4 (1; one multiplier over the arc, landing, impact and fast rates), spray drop size 0.25-3 voxels (1), spray snap to voxels (on), spray drag 0-3 per water second (0.6), spray run-up 0-1.5 (0.8), spray max distance 16-256 m (96), spray drop cap 8,192-40,960 drops (40,960; the GPU ring, a change drops the spray in flight) | live (`WaterSprayLook`) |
| Water | white rings (on), ring speed 1-16 voxels/s (6), ring width 0.25-4 voxels (1), ring life 0.25-5 s (1.6), ring whiteness 0-1 (0.85) | live (`WaterSurfaceLook`) |
| Water | fall streaks on / off, fall streak time 0.05-1.5 s (0.35: how long a streak takes to pass a point), fall clear streaks 0-1 (0.3) (streaks ride down with falling water) | live: `WaterSurfaceLook::fall_*` (presentation only, primary rays only; water.md "Falling water's look") |
| Water | foam speed 0.25-8 m/s (the liquid's `foam_threshold`, 2), foam drop 0.25-4 voxels (2) | live: the moving water's drawing (`lithium_sim::water::MovingWaterLook`, presentation only: the pages and the presentation events read it, no state or settings hash does) |
| Motion | sway | live |

**The water's live look** (`ab/water.rs`, `ab/water_fields.rs`). The scene owns one `WaterLive`, started from the water flags
(`--water-spray`, `--water-spray-cap`; the rest from the looks'
defaults). Every frame `water::present` copies it into the
renderer (`Renderer::water_spray_look` with the density applied,
`Renderer::water_surface_look`) and into the simulation's drawing
(`Simulation::set_water_draw_look`; a
change redraws the moving water at once), and reads back the liquid's
foam threshold for the panel. Untouched,
the copies are the looks' defaults, so frames are the same bytes.

**Cost readout** (`ab/meter.rs`). A change starts a measurement: 30
frames are skipped (history resets, resized targets, pipeline rebuilds
and the two-to-three frame lag of the GPU timestamp readback), then the
median GPU time (the sum of the pass timestamps) and CPU time (the sum of
the CPU stages, without the swapchain wait) of the next 60 frames is the
new value's cost. The value it replaced gets the median of the 60 frames
before the change when nothing changed in the 90 frames before them. A
field keeps its last four values; the window shows the current value's
cost and its difference to the last other value measured ("GPU 5.20 CPU
1.10 ms, vs off GPU -1.31 CPU +0.02"). Medians, not means: one hitch
(a streaming burst, a shader rebuild) moves a mean of 60 frames by
1/60 of its length, a median not at all. A flip moved by the camera is
not a cost, so "freeze camera" holds the position and angles (walking,
flying, `--fly` and mouse look stop; the field of view still follows a
look) and N stops the day.

**Copy as look.toml** writes the look the image shows
(`ab::looks::capture_render_look`: the render settings' and the
camera's look fields read back; a switched-off fog, bloom, AO, flames or
caustics is written as its "off" value) to the first free
`ab-look-N.toml` in a `looks` directory beside the pack directory, never
inside it (`crates/lithium-content/looks/` for the default pack,
`content/looks/` for `content/example`; the directory is created on first
use and `ab-look-*.toml` there is ignored by git), with the panel's other
values as comments. The path is logged and shown; a
later session starts with it through `--look`.

**Save to pack** writes the values of the fields marked
"(pack)", the ones that name a key of the content pack's own files
(`AbField::pack`, a `PackKey`: file, table, key), into those files: the
game's defaults, `look.toml` and `sky.toml` in the pack's directory
(`crates/lithium-content/pack/` for the default pack) (refused for a built-in pack without a directory). It edits
in place (`ab::pack_save`, `toml_edit`): only those keys' values change,
every comment, blank line and other key stays byte for byte, a key that
already holds the value shown is left as written, and a missing key is
added at the end of its table. The status line names the files
written. "Copy as look.toml" stays as it was.

Offscreen runs never draw the A/B panel and default frames are unchanged.
The inventory (E, [gui.md](gui.md)) has a button that opens it.

## Extending

- **Own A/B fields.** Build the registry with `ab::builtin::builtin`
  and `push` an `AbField` (`AbField::live(group, name, kind, get, set)`
  plus `.help`, `.flag`, `.pack`, `.accepting`); a field named like
  a built-in replaces it, `remove` drops one. Getters and setters are
  closures, so a game field reaches its own state through what it
  captures (an `Arc<AtomicU32>` its systems read, for instance). A field
  that changes the world issues a command through `AbTarget::world`.
- **Link it.** The settings are exposed as a library:
  `lithium-app` builds a library (`lithium_app::settings`, re-exported in
  `lithium_app::prelude`) next to the `lithium` binary, so a game depends
  on the crate instead of copying the module.
- **Own presets and rules.** Build a `PresetTable` with
  `PresetTable::new(fallback)`, `push` presets cheapest first (each a
  `Preset` with an id, a description, a frame budget and its
  `MachineSettings`), and `add_rule` detection rules (`DetectRule`:
  device types, backends, name substrings, least storage binding).
- **Own knobs.** A game adds a field to
  `RenderQuality`, `ViewSettings` or `StreamingSettings` with a
  `#[serde(default)]` value, gives it a value in every preset, maps it in
  `RenderQuality::apply`/`capture` (or the world and streamer configs), and
  adds a CLI override in `CliOverrides` if it has a flag. Old files keep
  loading: missing fields take their defaults.
- **Own file.** `--settings PATH`, or `SettingsFile::load`/`save` with
  another path; a game renames the file freely.
- **Presentation-only rule.** Anything that changes what the world computes is not a
  machine setting: put it in `WorldConfig` as a session field instead.

## Read next

- [extending.md](extending.md#machine-settings): the short version for
  game developers.
- [world-model.md](world-model.md): the levels and pools these settings
  size.
- [streaming.md](streaming.md): what the upload budget and worker threads
  bound.
- [README.md](README.md): all systems.
