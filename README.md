# Lithium

![A river between autumn forest and banded mesas in late afternoon light, under voxel clouds and a floating island](docs/images/river.png)

A GPU ray traced micro-voxel engine in Rust. Every pixel is traced in a wgpu
compute shader (WGSL); nothing is meshed or rasterised.

- 6.25 cm voxels (16 per metre), down to single grass blades, in nested
  levels of detail that reach kilometres.
- A soft sun shadow and one bounce of global illumination per pixel,
  denoised over time.
- Terrain streams in around the camera. Edits apply in under a millisecond
  and save as small edit-only files.
- Any piece of the world can be broken off as a rigid voxel object that
  tumbles, casts shadows and takes part in the lighting.
- A game ships as a content pack of data files plus optional Rust extensions.

![Mountains with banded rock cliffs, snow and volumetric clouds](docs/images/mountains.png)

![Autumn forest with maples, oaks and birches](docs/images/forest.png)

![Voxel debris resting on terrain with shadows and craters](docs/images/objects.png)

Frames rendered by Lithium itself. The top one is
`lithium --offscreen --size 2560x1080 --frames 128 --time-of-day 17 --camera "-170,38,240,158,-12"`.

Status: pre-1.0. APIs, the save format and the content pack format change
without notice.

## Documentation

[docs/README.md](docs/README.md) indexes every document, including a
high-level page and a maths page for each system in
[docs/systems/](docs/systems/README.md).
[ARCHITECTURE.md](ARCHITECTURE.md) is the design reference,
[CONTRIBUTING.md](CONTRIBUTING.md) explains how to send a change, and
[AGENTS.md](AGENTS.md) holds the code conventions.

## Building a game on Lithium

