# Command line reference

`lithium [OPTIONS]` runs the interactive app. `lithium --offscreen [OPTIONS]`
renders without a window and exits. `lithium gen-stats [OPTIONS]` reports world
memory, and `lithium gen-stages` lists the generator's stage kinds and their
parameters. `CAM` is `"x,y,z,yaw,pitch"` (metres and degrees; yaw 0 looks down
-Z, positive yaw turns left, positive pitch looks up). Values with a leading
minus sign are accepted as written.

**World and window**

| Flag | Default | Meaning |
|---|---|---|
| `--seed N` | random per session | World seed: random per interactive session (logged, shown in the overlay); `--offscreen`/`--bench` use the reference seed, see [docs/WORLD_SEED.md](WORLD_SEED.md) |
| `--no-water` | off | Generate no seas, lakes or rivers: removes the content pack's `water` generator stage (part of the terrain hash saves and recordings check) |
| `--caustics on\|off` | on | Caustics: the sunlight a rippled water surface focuses on the bed under it, from above and below (`look.toml` `[water]`) |
| `--gen-preview PATH` | | Write the generator seen from above and exit (no window, no GPU): a hillshaded height map with water to `PATH`, plus `<stem>_biomes.png`, `<stem>_materials.png` and `<stem>_caves.png`, centred on `--camera` (the origin by default) at most 1024 pixels across. Prints the relief's range and the land, water and biome shares |
| `--gen-preview-m M` | 2048 | Side of the `--gen-preview` square, metres |
| `--gen-preview-stage NAME` | the whole pipeline | Preview the generator cut after this stage (`relief`, `biomes`, ...): what the stages up to it make |
| `--water-steps N` | 30 | The water core's water steps per second, a divisor of 120 from 5 (CPU time against smoothness) |
| `--water-set NAME=VALUE` | | Override one `[water]` field of the pack (repeatable), e.g. `blast_reach_cm=150`, or with `fluid.NAME=VALUE` one of the water core's settings over the pack's `[water.fluid]` table, e.g. `fluid.cfl_per_mille=500` |
| `--water-spray on\|off` | on | The water's GPU visual spray (voxel drops along falls, at landings, impacts and fast water) |
| `--water-spray-cap N` | 40960 | Drops the GPU spray keeps alive at most (its ring's slots, 8192 to 40960; the A/B panel's "spray drop cap") |
| `--water-report` | off | Run the water core's reference dam break on 1, 2, 4 and 8 threads, print its 600-tick digest and timings, and exit (no window, no GPU) |
| `--water-trace` | off | Offscreen with `--simulate`: print the moving water each world second (awake tiles, wet spans, moving voxels, streams, bodies, substeps, ms per tick), the slowest ticks by stage, and when it came to rest, then exit without rendering (no GPU) |
| `--particles on\|off` | on | Particles: falling remnants of blasts and burn-outs, leaves the wind sheds near the camera, dust (`particles.toml`). `off` makes none and renders the frame without them (the water's spray is `--water-spray`) |
| `--levels N` | preset (6) | Clipmap levels, 1 to 8; with cubes each level doubles the view distance on every axis (480 m with 4, 960 m with 5, 1.9 km with 6, 3.8 km with 7, 7.7 km with 8) |
| `--lod-window N` | preset (31) | Side of every level's cube window in chunks, 2 to 32; the levels hand over at `(N - 1) / 2` chunks |
| `--lod-blend on\|off` | on | The LOD hand-over blend: each pixel hands a level over to the next coarser one somewhere in a band covering the outer quarter of its trace distance, by a noise that changes every frame, so TAA ramps from fine to coarse instead of stepping at the ring ([traversal.md](systems/traversal.md#3a-the-hand-over-blend)) |
| `--sim-distance M` | preset (96; low 64) | How far around the camera the world simulates (water, fire, rules, physics), in metres: level 0 stays loaded past its drawn cube, for the simulation only ([simulation.md](systems/simulation.md#8-where-it-runs-the-loaded-window)). At most the cube's own reach plus 128 m; each 4 m costs about 21k bricks (12 MB, CPU and GPU) at the spawn. Recordings keep it |
| `--brick-capacity N` | view-dependent (2443882 at six levels) | The brick pool's size in bricks (576 bytes each, CPU and GPU), fixed while the world runs. The default is what the view and simulation distances hold at worst; streaming evicts the farthest chunks at the limit |
| `--size WxH` | 1280x720 | Offscreen size, also the initial window size; refused when a side exceeds the GPU's texture limit or the G-buffer would exceed 4 GiB |
| `--camera CAM` | computed | Start camera; default: 2.5 m above the terrain at the spawn (`--spawn`), facing the most trees; a position past the world's edge (±134,000 km on any axis) is refused |
| `--spawn random\|origin\|X,Z` | random | Where a session without `--camera` starts: the seed's spawn point (a seeded random start within 3 km and a safe landing near it, fixed for a given seed), the origin, or a safe landing near `X,Z` metres |
| `--fov DEG` | look.toml (90) | Horizontal field of view in degrees, 10 to 170 |
| `--resolution-scale F` | preset (1) | Traced resolution as a fraction of the output, 0.25 to 1, snapped to 1/4, 1/3, 1/2, 1/1.7, 2/3, 3/4 or 1; `--render-scale F` is the same option |
| `--lighting-scale F` | preset (0.5) | Lighting resolution as a fraction of the traced one per axis, 1 or 0.5 (half-resolution lighting, upsampled along the voxel edges) |
| `--taau-sharpen F` | preset (0.25) | Strength of the final sharpen, 0 to 1 (at every resolution scale while TAA runs; FSR's RCAS strength under `--upscaler fsr1/fsr3`) |
| `--upscaler NAME` | taau | The upscaler while TAA runs: `taau` (the engine's TAA), `fsr1` or `fsr3` (AMD FSR), `dlss` or `dlss-rr` (NVIDIA DLSS and Ray Reconstruction; `--features dlss`, NVIDIA GPU under Vulkan) or `metalfx` (`--features metalfx`, macOS). One that cannot run falls back to `taau` with a warning ([upscaling.md](systems/upscaling.md)) |
| `--shader-dir DIR` | `crates/lithium-render/shaders` | Shader directory; the embedded copies are used when it does not exist |
| `--overlay` | off | Start with the F1 debug overlay shown (hidden by default: the hotbar and the top line are the everyday GUI) |
| `--no-title` | off | Start playing at once instead of at the title screen. Benches, `--fly`, `--exit-after`, `--screenshot-at`, `--load`, `--record`, `--camera`, `--carve` and `--inventory` skip it too, so automation runs as before |
| `--command LINE` | | A console command run at start, as typed in the console: `--command "time set night"`. Repeatable, run in order once the view has streamed in; a failing line stops the run. World changes are commands, so `--record` records them; `--replay` refuses it ([console.md](systems/console.md)) |
| `--no-hud` | off | Start with the hotbar and the top line hidden |
| `--perf-overlay [on\|off]` | on | The performance overlay at start (F6 toggles it) |
| `--inventory` | off | Start with the inventory open (E) |
| `--screenshot-gui` | off | Screenshots (F12, `--screenshot-at`) include the GUI drawn over the frame |
| `--ab-panel` | off | Start with the A/B panel open (F3) |
| `--flying` | off | Start flying instead of walking; implied by `--offscreen`, `--fly`, `--camera` and `--bench` |
| `--vsync` | off | Start with vsync on |

**Machine settings** ([docs/systems/settings.md](systems/settings.md)) are per-machine quality presets.

- The interactive app detects a preset for the GPU (`low`, `medium`, `high`, `ultra`), measures the first frames once the view has streamed in, and steps down at most twice if they are over the preset's frame budget. It keeps the result in `settings.toml` in the OS config directory (`~/.config/lithium/` on Linux, `~/Library/Application Support/Lithium/` on macOS, `%APPDATA%\Lithium\config\` on Windows).
- The settings menu (Esc, Settings) changes the preset and the other player options: video, audio, camera and control rebinding. Machine settings are saved to `settings.toml`, the rest to `prefs.toml` beside it. A flag for the same setting wins for its session.
- Flags marked "preset" in the tables override the preset for one session and are never saved.
- `--offscreen` and `--bench` never read the file or calibrate: they use `high` unless `--preset` is given, so screenshots and benchmarks match on every machine.
- Machine settings change only what is drawn and kept in memory, never what the world does, except the simulation distance (how far water and fire run).

| Flag | Default | Meaning |
|---|---|---|
| `--preset NAME` | detected (offscreen: `high`) | `low`, `medium`, `high` or `ultra` for this session |
| `--settings PATH` | OS config directory | The settings file (a game can rename it) |
| `--no-settings` | off | Ignore the settings file: detect the preset, save nothing |

**Offscreen, screenshots and benchmarks**

| Flag | Default | Meaning |
|---|---|---|
| `--offscreen` | off | Render without a window and exit |
| `--frames N` | 32 | Frames to render offscreen (the temporal history converges over them) |
| `--screenshot PATH` | | Write the last offscreen frame as a PNG |
| `--screenshot-frames LIST` | | Offscreen: also write these frames (0-based) next to `--screenshot` as `NAME_fNNN.png`; a comma list of frames and `FIRST-LAST:STEP` ranges, e.g. `10,20,40,80` or `0-58:2` (sequences with `--live-sim`) |
| `--screenshot-at S` | | Interactive: F12 screenshot after S seconds (0 or more); repeatable |
| `--exit-after S` | | Interactive: quit after S seconds (0 or more) |
| `--bench` | off | Offscreen: GPU time per pass, CPU times and primary iterations (mean, p50, p99, max) after 1 s of uncounted frames and `min(8, frames / 2)` warm-up frames. Interactive: a frame, CPU stage, GPU and streaming summary at exit. On Metal the composite render pass is not timed (its timestamps are unreliable there) |
| `--bench-json PATH` | | With `--bench`, also write the report as JSON |
| `--upscale-bench PATH` | | Offscreen: every upscaler at its quality, balanced and performance scales against native TAA on fixed scenes (grass, voxel edges against the sky, a flight, a lake, a torch-lit cave): GPU ms per frame, PSNR, SSIM and FLIP against a supersampled TAA reference. Writes JSON to PATH, a Markdown table beside it and crops in `<stem>_crops/` ([upscaling.md](systems/upscaling.md)) |
| `--upscale-bench-opts K=V,...` | | With `--upscale-bench`: `frames` (64), `warmup` (32), `reference` (64 frames), `ss` (reference supersampling, 2), `scenes` (`+`-joined names or `name@x,y,z,yaw,pitch`), `upscalers` (`+`-joined `--upscaler` names) |
| `--bench-frames PATH` | | With `--bench`, also write every measured frame's timings as CSV: GPU time in total and per pass, and the CPU stages (streaming, session update, simulation, water). In a window it also has the swapchain wait, upload sizes, the camera's position and the world steps run since the last frame |
| `--bench-walk DEG` | | With `--bench` in a window, walk the player forward from the camera's feet, turning `DEG` degrees a second (the walk-feel bench; `--bench-frames` then has the eye's path) |
| `--bench-objects N` | | With `--bench` in a window, once the view is in, drop `N` 0.5 m stone boxes 15 m behind the starting camera, and again every 4 s: a heavy physics load for the walk-feel bench |
| `--bench-warmup N` | 8 | With `--bench --offscreen`, frames rendered before timing starts (at most half the frames; 0 times a cold start's first frames) |
| `--fly dx,dy,dz` | | Move the camera at this velocity (m/s), at least 2 m above the terrain; offscreen: simulated 60 fps with streaming every frame, and with `--live-sim` the simulation's anchor follows the camera as in play |
| `--fly-after N` | 0 | Offscreen: hold still for N frames before the `--fly` flight starts |
| `--fly-back` | | Offscreen: with `--fly-frames N`, fly back the same way for the next N frames, retracing the outbound positions, then hold |
| `--fly-frames N` | | Offscreen: fly (`--fly`) for the first N frames only, then hold the camera and the wind still (how fast the light settles where the camera arrived) |
| `--spin DEG` | | Offscreen: turn the camera by DEG degrees per second (reprojection checks); with `--fly-after`/`--fly-frames` only during the flight |
| `--light-report N` | | Offscreen: every N frames log the light pages' state (pages, bricks waiting for room, builds, entries on screen still converging); a blocking readback, not for `--bench` |
| `--live-sim` | off | Offscreen: advance the world clock 1/60 s per rendered frame (fire spreads, embers burn out) instead of freezing the world while rendering; streams every frame and, with `--bench`, reports its ticks and the water parked at the window's edge |
| `--preload` | off | Interactive: stream the whole view in before opening the window. Offscreen with `--fly`: stream the start view first |
| `--stream-timeout S` | 120 | Seconds to wait for the view to stream in (above 0) |
| `--debug-view NAME` | none | `none`, `normals`, `depth`, `iterations`, `level`, `material`, `albedo`, `direct`, `indirect`, `direct_raw`, `indirect_raw`, `history`, `motion`, `variance`, `pages` (the light pages' baked light at each pixel's voxel face), `ao` (the short-range ambient occlusion, white = open) |
| `--heatmap-max N` | 160 | Iteration count shown as the hottest colour of the `iterations` view (at least 1) |
| `--lod-report` | off | Offscreen: CPU-trace the view and print per-level hit distances, ring-rule violations and early hand-overs (hits on a finer window's edge that a coarser level should have taken) |
| `--trace-report` | off | Offscreen: CPU-trace the view and print iterations per ray by sky, hit level and screen band, then the lighting pass's sun and bounce rays and the light pages' sample rays (iterations, LOD segments, SIMT efficiency estimate) |
| `--beam-check` | off | Offscreen: render the view with the beam pre-pass on and off; fail unless the primary hits and the final image are identical |
| `--split-timing` | off | Time the lighting pass's bounce rays and the light pages' sample rays on their own (`bench` rows `bounce`, `cache_update`); for profiling |
| `--lighting 1/4\|1/2\|1` | preset (1/4) | Share of the internal pixels the lighting traces: 1/4 (one of each 2x2 block, `--lighting-scale 0.5`), 1/2 (a fixed checker of every other pixel, the others filled from their four neighbours on the same surface) or every pixel; takes precedence over `--lighting-scale` |
| `--trace-backend B` | compute | World-trace backend of the lighting, fog and emissive passes: `compute` (the DDA), `rq` (hardware ray queries where the GPU offers them, else compute with a warning) or `auto` (ray queries only where measured faster, otherwise compute) |
| `--rq-build-budget N` | 64 | Ray-query backend: chunk acceleration structures rebuilt per frame at least (more while a backlog drains) |
| `--demo NAME[=ARG]` | | Offscreen: run a registered demo scene once the world has streamed in (repeatable, in registration order). Built in: `glow` (a glowing sphere 5 m ahead), `objects=N` (balls cut from the terrain and tossed: the object path's bench scene), `stack=N` (a tower of stone boxes), `drop=D` (a stone block dropped D metres ahead; `--simulate S` runs the splash) and `flotsam=N` (wood and a raft floating on the waves). A game binary can register more |
| `--place-torch` | off | Offscreen: place a torch at the crosshair once the world has streamed in (as the torch item's right click does) |
| `--held-torch` | off | Start with the held torch light on (offscreen: in every frame; interactive: Q with the torch item held toggles it) |
| `--view-model [on\|off]` | on in play, off offscreen and in benches | The held view: the selected tool drawn in the right hand, the torch in the left while the held light is on ([view-model.md](systems/view-model.md)). Off, frames are byte-identical to a build without it; `--view-model` alone is on |
| `--view-model-item NAME` | the first item with a model | Offscreen with `--view-model`: the item in the right hand |
| `--view-model-pose ACTION:T` | | Offscreen with `--view-model`: hold the right hand at `swing` or `equip` at normalised time T (0 to 1), e.g. `swing:0.55` (look checks) |
| `--demo-seconds S` | 3 | Offscreen: seconds of physics `--demo objects=N`, `--demo stack=N`, `--demo flotsam=N` and `--demo-player` simulate before the frames (0 with `--live-sim` shows them falling or starting to walk) |
| `--demo-player MODE` | | Offscreen: spawn the pack's player under the camera and drive it by a scripted input for `--demo-seconds`: `stand`, `walk`, `fly` or `glide`. Then render from its eye. With `--record` the spawn and inputs are recorded, so `--replay` must end in `(match)` |
| `--simulate SECS` | | Offscreen: run the session (physics, tick simulation, water) for SECS seconds after the edits and demos, before the recording ends and the frames render |

**Streaming**

| Flag | Default | Meaning |
|---|---|---|
| `--max-inserts N` | 32 | Mixed chunks inserted per frame |
| `--in-flight N` | 512 | Chunk requests outstanding at once |
| `--stream-threads N` | preset (0) | Chunks generated at once on the engine's work pool; 0 uses every thread of its back tier (all cores but two) |

**Sky and time** (the content pack's `sky.toml` holds the defaults). The time of day is world state: it runs with the world clock (24 real minutes a day by default; offscreen runs freeze the clock unless `--live-sim`). Only the `SetTime` and `SetDayLength` commands change it, from the pause menu's World screen, the console's `/time` or the overlay's "Sky and time" section.

| Flag | Default | Meaning |
|---|---|---|
| `--time-of-day H` | pack (9) | Hour the world's clock starts at (any number; wraps at 24); saves and recordings keep the world's own |
| `--day-length S` | pack (1440) | Seconds of simulated time per day; 0 stops the time of day |
| `--exposure-floor EV` | pack (-6) | The darkest scene auto exposure still brightens, in EV below the daylight reference, -24 to 0: night and caves darker than that are shown darker |
| `--clouds on\|off` | on | The voxel clouds: cumulus of 2 m cubes from about 120 m up, up to 256 m tall, lit as a volume and drifting with the wind ([sky.md](systems/sky.md)). Off renders exactly as without clouds |
| `--cloud-coverage C` | pack (0.45) | Coverage of the cloud field, 0 (clear) to 1 (overcast) |
| `--cloud-density D` | sky.toml (2) | Extinction per metre inside a cloud cell, 0 to 16: low values let thin parts and edges through (translucent clouds), high ones make opaque blocks |

**Lighting** (unset flags keep the defaults; the overlay changes them live and keeps values outside its slider ranges until you drag that slider). Every number flag rejects NaN, infinity and values outside the stated range when it is parsed.

| Flag | Default | Meaning |
|---|---|---|
| `--sun AZ,EL` or `--sun X,Y,Z` | | Fix the drawn sun instead of following the world's hour (the moon stands opposite; the hour runs on): azimuth and elevation in degrees, azimuth from +X towards +Z (0 puts the sun towards +X, 90 towards +Z), or a direction (e.g. `--sun 0.45,0.6,0.35`) |
| `--sun-intensity F` | 3.2 | Sun intensity, 0 or more |
| `--sun-radius DEG` | preset (0.3) | Sun angular radius (soft shadow size), 0 to 10 |
| `--exposure F` | 0.85 | Manual exposure before the tone map, 0 or more; turns auto exposure off |
| `--no-auto-exposure` | off | Use the manual exposure instead of metering the scene |
| `--exposure-compensation EV` | 0 | Stops on top of auto or manual exposure, -16 to 16 |
| `--exposure-speed R` | 2 | Auto exposure adaptation rate (1/s; 63 % of the way in 1/R seconds), 0 or more |
| `--auto-exposure-strength S` | 0.5 | Share of a scene's brightness difference auto exposure corrects, 0 to 1 |
| `--shadow-tint F` | look.toml (1) | The indirect light's own colour, 0 to 1 (1: as traced; lower moves it towards the sun's hue, so open shade keeps the albedo's hue) |
| `--no-gi` | off | Disable the GI bounce (unoccluded sky ambient instead) |
| `--no-light-pages` | off | Disable the light pages (baked per-face light): every pixel traces its sky and emitter light live instead of reading its voxel face's bake. For comparisons |
| `--full-res-direct on\|off` | off | At lighting scale 0.5, trace the sun for every traced pixel anyway so shadows stay crisp; the bounce and emitter light stay at half |
| `--god-rays on\|off` | on | Light shafts in the fog from the sun and from emitters (with `[fog] emitters`); off keeps only the sky's haze in the fog |
| `--torch-flicker on\|off` | on | The waver of torch and flame light (the torch settings' `flicker`); off, they burn steady |
| `--sway-shadow-near M` | 16 | Metres within which pixels on swaying grass and trees, or on faces whose baked emitter light they stop, trace their emitter light live so its shadows move with the wind |
| `--light-pool-mb N` | 0 (auto) | The light pages' pool in MB; 0 picks 1 GiB or half the GPU's largest storage binding |
| `--light-builds N` | 1024 | Most light pages built a frame, 1 to 4096 |
| `--light-batch N` | 8 | Most samples a converging light page entry takes a frame while the refresh budget has room, 1 to 8 (1: one per frame) |
| `--light-park-mb N` | 2048 | MB of RAM for baked light pages that left the view: kept and put back when their chunk returns instead of baking again (0: off) |
| `--light-samples N` | 255 | Samples at which a light page entry's light freezes, 8 to 255 (fewer leave flat-wall voxels visibly uneven) |
| `--light-levels N` | 0 | Stepped light, a look: the light on surfaces shown on N brightness steps, 0 to 64 (0: off) |
| `--gi-rays N` | preset (1) | Bounce rays per traced pixel per frame, 1 to 16 |
| `--gi-interleave N` | preset (1) | Pixels sharing one bounce ray per frame: 1, 2 or 4 (other values are refused) |
| `--gi-distance M` | preset (48) | Longest bounce ray in metres, at least 0.1 |
| `--taa on\|off` | on | Temporal anti-aliasing: Halton sub-pixel camera jitter and a neighbourhood-clipped history (smooth voxel edges) |
| `--specular on\|off` | on | GGX specular on glossy materials (roughness below 0.5: `iron`, `gold`, `copper`, `polished_stone`): a traced reflection and the sun's highlight |
| `--ao on\|off` | on | Short-range ambient occlusion: contact darkness multiplied into the indirect light (`--debug-view ao` shows it) |
| `--bloom on\|off` | on | Bloom: a wide glow around bright light (the sun, emitters, flames), added before the tone map |
| `--flames on\|off` | on | Fire's flames, sparks and smoke over burning voxels (presentation only; needs `--emissive-di on`) |
| `--fog on\|off` | on | Froxel volumetric fog and god rays (one sun shadow ray per froxel, 160x90x64, out to 96 m) |
| `--fog-density F` | look.toml (0.005) | Fog extinction per metre at and below `--fog-height` (0 turns it off) |
| `--fog-height M` | look.toml (6) | Absolute height in metres below which the fog is densest |
| `--fog-falloff M` | look.toml (16) | Height in metres over which the fog thins by e above `--fog-height` |
| `--fog-anisotropy G` | look.toml (0.7) | Fog forward scattering (Henyey-Greenstein g), -0.95 to 0.95: brighter shafts towards the sun |
| `--fog-emitters on\|off` | look.toml (on) | Emitters (torches, lava, crystals) light the fog in their colour (`[fog] emitters` in look.toml) |
| `--fog-sky-occlusion on\|off` | look.toml (on) | The sky lights the fog only where it is seen (one probe ray per froxel): closed rooms and caves hold no sky haze (`[fog] sky_occlusion`) |
| `--emissive-di on\|off` | on | ReSTIR DI (direct light resampled from many emitters, [lighting.md](systems/lighting.md#restir-di-for-emissive-voxels)): emissive voxels (lamps, embers) within 128 x 48 x 128 m around the camera light surfaces directly, one shadow ray per pixel; free while none is in reach |
| `--no-denoise` | off | Show the raw one-sample lighting |
| `--temporal-alpha-min A` | 0.05 | Smallest temporal blend weight, 0.001 to 1 (1/A frames of history; 0.001 for converged reference frames) |
| `--atrous N` | preset (4) | À-trous iterations, 0 to 4 |
| `--foliage-filter` | off | Foliage edge stopping in the à-trous filter: grass blades at one distance share their light (smoother in motion, flatter at rest) |
| `--color-variation F` | 1 | Per-voxel colour variation (1 = ±8 %), 0 or more |
| `--haze F` | 1 | Aerosols (Mie scattering) relative to Earth's clear day, 0 or more: a whiter sky, a bigger glow around the sun, more haze |
| `--haze-tint F` | look.toml (0) | How much of the haze's colour (aerial perspective, ground fog, horizon) turns to the sun's hue, 0 to 1; `--haze 0` turns it and the horizon blend off |
| `--sky-view F` | look.toml (1) | Gain on the clear sky as seen, not as light (1: the physical sky); `--haze 0` sets it to 1 |
| `--aerial-scale F` | 16 | Aerial perspective: world distances count F times when the air between a surface and the camera is applied (0 off, 1 physical) |

**Editing and saves**

| Flag | Default | Meaning |
|---|---|---|
| `--carve` | off | Carve a sphere at the look point once the view has streamed in |
| `--carve-from CAM` | | Offscreen: carve from this camera, then render from `--camera` |
| `--carve-at N` | | Offscreen: carve a `--carve-radius` sphere at the look point before frame N (repeatable; for light settling after an edit) |
| `--carve-radius M` | 3 | Radius of the `--carve` sphere, above 0 and at most 64 |
| `--edits LIST` | | Offscreen: edits as a `;`-separated list (metres): `remove:x,y,z,r`, `place:x,y,z,r,material`, `box:x0,y0,z0,x1,y1,z1,material` (`air` removes) and `pour:x,y,z,r,material` (water fills only the air connected to the centre). A place or box fills air and builds over grass, flowers and liquid; other blocks stay. `pattern:NAME,x,y,z,yaw,e0,e1,e2[,refuse\|fill\|overwrite]` lays a `patterns.toml` pattern ([building.md](systems/building.md)) |
| `--edits-from CAM` | | Offscreen: apply `--edits` from this camera, then render from `--camera` |
| `--edits-at T:LIST` | | Offscreen, repeatable: apply an `--edits` list as commands once the simulation clock reaches `T` seconds (mid-way through `--simulate` or a `--live-sim` run) and print how many ticks pass before water moves there |
| `--edit-bench N` | | Offscreen: time N radius 2 m edits at the look point |
| `--save PATH` | interactive: `saves/world.lith` | Offscreen: save after `--edits`. Interactive: the F5/F9 file |
| `--load PATH` | | Load a save first (its camera unless `--camera` is given) |
| `--record PATH` | | Record every world command (edits, cuts, throws, stamps, undo) and the camera's track; written when the app exits or the offscreen run ends. F9 loads are refused while recording (a load is not a command) |
| `--replay PATH` | | Offscreen: replay a `--record` file into the fresh world (same `--seed`), streaming in along the recorded camera track; fails unless it ends in the recorded state hash; then render |
| `--sim-checksum` | off | Print the world state hash at every simulation step, and at the end of an offscreen run; offscreen, the world only steps with `--simulate SECS` or `--live-sim` (or a demo that simulates), else both lines show step 0 |
| `--destroy LIST` | | Offscreen: break-tool events once the world has streamed in, `;`-separated: `TOOL[:FORCE][@x,y,z][*N]` (aimed at the crosshair, or from the camera through a point), `box:MATERIAL,x0,y0,z0,x1,y1,z1` (stages a scene; `air` removes), `wait:SECONDS`, and `time:HOURS` and `day:SECONDS` (`SetTime` and `SetDayLength` commands, recorded with `--record`) |
| `--destroy-from CAM` | | Offscreen: apply `--destroy` from this camera, then render from `--camera` |
| `--destroy-bench N` | | Offscreen: N events of every break preset at the crosshair. Reports median region copy, fill, plan and apply times, broken and damaged voxels, objects and chunks, and how many events fit the in-place budget |
| `--content DIR` | `$LITHIUM_CONTENT_DIR`, else the built-in default pack | Content pack directory with every pack file (a missing one is an error naming it); the files are listed in [extending.md](systems/extending.md#content-packs). `crates/lithium-content/pack` is the built-in default pack and `content/example` a generic one (meadow, ponds, caves, crystal spires). A build with `LITHIUM_DEFAULT_PACK=DIR` makes another pack the built-in one |
| `--look FILE` | the pack's `look.toml` | A `look.toml` to use instead of the content pack's (the image defaults) |
| `--no-sim` | off | Run without the tick simulation: no fire or grass spreading, and wear does not fade |
| `--sim-tps N` | 20 | Simulation ticks per simulated second (must divide 120); saves keep it |
| `--sim-threads N` | physical cores less two (front), all cores less two (back) | Threads of each tier of the engine's work pool, which runs the world (ticks, water, physics), terrain and every other job (results do not depend on it) |

**Multiplayer** ([docs/systems/networking.md](systems/networking.md)). One server runs the world; every player's game replays its ordered commands and generates the terrain from the seed. `lithium-server` is the same server without a window (`cargo run --release -p lithium-server -- --help`: `--port`, `--seed`, `--content`, `--load`, `--save`, `--save-every`, `--max-players`; secure with `--public-address ADDR` and `--invites N`, which writes N invite files).

| Flag | Default | Meaning |
|---|---|---|
| `--host [PORT]` | off (7700 when given alone) | Host this game on a UDP port: its world becomes the server's and others join it (a listen server); saves wait for the next checkpoint |
| `--join ADDRESS` | | Join the game at `host` or `host:port` (port 7700 when left out): the server's world arrives as a snapshot, then its commands; saving, loading and `/time`, `/weather`, `/fill`, `/tp` are the server's |
| `--name NAME` | player | The name the other players see over your figure |
| `--allow-time` | off | With `--host`: let joined players set the time of day |
| `--allow-weather` | off | With `--host`: let joined players set the weather (`/weather`) |
| `--public-address ADDR` | | With `--host`: secure connections only, joined with invites (`/invite [hours]` writes one) naming this address, where players reach this machine (the router's public address with the UDP port forwarded, or a LAN address); repeatable |
| `--invite PATH` | | Join a secure game with the invite file its host wrote |

**Wind** ([docs/systems/wind.md](systems/wind.md)). The world's wind is a session setting saves keep; how it is drawn is per machine.

| Flag | Default | Meaning |
|---|---|---|
| `--wind-dir DEG` | along the grass comb at the origin | Prevailing wind direction, degrees from +x towards +z (fire spreads downwind of its 16-sector rounding) |
| `--wind-speed M/S` | 3 | Prevailing wind speed, 0 to 100 |
| `--wind-gust M/S` | 3 | Gust amplitude, 0 to 100 (0: no gust waves) |
| `--wind on\|off` | on | Draw the wind (the F1 overlay's "draw the wind" toggles it); `off` renders byte-identical frames to a build without wind |
| `--sway on\|off` | on (the settings' "foliage animation") | Draw foliage swaying in the wind (grass, flowers and trees, moved in whole voxels by the GPU). `off` keeps the gust shading and renders the frame without sway (`sway.toml`) |
| `--wind-time S` | 0 | Offscreen: the presentation time (plus the world clock) the wind is drawn at; fixed so frames converge |
| `--wind-animate` | off | Offscreen: advance the wind 1/60 s per frame (`--fly` and `--spin` do too) |
| `--wind-shading S` | 1 | Strength of the foliage gust waves, 0 to 4 |

**Sound** ([docs/systems/audio.md](systems/audio.md)). Presentation only: the world is the same with and without it.

| Flag | Default | Meaning |
|---|---|---|
| `--no-audio` | off | No sound: no audio device is opened and the sound engine does not run (without a device the engine runs silently with a warning) |
| `--audio-render PATH` | | Offscreen: render the sound at the camera to a 48 kHz stereo WAV on a fixed clock (the world simulating; no GPU, no device), then exit |
| `--audio-seconds S` | 10 | Length of `--audio-render` and `--audio-report`, 0.1 to 600 |
| `--audio-report` | off | Offscreen: print what the sound engine hears at the camera after `--audio-seconds` (no GPU, no device) |
| `--audio-samples on\|off` | on | Play the content pack's sample sets if it has any, or only the procedural voices (A/B) |

**`lithium gen-stats`**: generate every window around the origin (or
`--at`) synchronously and print per-level chunk, brick and memory counts.

| Flag | Default | Meaning |
|---|---|---|
| `--seed N` | 1 (the reference seed) | World seed ([docs/WORLD_SEED.md](WORLD_SEED.md)) |
| `--levels N` | 4 | Clipmap levels, 1 to 8 |
| `--lod-window N` | 31 | Side of every level's cube window in chunks |
| `--sim-distance M` | 96 | Simulation distance in metres: level 0's window widened past its cube (0: none) |
| `--brick-capacity N` | 2500000 | Brick pool size |
| `--content DIR` | as for the renderer | Content pack whose generator and materials to use |
| `--breakdown` | off | Classify each level's bricks by content (trees/shrubs/logs, grass/flowers/mushrooms, bare surface/rocks, stone-only), and count blade bricks with the memory a per-voxel wind weight attribute would need |
| `--stages` | off | Instead: generate every chunk of each window on one thread, without inserting, and print the time per generator stage and phase (bounds, features, columns, fill) per chunk |
| `--hash` | off | With `--stages`: also print the pipeline's hash and each level's hash of every chunk generated (packed voxels, window order), to check a generator change leaves the world as it was |
| `--at X,Z` or `X,Y,Z` | the origin | Centre the windows on `X,Z` metres (at the ground there) or on `X,Y,Z`: the brick pool a forest, a mountain or a cave view needs |
| `--relief` | off | Instead: sample the ground every 4 m over a square around the origin (or `--at`) and print how hilly it is: land and lowland shares, height spread by band, the relief of 128 m blocks (flat, gentle, hilly, steep), biome and landform shares |
| `--canopy` | off | Instead: grow every tree of a `--size` square around the origin (or `--at`) and print the share of plantable ground under closed stands, open woods and sparse ground, and tree heights (p10, p50, p90) there and per species |
| `--structures` | off | Instead: build every structure of the `structures` stage in a `--size` square around the origin (or `--at`) and list each one's set, place, floor, size and age with a `--camera` that frames it, then the count per set and km² |
| `--find KIND` | off | Instead: list the landmarks of `KIND` within half of `--size` of the origin (or `--at`), nearest first, with centre, radius and a `--camera` that frames each. Kinds: `scar` (cataclysm craters), `tepui`, `salt-flat`, `karst`, `sea-cliff`, `fjord`, `frozen-lake`, `coast-columns`, `glacier`, `basalt`, `moor`, `channel`, `cenote` |
| `--size M` | 4096 | Side of the `--relief`, `--canopy`, `--structures` and `--find` square, metres |
| `--albedo-scan X,Y,Z,YAW,PITCH` | off | Also cast a 640x360 frame of CPU rays from this camera (the windows centred on it) and compare the ring past every level hand-over as the finer and the coarser level draw it: mean ground albedo, foliage share, commonest materials. For checking LOD colour continuity |

**`lithium gen-stages`**: print every generator stage kind a pack's
`generator.toml` may name with its parameters (key, type, unit, default,
allowed range) as TOML, then check the content pack's `generator.toml`
and say whether it builds (the catalogue a generator suite reads,
`lithium_gen::GeneratorRegistry::catalog`).

| Flag | Default | Meaning |
|---|---|---|
| `--content DIR` | as for the renderer | Content pack whose `generator.toml` to check |
| `--brief` | off | Only the kinds and what each adds |
