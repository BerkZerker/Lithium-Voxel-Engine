# Lithium

![A river between autumn forest and banded mesas in late afternoon light](docs/images/river.png)

Lithium is a voxel engine in Rust that ray traces every pixel on the GPU.
Voxels are 6.25 cm across, small enough for single grass blades, and the
world streams out to almost 2 km around you through nested levels of
detail. Nothing is turned into triangles: a wgpu compute shader walks the
voxel grid directly, with soft sun shadows and a bounce of indirect light.

You can dig, build, break things apart, set fires and flood valleys, and
every change goes through one deterministic command path, so it saves,
replays and syncs over the network. A game on Lithium is a content pack of
TOML files plus whatever Rust it needs.

<p>
  <img src="docs/images/cathedral.png" width="49%" alt="A ruined cathedral on a meadow in front of a banded red mesa">
  <img src="docs/images/basalt.png" width="49%" alt="A valley of terraced cliffs, sand and basalt seen from a ridge">
  <img src="docs/images/karst-hud.png" width="49%" alt="Banded karst towers standing in a lake, with the hotbar and status line">
  <img src="docs/images/alpine-hud.png" width="49%" alt="Walking across an alpine meadow of flowers, with the hotbar and status line">
</p>

All of these are frames from the engine on the `ultra` preset; the bottom
two show the in-game HUD.

Lithium is pre-1.0. APIs, the save format and the content pack format
still change without notice.

## Try it

You need git and a GPU with Vulkan, Metal or DX12. The start script
installs Rust if you don't have it, builds a release binary and launches
the game:

```sh
git clone https://github.com/BerkZerker/Lithium-Voxel-Engine
cd Lithium-Voxel-Engine
./start.sh          # Linux and macOS
start.bat           # Windows (or .\start.ps1)
```

