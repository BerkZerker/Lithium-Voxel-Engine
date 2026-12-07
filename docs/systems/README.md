# Lithium systems

How each part of the engine works, in two layers. The high-level page
says what a system does, why it is shaped that way, and how a game built on
Lithium configures or extends it. The maths page holds the notation,
derivations, algorithms, constants and the tests that pin them down.

Start with [extending.md](extending.md) if you want to build a game on
Lithium, or with [world-model.md](world-model.md) if you want to understand
the engine.

| System | High level | Maths | In one line |
|---|---|---|---|
| World model | [world-model.md](world-model.md) | [world-model-math.md](world-model-math.md) | Voxels, bricks, chunks, clipmap levels, pools, LOD downsampling and propagation |
| Traversal | [traversal.md](traversal.md) | [traversal-math.md](traversal-math.md) | The hierarchical DDA shared by `trace.wgsl` and the CPU raycast, and the beam pre-pass |
| Lighting | [lighting.md](lighting.md) | [lighting-math.md](lighting-math.md) | Sun and sky, global illumination, light pages, ReSTIR, denoising, fog, tone mapping and look grading |
| Streaming | [streaming.md](streaming.md) | [streaming-math.md](streaming-math.md) | Windows, distance-ordered generation on workers, budgets, eviction and the edited-chunk store |
| Generation | [generation.md](generation.md) | [generation-math.md](generation-math.md) | The default world's stages: noise, relief, strata, biomes, flora, water, caves, props, trees, structures |
| Editing | [editing.md](editing.md) | [editing-math.md](editing-math.md) | Brushes, the command path and log, undo, propagation to coarse levels, saves and picking |
| Building | [building.md](building.md) | [building-math.md](building-math.md) | Placing patterns of pieces at an integer yaw, with snapping, load limits and material-use reports |
| Objects and physics | [objects-physics.md](objects-physics.md) | [objects-physics-math.md](objects-physics-math.md) | Rigid voxel objects traced by the same DDA: contacts, sleeping, stamping, parking and buoyancy |
| Destruction | [destruction.md](destruction.md) | [destruction-math.md](destruction-math.md) | Force-based digging, per-material physics, debris, granular settle, wear and tools |
| Water | [water.md](water.md) | [water-math.md](water-math.md) | Still bodies, column spans, fall streams, an FFT sea and translucent water optics |
| Fluids | [fluids.md](fluids.md) | [fluids-math.md](fluids-math.md) | Lava flow, ignition, cooling to basalt and quenching to obsidian |
| Upscaling | [upscaling.md](upscaling.md) | [upscaling-math.md](upscaling-math.md) | The upscaler registry: TAAU, FSR 1 and 3.1, DLSS, MetalFX and `--upscale-bench` |
| Wind | [wind.md](wind.md) | [wind-math.md](wind-math.md) | One seeded wind field for foliage, objects, clouds, water, fire and sound |
| Simulation (ticks) | [simulation.md](simulation.md) | [simulation-math.md](simulation-math.md) | Deterministic sparse ticks for fire, grass and time of day, frozen outside the loaded window |
| Sky (voxel clouds) | [sky.md](sky.md) | [sky-math.md](sky-math.md) | Voxel clouds drifting with the wind, the cloud shadow map, god rays and reflections |
| Heat and reactions | [heat.md](heat.md) | [heat-math.md](heat-math.md) | A sparse per-brick temperature field and the content pack's data-driven material reactions |
| Characters | [characters.md](characters.md) | [characters-math.md](characters-math.md) | The player entity: `player.toml`, the walker controller, entity commands and saves |
| Audio | [audio.md](audio.md) | [audio-math.md](audio-math.md) | Voxel-driven ambience, ray-traced reverb and occlusion, event sounds and procedural voices |
| In-game GUI | [gui.md](gui.md) | [gui-math.md](gui-math.md) | Hotbar, inventory, HUD, menus and the performance overlay |
| Held view | [view-model.md](view-model.md) | [view-model-math.md](view-model-math.md) | First-person held tools and the torch, drawn as small voxel models |
| Console commands | [console.md](console.md) | - | A typed `/command` registry with parser, help, tab completion and `--command` |
| Machine settings | [settings.md](settings.md) | - | Per-machine quality presets, auto-detection, calibration and TOML persistence |
| Networking | [networking.md](networking.md) | [networking-math.md](networking-math.md) | Listen and dedicated servers, command broadcast, join snapshots and chunk-hash repair |
| Networking readiness | [networking-readiness.md](networking-readiness.md) | - | The determinism and authority constraints that keep multiplayer possible |
| Extending Lithium | [extending.md](extending.md) | - | How a game adds materials, rules, tools, generator stages and commands; the example mod |

## Conventions for these pages

- Plain Markdown that renders anywhere: `$$ ... $$` display maths,
  `$...$` inline, fenced pseudocode, relative links. No HTML.
- The high-level page has no equations; it links to the maths page.
- Claims about behaviour name the code (a path or a function) so you can
  jump to it.
- Estimates are explicitly labelled as estimates.
- A change to a system updates both of its pages in the same commit
  (`AGENTS.md`).