A game ships a **content pack**: a directory of TOML files for its materials,
generator stages, tick rules, tools, sounds, sky, look, player, items and
more. A pack missing a required file is refused, naming it
([the file list](docs/systems/extending.md#content-packs)). What data cannot
express is registered in Rust: generator stages, tick rules, custom commands.
Two examples come with the engine:

```
# The example content pack: generic materials, a meadow with oaks, ponds,
# caves and crystal spires. (Without --content, `lithium` runs the built-in
# default pack, crates/lithium-content/pack.)
cargo run --release -p lithium-app -- --content content/example
# The example mod (clay: a material, a generator stage, a tick rule, a tool and
# a custom command, in Rust); renders a sample screenshot.
cargo run --release -p mod-sample
cargo test -p mod-sample                       # headless: generate, simulate, replay
cargo test --release -p mod-sample -- --ignored # renders the screenshot
```

[docs/systems/extending.md](docs/systems/extending.md) is the guide: the
crates and their preludes, content packs, the registries and when they
close, every extension point, and a walkthrough of the example mod.

## Features

Each bullet links to the page that covers the system in depth.

- **Micro voxels**: one material byte per voxel, in 8^3-voxel bricks with a
  64-bit occupancy mask, inside 64^3-voxel chunks. Uniform bricks and chunks
  (deep stone, tree canopy interiors) cost no storage.
  ([world model](docs/systems/world-model.md))
- **Level of detail**: six nested clipmap levels at the `high` preset (up to
  eight), each a cube of 31 chunks per side that follows the camera. Voxels
  grow from 6.25 cm to 2 m, levels hand over at 60, 120, 240, 480 and 960 m in
  every direction, and the view reaches 1.9 km. Coarse levels fill in under
  chunks that are still streaming, so there are no holes.
  ([clipmap levels](docs/systems/world-model.md#6-clipmap-levels))
- **Ray tracing**: per pixel per frame, one primary ray, one jittered sun
  shadow ray and one cosine-weighted bounce ray; emissive materials light
  their surroundings. Light that nothing moving changes is baked per voxel
  face into light pages, so a settled scene costs almost nothing. A beam
  pre-pass (one cone per 8x8 tile) starts primary rays where nothing can be
  hit before, halving traversal steps with a byte-identical image.
  ([lighting](docs/systems/lighting.md#light-pages),
  [traversal](docs/systems/traversal.md#8-the-beam-pre-pass))
- **Denoising**: SVGF-style temporal accumulation with depth and normal
  rejection and motion-vector reprojection, then 4 à-trous iterations on
  the indirect light. Blue noise is rotated by the R2 sequence.
  ([lighting](docs/systems/lighting.md#denoising-temporal-accumulation))
- **Streaming**: chunks generate in distance order on a worker pool and are
  inserted under a main-thread budget of about 0.15 ms per frame; the GPU
  copy is patched incrementally. ([streaming](docs/systems/streaming.md))
- **Procedural terrain**: continents and seas, mountains, valleys and
  plateaus; meadow, forest, steppe, tundra and swamp biomes; caves, karst,
  lakes and rivers; grass, flowers, mushrooms and several tree species whose
  leaves flutter in the wind. The noise library is bit-exact, so a seed gives
  the same world across chunk borders and levels. `--gen-preview` draws the
  map from above. ([generation](docs/systems/generation.md))
- **Editing**: sphere, box, cylinder and flatten brushes with paint-on-hold,
  a 9-material palette, undo and redo. Edits propagate brick by brick to the
  coarser levels. ([editing](docs/systems/editing.md))
- **Dynamic objects**: the objects item cuts the brush region out of the
  world as a rigid object (undoable, at most 4 m across) that you carry,
  drop or throw. Objects run on fixed-step deterministic physics and are
  traced by the same DDA as the terrain; at rest they are stamped back into
  the world. ([objects and physics](docs/systems/objects-physics.md))
- **Destruction**: break tools (pickaxe, shovel, axe) spread force through
  the voxels, and each material drains it: wood splits along its grain, worn
  voxels show cracks, pieces cut loose fall as objects, sand and gravel
  slump. Every event is one undoable, replayable command.
  ([destruction](docs/systems/destruction.md))
- **Water**: seas, lakes and rivers generate still; dig or breach a bank and
  the water flows, levels out and settles, deterministic and mass-exact. It
  is drawn as a translucent material with reflection, refraction and
  absorption, and the sea has FFT waves with whitecaps, surf and spray. The
  simulation evaluates the waves that are drawn, so floating wood and swimmers
  ride them. ([water](docs/systems/water.md))
- **World ticks**: fire spreads through grass and up trees, burns out to ash
  and charcoal and lights its surroundings; grass grows back over craters and
  burnt ground. Only what a command disturbed is simulated, on its own thread
  pool and deterministic for any thread count.
  ([simulation](docs/systems/simulation.md))
- **Sound**: a voxel-driven ambience (foliage in the wind, fire, water, birds
  by day, crickets at night, caves) with reverb and occlusion from CPU
  raycasts, and sounds by material for footsteps, digging and impacts.
  Engine voices are procedural; a pack can bind recorded samples in
  `sounds.toml`, and the engine's own packs ship none. Background music
  follows the place. `M` mutes, `--no-audio` skips the device, `--audio-render`
  writes a WAV without a GPU. ([audio](docs/systems/audio.md))
- **Persistence**: a save holds each edited chunk as its changes from the
  generated one (coarse levels are derived again on load), plus dynamic
  objects, the clock, pending simulation work, seed and camera. It is stamped
  with the generator version and content pack, which a load must match;
  there is one save format and other versions are refused.
  ([editing](docs/systems/editing.md#the-edited-chunk-store-and-saves))
- **Commands and replay**: every world change (brush, cut, throw, stamp,
  undo) is an integer, self-describing command on one path. `--record` writes
  them with the camera track, `--replay` plays them into a fresh world and
  checks the state hash, and `--sim-checksum` prints it per step. Results do
  not depend on the thread count.
- **Walking mode**: gravity, jumping, step-up and step-down against level 0
  voxels and objects, and walking into an object pushes it. Swimming and
  gliding are in [characters](docs/systems/characters.md).
- **Observability**: GPU timestamps per pass, CPU stage timings, a frame
  time plot, 15 debug views (iteration heat map, LOD level, normals, raw and
  denoised light, motion vectors and others), offscreen screenshots, and
  benchmarks with percentiles and JSON output.
- **Shader hot reload**: edit `crates/lithium-render/shaders/*.wgsl` while
  the app runs; a shader that fails to compile keeps the previous pipeline.

## Requirements

- Rust 1.95 or newer (edition 2024).
- A GPU with Vulkan, Metal or DX12 through wgpu 30, allowing storage buffer
  bindings of at least 920 MB.
- Memory: the brick pool has one fixed size, set by the view and simulation
  distances for the densest view they can hold (2.44M bricks at six levels).
  At six levels that is about 2.5 GB of GPU world buffers and 1.4 GB of RAM,
  plus 300 MB of G-buffer and lighting targets at 1920x1080, before the light
  pages. Past half the VRAM or RAM, the HUD and the settings say to lower the
  distances.
- A multi-core CPU; streaming uses all cores but two.
- Sound on Linux needs the ALSA headers to build (`sudo apt install
  libasound2-dev`; cpal uses ALSA even under PipeWire). Building with
  `--no-default-features --features hot-reload` leaves the device out, and
  the sound engine then runs silently. macOS needs nothing (CoreAudio).
- Linux (Vulkan), macOS (Metal, including Apple Silicon) and Windows
  (Vulkan or DX12).

## Build and run

```sh
git clone https://github.com/BerkZerker/Lithium-Voxel-Engine
cd Lithium-Voxel-Engine
```

The quickest way is the start script: `./start.sh` on Linux and macOS,
`start.bat` (or `.\start.ps1`) on Windows. It installs the Rust toolchain if
`cargo` is missing, builds in release mode and launches the app; any
arguments are passed to `lithium` (`./start.sh --fly 0,0,-30`). By hand:

```sh
cargo build --release                 # always use release: debug is far too slow
cargo run --release -p lithium-app    # interactive (binary name: lithium), the default pack

# A screenshot without a window
cargo run --release -p lithium-app -- --offscreen --size 1920x1080 --frames 64 --screenshot shot.png

# GPU benchmark at the default camera (240 measured frames)
cargo run --release -p lithium-app -- --offscreen --size 1920x1080 --frames 248 --bench --camera "0,7.1,0,270,-6"

# The sound at a camera, offline: a 10 s WAV and a report (no GPU, no audio device)
cargo run --release -p lithium-app -- --offscreen --audio-render meadow.wav --audio-seconds 10 --audio-report --camera "0,7.1,0,270,-6"

# A 20 s interactive flight with a summary at exit
cargo run --release -p lithium-app -- --size 1920x1080 --fly 0,0,-30 --exit-after 20 --bench

# Tests, lints
cargo test --workspace                                 # headless
cargo test --release -p lithium-render -- --ignored    # GPU-vs-CPU traversal test (needs a GPU)
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

The release binary embeds the shaders and the default pack, so it runs from
any directory. When `crates/lithium-render/shaders/` (or `--shader-dir`, or
`$LITHIUM_SHADER_DIR`) exists, it reads and watches that instead. Set
`RUST_LOG=lithium=debug` for streaming and upload logs.

## Controls

Inputs map to named actions (`crates/lithium-app/src/actions.rs`); this is
the default layout. Tools are hotbar items, and what the mouse and Q do
depends on the held item. The pause menu's World screen (Esc) sets the time
of day and stops the day. The F1 overlay sets the day length, drawing the
wind and the building tool's overlap and piece colours. The
[A/B panel](docs/systems/settings.md#5-the-ab-panel-f3) (F3) tunes look and
performance settings live.

| Input | Action |
|---|---|
| Left click on the view | Grab the mouse |
| Esc | Open the pause menu (the world waits while a menu is open); in a menu, go back; closes the inventory first. Interactive runs start at the title screen, which `--no-title` skips |
| Mouse | Look (while grabbed) |
| W A S D | Move |
| Space / Ctrl | Up / down. Walking: Space jumps. Swimming: Space rises, Ctrl dives. Falling: Space opens the glider's wings; Space again, Ctrl, landing or water closes them ([gliding](docs/systems/characters.md#gliding)) |
| Shift | Sprint; while gliding, hold for a boost of thrust along the nose, up to about 45 m/s |
| F | Switch walking and free flight (walking is the default; `--flying` starts in the air) |
| Gliding | Lift and drag follow the angle of attack, the glider stalls when too slow, and the wind pushes it. Three steering modes on the A/B panel (F3, "Glider"): mouse aims (default), A / D bank, or the mouse as a stick. W / S pitch in all three. `player.toml` `[glider]` holds the numbers |
| 1 to 9 | Select a hotbar slot. The default hotbar is stone, dirt, grass, sand, wood, leaves, the building tool, water and the pickaxe; E changes it |
| Mouse wheel | Next / previous hotbar slot, unless a panel takes the scroll |
| Alt + mouse wheel | Brush radius (0.1 to 8 m); with a break tool held, its force (0.05 to 16) |
| Left mouse button (grabbed) | Dig: remove with the brush, hold to paint (reach 64 m). With a break tool (pickaxe, shovel, axe), break at the crosshair, again every 0.6 s while held. With the build item, remove the piece under the crosshair. With the objects item carrying something, throw it |
| Right mouse button (grabbed) | Use the held item: place a material (hold to paint), flatten, or use the torch, fire or gust at the crosshair. The objects item picks up the object at the crosshair, or cuts the brush region out of the terrain into one; right click again drops it. The build item lays the pack's pattern on press, drag and release, outlined green where it fits and red with the reason where not ([building](docs/systems/building.md#the-building-tool)) |
| Q | The held item's options. Hold Q for a radial menu (aim with the mouse, release to pick) or tap to cycle. A material: brush shape (sphere, box, cylinder) or flatten. The build item: snap or free placement. The torch: carry it lit, or only place torches |
| , / . | With the build item held: turn the placement by 1/128 turn (with Shift an eighth) |
| E | Inventory: every item of the content pack by category, with a search field. Click puts an item in the selected slot; drag it onto any slot, drag a slot onto another to swap or off the hotbar to clear it. Also holds the brush shape and radius, the break force and buttons for the A/B panel and the overlays. The mouse is free while it is open |
| / or T | The console: type a command, Enter runs it, Tab completes, Up / Down walk the history. `/help` lists the commands, among them `/time`, `/weather`, `/tp`, `/give`, `/fill`, `/save`, `/load` and, for multiplayer, `/host` and `/join`. World changes go through the command path, so they record and replay ([console](docs/systems/console.md)) |
| M | Mute / unmute the sound |
| Shift+M | Mute / unmute only the background music |
| Ctrl+Z / Ctrl+Y | Undo / redo (a held stroke is one step; Cmd+Z / Cmd+Shift+Z on macOS) |
| F1 | Toggle the debug overlay (timings, streaming, debug views, lighting, editing, the camera line) and the Controls pane listing these keys; hidden at start (`--overlay` shows it). It also holds dev world settings such as the day length and the building section |
| F2 | Toggle vsync |
| F3 | Toggle the A/B panel (also a button in the inventory): live look and performance settings, each with its measured GPU and CPU cost. "Copy as look.toml" and "save to pack" write the values out |
| F4 | A/B flip: put the setting last changed in the A/B panel back to its previous value; again flips forward |
| F5 / F9 | Save / load the current slot: `saves/world.lith` (or `--save PATH`) until a menu saves, loads or makes another |
| F6 | Toggle the performance overlay (top right, shown by default): fps, frame time and p99, CPU and GPU time, the slowest GPU passes, simulation time, the brick pool, the streaming queue and memory use, over a frame time sparkline |
| F12 | Screenshot to `screenshots/<unix ms>.png` (the frame alone; with `--screenshot-gui` the GUI too) |

## Command line

`lithium [OPTIONS]` runs the interactive app and `lithium --offscreen
[OPTIONS]` renders without a window. `lithium gen-stats` reports world memory
and `lithium gen-stages` lists the generator's stages. Every flag is listed in
[docs/CLI.md](docs/CLI.md).

## Architecture

```
lithium-app      binary `lithium` (and a library: machine settings): window, input, player, editing, egui overlay, CLI, benchmarks
  ├─ lithium-render   wgpu context, GPU world mirror, compute passes, camera, screenshots
  │    └─ lithium-core
  ├─ lithium-content  content packs: materials, generator stages, rules, tools, sounds, the player in one directory
  │    ├─ lithium-audio    sound: voxel-driven ambience, ray-traced reverb and occlusion, events, kira output
  │    ├─ lithium-sim      tick simulation: rules, fire, growth, water, heat, wind emitters
  │    └─ lithium-entity   the player entity: its controller (walk, swim, fly, glide), input, saves
  ├─ lithium-net      multiplayer: UDP transport, command replication, snapshots
  └─ lithium-stream   distance-ordered generation on workers, budgeted inserts, eviction
       └─ lithium-gen      ChunkGenerator trait, GeneratorPipeline of stages
            └─ lithium-core   bricks, chunks, levels, pools, commands, editing, LOD, CPU raycast, saves
lithium-server   the same server as `--host` without a window (built on lithium-net)
examples/mod-sample  an example mod built on the public API
```

The CPU `World` in `lithium-core` is the source of truth. The GPU holds a
mirror with the same pool indices, patched each frame from dirty sets. Only
`crates/lithium-render/shaders/trace.wgsl` knows the world structure; it
mirrors `lithium_core::raycast` line for line, and a GPU test checks that both
hit the same voxel for 50,000 random rays.

Per frame, a beam pre-pass gives each 8x8 tile a distance nothing can be hit
before. Primary rays start there and write a G-buffer, the lighting pass traces
sun and bounce rays, the temporal and à-trous passes denoise, and a fullscreen
pass tonemaps. [ARCHITECTURE.md](ARCHITECTURE.md) covers the design: data
layouts, traversal, streaming and extension points.

## Performance and profiling

Lithium has GPU pass timestamps, CPU stage timings, an in-game performance
overlay (`F6`) and deterministic offscreen benchmarks (`--offscreen --bench`,
`--bench-json`, `--bench-frames`, `--trace-report`, `--upscale-bench`).
`--no-light-pages` and `--beam-check` compare the light pages and the beam
pre-pass against the plain path. [ARCHITECTURE.md](ARCHITECTURE.md#11-performance-targets)
lists the per-pass frame targets and [docs/WORLD_SEED.md](docs/WORLD_SEED.md)
the standard benchmark cameras.

## Known limitations

- Moving water in the sea carries no waves, so a region a strike wakes
  stands as a flat slab among them in a storm. Shadows and bounce light see
  water flat, and moving water casts no shadow.
- The tick simulation (fire, grass, water, heat) runs only in the level 0
  chunks the streamer keeps loaded around the camera: the window's reach
  (56 m for the default 31-chunk window) plus the margin `--sim-distance`
  adds (96 m by default). Farther chunks pause and nothing is caught up: a
  fire stops where it was and burns on when its chunk loads again, and
  moving water that reaches the window's outer ring is parked and poured
  back in place when you come near. Physics objects freeze the same way. What
  a run simulates depends on what was loaded when, so a replay matches its
  recording only when it streams the same way.
- Objects collide with the terrain and with each other, and the walking
  player stands on and pushes them, but a moving object does not push the
  player. Grass and leaves do not stop objects, and fast ones can pass
  through thin walls and each other between steps. At most 4096 objects
  exist and are traced (the nearest, if more). An object spans at most 16 m
  per axis (a brush cut at most 4 m) and cannot be edited, and one stamped
  back into the world is no longer tracked by undo.
- Coarse bricks rebuilt by edit propagation are downsampled from the finer
  level rather than generated, so they can differ slightly from their
  neighbours from afar.
- Undo needs the edit's level 0 chunks to be loaded; coarse chunks that left
  their window keep their edited state.
- Thin grass blades disocclude every frame while moving, so moving grass
  converges from a 3x3 history search and can look slightly blotchy for a few
  frames.
- The baked light is one value per voxel face: an edit reopens the faces in
  its reach, which take a few dozen frames to bake again.
- The brick pool is allocated up front: 1.4 GB of RAM and 2.5 GB of GPU
  memory at six levels, wherever the camera is. Changing the view or
  simulation distance reloads the world behind a loading screen.

## Credits

- Crassin et al., [GigaVoxels](https://maverick.inria.fr/Publications/2009/CNLE09/CNLE09.pdf)
  (2009), for bricks plus mip levels as LOD.
- Amanatides and Woo (1987), for the grid traversal DDA.
- Schied et al. (2017), for Spatiotemporal Variance-Guided Filtering (SVGF).
- Ulichney (1993), for void-and-cluster blue noise.

## Third-party

- The `fsr*.wgsl` shaders are WGSL ports of shaders from the AMD FidelityFX
  SDK (FSR 1 and FSR 3), under the MIT licence; the notice is in the header
  of `crates/lithium-render/shaders/fsr1.wgsl`.
- The Silkscreen and Chakra Petch fonts in `crates/lithium-content/pack/fonts/`
  are under the SIL Open Font License 1.1; the licence texts are beside them.

[NOTICE](NOTICE) lists both.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for how to build, test and send a
change, and [AGENTS.md](AGENTS.md) for the code conventions every change
follows. Everyone taking part is expected to follow the
[Code of Conduct](CODE_OF_CONDUCT.md).

## License

Copyright 2026 Sam Berkebile. Licensed under the [Apache License,
Version 2.0](LICENSE); redistributions must carry the [NOTICE](NOTICE) file,
which credits the author.