The first build compiles everything, so give it a while. Choose Play on
the title screen, click the view to grab the mouse, move with WASD and
press Esc for the menu. [Controls](#controls) lists the rest. On Linux, install the ALSA
headers first (`sudo apt install libasound2-dev`).

## Documentation

Start at [docs/README.md](docs/README.md). Each system has an overview
page and a maths page in [docs/systems/](docs/systems/README.md), and
[ARCHITECTURE.md](ARCHITECTURE.md) covers the overall design.

## Building a game on Lithium

A game is a **content pack**: a directory of TOML files describing its
materials, world generation, rules, tools, sounds, sky, player and items
([the file list](docs/systems/extending.md#content-packs)). Anything the data
can't express, such as a new generator stage, tick rule or console command,
is registered from Rust. Two examples come with the engine:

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

[docs/systems/extending.md](docs/systems/extending.md) walks through every
extension point and the example mod.

## Features

- **Micro voxels.** One byte per voxel, stored in 8³ bricks inside 64³
  chunks. Solid or empty regions cost nothing.
  ([world model](docs/systems/world-model.md))
- **Level of detail.** Six nested clipmap levels on the `high` preset (up to eight),
  with voxels growing from 6.25 cm to 2 m. Coarse levels fill in while fine
  chunks stream, so there are no holes.
  ([clipmap levels](docs/systems/world-model.md#6-clipmap-levels))
- **Ray traced lighting.** Each pixel traces a primary ray, a soft sun
  shadow ray and one bounce. Light that nothing is changing is baked per
  voxel face, so a still scene is cheap.
  ([lighting](docs/systems/lighting.md#light-pages))
- **Denoising.** SVGF-style temporal accumulation and à-trous filtering.
  ([lighting](docs/systems/lighting.md#denoising-temporal-accumulation))
- **Streaming.** Chunks generate nearest first on a worker pool, and the GPU
  copy is patched in place. ([streaming](docs/systems/streaming.md))
- **Procedural worlds.** Continents, mountains, rivers, caves, karst and a
  range of biomes, trees and plants, all from one seed.
  `--gen-preview` draws the map from above.
  ([generation](docs/systems/generation.md))
- **Editing.** Sphere, box, cylinder and flatten brushes with undo and redo.
  ([editing](docs/systems/editing.md))
- **Objects and destruction.** Cut a piece of the world out and it becomes
  a rigid object you can carry and throw. Pickaxes, shovels and axes break
  voxels by material, and loose pieces fall.
  ([objects](docs/systems/objects-physics.md),
  [destruction](docs/systems/destruction.md))
- **Water.** Breach a lake and it flows out and settles. The sea has waves
  that floating things and swimmers ride. ([water](docs/systems/water.md))
- **Simulation.** Fire spreads and burns out, and grass grows back. It only
  simulates what something disturbed, and the result is the same for any
  thread count. ([simulation](docs/systems/simulation.md))
- **Sound.** Ambience comes from the voxels around you (wind in leaves,
  water, fire, caves), with reverb and occlusion from raycasts. The engine's
  voices are synthesised; a pack can add recorded samples.
  ([audio](docs/systems/audio.md))
- **Saves, replays and multiplayer.** Every world change is a command.
  Saves store only what changed from the generated world, `--record` and
  `--replay` play a session back and check it matches, and multiplayer replays the
  server's commands. ([networking](docs/systems/networking.md))
- **Walking, swimming and gliding.**
  ([characters](docs/systems/characters.md))
- **Tooling.** Per-pass GPU timings, 15 debug views, offscreen screenshots,
  benchmarks with JSON output, and shader hot reload.

## Requirements

- Linux (Vulkan), macOS (Metal, including Apple Silicon) or Windows (Vulkan
  or DX12). The GPU must allow storage buffer bindings of at least 920 MB.
- About 2.5 GB of GPU memory and 1.4 GB of RAM for the world at six levels
  (the `high` preset), plus around 300 MB of render targets at 1080p.
- Rust 1.95 or newer (the start script installs it).
- On Linux, the ALSA headers (`libasound2-dev`). Building with
  `--no-default-features --features hot-reload` drops audio instead.

## Build and run

Always use release builds; debug is far too slow.

```sh
cargo run --release -p lithium-app    # play (the binary is called lithium)

# A screenshot without a window
cargo run --release -p lithium-app -- --offscreen --size 1920x1080 --frames 64 --screenshot shot.png

# GPU benchmark at the default camera
cargo run --release -p lithium-app -- --offscreen --size 1920x1080 --frames 248 --bench --camera "0,7.1,0,270,-6"

# Tests and lints
cargo test --workspace                                 # no GPU needed
cargo test --release -p lithium-render -- --ignored    # GPU-vs-CPU traversal test
cargo clippy --workspace --all-targets -- -D warnings
```

The release binary embeds the shaders and the default pack, so it runs from
any directory. Inside a checkout it watches
`crates/lithium-render/shaders/` and reloads shaders as you edit them.

## Controls

The default layout. Every input can be rebound in Settings. What the mouse
and Q do depends on the item you're holding.

| Input | Action |
|---|---|
| Left click on the view | Grab the mouse |
| Esc | Pause menu; in a menu, go back |
| Mouse | Look (while grabbed) |
| W A S D | Move |
| Space / Ctrl | Jump, or up / down when flying or swimming. Space in mid-air opens the glider ([gliding](docs/systems/characters.md#gliding)) |
| Shift | Sprint; boost while gliding |
| F | Switch between walking and flying |
| Gliding | Steer with the mouse, W / S to pitch. Other steering modes are on the A/B panel (F3) |
| 1 to 9 | Pick a hotbar slot |
| Mouse wheel | Next / previous hotbar slot |
| Alt + mouse wheel | Brush size, or force for a break tool |
| Left mouse button (grabbed) | Dig, break or remove, depending on the held item; hold to keep going |
| Right mouse button (grabbed) | Place or use the held item: paint a material, build, light a torch, pick up an object ([building](docs/systems/building.md#the-building-tool)) |
| Q | The held item's options: hold for a radial menu, tap to cycle |
| , / . | Rotate the piece you're building (Shift for bigger steps) |
| E | Inventory: every item in the pack, drag them onto the hotbar |
| / or T | Console. `/help` lists the commands ([console](docs/systems/console.md)) |
| M | Mute / unmute the sound |
| Shift+M | Mute / unmute only the background music |
| Ctrl+Z / Ctrl+Y | Undo / redo (Cmd+Z / Cmd+Shift+Z on macOS) |
| F1 | Debug overlay: timings, streaming, debug views and a list of these keys |
| F2 | Toggle vsync |
| F3 | [A/B panel](docs/systems/settings.md#5-the-ab-panel-f3): look and performance settings, each with its measured cost |
| F4 | Flip the last A/B panel change back and forth |
| F5 / F9 | Quick save / load |
| F6 | Performance overlay: fps, CPU and GPU time, memory |
| F12 | Screenshot to `screenshots/` |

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

The CPU `World` in `lithium-core` is the source of truth, and the GPU keeps
a mirror of it that is patched each frame. The GPU traversal in
`crates/lithium-render/shaders/trace.wgsl` mirrors `lithium_core::raycast`,
and a test checks that both hit the same voxel for 50,000 random rays.
[ARCHITECTURE.md](ARCHITECTURE.md) has the full design.

## Performance and profiling

`F6` shows live timings. For repeatable numbers, `--offscreen --bench` runs
a fixed camera and reports GPU time per pass with percentiles (`--bench-json`
writes them out). [ARCHITECTURE.md](ARCHITECTURE.md#11-performance-targets)
has the frame budget per pass and [docs/WORLD_SEED.md](docs/WORLD_SEED.md)
the standard benchmark cameras.

## Known limitations

- Water that is flowing ignores the sea's waves, so a breach in a storm
  shows a flat patch. Shadows and bounce light treat water as flat.
- Fire, water, growth and physics only run near the camera (about 150 m by
  default). Farther away they pause and pick up again when you return.
- Moving objects don't push the player, and fast ones can pass through thin
  walls. There can be at most 4096 objects.
- Undo only works while the edited area is loaded.
- Grass that is moving can look blotchy for a few frames while the denoiser
  catches up, and an edit takes a few dozen frames to relight.
- The world's memory is allocated up front, wherever you are. Changing the
  view distance reloads the world.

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
