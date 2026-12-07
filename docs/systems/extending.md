# Extending Lithium: a guide for game developers

How a game built on Lithium configures, replaces and extends the engine: the crates a game links, the content pack it ships, the registries it fills, the extension points of every system, and a walkthrough that adds a material with physics, a tick rule, a tool, a generator feature and a custom command (the example mod in `examples/mod-sample`, which builds and runs in the workspace's tests).

A game configures the engine through content packs first and through the Rust API second; crate boundaries are kept clean so each system can be replaced. Read this page first, then follow the links into the system pages.

## The crates and what a game depends on

| Crate | What it gives a game | GPU? |
|---|---|---|
| `lithium-core` | The world: levels, pools, materials, edits, undo, the command path (built-in and custom commands), saves and recordings, CPU raycast, dynamic objects and their physics, destruction and tools, wind and gusts | No |
| `lithium-gen` | The `ChunkGenerator` trait and the `GeneratorPipeline` of `GeneratorStage`s (the default world is its default stage list), `generator.toml`, the `GeneratorRegistry` | No |
| `lithium-stream` | The `Streamer` that keeps the world filled around a position | No |
| `lithium-sim` | The tick simulation: `Simulation`, the `Rule` trait and `RuleRegistry`, the built-in rules, data rules from `rules.toml`, `GrowthSource` | No |
| `lithium-content` | `ContentPack`: one directory of materials, generator stages, rules, tools and sounds, with a default pack built in | No |
| `lithium-audio` | The sound engine: the sound map and virtual emitters, `AmbienceLayer`s and procedural voices, ray-traced reverb and occlusion (`Acoustics`), events (`SoundEvent`), the `AudioBackend` trait with a kira device output, a null output and an offline capture, `sounds.toml` (`SoundTable`) | No |
| `lithium-net` | Multiplayer: `Server` and `Client` over renet, the `NetHost` and `NetPeer` traits a game implements around them, the `CommandPolicy` that decides what clients may do, the local player's `Predictor`, and `HeadlessWorld` (a world without a window, for a dedicated server or tests) | No |
| `lithium-render` | The wgpu renderer: context, GPU world mirror, passes, camera, settings, screenshots | Yes |
| `lithium-app` | The `lithium` reference client (window, input, overlay, CLI) and, as a library, the machine settings and quality presets (`lithium_app::settings`) | Yes |
| `examples/mod-sample` | The example mod: clay, written only against the public API | Yes (screenshot) |

Dependencies point one way: `app -> render -> core`, `app -> content -> sim -> gen -> core`, `app -> content -> audio -> sim, core` and `app -> stream -> gen` ([ARCHITECTURE §2](../../ARCHITECTURE.md#2-workspace-layout)). Everything but `lithium-render` and `lithium-app` builds and tests without a GPU, so game logic written against them is testable with plain `cargo test`. Every crate has a `prelude` with its game-facing API (`use lithium_core::prelude::*;`, ...).

## Two doors: content packs and the Rust API

What a game *is* (its materials, its terrain, its rules, its tools) lives in a **content pack**, a directory of TOML files the engine loads at startup. What a game *does* that data cannot say (a generator feature, a rule with its own logic, a game action) it registers in Rust next to the pack, before the first simulation step. Both doors end in the same registries, and saves and recordings name what they reference by stable name, so a pack may renumber materials or reorder rules freely.

## Content packs

Every file is required: `ContentPack::load` refuses a pack that lacks one with `ContentError::Missing` naming it, and the engine keeps no Rust copy of a file to fall back on. A file may be empty, or leave out keys its parser gives defaults (`#[serde(default)]`): an empty `generator.toml` is an empty world, an empty `patterns.toml` no patterns, an empty `viewmodels.toml` nothing in the hands. `lithium_content::files::ALL` lists the files.

| File | What it holds | Parsed by |
|---|---|---|
| `pack.toml` | `name` and `version`; saves and recordings made with the pack refuse to load with another | `lithium_content::PackId` |
| `materials.toml` | The material table in id order: looks (sRGB), physics (`toughness` among it), translucency, leaf transmission (`transmission`, `transmission_tint`; a material's own `transmission`, 0 too, wins over `look.toml` `[foliage] tree_transmission`) | `MaterialRegistry::from_toml` |
| `generator.toml` | The generator stages in order, each a `[[stage]]` table with a `kind` and its parameters (every material referenced by name) | `GeneratorPipeline::from_toml` |
| `rules.toml` | `builtins = [...]`, the built-in tick rules to run, plus `[[rule]]` data rules, `[water]` (with `[water.fluid]`, the water solver's column settings), `[growth]`, `[fire]` and `[lava]` settings, `[roles]` (the material of each role the built-in rules use), and `[[fuel]]` (the fire fuel table) | `lithium_sim::rules::RulesFile` |
| `reactions.toml` | Heat and material reactions: `[heat]` the heat field and its sources, `[reactions]` the rule's settings and `[[reaction]]` rows ([heat.md](heat.md)); may be empty (no heat field, no reactions) | `lithium_sim::rules::ReactionsFile::from_toml` |
| `tools.toml` | `[[tool]]` tool presets (`broken`: particles or chunks; `power`: a hits tool; `swing_s`: held, a hit every so many seconds, below `heal_s`), `[wear]` (`heal_s`: how fast a hits tool's wear fades), `[[gust]]` wind gusts, `[torch]` and `[carry]` (what the objects item may carry and how hard it throws) | `lithium_core::destruct::tools_from_toml`, `torch_from_toml`, `carry_from_toml` |
| `sounds.toml` | The footsteps' cadence and softening; per material absorption, transmission and event sounds; ambience categories; rule, tool and named event sounds (`splash`, `swish`, `gust`, `cut`, `drip`); sample files listed in `sounds/LICENSES.toml` (CC0 or CC BY) | `lithium_audio::SoundTable::from_toml` |
| `music.toml` | The music tracks, how they follow one another, how caves, water and wind colour them | `lithium_audio::music::MusicConfig::from_toml` |
| `wind.toml` | Initial world wind: `speed`, `gust`, `gust_scale_m`, `gust_speed`, `turbulence`, `turbulence_scale_m`, an optional `direction_deg` (absent: along the generated grass comb), `[cycle]` (`period_s`, `strength`, `veer_deg`: slow wander of wind strength and direction, off at 0), and `[sea]` (`SeaSettings`, metres: `height_per_ms`, `height_power`, `height_max_m`, `steepness`, `spread`, `swell`, `swell_steepness`, `swell_spread`, `choppiness`, `shoal_ratio`, `shoal_depth_m`, `push`) | `lithium_core::wind::WindPack::from_toml` |
| `sway.toml` | How foliage moves in the wind: per sway class (`[blade]`, `[tree]`) the gains per m/s of gust, turbulence and prevailing speed, bend height and curve, largest displacement, per-voxel swing (amplitude, period, phase cell, per-brick column jitter), leaf flutter, level 1 parameters (`level1_*`), and distant grass `shimmer` (flicker, period, patch and range for materials flagged `shimmer`) | `lithium_core::sway::SwaySettings::from_toml` |
| `sky.toml` | The sky and time of day: `[time]` day length and start hour (world state from then on), `[sun]` sun path (latitude, declination), `[moon]`, `[stars]`, `[clouds]` (voxel cloud layer) and `[exposure]` (night floor) | `lithium_core::sky::SkySettings::from_toml` |
| `particles.toml` | Particles: cap, `[remnants]` (throw, bounce, rest, life, and `[remnants.deposit]`: what a landed remnant of a material stamps, by name), `[leaves]` (probe rate, wind, box, sizes, fall, drift), `[dust]` (per impact and blast, size, life, speed, sRGB `color` of dust off an unknown material) | `lithium_sim::particles::ParticleSettings::from_toml` |
| `look.toml` | The look of the image: `[camera]` horizontal field of view, `[exposure]` key, reference luminance, strength and range, `[tone]` tone curve grade (graded AgX) and shadow tint, `[ao]`, `[bloom]`, `[haze]` (aerosols, aerial scale, ground fog, planet ground, haze sun tint, horizon blend, sky-view gain), `[variation]` colour variation, `[fire]` flames and sparks (`pixels_per_unit` budget), `[smoke]` smoke volume (cell size, density, emission, rise, lifetime, spread, wind, cutoff, albedo, far level, ground shadow, smooth light), `[water]` underwater caustics and `[water.waves]` still-water wave look (`whitecaps`, `foam_light`, `surf`, `spray`, `trough_shade`; wave geometry comes from `wind.toml` `[sea]`), `[fog]` fog emitters and sky occlusion (`emitters`, `emitter_slices`, `emitter_range`, `sky_occlusion`), `[emitters] range`, `[specular]` glossy roughness cutoff (`max_roughness`), `[foliage] tree_transmission` (default leaf transmission for opaque `foliage`+`tree` materials without their own `transmission`); alternative looks can be loaded with `--look FILE` | `lithium_core::look::LookSettings::from_toml` |
| `patterns.toml` | Placement patterns: `[[pattern]]` rows with a `name`, a `family` (`masonry`, `stone`, `plank`, `pane`), the family's parameters and `materials` by name in slot order ([Patterns and placement](#patterns-and-placement)) | `lithium_core::place::file::patterns_from_toml` |
| `items.toml` | Items held by the hotbar and inventory: `hotbar = [...]` the default nine slots, and `item = [...]` rows with a `name`, `category`, `kind` (`material`, `break`, `flatten`, `objects` (right click picks up an object or cuts the brush region into one and carries it; carrying, left throws, right drops), `torch`, `ignite`, `gust`, `build`), optional `material`, `tool`, `gust`, `label` and `icon` ([The HUD and items](#the-hud-and-items)) | `lithium_content::ItemRegistry::from_toml` |
| `viewmodels.toml` | The held view: `[view]` (its field of view, model voxel size, walk stride and speed), `[hands.right]` and `[hands.left]` rest poses, `[[model]]` small voxel models built from `boxes` of palette materials with a `pivot` (the grip) and an optional `light` point, `[[animation]]` keyframed poses (`seconds`, `looping`, `keys` with `t`, `offset`, `rotation`), `[[item]]` which `items.toml` item shows which model in which hand with its `idle`, `walk`, `swing` and `equip` animations, and `[torch]` what the held light shows ([The held view](#the-held-view)) | `lithium_core::viewmodel::ViewModelSet::from_toml` |
| `ui.toml` | Menu and HUD theme: `title`, `subtitle`, optional `font` and `logo_font` files inside the pack, `[colors]` (sRGB `"#rrggbb"` or `"#rrggbbaa"`), `[shape]` the drawing style (`flat` or `sharp`), a size `scale`, corner radii and border width, `[spacing]`, `[text]` sizes ([The menus' theme](#the-menus-theme)) | `lithium_content::UiTheme::from_toml` |
| `player.toml` | The player: `controller` (a `ControllerRegistry` name), walking box `width_m` and `height_m`, and `[walker]` defaults including `water_carry` (share of river/wave velocity carrying a swimmer; 1 all, 0 none) ([Characters](#characters-the-player-and-its-controller)) | `lithium_entity::PlayerConfig::from_toml` |

`ContentPack::load(dir)` reads a pack and checks it: the generator's stages against the materials (every built-in stage names its materials in `generator.toml` and resolves them in the pack's table when the pipeline is built, refusing a name the pack lacks with the stage named; `GeneratorPipeline::check_materials` then refuses a stage built against another table), and every file's fields (unknown fields are errors; the message names the file). `ContentPack::find(dir)` is what the binary does: `--content DIR`, else `$LITHIUM_CONTENT_DIR`, else the build's default pack directory (`DEFAULT_CONTENT_DIR`), else `ContentPack::builtin()`, that pack compiled into the crate, so a binary runs from anywhere. Which pack is the default is one build-time setting: `LITHIUM_DEFAULT_PACK=DIR cargo build ...` (a pack directory, relative to the workspace root or absolute; `crates/lithium-content/pack` when unset) embeds that pack's files and samples instead (the build fails if any required file is missing), so a game can ship a standalone binary with its own built-in world. A golden test keeps `content/example`'s sway, wind, sky, particles, look and music files equal to their parsers' key defaults (`LITHIUM_WRITE_EXAMPLE_PACK=1` rewrites them), so omitting a key yields the example pack's value.

Two packs ship with the engine:

- `crates/lithium-content/pack` is the default pack, built into the binary and run by a plain `cargo run --release -p lithium-app`: multi-biome generation, reactions, view models and look grading. It ships no sound samples, so every sound plays its procedural voice (see [Sound](#sound-categories-voices-acoustics-events)).
- `content/example` is a minimal test world (`--content content/example`): the engine test palette's generic materials plus a translucent `crystal`; one meadow biome on the `relief` field with oaks, flowers, mushrooms, boulders and logs, ponds and a sea, near-surface caves and a `scatter` stage of crystal spires; built-in physics, grass and fire rules; a pickaxe, shovel and axe plus a trowel, blast and updraft gust; the player (`player.toml`); and empty `reactions.toml` and `viewmodels.toml`. Its sway, wind, sky, particles, look and music files match the parser defaults.

```rust
use lithium_content::ContentPack;
use lithium_gen::GeneratorRegistry;

let pack = ContentPack::find(Some(std::path::Path::new("content/mygame")))?;
let mut world = World::new(WorldConfig::default());
pack.install(&mut world);                                   // the material table
let generator = pack.pipeline(seed, &GeneratorRegistry::new())?; // stages for this seed
let rules = pack.rules(growth.clone())?;
let (tools, gusts) = (pack.tools.clone(), pack.gusts.clone());
```

Saves record the pack's name and version, the generator pipeline's hash (`GeneratorPipeline::stable_hash`: seed, generator version, every stage's name and parameters) and the material and command registry versions; recordings record the pack, the pipeline hash and the custom command table. Loading or replaying with another pack or terrain is refused. A save holds each edited level 0 chunk only as its changes from the generator's chunk, so this check is what keeps a save loadable at all: see [the generator-identity rule](#a-generator-feature).

## A minimal game loop

This sketch uses the current signatures (the example mod's `Game`, `examples/mod-sample/src/game.rs`, is the complete version). It renders offscreen to keep it short; a windowed game passes `RenderTarget::View` with its swapchain view, as the reference client's `App::frame` does (`crates/lithium-app/src/app/mod.rs`).

```rust
use std::sync::Arc;
use lithium_content::ContentPack;
use lithium_core::prelude::*;
use lithium_gen::GeneratorRegistry;
use lithium_render::prelude::*;
use lithium_sim::prelude::*;
use lithium_stream::prelude::*;

fn run(seed: u64) -> anyhow::Result<()> {
    // 1. Content: the pack's materials, then the game's own registrations
    //    (materials, generator stages, commands, rules) before the first step.
    let pack = ContentPack::find(None)?;
    let mut world = World::new(WorldConfig::default());
    pack.install(&mut world);
    let generator = Arc::new(pack.pipeline(seed, &GeneratorRegistry::new())?);
    world.wind.settings = generator.default_wind();

    // 2. The tick simulation runs inside the session's step loop.
    let growth: Arc<dyn GrowthSource> = Arc::new(TerrainGrowth::new(generator.clone()));
    let rules = pack.rules(growth.clone())?;
    let sim = Simulation::with_rules(SimConfig { seed, ..Default::default() }, &mut world, rules, growth, 2)?;
    let mut session = Session::default();       // clock, pacing, physics
    session.ticks = Some(Box::new(sim));

    // 3. Streaming and rendering.
    let mut camera = Camera::new(glam::DVec3::new(0.0, 40.0, 0.0), 0.0, -0.2);
    let mut streamer = Streamer::new(generator.clone(), &world, StreamerConfig::default())?;
    streamer.drain(&mut world, camera.position, std::time::Duration::from_secs(30));
    let ctx = GpuContext::new_headless()?;
    let mut renderer = Renderer::new_offscreen(ctx, &mut world, ShaderLoader::new(None), glam::UVec2::new(1280, 720))?;
    let settings = RenderSettings::default();
    let mut history = EditHistory::default();

    for _frame in 0..120 {
        camera.position.z -= 0.2;                         // game input goes here
        session.update(&mut world, std::time::Duration::from_secs(1) / 60); // steps, physics, ticks
        streamer.update(&mut world, camera.position);     // never blocks
        // Place a clay ball where the camera looks: an Edit command,
        // refused (CommandError::Unloaded) while the terrain streams in.
        let ray = Ray::from_world(camera.position, camera.forward()); // anchored: exact anywhere
        // Materials by name: the pack's table decides the ids.
        if let (Some(hit), Some(dirt)) = (world.raycast(ray, 64.0), world.materials.id_of("dirt")) {
            let edit = Edit::Sphere { center: ray.at_world(hit.t), radius: 0.5, material: dirt };
            let _ = history.apply(&mut world, &edit);
        }
        renderer.render_frame(&mut world, &camera, &settings, RenderTarget::Offscreen);
    }
    renderer.read_back_png(std::path::Path::new("shot.png"))?;
    Ok(())
}
```

The order inside a frame follows `App::frame`: move the camera, step the session (physics and the tick simulation), stream, edit, render. `render_frame` uploads whatever the world marked dirty, so edits and streamed chunks appear the same frame.

## The public surface by task

| Task | API | Notes and page |
|---|---|---|
| Ship content | `ContentPack::load` / `find` / `builtin`, `pipeline`, `rules`, `install`; `--content DIR` | "Content packs" above |
| Configure the world | `WorldConfig::default`, `with_level_count(n)`, `from_levels`, `brick_pool_capacity` (the pool's fixed size: `worst_brick_pool()` gives what the windows hold at worst; it must fit one GPU binding with a quarter more for the receiving bricks), `StreamingSettings::brick_pool_capacity` in the app's machine settings | 1-8 levels (`MAX_LEVELS`). [world-model.md](world-model.md) |
| Add materials | `materials.toml`, or `world.materials.register` / `register_look` before the first step; `World::materials_changed` | 256 ids, 0 is air; names are the identity: the engine exports no material id other than `AIR`, look ids up with `id_of`; `first_solid` and `first_liquid` are neutral fallbacks. [world-model.md §13](world-model.md#13-configuring-and-extending-the-world) |
| Torches and hand lights | `tools.toml` `[torch]` (`TorchSettings`: stick and flame materials by name, sizes, wall lean, the held light's size and offset, flicker strength and speed); `lithium_core::torch::torch_boxes` for the model; `Renderer::set_torches` (`TorchLights`: a held light of any emissive material, the flicker) | A game's lantern is a `HeldLight` of its own material and size; a candle is a `[torch]` with other sizes; any material flagged `flicker` wavers, each connected head of such voxels on its own seed. [lighting.md, "Torches"](lighting.md#torches) |
| Supply terrain | `generator.toml` stages (`TerrainConfig::from_toml` + `build(&materials)` for built-in kinds; worlds are always pack-defined), `GeneratorPipeline::insert_after` for a Rust `GeneratorStage`, `GeneratorRegistry::register` for a data kind, or a whole `ChunkGenerator` | [streaming.md](streaming.md#generator-stages) |
| Stream | `Streamer::new`, `update`, `drain`, `invalidate`, `stats` | [streaming.md](streaming.md) |
| Read voxels | `World::get_voxel`, `sample_solid`, `raycast`, `trace_from_level`, `hit_normal`, `World::object(serial)`; a pick as drawn: `raycast_drawn` (stops at moving water too, `MovingWater::raycast`); whether a point is in moving water, which the world's voxels do not hold, and how deep: `MovingWater::depth` (what the renderer's under-water view tests the camera with) | Unloaded reads as air; hits on objects carry the object's serial. [traversal.md](traversal.md) |
| Change voxels | `World::issue(CommandKind::...)` or `apply_command(&Command, step)`; `CommandKind::Custom` through a registered `CommandHandler` | Refused while unloaded. [editing.md](editing.md#commands) |
| Undo | `EditHistory::apply`, `cut`, `destroy`, `apply_bricks`, `undo`, `redo`, `begin_stroke`, `end_stroke` | Undo issues `Restore` commands. [editing.md](editing.md#undo-and-redo) |
| Break things | `ToolRegistry` from `tools.toml`, `ToolPreset::command`, `World::plan_destroy`, `destroy_job` | [destruction.md](destruction.md) |
| Dynamic objects | `CommandKind::Cut`, `Spawn`, `Stamp`, `Despawn` by serial; `World::allocate_object_serial`; `World::apply_impulse(serial, ..)`; `Session::update` | [objects-physics.md](objects-physics.md) |
| Tick rules | `rules.toml` (built-in names, transform rules), `Rule`, `RuleRegistry::register`, `Simulation::with_rules` | [simulation.md](simulation.md#13-configuring-and-extending-the-simulation) |
| Wind | `World::wind` settings, emitters, `GustRegistry` presets (`[[gust]]` in `tools.toml`) issued as `CommandKind::Gust` | [wind.md](wind.md#9-configuring-and-extending) |
| Record and replay | `world.log.start()`, `take()`; `Recording` (pack, terrain hash, custom command table); `CommandRegistry::map_recorded`; `Session::replay` | [editing.md](editing.md#commands) |
| Save and load | `World::save_with(path, &SaveMeta, &SaveIdentity, sim)`, `read_save`, `check_identity`, `map_rules`, `apply_save` | One format (`SAVE_VERSION`, no reads of other versions): edited level 0 chunks as deltas from the generator's chunks, objects, clock, simulation records, pack, registry versions; valid only on the same generator ([the generator-identity rule](#a-generator-feature)). [editing.md](editing.md#the-edited-chunk-store-and-saves) |
| Render | `GpuContext`, `ShaderLoader`, `Renderer::new` / `new_offscreen`, `render_frame`, `set_wind`, `reset_history`, `read_back_png`, `stats` | [lighting.md](lighting.md), [traversal.md](traversal.md) |
| Tune rendering | `RenderSettings` fields (sun, sky, exposure, GI, denoise, fog, TAA, specular, checkerboard, debug view) | All delivered through one uniform each frame |
| Machine settings | `lithium_app::settings` (`MachineSettings`, `PresetTable`, detection, `settings.toml`) | [settings.md](settings.md) |
| Test against the engine | dev-dependency `lithium-core = { workspace = true, features = ["testutil"] }`: `testutil::world(config)` (a `World` with the engine test palette), `testutil::palette()`, `testutil::mat::STONE` ... (its ids), `testutil::id(name)` | The test palette is engine data (`crates/lithium-core/src/testutil/palette.toml`, with `palette_tail.toml` appended), not a pack; a game's own tests live with the game. The engine test world (`lithium_gen::testutil::world_pipeline`, `test_world`) covers every built-in stage kind. |
| Per-voxel data | `World::register_attribute_layer(name)`, `set_attribute`, `attribute`; `AttributeLayer<T>` | [world-model.md](world-model.md#11-attribute-layers) |

## Registries: one story

Everything a world's state depends on is registered under a stable name, before the first step, and recorded in saves and recordings so another machine can check it. Everything that only shapes what a player can do (tools, gusts) is client-side data: what reaches the world is the integer command a preset builds.

| Registry | Holds | Filled from | Persisted identity | Closes | Recorded |
|---|---|---|---|---|---|
| `MaterialRegistry` (`World::materials`) | GPU look, destruction physics (toughness), translucency per material | `materials.toml`; `register`, `register_look` | names (ids may differ between packs) | `World::close_registration`, at the first `Session::step` | saves: the `(id, name)` table and `version()` |
| `CommandRegistry` (`World::commands`) | `CommandHandler`s of custom commands | `register` | names (ids are registration order) | with the materials | saves: `version()`; recordings: the `(id, name)` table |
| `PatternRegistry` (`World::patterns`) | `Pattern`s a `Place` command lays | `patterns.toml` through `ContentPack::install`; `register` | names (ids are registration order) | with the materials | saves: records name their pattern; recordings: the `(id, name)` table (`map_recorded`) |
| `RuleRegistry` | tick rules and their modes, indexed by material | `rules.toml` (`RulesFile`), `rules::builtins_with`, `register` | ids (from 1000 for games) and names | moved into `Simulation` (no registration after) | saves: the rule table and `version()` |
| `GeneratorRegistry` | stage kinds a `generator.toml` may name | `register` | stage names and parameters | `close()` once the pipeline is built | saves and recordings: `GeneratorPipeline::stable_hash` |
| `ToolRegistry` | force tool presets | `tools.toml` `[[tool]]`, `register` | none needed (commands carry the integers) | client-side | no |
| `GustRegistry` | wind gust presets (emitters a player issues) | `tools.toml` `[[gust]]`, `register` | none needed (`GustCommand` carries the integers) | client-side | no |
| `AmbienceRegistry` | ambience categories and the `AmbienceLayer`s that drive them | `sounds.toml` `[category.*]`, `register`, `register_layer`, `remove` | names (ids from 1000 for games) | client-side (presentation) | no |
| `VoiceRegistry` | procedural voices by name | `register` | names | client-side | no |
| `Console<C>` (`lithium_core::console`) | console commands (`/time`, `/weather`, `/fill`, a game's own): typed forms, help, a handler | `register`, `register_world_commands`, `adopt` | names | client-side (open while running) | no: the world commands its handlers issue are |

Registering after the first step fails (`PaletteError::Closed`, `CommandRegistryError::Closed`, `GenError::Closed`), so a running world cannot drift away from what its peers and its save recorded.

## Rules a game must follow

These come from how the engine is built and from the networking-readiness decisions ([networking-readiness.md](networking-readiness.md)).

1. **One owner thread for the world.** `World` has no lock. Call `Streamer::update`, commands, physics and `render_frame` from the thread that owns it. Object physics fans its own work out on the current rayon pool (the result does not depend on thread count); a game that wants to bound it calls `Session::update` inside its own `rayon::ThreadPool::install`.
2. **Register before the first step.** Materials, custom commands, stage kinds and rules are fixed once the session steps; saves and recordings refuse a run whose pack or generator differs.
3. **Change the world through commands.** `World::issue` / `apply_command` is the single mutation path: it refuses unloaded terrain, logs while recording, and is what the network carries. A game action the built-in kinds cannot express is a custom command (`CommandHandler`), not a direct write.
4. **Low-level writes inside a handler propagate.** A handler that writes bricks (`World::edit_brick`) calls `World::propagate_changed` for the touched level 0 bricks, as the built-in commands do, or the change disappears beyond 60 m.
5. **After replacing the world, tell the others.** Call `Streamer::invalidate` after `World::reset`, `load_edits` or `apply_save`, and `Renderer::reset_history` after a load or a camera jump.
6. **Never keep pool indices.** Brick and chunk indices and `ObjectId` slots are process-local and depend on streaming order; the game-facing API (`CommandOutcome`, `Hit::object`, `SweepContact`, `apply_impulse`, `World::object`) speaks object serials.
7. **Keep presentation out of world state.** Cosmetic effects (colour hashing, sway, particles) must not write voxels or feed back into commands, so they can differ per client.
8. **Generators and rules are pure.** A stage's output depends only on its parameters, the seed and the voxel coordinate, bit for bit on every machine; a rule's only on the world at the start of the tick, its hashed random values and the tick (no wall clock, no thread-local state). Generated terrain is a fixed point of every rule. Edited chunks are kept and saved as changes from the generator's chunks and the simulation generates the chunks it needs past the window itself, so a generator that is not pure corrupts saves and splits the simulation between machines ([the generator-identity rule](#a-generator-feature)).

## Extension points

The extension points of [ARCHITECTURE §10](../../ARCHITECTURE.md#10-extension-points-keep-these-clean):

| Extension point | What exists | Page |
|---|---|---|
| Content packs (`lithium-content`) | `pack.toml`, `materials.toml`, `generator.toml`, `rules.toml`, `tools.toml`, etc.; `--content`; default pack built in; saves and recordings check the pack | above |
| `MaterialRegistry` | look and physics in one call, toughness (damage is wear), translucency, names in saves, closes at the first step | below, [world-model.md](world-model.md), [destruction.md](destruction.md) |
| `GeneratorPipeline`, `GeneratorStage`, `GeneratorRegistry` | modular generator stages, `scatter` for packs, Rust stages inserted anywhere, data kinds by name, `check_materials`; `ChunkGenerator` stays the whole-generator door | below, [streaming.md](streaming.md#generator-stages) |
| `ChunkBase` (`World::set_chunk_base`, `lithium_gen::GeneratedBase`) | generator baseline chunks at any level against which edited level 0 chunks are stored as deltas and coarse chunks are derived; the streamer installs its generator | [The generator-identity rule](#a-generator-feature), [editing.md](editing.md#the-edited-chunk-store-and-saves) |
| `CommandKind` and custom commands | `Edit`, `Cut`, `Spawn`, `Stamp`, `Despawn`, `Shed`, `Restore`, `Destroy`, `Gust`, `SetTime`, `SetDayLength`, `Place`, `RemovePiece`, and `Custom` through a `CommandHandler` | below, [editing.md](editing.md#commands) |
| `Pattern`, `PatternRegistry`, `patterns.toml`, `MaterialUse` | placement patterns (four families from data, custom families in code), placement records and next slots for snapping, material-use report and dry run | [Patterns and placement](#patterns-and-placement), [building.md](building.md) |
| `Rule`, `RuleRegistry`, `rules.toml` | six modes, stable ids and names, ids from 1000 for games, built-ins selectable by name, data transform rules | below, [simulation.md](simulation.md) |
| Where the simulation runs | the loaded level 0 window plus horizontal `WorldConfig::sim_margin` (simulation distance, 96 m by default in the reference client); chunks outside pause and resume on load, moving water parks at the edge, objects freeze | [simulation.md §8](simulation.md#8-where-it-runs-the-loaded-window), below |
| `ToolRegistry`, `GustRegistry`, `tools.toml` | force tools and gusts as data | below, [destruction.md](destruction.md#tools), [wind.md](wind.md) |
| `GrowthSource` | grass blades, river surface flows, and porous-ground soaking flags | [simulation.md §13](simulation.md#13-configuring-and-extending-the-simulation) |
| `Session` step loop, `TickSystem` | clock, pacer, physics, proposals to commands, replay, per-tick system | [objects-physics.md](objects-physics.md#the-physics-step) |
| The work pool (`lithium_core::work`) | single engine thread pool for CPU work, six priority classes on two tiers, `WorkPool::{spawn, lane, install}`, `Task`, `Lane`, `PoolConfig` | [The work pool](#the-work-pool), [ARCHITECTURE §3.1](../../ARCHITECTURE.md) |
| `AttributeLayer<T>`, `World::attributes` | keyed by brick coordinate, four `u32` GPU layers | [world-model.md](world-model.md#11-attribute-layers) |
| `World::structure_layer`, `StructureByte` | CPU per-voxel grain, piece colour, built flag; undo, saves, streaming; carried by objects (`VoxelObject::structure`, `grain_turn_table`) | [world-model.md](world-model.md#11-attribute-layers) |
| `ExternalForces` | wind drag and water buoyancy by default; add or remove by name | [objects-physics.md](objects-physics.md), below |
| `FlowSampler`, porous ground, lips | currents for object drag, `porous` materials (`GrowthSource::soaks`), lake outlets; custom taps issue commands each tick | below, [water.md](water.md#extension-points-for-game-developers) |
| Fluid solver (`WaterCore`) | fluid registry (`Fluids`, `FluidParams`, `FluxLaw` trait with Q16 flux and `Face::carry`, `WaterLaw`); settle/snap/wake/freeze parameters (`film`, `snap_quiet_ms`, `snap_min_spans`, `wake_head`, `wake_drop`, `wake_tiles`, `seam_per_mille`, `rest_reach`, `bake_ms`, `rest_freeze_ms`, `fall_min_drop`, `advect_conservative`, `dry_ms`, `dry_budget`, `stray_voxels`, `stray_depth`), runtime tuning via `FluidParams::set` / `--water-set fluid.NAME=VALUE`; `Simulation::water_core_mut()`, `WaterCore::{bodies, body_at, add_fill, bed, settle, impulse, streams, stream_fill, water_in, splashes, flow, set_porous, soaked, loud_spans, baked, bake_counts, is_at_rest}`, `BrickChange::water_before`, `CoreStats`, `ColumnStats`, and save records (`BakeRecord`, `ColumnRecord`, `FaceRecord`) | [water.md](water.md) |
| Physics queries | `sample_solid`, `raycast`, `sweep::sweep_aabb`, `World::apply_impulse(serial, ..)` | below |
| Wind | `WindSettings`, emitters, foliage sway (`blade` flag, `sway.toml`, `SwayParams`, `raycast_shown`), `wind.toml` (`WindPack`), `WindCycle` | below, [wind.md](wind.md#9-configuring-and-extending) |
| Console commands | `lithium_core::console::Console` (typed forms, parser, completion, help), world built-ins `/time`, `/weather` and `/fill` over `ConsoleWorld`; reference client adds `/tp`, `/fly`, `/walk`, `/give`, `/seed`, `/save`, `/load` and game commands via `Game::console` | [Console commands](#console-commands), [console.md](console.md) |
| Time of day and sky | `WorldClock::day` (`DayCycle`), `SetTime` / `SetDayLength`, `sky.toml` (`SkySettings`: `SunPath`, moon, stars, clouds, exposure floor), `RenderSettings::sun_override` | below, [lighting.md](lighting.md#sun-and-sky), [simulation.md](simulation.md#7-time-and-slow-down) |
| The look of the image | `look.toml` (`LookSettings`), `RenderSettings::from_look` | below, [lighting.md](lighting.md#tone-mapping-exposure-and-look-grading) |
| Menu and HUD theme | `ui.toml` (`lithium_content::UiTheme`) | [The menus' theme](#the-menus-theme), [gui.md](gui.md#theme) |
| Hotbar and inventory items | `items.toml` (`lithium_content::ItemRegistry`, `ItemUse`), default hotbar; player's hotbar in `hud.toml` | [The HUD and items](#the-hud-and-items), [gui.md](gui.md) |
| Trace backend | a WGSL `trace_world` per pipeline, compute DDA or ray queries | [traversal.md](traversal.md) |
| Machine settings | `lithium_app::settings` as a library | [settings.md](settings.md) |
| Particles | `particles.toml` (`ParticleSettings`), `lithium_sim::particles::Particles` (or a custom store fed by `Observer::take_particle_sources`), `CommandKind::{Deposit, Settle}`, `Fuel::settles` | [destruction.md](destruction.md#falling-remnants-and-the-burn-out-settle) |
| Sound | `sounds.toml`, `AmbienceRegistry` and `AmbienceLayer`, `VoiceRegistry`, `SampleBank`, `Acoustics`, `AudioBackend`, `SoundEvent::Custom` and `AudioEngine::emit`, the world's `Observer` | below, [audio.md](audio.md) |
| Demo scenes | `lithium_app::demos::DemoRegistry` of `Demo`s (`--demo NAME[=ARG]`); the engine registers `glow`, `stack`, `drop`, `objects` and `flotsam`; games add their own through `lithium_app::run_game(Game)` | [The demo registry](#the-demo-registry) |

An object spans at most `MAX_OBJECT_VOXELS` voxels (256, 16 m) along each axis; a cut across more is refused with `WorldError::ObjectTooLarge`.

### Materials: look and physics in one call

A material is one registry entry with two halves: the `GpuMaterial` the
renderer uploads and the CPU-only `MaterialPhysics` destruction reads
(drain, halo, toughness, brittleness, decay, noise, grain, density, debris
class, repose, cohesion, support, transmission) and object physics
(density, and the optional contact `friction` and `restitution`).
Register both at once.
Damage needs no extra entries: every material takes wear up to its
`toughness` and shows three stages of cracks or chips
([destruction.md](destruction.md#hits-to-break)):

```rust
use lithium_core::destruct::MaterialPhysics;
use lithium_core::GpuMaterial;

let look = GpuMaterial::diffuse_srgb([0.62, 0.22, 0.12]);
let brick = world.register_material(
    "brick",
    look,
    MaterialPhysics::solid(3.0, 0.85, 1900.0).with_halo(0.15).with_feel(0.6, 0.3),
)?;
world.materials.set_toughness(brick, 36); // wear points before it breaks
// A joint material: out of a loose wall it falls as particles.
let mortar = world.register_material(
    "my_mortar",
    look,
    MaterialPhysics::solid(1.2, 0.6, 1800.0).as_mortar(),
)?;
// Brittle rock: 0.3 m Voronoi fracture cells whose walls cost 0.85x.
let granite = world.register_material(
    "granite",
    look,
    MaterialPhysics::solid(5.0, 0.9, 2700.0).with_fracture(0.3, 0.85),
)?;
// Slippery tiles: friction 0.1, the default restitution 0.2.
let tile = world.register_material("tile", look, MaterialPhysics::default().with_contact(0.1, 0.2))?;
world.materials_changed(); // after changing world.materials directly
// All before the first Session::step: the registry closes then.
```

Code that asks "is this brick?" compares the voxel's id.
Structure patterns (brick and mortar, planks) are separate materials,
voxel by voxel; the built-ins include `MORTAR` and `PLANK` for that.
Which voxels belong to one placed piece is the structure layer's piece
colour (`World::set_structure`); destruction splits loose material along
colour changes and drops `mortar` materials as particles (
[destruction.md](destruction.md#pieces-seams-and-fracture)). The
fracture field's seed is `WorldConfig::fracture_seed`
(`WorldConfig::fracture_seed_of(generator seed)`), a session field every
peer must share.

### Registering a material from data

The default pack's table is `crates/lithium-content/pack/materials.toml`: one `[[material]]` per material, in id order (air first), looks
in sRGB as authored. A game ships its own file
in its content pack (`ContentPack::load`, `--content DIR`), or calls
`MaterialRegistry::from_toml(&text)` itself.
A pack may recolour, add, rename and reorder materials: the built-in
generator stages name every material they write in `generator.toml`
([A generator feature](#a-generator-feature)) and resolve the
names in the pack's table, so the generator fixes no id:

```toml
[[material]]
name = "brick"
albedo = [0.62, 0.22, 0.12]
physics = { drain = 3.0, halo = 0.15, density = 1900.0, toughness = 36 }
```

Unknown fields are errors; missing look fields default as
`Look::srgb`, missing physics fields as `MaterialPhysics::default()`.
`friction` (at least 0) and `restitution` (0 to 1) are the contact
coefficients of rigid objects on or made of the material:
a contact takes the geometric mean of its two materials' frictions and
the larger restitution. A material without them follows
`PhysicsSettings::friction` and `restitution` (0.6, 0.2), so a game
changes every unset material at once through the settings and one
material through its entry; a pack sets it only on the materials that
differ ([destruction.md](destruction.md#contact-coefficients-in-the-example-pack)).
Names are the stable identity (saves persist material names).
Ground a game wants coloured like its plants (a meadow's turf) takes
the flag `hue_shift`: the per-voxel and per-cluster hue shift of
`look.toml` `[variation]` that foliage always takes (the default pack
sets it on `grass`). No material id is
special to the renderer.

**Translucent materials and other liquids.**
Translucency is a class, not water code: flag a material
`"translucent"` and give its optics, and the tracer, shadows, bounce
light and the water optics handle it with no new code. `tint` is the
colour one voxel of it passes (sRGB like `albedo`), `absorption` the
Beer-Lambert loss per metre, `ior` the refraction index, `reflectance`
the Schlick `F0` (default from `ior`), `scattering` the light it
scatters per metre (part of the extinction; 0 for clear glass) and
`body` the colour of that scattered light (sRGB like `albedo`; water's
milky blue-teal). A material that should flow like water adds
`flows = true` to its physics: it is then not solid to physics or the
player and the water simulation moves it (lava does not: the lava rules
move it, `[roles] lava` in `rules.toml`, [fluids.md](fluids.md)); its `foam` colour (on the
material) and `foam_threshold` (particle speed in cm/s) and
`foam_half_life` (ticks) under `[physics]` give its white water, a
presentation-only level the simulation keeps (water.md "Foam"). A
material that is translucent and solid (glass, ice, crystal) leaves
`flows` off.

```toml
[[material]]
name = "amber_crystal"
albedo = [0.85, 0.55, 0.15]
roughness = 0.05
flags = ["translucent"]
tint = [0.95, 0.70, 0.25]
absorption = [0.2, 0.6, 1.5]
scattering = [0.5, 0.5, 0.5]
body = [0.9, 0.6, 0.2]
ior = 1.54
physics = { drain = 3.0, density = 1100.0, debris = "shatter" }
```

### Tool presets

A force tool is data, a `ToolPreset` in a `ToolRegistry`: force, bias,
outward throw, strength per tool class (`wood`, `stone`, `soil`,
`foliage`, `crystal`, `liquid`; a material's `tool_class` in
`materials.toml`, by default its debris class's: rigid stone, granular
soil, shatter crystal, vanish foliage, inert liquid) and what its broken
voxels become (`broken`, a `BrokenAs`). A content pack lists them in
`tools.toml` (with the gusts, below):

```toml
[[tool]]
name = "trowel"
force = 0.3
bias = 3.0
strength = { wood = 0.1, stone = 0.1, soil = 1.0, foliage = 1.0, crystal = 0.1, liquid = 0.1 }
broken = "particles"   # the default: removed, shown as chips and dust
```

**Hits tools and tiers.** A tool with `power` wears what its swing
covers instead of breaking it at once: each hit adds `power` times its
strength on the voxel's class, and a voxel breaks when its wear reaches
its material's `toughness` (`materials.toml` `[material.physics]`); its
`force` is then the swing's area, about the same in every material. A
tier is a tool with the same force and another power, so tiers need no
code ([destruction.md, "Hits to break"](destruction.md#hits-to-break)):

```toml
[[tool]]
name = "iron_pickaxe"   # twice the stone pickaxe's power: 2 hits on stone (toughness 48)
force = 0.35
bias = 2.0
power = 24
strength = { wood = 0.5, soil = 0.5, foliage = 0.5, liquid = 0.5 }

[wear]
heal_s = 2.0            # seconds without a hit before a worn voxel fades one stage; every tool has it
```

In Rust, `ToolPreset::power` and `heal_s`; `MaterialRegistry::set_toughness`
tunes a material at run time. The renderer shows the wear of every
material the same way, three stages of cracks (chips on soil and
foliage), so there is nothing to author for it.

`broken = "particles"` (every digging tool, and any tool that does not
say) removes what the tool breaks and knocks a sample of it out as chips
(`particles.toml` `[chips]`); `broken = "chunks"` turns part of it into
rigid debris (Rosin-Rammler chunks thrown by the tool's `throw`: a
blast). What an event only cuts loose falls by the connectivity rules
either way ([destruction.md, "Tools"](destruction.md#tools)). The choice
travels in the command's `ToolParams`, so a replay needs no tool file.

What reaches the world is the integer `DestroyCommand` the preset builds,
so a replay needs no registry:

```rust
use lithium_core::destruct::{ToolClass, ToolPreset};
use lithium_core::{CommandKind, EditHistory};

let mut hammer = ToolPreset::new("sledgehammer", 1.6, 3.0);
hammer.strength[ToolClass::Soil.index()] = 0.5; // poor at digging sand
edit_tool.tools.register(hammer.clone());
// Gameplay can issue an event directly (a trap, a falling rock):
let cmd = hammer.command(voxel, view_dir, hammer.force, seed);
world.issue(CommandKind::Destroy(cmd))?;                 // not undoable
history.destroy(&mut world, world.plan_destroy(&cmd)?)?; // undoable
```

Large events are computed off the main thread: `world.destroy_job(&cmd)`
copies what the event reads, `job.run(&mut scratch)` is pure and runs on
any thread, and `world.apply_command_planned(&command, step, Some(plan))`
(or `history.destroy`) applies it, recomputing if the world changed under
the copy. The `DestroyReport` lists broken voxels per material for
sounds, particles and drops, and the pieces the event made.

**Debris and collapse.** A command makes debris objects only
if it carries serials: reserve them on the authority with
`world.allocate_object_serials(MAX_DEBRIS_OBJECTS)` (1,024) and pass
the first with `cmd.with_serial(first)`; piece `i` of the plan becomes
object `first + i` (`DestroyPlan::debris`, `DebrisPiece { voxels,
velocity, angular_velocity, kind }`), so clients that replay the command
name the same objects. Pieces from `ORPHAN_VOXELS` (16) voxels up become
objects; past the world's `MAX_OBJECTS` the remaining pieces fall as
remnants. Any voxel set can become an object the same way:
`world.object_from_voxels(&voxels, serial)`. Overhangs never fall; cut
trees fall as one object (felling).

**Load limits of placed pieces** ([destruction.md "Structural load
per piece"](destruction.md#structural-load-per-piece)) are material data
too, counted in pieces: `cantilever_pieces` (pieces a material reaches out past
its last supported piece) and `span_pieces` (unsupported pieces it
bridges between supports on opposite sides). Leave them unset and the
material's pieces never fall for load (only for having no support at
all), which is how a pack turns the check off.

```toml
[[material]]
name = "iron_beam"
[material.physics]
cantilever_pieces = 8   # an I-beam sticks out eight pieces
span_pieces = 32        # and bridges 32 between two walls
```

From Rust: `MaterialPhysics::solid(..).with_piece_limits(8, 32)`. The
authority's `EditHistory` (place, remove-piece, brush, destroy) runs the
check after each step; a game that applies commands another way issues
`World::load_check_for(bricks)` and, if it returns a check,
`CommandKind::CheckLoad(check)` itself.

### Commands

Every world change a game makes should go through a command. Issue the built-in kinds with `World::issue(kind)`; it applies at the current clock step and returns what happened or why it was refused (nothing changes on a refusal):

```rust
use lithium_core::{CommandKind, CutCommand, FixedEdit, SpawnCommand, SpawnShape, FixedState};
use lithium_core::command::fixed::{fixed_m, fixed_velocity};

// Knock a 1 m ball of rock loose and send it flying.
let cut = CutCommand {
    region: FixedEdit::from_edit(&Edit::Sphere { center, radius: 0.5, material: 0 }),
    serial: world.allocate_object_serial(),      // the authority names it
    velocity: fixed_velocity(Vec3::new(0.0, 4.0, 1.0)),
    angular_velocity: fixed_velocity(Vec3::ZERO),
};
match world.issue(CommandKind::Cut(cut)) {
    Ok(outcome) => log::info!("{outcome:?}"),
    Err(e) => log::info!("refused: {e}"),        // e.g. CommandError::Unloaded
}
```

**Placing never deletes.** `FixedEdit::from_edit` gives a fill (`EditWrite::Fill`): an `Edit` command with a material that does not flow writes it into air, ground cover (`MaterialRegistry::replaceable`, the building framework's rule) and liquid voxels (the water is displaced, not lost); a liquid goes into air only; solids, leaves and wood inside the shape stay. A game that converts voxels on purpose (an ignition, a scripted scene) asks for `FixedEdit::from_edit(&e).replacing()`; a game's own bucket or pour asks for `FixedEdit::from_edit(&e).filling_from(start)`, which fills only the voxels connected to `start` (what the engine's brush does for water). Inside a custom command, write with `World::apply_edit_propagated_with(&edit, EditWrite::Fill)`; the plain `apply_edit` and `apply_edit_propagated` are direct replaces for scene builders and tests.

A game's own kind of world change is a **custom command**: a `CommandHandler` registered in `World::commands` before the first step, issued as `CommandKind::Custom { kind, payload }` with an integer payload the handler encodes (`Payload`) and decodes (`PayloadReader`). It is logged, recorded and replayed like the built-in kinds; recordings store the handler table and replays map ids by name (`CommandRegistry::map_recorded`). The handler must refuse whole (check `World::edit_region_loaded` first) and be deterministic in the world and the payload:

```rust
use lithium_core::prelude::*;

struct Beacon; // a 2 m column of glow on top of a voxel

impl CommandHandler for Beacon {
    fn name(&self) -> &str { "mygame_beacon" }            // recordings map ids by name
    fn apply(&self, world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        let mut r = PayloadReader::new(payload);
        let at = r.ivec3()?;
        let glow = world.materials.id_of("glow").ok_or(CommandError::Invalid("no glow"))?;
        let edit = Edit::Box {
            min: (at + glam::IVec3::Y).as_vec3() / 16.0,
            max: (at + glam::IVec3::new(1, 33, 1)).as_vec3() / 16.0,
            material: glow,
        };
        if !world.edit_region_loaded(&edit) {
            return Err(CommandError::Unloaded);            // refuse whole
        }
        world.apply_edit_propagated_with(&edit, EditWrite::Fill)?; // placing never deletes
        Ok(32)                                             // CommandOutcome::Custom(32)
    }
}

world.commands.register(Beacon)?;                          // before the first step
let kind = world.commands.command("mygame_beacon", Payload::new().ivec3(v).finish()).unwrap();
world.issue(kind)?;
```

Two built-in kinds serve presentation and rules: `CommandKind::Deposit(DepositCommand::new(voxels))` stamps voxels that rest on support (what landed remnant particles become; the client issues it, so replays and peers write the same rubble), and `CommandKind::Settle(SettleCommand::new(seeds))` drops what the seed voxels no longer hold (the fire rule issues it at burn-outs as a consequence; a game can issue it after removing voxels by its own means).

A change the engine itself should own (a new physics event, a new kind of object) is still a new `CommandKind` variant with integer fields and stable names, an arm in `World::apply_command` that refuses whole, and an entry in `command::codec`. To record a session, `world.log.start()` and later `world.log.take()`; `Session::replay(settings, entries)` plays the entries back into a fresh world step by step.

### Console commands

See [console.md](console.md). A `lithium_core::console::Console<C>`
is a registry of `/name args...` commands over a context `C` a client
chooses. Declare a command with `CommandSpec::new(name, help)` and one
`.form(vec![...])` per accepted shape, from `Arg::literal`, `int`,
`float`, `bool`, `word`, `text`, `choice`, `coords` (`~` relative), each
`.optional()` at the end; register it with a handler
`Fn(&mut C, &Args) -> Result<String, String>`:

```rust
use lithium_core::console::{Arg, CommandSpec, Console, ConsoleWorld};

let mut console: Console<MyClient> = Console::new();
console.register(
    CommandSpec::new("mygame:beacon", "light a beacon at a point")
        .form(vec![Arg::coords("at"), Arg::int("power", 1, 15).optional()]),
    |c: &mut MyClient, a| {
        let at = a.coords("at").ok_or("no point")?.resolve(c.origin());
        let power = a.int("power").unwrap_or(8);
        c.issue_beacon(at, power) // a custom world command: recorded
    },
)?;
lithium_core::console::register_world_commands(&mut console, &world.materials)?; // /time, /weather, /fill
let shown = console.run(&mut client, "/mygame:beacon ~ ~4 ~ 12")?;
let tab = console.complete("/mygame:beacon ~ ~4 ~ "); // candidates, start
```

The rule that matters: a handler that changes the world issues a world
command (`World::issue` with a built-in kind, or a `CommandHandler`
custom command), never a direct write, so the change is logged, recorded,
replayed and sent to peers; the console line itself is not
recorded. On the reference client a game adds its commands through
`lithium_app::Game::console`, a `fn(&mut Console<dyn ConsoleWorld>)`
the client adopts after its own (`/tp`, `/fly`, `/walk`, `/give`,
`/seed`, `/save`, `/load`); they run from the console (`/` or T) and
from `--command`.

### Patterns and placement

Building pieces ([building.md](building.md)) go through `CommandKind::Place`: a pattern from `World::patterns`, a fixed-point anchor, a yaw in turns/65536 about +Y, three integer extent parameters, materials per slot, a seed, an overlap mode and a record serial. The pack's `patterns.toml` configures the engine's families:

```toml
# content/mygame/patterns.toml
[[pattern]]
name = "brick_running"
family = "masonry"          # masonry, stone, plank, pane
bond = "running"            # running, stack, flemish
brick = [8, 4, 4]           # voxels: length, height, depth
mortar = 1                  # 0: dry
materials = ["brick", "mortar"]
```

```rust
use lithium_core::place::{Overlap, PlacePose};

let pose = PlacePose { anchor: fixed_dvec(at_m), yaw: 8192 };    // an eighth turn
let mut place = world.patterns.command("brick_running", pose, [6, 4, 0]).unwrap(); // 6 bricks, 4 courses
place.overlap = Overlap::FillAir;
place.serial = world.allocate_placement_serial();                // the authority names the record
// The dry run: what it would use, or why not (the player's box blocks it).
let preview = world.place_preview(&place, &[player_box])?;
for (material, voxels) in &preview.report.written { /* charge the inventory */ }
history.place(&mut world, &place, &[player_box])?;              // undoable; or world.issue(CommandKind::Place(place))
```

The **material-use hook**: `CommandOutcome::Placed { serial, pieces, report }` and `World::place_preview` give a `MaterialUse` (voxels written per material, solid voxels replaced per old material, foliage written over and liquid displaced, apart); `RemovePiece` reports the recovered material in `replaced`, with `World::remove_piece_preview` as its dry run. The engine keeps no inventory: a survival mode refuses or charges from these counts before it issues the command. `World::next_slots(serial)` gives the poses a snap offers next to a placement (`World::placements_near`, `World::placement_at` find the records).

A game's own family implements `Pattern` (`name`, `material_slots`, `default_materials`, `check`, `bounds`, `classify`, `piece_box`, `next_slots`, and optionally `drag_extent`, the extent a building tool's drag of a given size lays; `place::piece_boxes` lists a command's pieces for a preview) and registers it before the first step with `world.patterns.register(...)`. `classify` gets a point in the pattern's frame (1/256 voxel, x along, y up, z across) and answers `Cell::Piece { piece, slot, grain }`, `Cell::Joint { slot }` or `Cell::Empty`; core does the rotation, the overlap mode, the colours and the writes. It must be a pure integer function of the command and the pattern's parameters, so every peer places the same voxels. The objects and movers check is the authority's (`place_preview`): pass your characters' boxes there. Mark your ground cover `replaceable = true` under `[material.physics]` so placements build over it as air (water and any flowing material always count as air and are displaced).

### Trees

Trees are placed by the generator (`trees` stage, [A generator
feature](#a-generator-feature)); they burn and fall when cut, while
runtime tree growth is left to games to implement via a custom tick rule
([Writing a tick rule](#writing-a-tick-rule)) or command.

**Foliage that falls** ([simulation.md](simulation.md) §9 "Foliage
falls", [simulation-math.md §9c](simulation-math.md#9c-foliage-reach)).
A material's `foliage_reach` (under `[material.physics]`, steps through
foliage at 6.25 cm; 0 by default) makes it foliage that falls as leaves
once no wood lies within that many steps; wood is any material flagged
`tree` and not `foliage`, generated or placed. The default and example packs
give leaves and needles 24 (generated bushes stand on
wood stems); grass, flowers, saplings, ferns and vines keep 0.
A game with canopies or vines far from any wood gives them 0 or a
longer reach
(run the tuning aid `cargo test -p lithium-content --test foliage_reach
-- --ignored --nocapture` with `LITHIUM_TEST_PACK=<pack>` to see how far
its generated leaves lie from their wood):

```toml
[[material]]
name = "willow_leaves"
flags = ["foliage", "tree", "flutter"]
[material.physics]
supports = false
foliage_reach = 40   # long hanging fronds
```

The engine checks the foliage around whatever a command or rule wrote:
`EditHistory` issues `CommandKind::CheckFoliage` after its steps, the
tick queues checks for rule writes that take wood away, and a game's
own command that removes wood without the history calls
`World::queue_foliage_checks(&mut bricks)` (or issues the command).
`SimConfig::foliage_search` and `foliage_writes` bound a tick's work;
`World::foliage` reads the queued checks and falling jobs;
`particles.toml` `[leaves] detached_share` sets how many of the dying
voxels the particles show as leaves (1: all; the default pack uses 0.1, since a
crown dies in 3 s regardless of size), and `shake_columns`,
`shake_radius_m` and `shake_up_m` how many leaves a hit on tree wood
shakes loose (0 columns: none). `foliage_writes` bounds a tick's
writes (4,096: a 245,000-voxel crown in 3 s).

### Fixtures that pop off

A material with `attached = true` under
`[material.physics]` is a fixture: a body of connected fixture voxels
(26 neighbours) is removed once none of its non-emissive voxels has a
face neighbour that is solid ground (not air, a flowing material, a
`replaceable` cover or another fixture). The default pack's torch
stick, flame and core are fixtures; a game's wall lamp, sign or
banner is the same three lines of data. A game that writes voxels
without the history or the simulation calls `World::clear_fixture_marks()`
before, then applies each `FixedEdit` of `World::fixture_pops()` after
(as `EditHistory` and the tick do). Packs without an `attached`
material pay nothing (`MaterialRegistry::has_attached`).

### Where the simulation runs

See [simulation.md](simulation.md) §8. Rules, water,
the heat field and physics run inside the loaded level 0 window; nothing
outside it simulates. A game controls simulation reach via the level 0
drawn cube (`WorldConfig::levels[0].dims`, 56 m at 31 chunks) plus the
horizontal **simulation margin** (`WorldConfig::sim_margin`: extra chunks
loaded around each horizontal face for simulation only, never drawn;
`WorldConfig::with_sim_margin` sizes the chunk pool,
`config::sim_margin_for(dims, metres)` computes the margin, and
`ViewSettings::sim_distance_m` defaults to 96 m). Each 4 m of reach
costs about 21k bricks (12 MB) at the default spawn in both CPU and GPU
pools, and recordings store the level 0 window so replays match. Outside
the window:

- a chunk's rule state waits frozen in its `SimRecord` (in the edited
  store, saved with the chunk) and its time stands still: entries keep
  their delays, nothing is caught up when it loads again;
- still water waits in its voxels; moving water that reaches the
  window's outer ring of chunks parks (taken out, booked to the ledger's
  `parked`, saved) and pours back at the same place when that chunk is
  inside the window again;
- an object is frozen with its velocity and counters until its chunks
  load again.

Anchors (`Simulation::set_anchors`, the players) order shared
per-tick budgets nearest-first.

What a game sizes:

- `WorldConfig::edited_store_cap_bytes` (1 GiB): the memory of edited
  chunks kept outside their window, as deltas, with the frozen rule
  records riding in them; over it new brush edits are refused with
  `WorldError::EditedStoreFull`, never dropped.

### Time: the clock and the step loop

World time is `World::clock.step`, whole steps at 120 per second; the
simulation tick is `step / 6`. A game never feeds seconds
into world state: it hands frame time to `Session::update(&mut world,
dt)`, whose `StepPacer` decides how many steps run (fractions carry
over, at most 12 per frame, past a one-second backlog the simulation
slows down instead of spiralling). Each `Session::step` applies replayed
commands, moves objects, advances the clock and turns physics proposals
into `Stamp`/`Despawn` commands. Configure it through `session.pacer`
(`max_steps_per_frame`, `max_backlog_steps`) and
`session.physics.settings` (`stamp_after` in steps, `stamps_per_step`
(most stamps per step, lowest serials first), `fall_limit_y`, ...);
a paused game simply stops calling `update`. For deterministic tests and
tools, `Session::advance(&mut world, steps)` runs an exact number of
steps, and `session.hash_steps = true` collects `World::state_hash()` per
step. Tick rules hook into this loop.

**The time of day** rides on the same clock:
`world.clock.hour()` is derived from the step and the world's
`DayCycle`, so it slows down and replays with everything else. A game
changes it only through commands, so peers and replays agree:

```rust
use lithium_core::{CommandKind, DayPhase};

world.issue(CommandKind::SetTime { hour: DayPhase::from_hours(21.0) })?;  // a sleep, a cutscene
world.issue(CommandKind::SetDayLength { seconds: 3600 })?;                // longer days
world.issue(CommandKind::SetDayLength { seconds: 0 })?;                   // stop the day (indoor level)
if (6.0..18.0).contains(&world.clock.hour()) { /* a daytime rule */ }
let sun = pack.sky.sun.sun_dir(world.clock.hour() as f32);              // where the sun stands
```

A new world starts from the pack's `sky.toml` `[time]` (`DaySettings::cycle`);
saves keep the cycle (format 6), recordings the one they started with
(format 5). The sun's path (`SunPath`: latitude, declination for the
season) is in the same file; `RenderSettings::sun_override` pins the drawn
sun for a cutscene without touching the world's hour.

### The work pool

Every kind of CPU work the engine does off the frame runs on one pool,
`lithium_core::work::engine()` ([ARCHITECTURE §3.1](../../ARCHITECTURE.md)): the
world's steps and ticks, the water's step, terrain streaming, the
presentation helpers and background jobs. A game puts its own work
there too, at the `Priority` that says how urgent it is, instead of
starting threads of its own; then a huge water or physics event and a
game's pathfinding share the cores by one set of rules:

```rust
use lithium_core::work::{self, PoolConfig, Priority};

// At startup, before anything uses the pool (the reference client does
// it from the machine settings; without this the defaults are used):
let mut config = PoolConfig::default();
config.back_threads = 6;                       // 0: cores less two
work::configure(config)?;

// A one-off job; the frame polls it (never blocks on it).
let mut path = work::engine().spawn(Priority::Background, move || plan_route(&nav, from, to));
if let Some(route) = path.try_take() { /* use it */ }

// Many small jobs with per-worker state: a lane (allocation free to submit).
let (tx, rx) = std::sync::mpsc::channel();
let lane = work::engine().lane(
    Priority::Background,
    0,                                  // as many at once as the tier has threads
    1024,                               // waiting at most
    Scratch::default,                   // each worker's state, kept
    move |s: &mut Scratch, job: Job| { let _ = tx.send(job.run(s)); },
);
lane.submit(job).ok();

// Work a tool or a test waits for anyway, its parallel loops on the pool:
let sum: u64 = work::engine().install(Priority::Background, || {
    use rayon::prelude::*;
    items.par_iter().map(cost).sum()
});
```

The classes, highest first, and what the engine puts in each: `Frame`
(the flame list, the sound map's counts),
`Physics` (the world's steps), `Rules` (the tick) on the front tier;
`Water` (the water's step between ticks), `Terrain` (chunk generation)
and `Background` (destroy plans, sample decoding; a game's jobs by
default) on the back tier. Within a tier a free worker starts the
highest class's waiting unit first, first in first out within a class;
nothing is preempted, so a long job of a game's should be split into
units (or a lane's requests). `PoolConfig::classes` reorders the
classes or moves one to the other tier (a game whose AI is what the
player waits for could put `Background` on the front tier), and
`PoolConfig::floors` keeps a class from starving behind a busier
higher one. Rules for a game's jobs: never wait on the main thread for
a unit it did not submit (`Task::wait` runs a job no worker has started
on the waiter's thread, so waiting on your own is safe); results that
reach world state must merge in key order, so the pool's
scheduling never changes them; world changes still go through commands.

### Moving a box through the world

`lithium_core::sweep::sweep_aabb` is the collision a player, an NPC or a
camera rig needs: it moves an axis-aligned box x, then z, then y through
level 0 voxels and objects, climbs steps, refuses while terrain is not
loaded, and reports the objects that stopped it so the caller can push
them with `World::apply_impulse` (which also wakes them). Keep one `Sweep`
per mover; its buffers are reused. The player's walker
(`lithium_entity::Walker`, `crates/lithium-entity/src/walker.rs`) is the
reference caller.

```rust
use lithium_core::sweep::{Aabb, Sweep, SweepOptions, sweep_aabb};

let mut sweep = Sweep::default();                       // keep it per mover
let body = Aabb::standing_at(npc.feet, 0.8, 1.2);       // feet: DVec3, anchored at its chunk
let motion = npc.velocity * dt;
let options = SweepOptions { step_height: if npc.on_ground { 0.3 } else { 0.0 }, objects: true };
if sweep_aabb(&world, body, motion, options, &mut sweep).is_ok() {
    npc.feet = sweep.aabb.feet_world();
    npc.on_ground = sweep.landed(motion);
    for c in sweep.contacts.iter().filter(|c| c.normal.y == 0.0) {
        world.apply_impulse(c.object, -c.normal * 50.0 * dt, c.point);   // a 50 N shove
    }
}
```

### Attribute layers

Per-voxel data that is not a material (a fill level, a heat, a paint
colour) goes in an attribute layer rather than a new palette entry:

```rust
let heat = world.register_attribute_layer("heat")?;    // up to 4 GPU layers
world.set_attribute(heat, voxel, 650)?;                  // loaded, non-empty brick
assert_eq!(world.attribute(heat, voxel), Some(650));
```

On the GPU, a shader that includes `world.wgsl` reads it at a hit:
`attr_value(brick, voxel_index, layer, fallback)`. Pages are keyed by
global level 0 brick coordinate, survive the brick moving between pool
slots, and are dropped when the brick empties or its chunk leaves the
window, so data that must persist across eviction belongs in your own
`AttributeLayer<T>` store (saved with your game state) that writes the
world layer as a view.

The **structure byte** is the one per-voxel layer the engine
persists itself: grain, piece colour and the built bit, CPU only, undone,
streamed and saved with the voxels
([world-model.md §11](world-model.md#11-attribute-layers)):

```rust
use lithium_core::StructureByte;
let b = StructureByte::new(2, 1, true).expect("grain <= 13, colour <= 7");
world.set_structure(voxel, b)?;                          // loaded, solid voxel
assert!(world.structure(voxel).is_built());
```

A voxel set to air loses its byte. Inside a custom command handler this
is the command path; elsewhere it bypasses undo like `set_voxel`.

### A generator feature

**The generator-identity rule.** Edited level 0 chunks are kept, in
memory and in saves, only as their changes from the generator's chunk;
restoring or loading one regenerates the chunk and patches the changes on, and the simulation
generates the level 0 chunks it needs past the window itself (the sim
map). A game's generator must therefore be a pure, bit-exact function
of the seed, the level and the chunk coordinate (no wall clock, no
thread or machine state, no floating point that differs between
machines: `lithium_gen::math` has bit-exact `sin` and `cos`), for a
given generator version, pipeline hash, content pack and material
table. The trait is `lithium_core::ChunkBase` (`base_chunk(lod, coord,
out)`); `lithium_gen::GeneratedBase` wraps any `ChunkGenerator`, and
the streamer installs its generator as the world's base on its first
update (`World::set_chunk_base`). A game that streams with its own code
calls `World::set_chunk_base` with its generator; without a base the
world keeps and saves edited chunks against air (every non-empty brick
by content, larger but loadable onto any world) and cannot generate the
chunks the simulation needs past the window.

A save is only valid with the
generator its deltas were made against. `LoadedSave::check_identity`
compares the generator version (`GENERATOR_VERSION`), the terrain hash
(`GeneratorPipeline::stable_hash`: seed, version, every stage's name and
parameters) and the pack's name and version, and refuses a mismatch.
Nothing else catches a generator whose output changed under the same
identity: the deltas would be patched onto other terrain. So a game
bumps its pack version, or `GENERATOR_VERSION` for an engine change,
whenever the generator's output changes, even by one voxel (a Rust
stage's code is not in the stable hash, only its name and parameters).
A save loaded with the same pack but a renumbered material table has
its generator deltas rehashed on the generator's chunk
(`World::resolve_stale_hashes`). Coarse chunks are not stored at all:
one over edited level 0 chunks is derived from them when it loads,
generating the coarse levels too, so the rule covers every level. A game streaming with its own code derives a coarse chunk with
`World::coarse_derive` and `CoarseDerive::derive` on its worker and
inserts it with `World::insert_derived`, or calls
`World::derive_coarse_now` on the main thread.

The generator is a pipeline of stages (`lithium_gen::GeneratorPipeline`,
[streaming.md](streaming.md#generator-stages), [generation.md](generation.md)):
a pack's `generator.toml` lists the stages in order (the built-in kinds are `relief`, `strata`, `biomes`, `caves`, `ores`, `grotto`, `formations`, `islands`, `collapse`, `flora`, `props`, `trees`, `water`, `scatter`, `structures`), and every stage's parameters are
a `serde` struct hashed into the pipeline's identity. A game changes the
world in three ways, from least to most code:

1. **Parameters in `generator.toml`**: fewer sinkholes, higher sea, no
   rivers, or a different list (the example pack adds a `scatter`):

```toml
[[stage]]
kind = "collapse"
per_km2 = 120          # sinkholes per km² of cave region (0: none)
radius_max_cm = 1500   # wider pits

[[stage]]
kind = "scatter"       # upright columns of one material on a hashed grid
material = "crystal"
cell_cm = 1200
chance_permille = 350
height_max_cm = 500
```

   **Every material a built-in stage writes is a name in its table**
   resolved in the pack's material table
   once, when the pipeline is built (`lithium_gen::resolve_material`;
   nothing per voxel). A name the pack lacks refuses the pipeline with
   the stage and the material named. The keys beyond the biome, species,
   ore, grotto, formation and island tables (which name theirs already):

| Stage | Keys (default pack) |
|---|---|
| `strata` | `rock` (stone), `soil` (grass: the generic ground a biome replaces, and what trees and logs stand on), `subsoil` (dirt), `beach` (sand), `scree` (gravel), `bands`, `karst` |
| `caves` | `lava` (empty: none) |
| `collapse` | `rubble` (gravel), `blocks` (stone) |
| `flora` | `meadow_ramp`, `meadow_flowers`, `meadow_dry` (the blades where no `biomes` stage gives a column its biome's), `pebbles` (gravel, stone), `mushroom_cap`, `mushroom_stem` |
| `props` | `log` (wood), `moss` (moss), `speckle` (gravel) |
| `water` | `water` (water), `bed` (sand) |
| `scatter` | `material` |

```toml
[[stage]]
kind = "strata"
rock = "basalt"        # a volcanic world: basalt under ash soil
soil = "ash_soil"
subsoil = "ash"
beach = "black_sand"
scree = "cinder"
bands = ["basalt", "tuff"]
karst = ""             # no karst: the rock
```

   Other stages recognise the strata's roles through
   `cx.terrain.strata` (`is_soil`, `is_subsoil`, `is_beach`, `is_scree`),
   never by id; `trees` and `props` need a `strata` stage for that.

2. **A Rust stage** inserted into the pipeline. A stage implements up to
   four hooks, each run over every stage in list order for every chunk:
   `bounds` (say how high above the surface and how deep below it you
   write: `cx.above`, `cx.below`), `features` (objects reaching in from
   outside; call `cx.require_fill()` when there are any), `columns`
   (change per-column data: heights, surface materials) and `fill`
   (write voxels). The example mod's clay pits change the surface of the
   columns after `strata` (columns whose surface is the strata's soil,
   `cx.terrain.strata.is_soil`), so `strata` writes the clay and `flora`
   grows no grass on it:

```rust
use lithium_gen::prelude::*;

#[derive(Debug)]
struct ClayPits { material: u8 }

impl GeneratorStage for ClayPits {
    fn name(&self) -> &str { "mygame_clay_pits" }
    fn hash_params(&self, h: &mut lithium_core::hash::StableHasher) { h.write_u32(self.material as u32) }
    fn materials(&self) -> Vec<(String, u8)> { vec![("mygame_clay".into(), self.material)] }
    fn columns(&self, cx: &mut StageCx<'_>) {
        let vs = cx.vs;
        let grid = cx.columns_mut();
        for lz in -MARGIN..64 + MARGIN {
            for lx in -MARGIN..64 + MARGIN {
                let g = grid.origin + glam::IVec2::new(lx + MARGIN, lz + MARGIN);
                let p = (g.as_vec2() + 0.5) * vs;         // metres: every level agrees
                if in_a_pit(p) {
                    grid.at_mut(lx, lz).strata = Strata { surface: self.material, sub: self.material, sub_depth: 0.5 };
                }
            }
        }
    }
    fn as_any(&self) -> &dyn std::any::Any { self }
}

let mut generator = pack.pipeline(seed, &GeneratorRegistry::new())?;
generator.insert_after("strata", Arc::new(ClayPits { material: clay }))?;
generator.check_materials(&world.materials)?;
```

3. **A data kind** a pack can name: `registry.register("mygame_clay_pits",
   |table, materials| ...)` builds the stage from its `[[stage]]` table,
   and `pack.pipeline(seed, &registry)` resolves it.
   `registry.register_with_defaults(kind, summary, defaults, factory)`
   also hands the catalogue the kind's default table, so the kind lists
   its parameters beside the built-in ones and its tables are checked by
   the same key-name rules.

**The generator inspection and preview API** (for external visual
world-building tools). Everything a tool needs to list, check and preview a
pipeline is public in `lithium_gen`:

- **What exists.** `GeneratorRegistry::catalog()` lists every stage
  kind (the built-in ones in the default pipeline order, then the
  registered ones) as `StageInfo { kind, builtin, summary, params }`,
  each `ParamInfo { key, ty, default, unit, range }`: the key dotted
  for a sub-table (`rivers.width_head_cm`) and with `[]` for a repeated
  table's entries (`species[].height_cm`), the type (`integer`, `float`,
  `boolean`, `text`, `list`, `table`), the default from the config's
  `Default`, the unit from the key's suffix (`_cm`, `_m`, `_permille`,
  `_ppm`, `_percent`, `_vox`, `_m3`, `_l_s`, `_per_km2`) and the
  allowed range where a stage limits it (`lithium_gen::catalog::RANGES`).
  It is derived from the stages' `serde` configs, so a new parameter
  appears by being added to its config. `lithium gen-stages` prints it
  as TOML and checks the pack's file.
- **Is it valid.** `StageConfig::validate()` (run by every build of a
  built-in stage, so `pack.pipeline` and `TerrainConfig::build` refuse a
  bad file) and `catalog::validate_table(kind, table)` refuse a value
  out of its range, a two-number range whose first value is the larger
  (`height_cm = [900, 500]`) and a `_min_` key over its `_max_` partner,
  with `GenError::Invalid` naming the stage, the key and the range
  (`stage "water": rivers.cell_m = 4 is out of range 16..=4096 m`).
  Unknown keys are refused by `serde` with the stage named.
- **What it makes.** `GeneratorPipeline::preview_tile(lod, cx, cz,
  &mut ColumnScratch, &mut PreviewTile)` runs the bounds and columns
  phases of one chunk column of a level (no voxels) and returns its 64 x
  64 columns: ground, water surface, surface material, biome, slope, and
  the layers stages draw. A level's columns are `2^lod / 16` m apart, so
  a coarse level previews a large region fast (2 km at level 5 in a
  fraction of a second on four threads; tiles are independent, one
  scratch per thread). `GeneratorPipeline::through(stage)` cuts the
  pipeline after a stage: the relief alone, the relief and biomes, and
  so on. A stage draws its own layers with the
  `GeneratorStage::preview(cx, &mut PreviewLayers)` hook
  (`out.layer("name")[x + z * 64] = v`; check `out.wants("name")`
  before spending the work): the `caves` stage draws `cave` (the share of
  each column's near-surface band it carves) and `cave_open` (1 where it
  carves within 1.5 m of the ground). `--gen-preview` is built on these
  and writes the height, biome, material and cave maps
  (`--gen-preview-stage NAME` for a cut pipeline).
- **Composing.** A pipeline is data (`generator.toml`, `TerrainConfig`
  and `StageConfig` are `serde`) or code (`GeneratorPipeline::insert`,
  `insert_after`, `replace`, `remove`); `GeneratorPipeline::stable_hash`
  identifies what a tool built, and every built-in stage's config can be
  turned back into its table with `toml::Value::try_from`.

The contract, from [streaming.md](streaming.md#generation-is-a-pure-function):

- **Pure.** Output depends only on your parameters, the world seed
  (`cx.terrain.world_seed`), `lod` and the voxel coordinate. Use integer
  hashes of global coordinates for placement (`lithium_core::hash`), never
  thread-local random state. Keep per-thread buffers in
  `cx.scratch::<T>()`.
- **Honest bounds.** The pipeline skips a chunk above everything the
  stages write (`top + above`) or inside the deep fill: a stage that
  writes outside those bounds raises `cx.above` or `cx.below`, or calls
  `cx.require_fill()`.
- **Border agreement.** Features that cross chunk borders are evaluated
  by every chunk they overlap, from a global placement grid with a margin.
- **Coarse levels look right from afar.** Work in metres and sample with
  the level's voxel size; inflate thin features, but keep what a distant
  view sees: sparse thin features (the `flora` stage's reeds) stand at a
  density that keeps their side area per unit of ground rather than the
  any-rule's, which turns a sparse bed into a wall (
  [generation-math §6](generation-math.md#6-flora-and-the-forest-floor)).

**Adding a biome:** append a `[[stage.biome]]`
table to the `biomes` stage. It sits at a point of the climate space
(temperature, moisture and weirdness, -1000 to 1000 per mille; a rare
biome sits far out on the weirdness axis); the columns nearest to it take its
ground, grass, flowers and tree density, blended with the next biome over
`blend_permille`. Every material it names must exist in the pack; tree
species list the biome by name in their weights (a species not listing
it never grows there):

```toml
[[stage.biome]]
name = "heath"
temperature_permille = 300
moisture_permille = -350
weirdness_permille = 0       # 0: a common biome
ground = "turf_dry"
soil = "dirt"
trees_permille = 40          # chance a 9 m tree cell holds a tree
shrubs_permille = 300
mushrooms_permille = 0
bands = ["clay_red", "clay_cream"]   # its cliffs' rock (empty: the strata's)
patch_ground = "gravel"      # a second ground in patches, bare of blades
patch_permille = 200
landforms = { plains = 40, mesas = 60 }   # region landforms by name

[stage.biome.landform]       # its own shape of the ground (optional)
kind = "mesas"               # none, dunes, mesas, volcano, flats
amplitude_cm = 1200
wavelength_m = 200
share_permille = 400
size = 2                     # mesas: steps; volcano: radius m; flats: height cm
# reach_cm = 600             # flats: how far above `size` the pull reaches

[stage.biome.grass]
density_permille = 700       # times the stage's grass_scale_permille
height_min = 3
height_max = 7
materials = ["grass_blade_dark", "dry_grass", "grass_blade"]
flowers_permille = 60
flowers = ["flower_violet", "flower_pink"]
understorey_permille = 300
understorey = "clover"
bare_floor_permille = 0       # bare patches under a full canopy
reeds_permille = 0            # reeds on the shore (below reed_shore_cm)

[stage.biome.stand]           # closed forest stands (optional)
closed_permille = 700         # share of the biome under closed stands (0: none)
trees_permille = 950          # tree chance per stand-grid cell inside one
bare_floor_permille = 950     # the grass's bare_floor_permille inside one
```

Closed stands need the `trees` stage's `stand_cell_cm` (a finer tree grid
for the stands; 0 only thickens the tree grid);
`lithium gen-stats --canopy` measures the canopy cover they give.
**How sparse the grass stands** across the whole world is one number:
the `biomes` stage's `grass_scale_permille` (default 1000) multiplies every
biome's `density_permille`, keeping their ratios; a game that wants single
blades readable on a meadow sets it lower instead of editing every biome.

The hills themselves are **region landforms** ([generation.md](generation.md) §3): `[stage.regions]` of the same `biomes` stage sets the
region size, blend, warp, the landforms' shared shape warp
(`shape_warp_wavelength_m`) and micro relief, and each
`[[stage.regions.landform]]` names a landform (`kind` plains, rolling,
downs, knolls, mesas or foothills; `amplitude_min_cm`/`amplitude_cm`
hollow to crest, `wavelength_m`, `octaves`, `gain_permille`, `warp_cm`
(how far the shared warp moves it), `flatten_permille` (how much it
levels the relief's frame under it: 1000 for the default plains), and
for knolls `share_permille` and `size`). A pack
without region landforms has no hills (the relief's frame). **The
spawn**: `GeneratorPipeline::spawn_point(ceiling)` is the default start
(the relief's `spawn_search_m`, `spawn_slope_permille`; the ground below
`ceiling`, which the app sets to keep the eye under the sky's
`CloudSettings::base_m`); a game with its own rule calls
`safe_landing(start, ceiling)` from its start, or sets the relief's
`spawn_radius_m` and the biomes' `spawn` for a flat spawn meadow.

**Erosion, profiles, surface rules and craters** ([generation.md](generation.md) §3, §5). The `relief` stage's `erosion_wavelength_m`
turns on a slow erosion field in `[-1, 1]`; its `erosion_mountains` and
`erosion_hills` are **profiles**, `[[x, y], ...]` integer points (x
increasing, at most 12) through which a monotone cubic runs, flat past
the ends (`lithium_gen::math::profile`: `ProfilePoints` in a config,
`Profile::of(points, sx, sy, neutral).at(x)` in code, for a
stage of a game's own too). A biome joins erosion with `erosion_permille
= [lo, hi]` (outside the range its climate distance grows by how far the
erosion lies outside it). Every biome may list ordered surface rules;
the first whose conditions all hold sets the column's ground:

```toml
[[stage.biome.surface_rule]]
slope_permille = [2000, 100000]   # a rise of 2 or more: cliff faces
altitude_cm = [4000, 1000000]     # over 40 m above the sea
scar_permille = [0, 1000]         # the crater mask (1000 at a centre)
erosion_permille = [-1000, 1000]
fold_permille = [-1000, 1000]     # -1000 on a valley's line, 1000 on ridges
noise_wavelength_cm = 600         # the rule's own noise (0: none) ...
noise_permille = [200, 1000]      # ... and the band of it where it holds
crack_cell_cm = 0                 # polygons of a crack pattern (0: none) ...
crack_width_cm = 30               # ... and the cracks' width: holds on them
near_water_cm = 0                 # within this of a lake or river bank (0: anywhere)
surface = "moss"                  # top voxel (empty: unchanged)
under = "moss"                    # the layer under it (empty: unchanged)
depth_cm = 0                      # its depth (0: unchanged)
grass_permille = 0                # share of blades kept
```

A rule with a top material turns a banded cliff column into it down the
face. The relief's `[stage.scars]` places craters (`cell_m` 0: none;
`chance_permille`, `radius_m`, `wobble_permille`, the `profile` and
`flatten` profiles of `q` = distance over radius, the ejecta ring's
`rim_noise_*`, `clear_permille` where trees thin out and `dry_permille`
over which no lake, river source, formation or spawn sits); the
`biomes` stage's `scar_biome` names the biome that takes over by the
crater mask (`scar_blend_permille`), and the `props` stage's `scar_*`
keys throw boulders and fallen trunks (radial, root plates towards the
centre). `lithium gen-stats --find scar` lists the craters near a point.

**Salt flats.** A biome's `[stage.biome.landform]`
of `kind = "playa"` sinks its floor by `reach_cm` and levels it towards
the land's smoothed level where that is near level (the pull fades over
3-8 % slopes); `share_permille`, `size`, `amplitude_cm` and
`wavelength_m` stand rare buttes (mesa steps) on it, and it flattens the
other biomes' landforms under it. The default pack's `salt_flat` takes the
desert's climate with `erosion_permille = [450, 1000]` (the desert keeps
to `[-1000, 200]`) and draws its crust with a crack rule:

```toml
[[stage.biome.surface_rule]]
slope_permille = [0, 180]
crack_cell_cm = 450
crack_width_cm = 22
surface = "clay_brown"
under = "clay_cream"
depth_cm = 40
grass_permille = 0
```

`lithium gen-stats --find salt-flat` lists points of the biome.

**Sea cliffs.** The `relief` stage's `sea_cliffs = [[erosion
permille, height cm], ...]` raises the land by a step at the coast where
the profile is over 0 (the default pack: `[[-1000, 2600], [-500, 2000],
[-100, 900], [150, 0]]`, tall where the erosion is low); `--find
sea-cliff` lists them.

**Fjords.** The `relief` stage's `[stage.fjords]`:
`depth = [[erosion permille, depth cm], ...]` (empty: none) drowns the
valleys that reach a coast where it is over 0, `width_permille` (the
trough's half width in the valley field's units; the river valleys'
`valley_width_permille` is 90), `reach_permille` (how far inland, in
the continent field's units: 400 reaches about 0.5-1 km in the default pack)
and `head_cm` (the floor over the sea at the head). The sea fills the
trough, so keep the depth above any cave layer's `depth_min_cm` under
the land beside it; `--find fjord` lists them.

**Terrain detail.** The `relief` stage's `[stage.detail]`
puts metre-scale bumps, gullies and outcrops on the sweeping forms; off
unless `wavelength_m` is set (the example pack has none). The texture:
`wavelength_m` (the largest octave), `octaves`, `gain_permille` on level
ground and `steep_gain_permille` on steep ground (the steepness runs
over `slope_permille = [level, steep]`, rise over run), a domain warp
(`warp_wavelength_m`, `warp_cm`). Its amplitude: `flat_cm` everywhere,
`steep_cm` more on steep ground, `mountain_cm` more on the relief's
mountains, times the `erosion` profile (`[[erosion permille, factor
permille], ...]`), less `valley_permille` of it on valley floors, fading
to nothing within `shore_cm` of the sea level. Gullies on steep ground:
`gully_spacing_m` cells (0: none), `gully_cm` deep. Outcrops:
`outcrop_cell_m` cells (0: none), `outcrop_permille` of them, up to
`outcrop_cm` tall and `outcrop_radius_cm` wide, `outcrop_flat_permille`
of that on level ground. Each biome's `roughness_permille` (default
1000, at most 2000) scales all of it where the biome's landform share lies: the default pack sets 1400 in the badlands, 300 on the dunes, the glacier and the
basalt, 0 on the salt flats. The water is laid out on the ground
without the detail (`Fields::water_ground`); a stage that needs the
land's forms rather than its bumps reads that too.

```toml
[stage.detail]
wavelength_m = 40
octaves = 7
gain_permille = 620
steep_gain_permille = 340
flat_cm = 250
steep_cm = 450
mountain_cm = 300
erosion = [[-1000, 1300], [0, 1000], [1000, 600]]
gully_spacing_m = 10
gully_cm = 160
outcrop_cell_m = 9
```

**Glaciers.** `kind = "crevasses"`: cracks `amplitude_cm` deep,
`wavelength_m` apart, `share_permille` wide (0-1000: 3-9 % of the
field's swing), where the biome's share is over 0.6; `flatten_permille`
fills the hollows with ice up to the land's smoothed level plus
`reach_cm` (an ice field; the default pack's glacier 1000 and 600). Seracs are a
formation entry with `material = "ice"` gated to the biome. The default pack's `glacier` copies the tundra's region landform weights, so adding
it moved no region landform.

**Basalt columns.** `kind = "columns"`: hexagonal columns of side
`size` decimetres, up to `amplitude_cm` tall (each 35-100 % of it by
its cell's hash), in patches covering about `share_permille` of the
biome (a fBm of `wavelength_m` read at each column's centre), the ground
under a patch levelled by `flatten_permille`. The default pack's `basalt`
biome takes the volcanic climate on worn land (`erosion_permille =
[300, 1000]`, the volcanic `[-1000, 150]`) with the volcanic's region
landform weights; `--find basalt` lists points where columns stand.

**Coastal column fields.** The `biomes` stage's
`[stage.coast_columns]`: `biome` (empty: none) takes over by a mask on
the low ground along stretches of the coast, so its landform (the default pack's `basalt_coast`: `kind = "columns"`) stands there whatever the
climate: `wavelength_m` and `share_permille` pick the stretches,
`band_cm = [lo, hi]` and `fade_cm` the ground over the sea, and
`blend_permille` the influence where the biome blends in and holds
alone. Add the biome at the end of the list: a biome's index seeds
some landforms. `--find coast-columns` lists them.

**Lakes by biome.** A biome's `lakes_permille` scales the water
stage's lake chance for cells whose middle lies in it (at most one lake
a cell still) and `lake_radius_permille` their radius; both default to
1000, and a pack whose biomes all keep them generates its lakes exactly
as before. The default pack's `moor` (2500, 550) is the example: tarns.
A biome's `lake_ice` (a material, empty by default) and `lake_ice_cm`
(50) freeze its lakes under that much ice; `--find frozen-lake`
lists them.

**Channel cave floors.** A `[[stage.layer]]` of the `caves` stage
with `channel_width_cm` over 0 is a channel floor: winding tunnels that
wide and `channel_height_cm` tall along the zero lines of a noise of
`tunnel_wavelength_cm`, in the floor's band and regions (its threshold
and cavern fields unused). Append it after the other floors so their
seeds stay; `--find channel` lists them.

**Cenotes.** A biome's `cenotes_permille` makes that share of its
lake sites cenotes, sized by the water stage's `[stage.cenotes]`
(`radius_min_cm`/`radius_max_cm`, `drop_min_cm`/`drop_max_cm` from the
rim to the water, `depth_min_cm`/`depth_max_cm` of water). Keep the
drop plus the depth above any channel or deep floor under the biome:
those are not capped under water. `--find cenote` lists them.

**Where a species grows.** A species' `altitude_cm = [lo, hi]`
(over the sea, faded over 10 m) and `grove_permille` scale its biome
weight; the trees stage's `clearing_permille` (at most 200) and
`clearing_wavelength_m` empty the tree grids in patches, and
`grove_wavelength_m` sizes every species' groves. A species'
`slope_permille = [lo, hi]` (rise over run) and `moisture_permille =
[lo, hi]` (the climate's, -1000 to 1000) keep it to that ground, and
`waterside_weight` (in biome weight units) adds to its weight within
the trees stage's `waterside_m` of a lake or river, where the tree
chance is at least `waterside_chance_permille`. `clearing_flowers_permille`
fills clearings with flowers and clears their forest floor.
`coarse_stands_from_lod` and `no_shrubs_from_lod` (0 to 7; 0 off) thin
the coarse levels' plants. The props
stage's `stump_permille`, `stump_height_cm`, `stump_radius_cm` and
`old_growth_permille` (deadwood times `1 + x stand` in closed stands)
set the deadwood. Defaults change nothing.

**Karst towers.** `kind = "karst"`: one tower per `wavelength_m`
cell by `share_permille`, radius up to `size` metres and height up to
`amplitude_cm`, standing where its centre's biome is the landform's;
`flatten_permille` levels the plain between them. The default pack's `karst`
biome takes the jungle's climate on worn land (`erosion_permille =
[300, 1000]`, the jungle `[-1000, 150]`); `--find karst` lists it.

**Tepuis.** The `biomes` stage's `[stage.tepuis]`
stands table mountains in host biomes (`cell_m` 0: none):

```toml
[stage.tepuis]
cell_m = 420                  # one candidate a cell; the tepui and its apron fit in it
chance_permille = 300
radius_m = [50, 110]
height_m = [60, 130]          # the top over the site's level
hosts = ["jungle", "savanna"] # the climate's biome at the site must be one
biome = "cloudtop"            # the top's biome (empty: the climate's)
blend_permille = [300, 700]   # top influence where it blends in, holds alone
outline_cm = 1800             # the slow warp of the outline ...
outline_wavelength_m = 90
flute_cm = 120                # ... and the grooves down the wall
flute_wavelength_cm = 700
wall = [[-600, 1000], [-150, 990], [120, 210], [600, 140], [1500, 70], [3000, 15], [4000, 0]]
top_noise_cm = 150            # the top's micro relief
top_noise_wavelength_m = 45
```

`wall` is a profile of the distance outside the outline (centimetres,
negative on the top) to the height in per mille of the tepui's; its last
point is where the land takes over. The top biome is chosen by the top
influence only (never by the climate), so give it slope rules for the
wall (vine and moss streaks) and its own `bands`. A stage reads a tepui
through `Terrain::fields.tepui_at(x, z)` (centre, radius, height, level,
`e`) and `tepui_influence(x, z)`; `lithium gen-stats --find tepui` lists
them.

**Reading the crater mask from a stage** (the structures stage, a game's
own): `GeneratorPipeline::scar_influence(x, z) -> f32` (0 outside every
crater, 1 at a centre; `Terrain::fields.scar_influence` from inside a
stage) and `scar_at(x, z) -> Option<ScarSample>` (the crater's centre,
radius, level, `q`, and `outward(x, z)`, the blast's direction: a ruin
leans and falls that way). Both are pure fields, the same on every
thread and level.

The climate's noise (`temperature_bias_permille`, `spread_permille`,
the three wavelengths and the lapse) is data of the
`biomes` stage too; `cargo test
--release -p lithium-gen biome_shares -- --ignored --nocapture` prints
each biome's share of the land for three seeds after a change.

**Tree size classes:** a species lists `[[stage.species.size]]`
tables to draw each tree's size from a class instead of its plain ranges
(a species without any grows exactly as before):

```toml
[[stage.species.size]]
name = "sapling"            # for your own reading
weight = 15                 # among the species' classes, outside closed stands
closed_weight = 10          # inside closed stands (absent: weight)
height_permille = [200, 350]   # factor on the height the species' ranges give
trunk_permille = 350        # factors on trunk radius, crown radius ...
crown_permille = 350        # ... (the limbs follow the crown)
leaf_permille = 1000        # ... and the leaves of a cluster
[stage.species.size.biomes] # weights per biome, in place of weight and closed_weight
taiga = 8
```

At most 8 classes, factors from 50 to 4000 per mille. The stage's
`max_height` and `reach` follow the largest factors (a 2x emergent of a
16 m species makes the stage search 32 m up and 2 m further sideways).

**Adding a tree species**: append a `[[stage.species]]` table to the
`trees` stage. `kind` is the skeleton
(`broadleaf`, `conifer`, `shrub`, `palm`, `cactus`,
`mushroom`), `leaf_style` `leaves` or `bush`, `leaf_shape` one of
`maple5`, `oak`, `round`, `long`, `needles`, `clump`, `frond`. Deep caves
added `crown_squash_permille` (a flat acacia top at 320, a columnar poplar
at 2600), `vines_permille` with `vine_length_cm` and `vine` (strands
hanging from twigs: jungle vines, a willow's curtains), `bare` (a dead
tree) and `shrub_grid` (a low plant of any kind on the shrub grid). A
mushroom's leaf materials are its cap and spots, its wood the stem and
gills; a cactus's wood is its flesh and its leaves the flowers:

```toml
[[stage.species]]
name = "cherry"
kind = "broadleaf"
leaf_style = "leaves"
leaf_shape = "round"
leaf_size_vox = [8, 14]
cluster_size = [5, 8]
leaf_materials = ["leaves_magenta", "leaves_light"]   # a leaf takes one by its hash
colour_variation_permille = 600
wood = "bark"
height_cm = [600, 900]
trunk_radius_cm = [12, 20]
crown_radius_cm = [300, 400]
branches = [5, 7]
twigs = [3, 4]
[stage.species.biomes]
meadow = 2
heath = 1
```

Leaf materials should carry the `foliage`, `tree` and `flutter` flags
(half of a species' variants also `flutter_b`) so the leaves sway with the
tree and flutter against each other ([wind.md §6](wind.md#6-how-foliage-moves)).
A new leaf outline is a `LeafShape` variant and a mask in
`terrain/trees/leaves.rs` (Rust: the masks are code, the choice is data).

**Checking a change**: `lithium --gen-preview map.png` draws the heights
and the biomes from above in seconds without a GPU; `lithium gen-stats
--at X,Z` prints the brick pool a view there needs (it grows to that,
but every brick is 576 bytes on the CPU and the GPU: keep the densest
view well under the 5.96M ceiling; past 3.7M slots the tracers read a second
binding and cost about 7 % more); the golden hashes change with any default
(bump `GENERATOR_VERSION`).

A whole-world generator (a map import) still implements `ChunkGenerator`
directly: fill a 64^3 `ChunkBuilder` (`x + y*64 + z*4096`) and say
whether the chunk is empty, uniform or mixed (`Mixed` for a trivial chunk
is allowed; `generate_packed_into` reports the packed kind).

### A structure

The `structures` stage ([generation.md §16](generation.md#16-structures))
places ruins from **placement sets**; a game adds a structure in one of
three ways, from least to most code. Every one is generation, not
simulation: a pure function of the seed and position, never the command
path. Anything a player later opens or loots is made through
the command path when first used, from the structure's `LootHook`s (the
set's `loot` table name and a place); the engine generates no loot.

1. **A set of a built-in layout** in `generator.toml`: placement, site
   limits, age, and the palette (each role a chain of materials from new
   to ruined, named in the pack):

```toml
[[stage]]
kind = "structures"
decay_permille = 1000       # the decay field everywhere (a factor on age)
scar_decay_permille = 1000  # and up to this much more at a Scar crater's centre

[[stage.set]]
name = "rings"
layout = "waystone_ring"
salt = 101                  # sets with other salts do not align
spacing_m = 360             # one start per 360 m square ...
separation_m = 140          # ... at least 140 m from the next
chance_permille = 450
size = "small"              # small | medium | large | underground
max_extent_m = 9            # parts beyond this refuse the structure
biomes = ["meadow", "steppe"]
exclude = []                # [{ set = "town", within_m = 300 }] (earlier sets)
max_relief_cm = 220         # ground range under a footprint
water_clear_m = 4
fade_cm = 300
adapt = "layout"            # or none | foundation | cut | bury
age_permille = [450, 950]
moss_permille = 600
vine_permille = 0
loot = ""                   # the loot hook's table name
[stage.set.params]          # the layout's numbers (`gen-stages` lists none: each layout's own)
radius_min_cm = 380
[stage.set.palette]
stone = ["stone", "stone_cracked", "stone_shattered"]
altar = ["polished_stone", "stone_cracked"]
moss = ["moss"]             # optional roles: moss, vine, rubble
```

   A set's palette must name every role its layout writes (the build is
   refused with the set and the role named); `gen-stats --structures`
   lists where the structures landed.

2. **A data layout** (`layout = "jigsaw"`): pieces of primitives joined
   at sockets, in `[stage.set.jigsaw]`. Each piece has a box (for the
   overlap test), a skyline range, sockets (the first is its entry: a
   new piece is turned so its entry faces back into the socket it joins)
   and primitives; a pool lists weighted pieces and a fallback:

```toml
[stage.set.jigsaw]
start = "hall"
max_depth = 4
max_pieces = 12
floor = "below"             # mean | low | high | below (underground)
depth_cm = 1800
adapt = "none"
[[stage.set.jigsaw.pool]]
name = "corridor"
pieces = ["corridor", "room"]
weights = [3, 1]
fallback = "dead_end"
[[stage.set.jigsaw.piece]]
name = "corridor"
lo_cm = [0, 0, -200]
hi_cm = [800, 350, 200]
skyline_cm = [250, 350]
[[stage.set.jigsaw.piece.socket]]
at_cm = [0, 0, 0]
dir = "-x"                  # +x | +z | -x | -z, outward
pool = "corridor"
[[stage.set.jigsaw.piece.prim]]
shape = "box"               # box | arcade | cylinder | vault | gable | stairs | mound
lo_cm = [0, -50, -250]
hi_cm = [800, 400, 250]
role = "wall"
class = "wall"              # wall | roof | floor | thin | rubble | solid | carve
```

3. **A Rust layout**: implement `StructureLayout` (`roles`, `build`)
   and register it before building the pipeline. `build` gets a
   `LayoutCx`: the start, the ground there, the turn, its own random
   stream (`unit`, `range`, `int`, `chance`), the set's `params`
   (`param`, `param_range`), ground probes (`ground_at`), and adds
   footprints (`footprint` with a `FloorRule` and an `Adapt`), members
   (`member`: parts that weather as one, with an age factor) and
   primitives (`add`, `block`; `in_frame` for a piece's frame;
   `sockets::assemble` joins pieces); `false` leaves the cell empty:

```rust
use lithium_gen::terrain::structures::layout::{Adapt, FloorRule, LayoutCx, StructureLayout};
use lithium_gen::terrain::structures::shape::Class;

#[derive(Debug)]
struct Obelisk;

impl StructureLayout for Obelisk {
    fn roles(&self) -> Vec<&str> { vec!["stone"] }
    fn build(&self, cx: &mut LayoutCx<'_>) -> bool {
        let ground = cx.footprint(glam::Vec2::splat(-2.0), glam::Vec2::splat(2.0), FloorRule::Mean, Adapt::Foundation);
        let h = cx.range(6.0, 12.0);
        let m = cx.member(ground, 1.0, h, 1.0);
        let stone = cx.role("stone");
        cx.block(glam::Vec3::new(-0.8, -0.5, -0.8), glam::Vec3::new(0.8, h, 0.8), stone, Class::Wall, m);
        true
    }
}

let mut registry = GeneratorRegistry::new();
registry.register_layout("mygame_obelisk", Arc::new(Obelisk))?;
let generator = pack.pipeline(seed, &registry)?;   // sets may now say layout = "mygame_obelisk"
```

   The decay (skyline, fracture, chipping, material chains, rubble,
   moss, vines) is the stage's, driven by each primitive's class and
   member: a layout describes the building whole and the stage ruins it.
   The decay field (`StructureSet::decay_field`, `DecayField::at`) is a
   function of world position: the base factor times one plus the Scar's
   influence there, and the blast's direction that sets the lean.

### Machine settings

See [settings.md](settings.md). What a machine
draws and keeps resident comes from a `MachineSettings` picked from a
`PresetTable` (`lithium_app::settings`): the engine's table has
`low`, `medium`, `high` and `ultra`, detected from the GPU, checked once
against the frame budget and saved in `settings.toml` in the OS config
directory. A game builds its own table and adds its own knobs; the rule
is that a machine setting may change what
is drawn and kept in memory, never what the world computes.

```rust
use lithium_app::prelude::*;

let mut table = PresetTable::new(PresetId::new("handheld"));
let mut handheld = MachineSettings::default();
handheld.preset = PresetId::new("handheld");
handheld.view = ViewSettings::with_level_count(3);
// Or a custom window side: 21 chunks per axis.
// handheld.view = ViewSettings::with_levels(3, 21);
handheld.render.resolution_scale = 0.5;
table.push(Preset {
    id: PresetId::new("handheld"),
    description: "Steam Deck class".into(),
    frame_budget_ms: 1000.0 / 40.0,
    settings: handheld,
});
// ... push "desktop", then detection rules, first match wins:
table.add_rule(DetectRule {
    preset: PresetId::new("desktop"),
    device_types: vec![wgpu::DeviceType::DiscreteGpu],
    backends: vec![],
    name_contains: vec![],
    min_storage_binding: 512 << 20,
});
let preset = table.detect(&AdapterFacts::of(&adapter.get_info(), &adapter.limits()));
let world = World::new(table.get(&preset).unwrap().settings.world_config(None)?);
```

A new knob is
a field with a `#[serde(default)]` value in `RenderQuality`,
`ViewSettings` or `StreamingSettings`, a value in every preset, and its
mapping in `RenderQuality::apply`/`capture` or the world and streamer
configs; settings files without it keep loading.

### The A/B panel

The reference client's A/B panel (F3; [settings.md §5](settings.md#5-the-ab-panel-f3))
lists `lithium_app::ab::AbField` descriptors from one `AbRegistry`.
A game adds its own choice to it:

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use lithium_app::prelude::*;

let snow = Arc::new(AtomicBool::new(false)); // read by the game's systems
let s = snow.clone();
let mut registry = lithium_app::ab::builtin::builtin();
registry.push(
    AbField::live(
        "Game",
        "snow glints",
        AbKind::Toggle,
        move |_| AbValue::Bool(s.load(Ordering::Relaxed)),
        move |_, v| {
            snow.store(v == AbValue::Bool(true), Ordering::Relaxed);
            "snow glints".into()
        },
    )
    .help("Sparkle on fresh snow"),
);
```

`AbTarget` hands setters the render settings, the camera, the machine
settings, the water's live look, the simulation, the glider and the
world (change it only with `world.issue`); every change shows the
next frame. `.accepting(check, note)` disables values the session cannot
take; `.pack("sky.toml", "clouds", "coverage")` names the key of the
content pack's own files that holds the field's default, which the
panel's "save to pack" writes in place (`ab::pack_save`: only those
keys change, comments and layout stay; a toggle saves as a boolean, a
choice as its index, a range as its number). The
panel times every value (median GPU and CPU ms of 60 frames) with no
code in the field.

### The demo registry

Offscreen checks and screenshots stage scenes: a glowing sphere, a tower
of boxes, wood floating on water. Each is a `Demo`
in `lithium-app`'s `DemoRegistry`: a name, a line for messages, whether
it builds at the world origin (the spawn moves there before streaming)
and a `run(&mut DemoScene, &DemoCtx)` that issues edit and spawn
commands on `DemoScene::world`, simulates time through `session` and may
move `camera` when `DemoCtx::camera_given()` is false. `--demo
NAME[=ARG]` (repeatable) requests one; `DemoCtx::parse` reads its
argument; unknown names are refused with the registered list. The
engine's demos use only a pack with `stone`, `glow` and `wood`: `glow`
(`--demo glow`), `objects=N` (`--demo objects=N`), `stack=N`
(`--demo stack=N`), `drop=D` (`--demo drop=D`), `flotsam=N`
(`--demo flotsam=N`: wood set on the water); their flags are requests
for the same entries. Requested demos run in registration order, before
`--place-torch` and `--demo-player` (which stay their own flags: the
torch tool and the player controller are engine systems with options of
their own). A game registers its own through
`lithium_app::run_game(Game { demos, .. })` (below).

```rust
struct Beacons;

impl Demo for Beacons {
    fn name(&self) -> &'static str { "beacons" }
    fn about(&self) -> &'static str { "=N: N glowing columns ahead" }
    fn run(&self, scene: &mut DemoScene<'_>, ctx: &DemoCtx<'_>) -> anyhow::Result<()> {
        let n: u32 = ctx.parse(self.name(), Some(3))?;
        let glow = scene.world.materials.id_of("glow").context("no glow")?;
        // ... issue n Edit commands in front of scene.camera ...
        Ok(())
    }
}
// registry.register(Box::new(Beacons)); then `--demo beacons=5`.
```

### A game binary on the reference client

`lithium_app::run_game(Game)` runs the
engine's reference client for a game: its window title, its content pack
directory (used when neither `--content` nor `$LITHIUM_CONTENT_DIR` names
one), a function that registers its demos after the engine's and one that
registers its console commands. The
command line, the renderer, the simulation and saves are the engine's;
`lithium_app::run()` is `run_game(Game::ENGINE)` (the built-in pack, the
engine's demos). A game's whole `main.rs`:

```rust
const GAME: lithium_app::Game = lithium_app::Game {
    name: "My Game",
    content_dir: Some(concat!(env!("CARGO_MANIFEST_DIR"), "/content")),
    demos: demos::register,     // fn(&mut DemoRegistry)
    console: console::register, // fn(&mut Console<dyn ConsoleWorld>)
};

fn main() -> anyhow::Result<()> {
    lithium_app::run_game(GAME)
}
```

A game that needs more than this (its own stage kinds, rules, HUD)
builds its own client from the engine crates, with `lithium-app` as the
worked example.

### The HUD and items

The reference client's hotbar and inventory ([gui.md](gui.md)) hold the content pack's **items** (`items.toml`, parsed into
`lithium_content::ItemRegistry`). An item is a name (its stable id), a
label, an inventory category, an optional icon text and what it does
(`ItemUse`): `material` (left removes with the brush, right places the
material), `break` (a `tools.toml` preset), `flatten`, `objects` (right
picks up an object or cuts the brush region into one and carries it;
carrying, left throws and right drops; `tools.toml` `[carry]` sets the
limits), `torch`, `ignite`, `gust` (a `tools.toml` gust) and `build` (the
building tool on both buttons while held). The file
also names the default hotbar:

```toml
# content/mygame/items.toml
hotbar = ["granite", "lamp", "pickaxe", "", "", "", "", "", "water"]

item = [
    { name = "granite", category = "Stone", kind = "material" },
    { name = "lamp", category = "Light", kind = "material", material = "glow_red", label = "red lamp" },
    { name = "pickaxe", category = "Tools", kind = "break" },
    { name = "big_gust", category = "Weather", kind = "gust", gust = "storm_blast", icon = "G" },
    { name = "water", category = "Liquids", kind = "material" },
]
```

The pack loader refuses an item naming a material, tool or gust the pack
lacks and a hotbar naming no item, with `items.toml` in the message. Items
are presentation and input: they never reach a save, a recording or a
hash, and every use goes through the command path (brush strokes,
torches and embers are undoable edits; gusts and thrown
objects are commands). In code, `ItemRegistry::push` adds or replaces an
item and `set_hotbar` sets the default hotbar. The player's own hotbar
is kept per pack name in `hud.toml` beside `settings.toml`. A new kind
of use is a new `ItemUse` variant and its arm in the
client's `hud/use_item.rs`; the HUD layers are the reference client's
own code (`lithium-app/src/hud/`), a worked example of drawing over the
frame with egui, not a trait a game plugs into.

### The held view

See [view-model.md](view-model.md). The reference client
draws the selected item's model in the right hand and the torch in the
left while the held light is on, from the pack's `viewmodels.toml`
(`lithium_core::viewmodel::ViewModelSet`). Presentation only: a held
model is no world object and never reaches a save, a hash or the command
path. A game configures it in three layers:

- **Data.** Models are boxes of palette materials in a small grid (at
  most 64 voxels a side); animations are keys on normalised time; an
  item binding names the model, the hand and an animation per action
  (`idle`, `walk`, `swing`, `equip`; `""` for none, the action's own
  name by default):

  ```toml
  [[model]]
  name = "hammer"
  size = [10, 20, 2]
  pivot = [5.0, 4.0, 1.0]
  boxes = [
      { min = [4, 0, 0], max = [6, 17, 2], material = "plank" },
      { min = [0, 16, 0], max = [10, 20, 2], material = "iron" },
  ]

  [[animation]]
  name = "pound"
  seconds = 0.3
  keys = [{ t = 0.0 }, { t = 0.4, rotation = [-35.0, 0.0, 0.0] }, { t = 0.7, rotation = [50.0, 0.0, 0.0] }, { t = 1.0 }]

  [[item]]
  name = "hammer"       # an items.toml item
  model = "hammer"
  swing = "pound"
  ```

- **Rust.** `ViewModelSet::register_model` (`VoxelModel::from_boxes`),
  `register_animation` and `bind_item` add or replace entries in code;
  `ViewModelSet::pose` and `ViewModelSet::grid_to_view` give a game's
  own animation logic the same poses.
- **Renderer.** `Renderer::set_view_models` uploads any small voxel
  shapes once and `Renderer::set_view_model_frame` takes any posed draws
  each frame (`ViewModelFrame`: up to two `ViewModelDraw`s and a
  `ViewModelLight`), so a game can drive the held view with its own
  animation system, or draw other presentation-only voxel figures in
  view space. `ViewModelFrame::default()` draws nothing and records no
  pass.

### The menus' theme

See [gui.md](gui.md#theme). The reference
client's game menus (title, pause, settings, world, saves), its HUD
(top line, hotbar, inventory, the hold-Q radial) and its console draw
with the pack's `ui.toml`, parsed into `lithium_content::UiTheme`:
plain data, so the content crate never depends on a UI library. The
client turns it into its toolkit's style (`lithium-app/src/menu/theme.rs`:
an egui `Style` the menus set on their own `Ui`s, the HUD's three
colours, the fonts installed as egui families of their own) and draws
its boxes in the chosen style (`menu/voxel.rs`, [gui.md](gui.md#theme));
the F1 overlay, the A/B panel and the performance overlay are dev tools
and keep egui's default look.

```toml
# content/mygame/ui.toml
title = "My Game"          # the title screen ("" uses pack.toml's name)
subtitle = "a voxel game"
font = "fonts/Inter.ttf"   # inside the pack; "" keeps egui's font
logo_font = "fonts/Pixel.ttf"  # the title's game name; "" uses font

[colors]                   # sRGB, straight alpha
panel = "#262626"          # panels' fill
panel_border = "#7a5636"   # the outline (sharp: the groove's light tone; the dark one is derived)
accent = "#9c8148"         # selected and pressed: a gold outline
button_hover = "#9b7247"   # under the pointer (sharp: the outline only)
hud_panel = "#262626"      # the HUD strips and slots

[shape]
style = "sharp"            # flat (rounded) or sharp (square, crisp)
scale = 1.25               # every size of the menus and HUD
border_width = 2.4         # the outline (sharp: each of its two bands), points (times scale)
panel_radius = 8.0         # flat only
button_radius = 5.0

[text]
title = 44.0
body = 15.0
```

Every table and key is optional (missing ones take
`UiTheme::default()`, which `content/example/ui.toml` writes out);
unknown keys, malformed colours, sizes outside their ranges and a font
path leaving the pack directory are refused with `ui.toml` in the
message. The fonts are read from the pack directory when the window
opens; the built-in pack's `fonts/` are compiled into the binary
(`ContentPack::font_bytes` reads either), so a font elsewhere in a
built-in pack keeps egui's font with a warning. No style changes a
widget's size between rest, hover, pressed and selected. A game with its own client reads `pack.ui` and
styles its own toolkit; a game on the reference client only edits the
file.

### Input actions and bindings

See [gui.md](gui.md#actions-and-bindings). The reference client never matches raw keys: an input (a physical key,
a mouse button, a wheel direction, mouse motion) with the modifiers it
needs is looked up in a `Bindings` table and the client does the
**action** it names (`lithium-app/src/actions.rs`: `Action`, `Input`,
`Mods`, `Binding`). An action may have several inputs; an input names
at most one action per context (`Context::Play` while the mouse is
grabbed, `Context::Global` always). The table is serde (TOML rows of
`action`, `input` and `mods`, keys by winit's physical key names); the
settings menu's Controls tab rebinds it (`actions/edit.rs`:
`Bindings::rebind`, `remove`, `merge_defaults`) and keeps it per
machine in `prefs.toml`, and a gamepad or touch layer adds `Input`
variants that map to the same actions. A new action is a variant, its
place in `Action::ALL` and a default row; players' saved tables get the
default on their next start. A tool's own options are one action,
`tool_options` (Q): held it opens the radial menu of the held item's
options (`App::open_radial`, `hud/radial.rs`'s `RadialChoice`), tapped
it cycles them (`App::tool_options` in `app/input.rs`), so a new
`ItemUse` adds its options there rather than a key. Like the HUD, this is the reference client's code, not an
engine trait.

### Look: tone map and exposure

See [lighting.md](lighting.md#exposure) and
[Tone mapping, exposure and look grading](lighting.md#tone-mapping-exposure-and-look-grading).

**Re-grading is data.** A game re-grades the image by editing its pack's
`look.toml`; no code changes. The file is
`lithium_core::look::LookSettings` (serde, `deny_unknown_fields`, every
value range-checked; a missing file means the default look, a broken one
is refused with the file named), and `RenderSettings::from_look` turns it
into the settings a session starts with (the app does this for the pack
it loads; `RenderSettings::default()` is `from_look` of the default
look). Command line flags and the overlay then change the session's copy,
never the pack.

```toml
# content/mygame/look.toml: a cooler, flatter, wider-angle game
[camera]
fov_deg = 100.0

[exposure]
key = 0.35             # a brighter reference scene
strength = 0.3         # caves stay darker

[tone]                 # graded AgX; 1, 1, 0 is plain AgX
contrast = 1.0
saturation = 1.1
warmth = -0.05         # a cool white balance
shadow_tint = 1.0      # shade lit by the blue sky, as traced

[bloom]
intensity = 0.0        # no bloom: the pass is not dispatched

[haze]
sun_tint = 0.0         # the atmosphere's own blue-grey haze
sky_view = 1.0         # the physical sky
```

A tool or a game that builds settings in code does the same through the
struct:

```rust
use lithium_core::look::LookSettings;
use lithium_render::RenderSettings;

let mut look = pack.look;                    // ContentPack::look
look.tone.saturation = 1.0;                  // plain AgX with contrast 1, warmth 0
look.ao.strength = 0.5;
let settings = RenderSettings::from_look(&look);
```

The rest of the look is part of `RenderSettings`, which the game owns and hands to
`Renderer::render_frame` every frame, so it can change per scene or
per cutscene without rebuilding anything: the tone curve's grade
(`settings.grade`: contrast, saturation, warmth), whether exposure is
metered, how fast and how strongly it adapts, its bounds, and a
compensation in stops.

```rust
settings.grade = [1.0, 1.0, 0.0];            // plain AgX, palette-true shots
settings.auto_exposure = true;
settings.auto_exposure_strength = 0.3;        // caves stay dark-ish
settings.auto_exposure_range = (0.25, 4.0);
settings.exposure_compensation = -0.5;        // a moodier game overall
renderer.set_delta_time(frame_seconds);       // adaptation follows real time
```

The sky is data too: `settings.atmosphere` (`sun::Atmosphere`) describes
the planet's air, so a game sets another world's sky without shader work.

```rust
use lithium_render::sun::Atmosphere;

// A dusty red planet: thin air, heavy aerosols, ozone-free.
settings.atmosphere = Atmosphere {
    rayleigh_scattering: Atmosphere::earth().rayleigh_scattering * 0.3,
    mie_scattering: glam::Vec3::new(0.06, 0.03, 0.015),
    mie_absorption: glam::Vec3::new(0.02, 0.03, 0.04),
    ozone_absorption: glam::Vec3::ZERO,
    aerial_distance_scale: 40.0,
    ..Atmosphere::earth()
};
settings.sun_intensity = 1.6;
```

Clouds are data too (`sky.toml` `[clouds]`, or `settings.sky.clouds` at
run time; [sky.md](sky.md)): the cell size, the layer's base and
tallest column, coverage, the two noise periods, the erosion and its two
3D periods, density, albedo, how
fast the field follows the wind, the ambient scale, the shadow strength
and the seed. Where the clouds are is an integer field in core
(`CloudSettings::field`, `CloudSettings::drift`, `lithium_core::clouds`)
that a game can read for its own logic (shade, a forecast, its own
rain). A stormy game raises `coverage` and `height_cells`; a desert
planet sets `coverage = 0`, or `settings.clouds = false` to skip the
passes.

The night is data as well (`settings.sky`, from the pack's `sky.toml`): the moon's intensity, colour and size, the stars' brightness
and density, and the exposure floor, the darkest scene auto exposure
still brightens (`sky.exposure.floor_ev`, EV below the daylight
reference; a horror game lowers it so caves and nights go black).

The display transform is graded AgX (`tonemap_graded()` in
`crates/lithium-render/shaders/tonemap.wgsl`); another curve
would replace that function. A new look value is a field of the matching
`*Look` struct with a range in `LookSettings::check`, carried into
`RenderSettings` by `from_look` and, if a shader reads it every frame,
into `LookUniform` (`settings.rs`, WGSL twin in `common.wgsl`).

### Bounce light: the light pages

See [lighting.md](lighting.md#indirect-light-one-bounce-gi). The sky each
voxel face sees and the emitters' light are baked per face in the light
pages (next section); bounce rays carry only the sun. A game needs
nothing else: world changes made through the command path (edits,
destruction, tick rules) reach `World::store_brick`, which lists the
changed bricks by coordinate, and the renderer reopens the pages there on
its own. `settings.light_pages = false` traces the sky and the emitters
live for every pixel (for comparisons). A game that changes voxels
outside `store_brick` (none should) must call `renderer.reset_history()`,
which also drops every page.

### Replace the light store

See [lighting.md, Light pages](lighting.md#light-pages). The pages hold only light
nothing moving changes: the emitters' direct light and bounce, their
dominant emitter, and the sky a face sees under a white sky.
`settings.light_pages` keeps them for every exposed face the rays touch,
in per-brick pages. The settings, all with CLI flags:
- the pool: `light_pool_mb`;
- the budgets: `light_page_builds`, `light_refresh`;
- the bake after an edit: `light_batch`;
- the stepped look: `light_levels`.

Every user asks the store three questions:
- What light leaves this voxel face? `lpage_find` and `lpage_entry` in
  `light_pages.wgsl`, with `baked_emitters` (`emissive.wgsl`) and
  `baked_sky` (`lighting_sun.wgsl`) as the readers.
- Is it ready? `lpage_ready`, 15 samples.
- Which faces need a sample this frame? `lpage_mark`, compacted by
  `light_build.wgsl`'s queue passes.

A game that wants another store (a probe grid, a baked lightmap for
static levels) replaces those lookups and the sample addressing in
`cache_update`, `cache_emissive` and `lpage_apply_queue` (`lpage_apply`).
Nothing outside the lighting shaders, `passes::cache` and
`passes::light_pages` sees the layout.

A game tunes how near swaying foliage must be before its emitter shadows
are traced live, with `sway_shadow_near`. A game whose dynamic things are
not objects (particles with shadows) adds them to `emissive.wgsl`'s
`mover_crosses` test, or turns `light_pages` off.

One more setting: `full_res_direct` keeps the sun at the internal
resolution while the rest of the lighting runs at half. The short-range
AO comes from the light pages wherever they hold a settled face (one
value a face, live near anything moving).

A material whose emission outshines its albedo (`bright_emitter`,
`BRIGHT_EMISSION`) is lit by its own light alone, with no rays; a pack
that wants a lit flame gives it an albedo.

### Lights, fog, glossy materials, TAA

See [lighting.md](lighting.md). A game makes
a light by registering a material with `emission` and the `emissive`
flag (data in `materials.toml`, or `Look::with_emission`); placing it
through the command path is enough: the renderer's `LightList` rescans
the chunks the world reports changed, and ReSTIR DI lights the
surroundings. A glossy surface is a material with `roughness` below 0.5
(`Look::with_roughness`, `with_metallic` for metals). The fog medium and
every lighting pass toggle are `RenderSettings` fields:

```rust
settings.fog_settings.density = 0.01;   // thicker ground fog (0 turns it off)
settings.fog_settings.base_height = 12.0; // absolute metres
settings.emissive_di = true;             // lamps light surfaces directly
settings.specular = true;                // GGX on glossy materials
settings.taa = true;                     // jittered camera, resolved history
```

### Upscalers

See [upscaling.md](upscaling.md). The upscaler is a
`RenderSettings` field, `Upscaler::{Taau, Fsr1, Fsr3, Dlss, DlssRr,
MetalFx}`; `Renderer::upscaler_availability` says whether one runs on
this device and why not. A game adds its own by implementing
`upscale::UpscaleBackend` (`label`, `availability`, `rebuild` for hot
reload, `record`, and `release`, which frees the resources made for the
last sizes when the backend is deselected or the G-buffer is remade)
and registering it; `record` gets the device, the
encoder, the colour, the shared inputs (`UpscaleInputs`: depth, motion,
masks, guides), the output target and the frame's `UpscaleFrame`
(sizes, jitter, camera, reset). The jitter is `Upscaler::jitter`; a
custom backend gets FSR's sequence. A backend that records raw API
commands (`CommandEncoder::as_hal_mut`, as DLSS and MetalFX do) calls
`UpscaleContext::record_raw`, which gives it an encoder of its own
between the frame before and after it: wgpu panics when one encoder
mixes the two. wgpu tracks nothing recorded there, so transition the
resources on `cx.encoder` first.

```rust
let mine = renderer.register_upscaler(Box::new(MyUpscaler::new(&ctx)));
settings.upscaler = mine;                 // Upscaler::Custom(0)
settings.resolution_scale = 0.5;
settings.upscale_masks.foliage = 0.5;     // more reactive swaying grass
```

### Trace backends

See [traversal.md](traversal.md) §10b. A game chooses the
world-trace backend when it creates the GPU context:
`GpuContext::new(desc, surface, TraceBackendChoice::Auto)` (or
`new_headless_with`); `ctx.trace_backends` says what each pipeline got.
`TraceBackends::auto` is the per-vendor table of measured winners. A new
backend (a different acceleration structure, a cone tracer) is a WGSL
file defining `trace_world(origin, dir, t_min, t_max, min_level) -> Hit`
loaded in place of `trace_backend.wgsl` (a `passes::TraceBackend` variant
and its `source()`), its group 0 layout and bind group (as
`accel::Accel`), and its upkeep in `Renderer::render_frame`.

### Wind: settings, emitters, swaying foliage

The world's wind is one field (`World::wind`, `lithium_core::WindField`).
A pack's `wind.toml` (`WindPack`: speeds, gust and turbulence sizes, an
optional `direction_deg`, and `[cycle]`, the slow wander of strength and
direction, and `[sea]`, the sea that wind raises, `World::sea`; absent:
the engine's wind, the cycle off) is what a new world
starts from; `pack.wind.apply(generator.default_wind())` lays it over the
generator's direction and seed. A game can also
set its `settings` when the session starts (they are a session setting
every participant shares and saves keep by name; fire reads only the
quantised prevailing term, so build the simulation afterwards), sample it
anywhere for your own effects, and add local emitters through
`lithium_sim::wind::Emitters`:

```rust
use lithium_core::wind::{EmitterKind, WindEmitter, WindSettings};
use lithium_sim::wind::Emitters;

world.wind.settings = WindSettings { direction_deg: 200.0, speed: 6.0, gust: 4.0, ..pack.wind.apply(generator.default_wind()) };
let mut emitters = Emitters::new();
// A helicopter: a downwash that follows it.
let heli = emitters.spawn(&mut world.wind, WindEmitter {
    id: 0, kind: EmitterKind::Directional(glam::Vec3::NEG_Y), centre: pos, radius: 8.0,
    strength: 15.0, start_step: world.clock.step, attack: 60, hold: u32::MAX / 2, release: 60,
}).expect("room for an emitter");
// Every frame:
Emitters::move_to(&mut world.wind, heli, pos);
Emitters::expire(&mut world.wind, world.clock.step);
let w = world.wind.sample(pos, world.clock.seconds()); // m/s, for your particles
```

A gust a player triggers is data: a `GustPreset` in the pack's
`tools.toml` (`[[gust]]`: `kind` blast, vortex, updraft or directional,
`radius_m`, `speed`, `attack`/`hold`/`release` in steps), issued as a
`GustCommand` so replays and peers see it:

```rust
let gust = pack.gusts.get("blast").expect("the pack's blast gust");
world.issue(CommandKind::Gust(gust.command(point.as_dvec3())))?;
```

Materials flagged `blade` in `materials.toml` (`flags = ["foliage",
"blade"]`) get height-weighted displacement in the shader and **sway**:
the renderer draws them displaced by the wind in whole
voxels, everywhere in levels 0 and 1, with nothing to drive per frame
but the parameters. The pack's `sway.toml` tunes how (`SwaySettings`:
per class the gains per m/s, the bend height and curve, the largest
displacement), and a game that draws its own frames passes them each
frame and picks with them:

```rust
use lithium_core::sway::SwayParams;

// Every frame, at the presentation time of the frame (world clock + the share of a step real time is past it):
let sway = SwayParams::new(&world.wind, &pack.sway, presentation_time);
renderer.set_sway(sway);                                  // SwayParams::OFF: no sway
let hit = world.raycast_shown(ray, 64.0, &[], Some(&sway)); // the blade on screen
let shown = world.swayed_voxel(0, voxel, &sway);          // what any voxel shows
```

The sway is presentation only: it never writes the world, so commands,
rules, saves and hashes see the voxels at rest. A material that should
stay still (building wood: the default pack's `plank`) simply has no
sway flag. Materials flagged `tree` (`flags = ["tree"]`, with `foliage`
for leaves) bend as one body over `[tree]`'s height in `sway.toml`
(quadratic, with a slow swing whose phase varies per `swing_cell_m`), so
a trunk stands still at its foot and its crown leans; the default pack
flags wood, bark, leaves and dark leaves.

Every class has an ambient swing: `sway.toml`
gives each class `swing_voxels_per_ms`, `swing_period_s`, `swing_cell_m`
and `phase_jitter`, so a game sets how steadily and how fast its grass
waves (0 swing: grass moves only in gusts). Far away, where the clipmap
holds no blades, ground materials flagged `shimmer` (`flags =
["shimmer"]` on the default pack's grass and turfs) and blades swing their
albedo by `sway.toml`'s `shimmer`, ramping in between `shimmer_from_m`
and `shimmer_full_m`; a game whose
far ground should keep still leaves the flag off or sets `shimmer = 0`.
Emitters are presentation and state-synced physics input: the
strongest four (blast, vortex or directional; an updraft has no
horizontal push) also bend the foliage around them (`SwayParams`
carries them as `SwayEmitter`s), so the gust item flattens the grass in
a ring. To make wind steer fire, change the prevailing wind; the slow
cycle never reaches the simulation either.

### Reactions and heat

See [heat.md](heat.md) and [heat-math.md](heat-math.md). A pack's
`reactions.toml` holds a sparse heat field and rows of
"material A, maybe touching B, maybe hot or cold, becomes C":

```toml
[heat]                       # the field (absent: no field)
every_ticks = 5
conduct_per_mille = 100      # 6 * conduct + loss + drive <= 1000
loss_per_mille = 60
drive_per_mille = 200
spawn_c = 1.0
sleep_c = 0.5
ambient_c = 15.0             # every brick not in the field
bricks_per_tick = 2048
max_bricks = 65536

[[heat.source]]              # what heats its brick
material = "lava"
temperature_c = 1100.0       # below ambient_c: a cold source
full_voxels = 64
reach_voxels = 12            # the ball its heat reaches (1-24, default 8)

[reactions]
every_ticks = 4

[[reaction]]
name = "lava_quenched"       # unique; every error names the row
a = "lava"                   # the voxel that reacts
b = "water"                  # optional face contact
a_becomes = "obsidian"       # or "keep"
b_becomes = "keep"
above_c = 0.0                # optional, the voxel's temperature; needs [heat]
below_c = 0.0                # optional; needs [heat]
near_heat = false            # true: only inside a source's ball
open_above = false           # true: air above `a`
chance_per_tick = 65536      # parts per 65 536 per tick
priority = 0                 # lower rows of the same `a` first
emit = "steam"               # presentation only
```

- **The fixed point is built in**: a row without `near_heat` acts only on
  voxels a write disturbed, a `near_heat` row only inside the ball of a
  source a write woke, so a pack's rows never change a generated world.
- **Heat reaches a sphere:** each brick holding a source
  radiates from its source voxels' centroid over `reach_voxels`, falling
  smoothly to the ambient at the edge; rows read the voxel's
  temperature, so a melt is round (heat-math §4). The default pack's snow and
  ice rows (`snow_melts_near_heat`, `ice_melts_near_heat`) are the
  pattern for any "melts near heat" row. A row that should act
  on untouched terrain should be a dedicated system, not a reaction row.
- **Sources wake only next to writes**: a material in `[[heat.source]]`
  heats only where the journal wrote (a placed torch, embers, lava a
  write disturbed) and its face neighbours.
- **Moving water** is never written by a row; water a row removes or
  creates is booked in the water ledger.
- In Rust: `rules::ReactionsFile::from_toml`, `heat_field(&materials)`
  for `Simulation::set_heat`, `rule(&materials)` to register in a
  `RuleRegistry`; `Simulation::heat_at(brick)` for a game's own heat
  damage or furnaces (a brick cell's store) and
  `Simulation::temperature_at(voxel)` for what a voxel feels;
  `SimView::temperature_at(v)`, `brick_temperatures()` and `heat_mc()`
  in a rule of your own, and `Rule::brick_gate` to skip bricks cheaply, or
  `Rule::brick_triggers` to name the materials a periodic rule can act
  on in a brick (it must keep every material whose voxels its `tick`
  could change or keep active there).

### Water: liquids, taps and forces on objects

Water is data and hooks rather than code a game edits
([water.md](water.md#extension-points-for-game-developers)):

- **The liquid** is the material with `flows = true`; its optics
  (`tint`, `absorption`, `scattering`, `body`, `ior`), its `foam` colour
  and its `foam_threshold` / `foam_half_life` come from `materials.toml`
  (see "Registering a material from data" above).
- **Generated water** is the `water` generator stage: `sea`,
  `sea_level_cm`, lakes, lake outlets (`outlet_percent`,
  `outlet_head_cm`, `outlet_width_cm`) and a `[stage.rivers]` sub-table
  in `generator.toml`; leave the stage out (or run
  `--no-water`) for a dry world.
- **The sea's waves** are `lithium_core::sea`, one sea for the
  renderer and the simulation. `World::sea` (`SeaSettings`: the pack's
  `wind.toml` `[sea]`, kept in saves by name, changed live with
  `CommandKind::SetSea`, the host's alone in a session) says how high
  the wind raises the sea and how its waves are shaped; `look.toml`
  `[water.waves]` is only how they look. The renderer draws the
  `SeaParams` in `WaterWaves::sea` (the app passes
  `world.sea.params(&world.wind, Sea::hold_of(step))`; a game with a
  sea of its own passes its own, the same it simulates with).
  `Sea::prepare(&world.sea, &world.wind, step)`
  then `Sea::sample(x, z)` give the height, slope and velocity at a
  point, the same bits on every machine. A game with weather of its own
  builds a `SeaParams` and calls `Sea::prepare_for` (the parameters
  taken at `Sea::hold_of(step)`;
  [water-math.md](water-math.md)).
- **What meets the waves.** The session brings
  `World::waves` (the world's `Sea`, derived, never saved) to each step
  before the entities and the physics (`World::prepare_waves`, from
  `World::sea` and `World::wind`), so a game changes the sea the bodies
  meet through those (`SetSea`, the wind's settings), and the renderer
  draws the same when the app passes `World::sea`'s parameters. The drawn still
  surface at a place is `SeaPlace::at` and `Sea::surface`, or in one
  call `lithium_core::sea::waves_over(world, p, reach)`;
  `sea::in_liquid(world, p)` answers "is this point in a liquid?" as
  the drawing does (still water under the waves, moving water, a
  flowing voxel), for a system of the game's own as for the audio.
  Buoyancy (`WaterForces`) and the walker read the surface and its
  orbital velocity; how hard the waves carry is `[sea]` `push` (bodies)
  and `player.toml` `[walker] water_carry` (swimmers), both 1 in the
  packs. The renderer takes `WaterWaves::over_m`
  (`Sea::trough_over` at the camera) so a camera in a trough is not
  under water; `World::raycast_drawn` puts the pick on the waves.
- **The water's settings** are a world setting every participant
  shares: the `[water]` table of the pack's `rules.toml` (`WaterConfig`:
  `enabled`, `blast_reach_cm`, `blast_speed_cm_s`, `object_wake_mm_s`;
  unknown keys are refused) and its `[water.fluid]` sub-table, the fluid
  solver's column settings (`FluidParams` by `FluidParams::set` names:
  steps, CFL, friction, settle, snap and wake rules; every key optional),
  `SimConfig::water` in code. `--water-set fluid.NAME=VALUE`
  overrides a key for one run. One liquid flows per world.
- **Porous ground**: `porous = N` under a material's `[physics]` (fill
  units absorbed per step per wet face) soaks up water lying on it,
  which leaves the world into the ledger's `soaked` (the default pack:
  sand 2, limestone 1), in worlds whose `GrowthSource::soaks` is true
  (`TerrainGrowth`: any generated water). Everything soaked in also adds
  to the **absorbed-water budget**: read it with
  `Simulation::water().absorbed()`, spend it with
  `Simulation::spend_absorbed(fill)` (bookkeeping only: it moves no
  water), and set `Simulation::set_absorbed_threshold(Some(n))`
  to be told through `Simulation::take_absorbed_crossings(&mut out)` each
  time it rises to `n` (a game's own rain, a quest). It is saved with the
  world; the threshold is the game's to set again after a load.
- **No sources:** there are no springs, sinks or placed sources;
  water enters the world only by commands. A game that wants a tap, a spring or a drain issues a command each tick: a
  `CommandKind::Edit` placing the liquid (a one-voxel `Edit::Box`, say)
  pours, one writing air drains. Lake outlets are carved terrain the
  water finds by itself. A generator says whether porous ground soaks
  through `GrowthSource::soaks` and gives the rivers' drawn surface flow
  (presentation only) through `GrowthSource::river_flows`.
- **No ground stores:** soaked water accumulates in the absorbed-water
  budget rather than per-region aquifers.
- **Currents**: `World::flow` is an `Arc<dyn lithium_core::flow::FlowSampler>`
  (`fn velocity(&self, world, p) -> Option<Vec3>`) that the water drag
  of objects reads. The water simulation installs `CoreFlow` each tick; a
  game that wants a whirlpool on top implements its own sampler that
  calls the solver's (via
  `WaterSim::flow_sampler`) and adds its current, and installs it after
  each tick. `fn moving_liquid(&self, world, v) -> Option<u8>` (default
  none) names liquid moving through a voxel the world holds as air: the
  fast water keeps its moving water out of the world and
  answers here, and `lithium_core::flow::liquid_at` (buoyancy, the
  player's swimming) asks it; a game whose own fluid lives outside the
  voxels answers here too, and a wrapping sampler forwards the call.
  `fn may_hold_moving_liquid(&self, world, lo, hi) -> bool`
  (default `true`) says whether `moving_liquid` may answer anywhere in a
  voxel box: buoyancy asks it once per object and skips a dry object
  without sampling it. A sampler that answers `moving_liquid` and wants
  dry debris to stay cheap overrides it (`SurfaceFlow` answers `false`,
  `CoreFlow` checks its wet spans); a wrapping sampler forwards it.
- **Force events**: `World::take_blasts` hands out the destruction
  events since the last call (origin, force, step); the water takes them
  each tick, so another system that wants them reads them before the
  water's tick.
- **Forces on objects**: every awake object gets the sum of the
  `ExternalForces` in `session.physics.forces` each physics step (wind
  drag and `WaterForces` by default). A game adds its own or removes one
  by name:

```rust
use std::sync::Arc;
use glam::Vec3;
use lithium_core::object::physics::{ExternalForces, Wrench};
use lithium_core::{VoxelObject, World};

/// A current that pushes everything below y = 10 m east.
struct Current;

impl ExternalForces for Current {
    fn name(&self) -> &str {
        "current"
    }
    fn wrench(&self, _world: &World, o: &VoxelObject) -> Wrench {
        if o.state.position.y < 10.0 {
            Wrench::force(Vec3::X * 50.0 * o.mass)
        } else {
            Wrench::default()
        }
    }
}

session.physics.forces.push(Arc::new(Current));
session.physics.forces.remove("water"); // no buoyancy in this game
```

Forces read the world at its current clock step and must not depend on
wall time, so a replay pushes objects the same way.

- **Water surface and spray presentation** ([water.md](water.md)):
  `Simulation::water_spray_events` hands the presentation events of each
  tick (`lithium_core::particle::SprayEvent`: arcs, landings, impacts,
  fast surfaces, white rings), so a game can drive its own effects or
  sounds from them; `Renderer::water_spray_look` (`WaterSprayLook`:
  rates, drop size, snapping, drag, run-up, distance, on or off) and
  `Renderer::water_surface_look` (`WaterSurfaceLook`: white rings'
  speed, width, life and whiteness; the falls' streaks: on or off, a
  streak's time and the clearest streak's foam)
  set the look each frame (still water's waves come from `look.toml`
  `[water.waves]`, `RenderSettings::water_look`); `Simulation::set_water_draw_look`
  (`lithium_sim::water::MovingWaterLook`: foam speed, foam drop, the
  cover a voxel needs) sets how the columns are drawn. All presentation:
  none changes the water. The reference client keeps all of them in one
  `lithium_app::ab::water::WaterLive` (`AbTarget::water`) that it copies
  in each frame, so a game's A/B field can reach them as `t.water`.
  A game that fills `Renderer::water_input().moving` itself starts each
  rebuild with `MovingWater::clear`, or calls `MovingWater::touch` after
  changing it in place: the renderer sends the pages to the GPU only
  when `MovingWater::generation` changes. Whatever fills it
  keeps the layout the walks rely on ([water.md](water.md), "From
  under water"): a span has a page in every brick row its surface can
  be seen in, down to its floor at a side without a neighbour: the
  walk from inside passes bricks without a page as water and finds its
  way out only at a brick that has one.

Lava is separate from the water solver: it is two built-in tick rules,
`lava_flow` (60) and `lava_cool` (61), configured by the `[lava]` table
and the `lava`/`basalt` roles of `rules.toml` ([fluids.md](fluids.md)
§9-§10); a game leaves them out of `builtins` and registers its own
rule for another slow liquid, and may share their cycle through
`rules::lava::LavaConfig::{phase, due_after}`. Contacts between fluids
are reaction rows in `reactions.toml`.

- **Freezing disturbed water** voxel by voxel works through a
  `reactions.toml` row with `below_c`.

### Sound: categories, voices, acoustics, events

The sound engine is presentation only ([audio.md](audio.md)): it reads the world after `Session::update` and never writes it, so
everything here may differ between clients. A pack configures it with
`sounds.toml`; code adds what data cannot say.

```toml
# content/mygame/sounds.toml (the default pack's file lists every built-in)
[material.marble]
absorption   = [0.01, 0.02, 0.02]          # low, mid, high band
transmission = [0.02, 0.005, 0.001]        # amplitude through 1 m
footstep = { procedural = "step", hardness = 1.0, samples = "step_marble" }
impact   = { procedural = "knock", hardness = 1.0, ring = 0.6 }

[sample_set.step_marble]                    # files, picks and variation
files = ["sounds/step/marble_1.ogg", "sounds/step/marble_2.ogg", "sounds/step/marble_3.ogg"]
gain_db = -3.0
gain_jitter_db = 1.5                        # +- per play
pitch_jitter = 0.06                         # +- 6 % per play
pick = "shuffle"                            # shuffle | random | round_robin | strength
lowpass_hz = 5000.0                         # optional: take the edge off bright recordings

[footsteps]                                 # the walker's steps (all optional)
step_hz = 1.5                               # cadence: base, per m/s, ceiling
step_hz_per_mps = 0.3
step_hz_max = 3.5
gain_db = [-13.0, -1.0]                     # slow step, full-speed step
tone_hz = [3200.0, 7500.0]                  # low-pass: slow step, fast step
attack_ms = 4.0                             # fade-in
max_s = 0.45                                # a step never runs longer

[category.fountain]                         # an ambience from voxels
materials = ["fountain_water"]
driver = "count"                            # a layer, by name
voice = { procedural = "stream", samples = "fountain" }  # procedural = the fallback
radius_m = 30.0
gain_db = -18.0

[sample_set.fountain]                       # a loop: crossfaded file to file
files = ["sounds/fountain_a.ogg", "sounds/fountain_b.ogg"]
loop = true
crossfade_s = 2.0
# pick = "layers", layer_param = 0, layer_range = [0.0, 1.0]: every file
# at once, crossfaded by the layer's parameter 0 (quiet to loud)

[rule.crystal_growth]                       # the simulation made crystal appear
appears = ["crystal"]
event = { procedural = "knock", hardness = 1.0, ring = 0.9 }

[tool.trowel]                               # a tools.toml preset's own sound
event = { procedural = "scrape", hardness = 0.3 }

[event.door]                                # a game's event by name
sound = { procedural = "knock", hardness = 0.7, ring = 0.3 }
```

**Adding a sample set to a pack:**

1. Put the files under the pack's `sounds/` (Ogg Vorbis, WAV or FLAC;
   mono 44.1 kHz is what the engine plays best, stereo is mixed down).
   For one-shots, trim the silence and normalise them alike (for example
   -18 dBFS RMS over their active part, loops -20 dBFS); the
   set's `gain_db` then sets the level against the procedural voice.
2. List each file in `sounds/LICENSES.toml` (`file`, `source`, `author`,
   `licence`, optional `notes`); only CC0 and CC BY load, never NC, and
   the pack is refused if a file of any set is missing from the list.
3. Add `[sample_set.NAME]` and name it from any sound with
   `samples = "NAME"`, keeping (or adding) `procedural = ...` as the
   fallback: a pack whose files are missing, or a run with
   `--audio-samples off`, plays the procedural voice.
4. Check it without listening: `--offscreen --audio-render out.wav
   --audio-report` at a camera, and `AudioEngine::recent_samples()` to see which
   files events played.
5. Match the set's level to its procedural voice (audio-math §8,
   "Calibration"): for a bed, render the category alone
   (`LITHIUM_AUDIO_SOLO=<category>`) with `--audio-samples on` and `off`
   and set `gain_db` to the RMS difference; for an event set, render the
   event the same way with samples on and off and compare.

Unknown fields, unknown drivers, references to sets that do not exist
and sounds with neither a procedural voice nor samples are refused with
the file named.

In code, a game builds the engine with its own categories, layers and
voices, replaces the acoustics or the output, and emits its own events:

```rust
use std::sync::Arc;
use lithium_audio::prelude::*;
use lithium_audio::mixer::NullBackend;

/// A layer: how loud a category's emitter is, and its voice parameters.
struct Hum;
impl AmbienceLayer for Hum {
    fn drive(&self, cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let mut d = Drive { level: (e.energy / 500.0).sqrt().min(1.0), ..Default::default() };
        d.params[0] = if cx.hour > 20.0 { 1.0 } else { 0.3 };   // brighter at night
        d
    }
}

let mut registry = pack.sounds.registry()?;            // the pack's categories
registry.register_layer("hum", Arc::new(Hum));
registry.register("crystal_hum", CategoryDef {          // id 1000
    materials: vec!["crystal".into()], flags: vec![], not_flags: vec![], from: vec![],
    source: None, driver: "hum".into(), voice: SoundRef::procedural("hum_voice", &[]),
    radius_m: 32.0, gain_db: -12.0, hero: false,
})?;
registry.remove("insects");                             // drop a built-in
let mut voices = VoiceRegistry::with_builtins();
voices.register("hum_voice", Arc::new(|a| Box::new(MyHumVoice::new(a.controls.clone(), a.seed))));
let content = AudioContent {
    table: pack.sounds.clone(),
    samples: pack.sample_source(),                      // the pack's dir, or the built-in files
    use_samples: true,                                  // false: procedural voices only
    tools,                                              // (name, params) of tools.toml: names a destroy's tool
};
let mut audio = AudioEngine::with_registry(backend, settings, content, registry, &voices, &mut world)?;

// Every frame, after session.update(&mut world, dt):
audio.collect(&mut world.observe);
audio.update(&AudioInputs { world: &world, sim, listener, time_s, dt, hour, walker });
audio.emit(SoundEvent::Custom { name: "door".into(), position, gain: 1.0 });
```

A destroy plays its tool's `[tool.NAME]` sound when its `ToolParams`
match a preset in `AudioContent::tools`; a game that registers a tool
after building the engine (the sledgehammer in "Tool presets") passes
the new list to `AudioEngine::set_tools`.

Positions given to the engine (the listener, the walker's feet, event
positions) are `f64` world metres; inside, everything is in the engine's
`AudioFrame` (metres from the lattice point nearest the listener, phase
30a), which `AudioEngine::frame` returns.

- A **voice** implements `Voice` (`set_sample_rate`, `render`): it runs
  on the audio thread, must not allocate or lock, and reads its level and
  parameters from its `VoiceControls` (`level()`, `params()`).
- `AudioEngine::set_acoustics` replaces the ray estimator with any
  `Acoustics` (Steam Audio over `World::trace`, a cheaper model).
  `Acoustics::update` gets the frame, the listener and the queries in
  it; trace with `frame.ray(origin, dir)`.
- `AudioBackend` replaces the whole output: `add_emitter` with the
  voice, `set_listener(position, rotation)`, `set_emitter` (position,
  cutoff, send, active; positions in the frame),
  `set_room`, `set_volumes`, and for music `play_music` (returns the
  track's length), `stop_music`, `music_playing`, `set_music`.
  `NullBackend` and the kira backends are the references; a game may use the voices or ignore them.
- A game that wants none of it skips `lithium-audio` and reads
  `World::observe` (enable it with `world.observe.enable()`): brick
  changes, applied commands and physics impacts, drained with
  `take_into` once per frame.
- Machine settings (`[audio]`): volumes (master, ambience, effects,
  music), the event voice budget, the panning strength and the acoustics
  rate.
- **Music** is a pack file, `music.toml` (`lithium_audio::music::MusicConfig`),
  and needs no code: tracks (`[[track]]` with a `name`, a `file` relative
  to the pack directory, an optional `gain_db` and `weight`), the first
  delay and the gaps between tracks, the fades, whether the level swells,
  and an `[environment]` table for how caves (low-pass, reverb, echo),
  water (muffled burble) and wind (patches and gust ducking) colour the
  music. No tracks, no music. A pack built into the binary has no
  directory to read tracks from. A game that wants another source of
  music (generated, adaptive) implements the `AudioBackend` music calls
  or drives `music::{Playlist, Processor}` itself: both are pure and take
  real seconds.
- **Footsteps** are the `[footsteps]` table of `sounds.toml`
  (`footsteps::FootstepConfig`): cadence from the body's speed, the
  landing rule, level and brightness by speed, fade-in and length cap.
  Which sound plays is the material's own `footstep` (a pack key per
  material); a sample set's `lowpass_hz` softens a bright recording.

### Characters: the player and its controller

The player is an entity in `lithium-entity` ([characters.md](characters.md)).
A pack's `player.toml` sets the walking box, the
controller's name and the default controller's numbers:

```toml
# content/mygame/player.toml
controller = "walker"          # or your own (below)
width_m = 0.6                  # the walking box across x and z
height_m = 1.8
[walker]                       # every field optional: speeds, jump, gravity,
speed_mps = 4.5                # step height, eye height, push force, mass,
eye_m = 1.62                   # flying and swimming
water_carry = 1.0              # the share of the water's velocity that carries a swimmer
```

```rust
use std::sync::Arc;
use lithium_entity::{EntitySystem, PlayerConfig, PlayerInput, Transform};

let config = pack.player.clone().expect("player.toml");   // ContentPack (lithium-content)
// or by hand: Arc::new(PlayerConfig::from_toml(text)?)
let mut system = EntitySystem::new(config)?;
system.register_commands(&mut world)?;                    // before the first step
let id = system.spawn_player(&mut world,
    Transform { position: DVec3::new(0.0, 12.0, 4.0), yaw: 0.0 })?;  // lithium.spawn_entity
system.send_input(&mut world, id, &PlayerInput { forward: 1, ..Default::default() })?;
session.entities = Some(Box::new(system));                // moves the players every step
```

- **Commands**: `lithium.spawn_entity`, `lithium.despawn_entity`,
  `lithium.player_input` (sent when the input changes) and
  `lithium.carry_object` (pick an object up by serial, throw it, drop
  it: `system.carry(&mut world, id, CarryOrder::Hold { object, distance_m })`,
  `CarryOrder::Release { speed_m_s }`; what may be carried is the
  authority's choice, `tools.toml` `[carry]`,
  [objects-physics.md](objects-physics.md#carrying)); a recording
  replays them by name. Carrying works around any controller: the
  system puts the hold (`Push::Hold`) after the controller's step.
- **State**: `Entities::player`, `transform`, `set_transform` (a
  teleport); the save section `lithium.entities` through
  `EntitySystem::save_section`, `check_section` and `load_section`.

Replace how the player moves with a controller of your own:

```rust
use lithium_entity::{Control, Controller, ControllerRegistry, EntitySystem};

struct Ladder;                                  // e.g. climbs FLAG_CLIMB walls
impl Controller for Ladder {
    fn step(&self, c: &mut Control<'_>) {
        // c.player.input (axes, keys, mode, look), c.transform (feet,
        // heading), c.player (state you keep: saved and hashed),
        // c.config (the box, the walker's numbers), c.world (read only,
        // at this step: sweep it with c.sweep), c.pushes (impulses on
        // objects, applied at this step). One physics step (1/120 s); no
        // wall clock, no hidden state.
    }
}
let mut controllers = ControllerRegistry::default();   // has "walker"
controllers.register("ladder", Arc::new(Ladder));
let system = EntitySystem::with_controllers(config, &controllers)?;
// player.toml: controller = "ladder"
```

A controller keeps what persists in `PlayerState` (the fields are the
walker's). The camera is the app's (`player.rs`): the eye at `[walker]
eye_m`, interpolated between steps (a game can place its camera any way
it likes from the entity's transform). A controller reads the world at
its step (ARCHITECTURE §4.5) and never writes it; what it does to
objects goes in `c.pushes` (`lithium_core::session::Push`: `Impulse`,
`Hold`, `Release`). A game with its own entity layer implements
`lithium_core::session::EntityStep` (`step` on the world returning its
digest) instead of using `EntitySystem`.

**Stepping the world on its own thread.** A windowed game runs its
steps on `lithium_core::Host` (ARCHITECTURE §4.5), as the app does:
`Host::start(after_steps)` starts the thread; each frame calls
`host.take(&mut world, &mut session, Some(wait))`, works on the world if
it came home, and `host.lend(&mut world, &mut session)` gives it back.
`world` and `session` are `lithium_core::Slot`s (`WorldSlot`,
`SessionSlot`), which deref only while they are home. `after_steps`
runs on the thread after every run of steps with the world and the
session: copy out there what frames drawn without the world should show
(the app publishes the player's feet, `PlayerView::publisher`).
`host.beat()` gives the world's last step and the instant it was due,
for interpolating between steps by real time; `host.take_stats()` what
the thread ran since the last call. Keep the world at home (do not
lend) to pause; call `session.reset_pacing()` so the paused time is not
stepped afterwards.

### Multiplayer

[networking.md](networking.md) has the design; the pieces a game
configures or replaces ([networking.md §17](networking.md#17-extension-points)):

- **What clients may do.** The server asks a `lithium_net::CommandPolicy`
  about every client request (`check(sender, kind)`, `may_undo`). The
  engine's `DefaultPolicy` refuses the kinds only the authority issues
  (stamps, despawns, restores, settles, checks, deposits), checks reach
  (72 m from the sender's eye) and brush size (8 m), lets a client send
  only its own player's input, refuses the time of day unless
  `allow_time` and the weather unless `allow_weather`, and refuses other game commands unless their names are
  in `custom`. A game with permissions, roles or its own tools'
  reach writes its own and passes it to `Server::with_policy`.
- **Game commands replicate as they are.** A `CommandHandler` a game
  registers is part of the command stream like any command: the server
  applies it, every client applies it at the same step. It must stay
  deterministic in the world and its payload; the handshake
  compares the command tables, so every peer must register the same
  handlers in the same order.
- **The world around the server or the client.** `NetHost` (the world
  and session, the identity, where joiners spawn, a hook at every
  checkpoint for saving) and `NetPeer` (the identity for the server's
  seed, loading the join snapshot). The reference client's `Scene` and
  `lithium_net::HeadlessWorld` implement both; a game with its own loop
  implements them on its own type and calls `Server::poll`,
  `Server::capture` (at a checkpoint, then runs that step at once) and
  `Server::send`, or `Client::poll`, `Client::catch_up` and
  `Client::flush`, each frame.
- **The transport.** `ServerLink` and `ClientLink` wrap renet over UDP
  (netcode.io) or in memory (`LocalNet`, for tests); another transport is
  another variant of those two enums.
- **Settings.** `ServerConfig` (checkpoint and correction periods, undo
  memory per player, request rate, join backlog, the pack's `[carry]`
  the policy checks carry orders against, which a host sets from its
  pack) and `ClientConfig`
  (jitter buffer, look rate, catch-up).

## Writing a tick rule

A rule decides one voxel's fate from the world as it was at the start of
the tick and writes what it decides into a `ChangeSink`; the simulation
applies every rule's outputs in a fixed order, so a rule never sees
another rule's writes of the same tick and never needs a lock. Clay that
dries when no water is next to it:

```rust
use glam::IVec3;
use lithium_sim::rng::{threshold, SimRng};
use lithium_sim::{Activity, Cause, ChangeSink, FixedPoint, MaterialSet, Rule,
                  RuleId, RuleMode, RuleRegistry, SimConfig, SimView, Simulation};

#[derive(Debug)]
struct ClayDries { wet: u8, fired: u8, water: u8 }

impl Rule for ClayDries {
    fn id(&self) -> RuleId { RuleId(1001) }              // games use ids from 1000; never reuse one
    fn name(&self) -> &str { "mygame_clay_dries" }       // saves map rules by this name
    fn triggers(&self) -> MaterialSet { MaterialSet::of(&[self.wet]) }
    fn mode(&self) -> RuleMode {
        // Each awake brick draws 4 voxels a tick; a drawn wet clay voxel
        // runs the rule with probability 1/8: on average once every
        // 512 / (4/8) = 1024 ticks, about 51 s at 20 ticks per second.
        RuleMode::Random { threshold: threshold(1, 8) }
    }
    // Wet clay is never generated, so a generated world never changes.
    fn fixed_point(&self) -> FixedPoint { FixedPoint::NeedsForeign(MaterialSet::of(&[self.wet])) }

    fn tick(&self, view: &SimView, v: IVec3, _cause: Cause, _rng: SimRng,
            out: &mut ChangeSink) -> Activity {
        if view.get(v) != self.wet {
            return Activity::Idle;
        }
        let wet_nearby = [IVec3::X, IVec3::NEG_X, IVec3::Y, IVec3::NEG_Y, IVec3::Z, IVec3::NEG_Z]
            .iter()
            .any(|d| view.get(v + *d) == self.water);
        if !wet_nearby {
            out.set(v, self.fired);                         // no wall clock, no RNG state
        }
        Activity::Active                                    // keeps the brick awake while clay is wet
    }
}

// The pack's rules (rules.toml) plus the game's, on two worker threads.
let growth: Arc<dyn GrowthSource> = Arc::new(TerrainGrowth::new(generator.clone()));
let mut rules = pack.rules(growth.clone())?;
rules.register(ClayDries { wet, fired, water })?;
rules.remove(lithium_sim::rules::FIRE_IGNITE);            // a game without spreading fire
let sim = Simulation::with_rules(SimConfig { seed, ..Default::default() }, &mut world, rules, growth, 2)?;
session.ticks = Some(Box::new(sim));                        // ticks at every tick boundary
```

**Rules as data.** The common "A becomes B over time, maybe
only next to (or away from) C" needs no Rust: `rules.toml` names the
built-in rules a pack runs and adds transform rules
(`lithium_sim::rules::RulesFile`, `DataRule`):

```toml
builtins = ["fire_ignite", "fire_burn", "ember_place"]

[[rule]]
kind = "transform"
name = "mygame_clay_dries"   # stable: saves map rules by name
id = 1001                    # stable, 1000 and up
from = "mygame_clay_wet"
to = "mygame_clay_fired"
one_in = 8                   # a random draw on wet clay passes with 1/8
away = "water"               # needs no face neighbour of water
disturbed = true             # only clay a command or rule touched
```

A built-in rule whose materials the pack lacks is refused with the rule
and the material named (`RuleError::MissingMaterial`), except the lava
rules, which are left out of a world without lava; a transform rule
must keep generated terrain a fixed point (`disturbed = true`, or a
`near` material the generator never places).

**Roles and fuel:** the built-in rules know
no material of their own. `[roles]` names the material of each role and
`[[fuel]]` lists what burns; both are required in a `rules.toml`. A world whose fires leave soot on ash-grey ground:

```toml
[roles]
ember = "ember"
ember_dying = "ember_dying"
ash = "soot"            # what burnt ground cover leaves; grass regrows on it
charcoal = "charcoal"   # what burnt wood leaves
grass = "heather"       # spreads, dies to dirt under cover, sprouts blades, regrows cut ones
dirt = "peat"
lava = "lava"           # optional (default "lava"): what lava_flow moves
basalt = "basalt"       # optional (default "basalt"): what lava cools to

[[fuel]]
material = "heather"
ignite_ppm = 3000       # ignition chance per evaluation, per million
burn_ticks = 40
product = "soot"        # empty: burns to air

[[fuel]]
material = "wood"
ignite_ppm = 3000
burn_ticks = 400
product = "charcoal"
```

The registry keeps the same ember and fuel (`RuleRegistry::ignition`,
set by `rules::builtins_with`) for any external ignition source, so a
registry without the built-in rules has nothing to light.

**Growth settings:** the `[growth]` table tunes
the built-in grass rules (`lithium_sim::rules::GrowthConfig`; in Rust,
`rules::builtins_with`). A rule's tunables reach saves through
`Rule::hash_params`, which the registry's `version()` hashes; a game's
own rule with parameters implements it too.

```toml
[growth]
spread_one_in = 20        # a draw on disturbed dirt or ash next to grass converts with 1/20
spread_reach = 2          # sideways reach of grass, voxels (1-3)
sprout_min_ticks = 600    # blade sprouts 30 s after the voxel greened ...
sprout_span_ticks = 1200  # ... plus up to 60 s more (20 ticks per second)
regrow_min_ticks = 2400   # a cut blade grows back 2 min after the cut (1-65535) ...
regrow_span_ticks = 3600  # ... plus up to 3 min more, each blade on its own tick
death_delay_ticks = 100   # grass under an opaque voxel dies 5 s later
ash_waits_for_fire = true # burnt ground stays ash while a fire burns within reach
```

Rules of the road (they are what keeps saves, replays and clients equal):

- Read only through `SimView` and write only through `ChangeSink`: `set`
  a voxel (usually your own), `schedule`/`schedule_at` an entry (its
  16-bit payload carries what the voxel was), `wake` a brick, or emit a
  `command` for a multi-voxel outcome (applied after the writes, in
  origin order, not logged).
- Use the `SimRng` values (a hash of seed, tick, voxel and rule) for
  randomness and integer thresholds for probabilities; no floats that
  could differ between machines, no wall clock, no state in the rule.
- Say why generated terrain is a fixed point of the rule
  (`fixed_point`); `crates/lithium-sim/tests/fixed_point.rs` shows the
  check a game can copy for its own generator and rules.
- Matter that moves and must be conserved is not a rule: like the
  water (`WaterSim`), it is its own system with its own state, stepped
  in the tick.

## Walkthrough: the clay mod

`examples/mod-sample` is a workspace crate that adds **clay** to the default world using only the public API. Wet clay lies in pits in the meadows, a player digs it with a trowel, clay piled up dries into hard fired clay unless water keeps it wet, and a kiln command fires clay on demand. Run it with `cargo run --release -p mod-sample`; `cargo test -p mod-sample` runs it headless, and `cargo test --release -p mod-sample -- --ignored` renders the screenshot. Each step below is a file of the crate.

**1. Materials with physics** (`src/lib.rs`, `Clay::register`). Two materials registered after the pack's table, before the first step. Wet clay is soft (drain 0.8, dirt is 1.0) and granular (40° repose, 0.3 m cohesion); fired clay is hard, brittle and takes several hits before it breaks (its `toughness`; its wear shows as cracks like any material's). Names carry the mod's prefix; saves store names.

```rust
let wet = materials.register_look(
    "mod_clay_wet",
    Look::srgb([0.47, 0.42, 0.40]).with_roughness(0.6),
    MaterialPhysics::solid(0.8, 0.9, 1800.0).granular(40.0, 0.3).with_halo(0.1),
)?;
let fired = materials.register_look(
    "mod_clay_fired",
    Look::srgb([0.80, 0.40, 0.22]),
    MaterialPhysics::solid(5.0, 0.85, 2000.0).with_feel(0.7, 0.3).with_debris(DebrisMode::Rigid),
)?;
materials.set_toughness(fired, 24);
```

A pack could list the same two entries in its `materials.toml` instead; the Rust door is for a mod that ships no files.

**2. A generator feature** (`src/pits.rs`, `ClayPits`). A stage inserted after `strata` that turns the grass surface of columns inside a disc into clay: discs of 2-4 m on a hashed 24 m grid, positions in metres so every level and every chunk agree, the disc list kept in the stage's scratch (`cx.scratch::<Vec<Pit>>()`). It writes no voxel itself: `strata` writes the clay and `flora` grows no grass there, so the regrowth rule and the wind's sway (which ask the pipeline for blades) see the same pits. `materials()` names the clay, so a pack that renumbers it is refused, and `hash_params` makes the stage part of the pipeline hash saves compare.

**3. A tick rule** (`src/rule.rs`, `ClayDries`, id 1100). Random mode (4 draws per awake brick per tick, 1/8 pass): disturbed wet clay with no water on a face becomes fired clay, about 51 s on average at 20 ticks per second. Generated clay is not disturbed, so the generated world is a fixed point (`FixedPoint::NeedsDisturbed`); the rule reads only through `SimView` and writes only through `ChangeSink`.

**4. A tool preset** (`trowel()`): force 0.3, bias 3 (a narrow scoop), full strength on granular and vanishing materials, a tenth on the rest. The test digs the same pit before and after firing: the trowel removes more than ten times as much wet clay as fired clay. A pack would list it in `tools.toml`.

**5. A custom command** (`src/kiln.rs`, `Kiln`, `mod_kiln`): fire every wet clay voxel within a radius. Payload: the centre voxel and the radius. The handler refuses malformed payloads and unloaded terrain before writing, rewrites the touched level 0 bricks with `World::edit_brick` and propagates them to the coarse levels with `World::propagate_changed`, and returns how many voxels it fired (`CommandOutcome::Custom(n)`).

**6. The session** (`src/game.rs`, `Game::new`): the order a game follows.

```rust
let pack = ContentPack::builtin();
let mut world = World::new(config);
pack.install(&mut world);
let clay = Clay::register(&mut world.materials)?;              // 1
world.materials_changed();
let mut generator = pack.pipeline(seed, &GeneratorRegistry::new())?;
generator.insert_after("strata", Arc::new(ClayPits { material: clay.wet, .. }))?; // 2
generator.check_materials(&world.materials)?;
world.commands.register(Kiln { clay })?;                       // 5
let growth: Arc<dyn GrowthSource> = Arc::new(TerrainGrowth::new(generator.clone()));
let mut rules = pack.rules(growth.clone())?;
rules.register(ClayDries { clay })?;                           // 3
let sim = Simulation::with_rules(SimConfig { seed, ..Default::default() }, &mut world, rules, growth, 2)?;
session.ticks = Some(Box::new(sim));
// The first session.step() closes the material and command registries.
```

`Game::play` fires the middle of the nearest pit with the kiln, digs its edge with the trowel (a `Destroy` command), piles a ball of wet clay on the grass beside it (an `Edit` command through the undo history) and simulates a minute, in which the pile dries. The test records the session, replays the log into a fresh `Game` (the kiln's id mapped by name) and checks that both end in the same state hash.

**What a mod must follow** (the networking-readiness rules, [networking-readiness.md](networking-readiness.md)):

- Every world change is a command: the kiln is a `CommandHandler`, digging is a `Destroy`, placing is an `Edit`. Nothing writes voxels from game code directly.
- Commands are integer and self-describing: the kiln's payload is voxels, not metres; the trowel's command carries quantised force, direction and per-class strengths, so a replay needs neither the preset nor the mod's code beyond the handler.
- Time is the integer tick: the rule counts ticks and draws its randomness from `SimRng` (a hash of seed, tick, voxel and rule), never the wall clock.
- Stable names, not indices: materials, rules (`mod_clay_dries`, id 1100) and commands (`mod_kiln`) are persisted by name; objects are named by serial.
- Determinism across threads: the stage and the rule are pure functions of their inputs; results merge in key order (the simulation's job), so 1 and 12 threads give the same bytes.
- Presentation stays out of state: a mod's particles, sounds and colour variation never feed back into commands.
- Register before the first step, and ship the same pack and mod on every machine: saves and recordings carry the pack identity, the pipeline hash and the registry tables, and refuse a mismatch.

## Public API by crate

Every library crate warns on `missing_docs` and `unreachable_pub` (an item that is `pub` but not reachable from outside the crate must be `pub(crate)`), so the rustdoc of each crate (`cargo doc --workspace --no-deps`, warning free) is the complete list of its public items. Each crate's `prelude` is the game-facing part:

| Crate | Game-facing API (`prelude`) | Engine internals (public for sibling crates, not for games) |
|---|---|---|
| `lithium-core` | `World`, `WorldConfig`, `Session`, commands (`CommandKind`, `Command`, `CommandOutcome`, `CustomCommand`, `CommandHandler`, `CommandRegistry`, `Payload`), `Edit`, `EditHistory`, `MaterialRegistry`, `Look`, `MaterialPhysics`, `ToolPreset`, `ToolRegistry`, `GustPreset`, `GustRegistry`, `Ray`, `Hit`, sweeps, `ExternalForces`, saves, `WindSettings`, `Anchor`, coordinates and constants | pools and `BrickRef`/`ChunkRef`, `ChunkData`, `Brick`, `DirtyTracker`, `Level`, `EditedChunks`, `ObjectSet` and `ObjectId`, `World`'s pool fields: `lithium-render` mirrors them and `lithium-stream` inserts into them; the destroy event's fill, connectivity and settle are private modules |
| `lithium-gen` | `GeneratorPipeline` (`preview_tile`, `through`), `GeneratorStage`, `StageCx`, `SurfaceAt`, `GeneratorRegistry` (`catalog`, `register_with_defaults`), `StageInfo`, `ParamInfo`, `PreviewTile`, `PreviewLayers`, `StageConfig` (`validate`), `TerrainConfig`, `ChunkGenerator`, `ChunkBuilder`, `ColumnGrid`, `Column`, `Strata`, `top_voxel` | the feature modules of `terrain` (fields, caves, collapse, water, rivers, trees, raster): public so stages and tools can reuse them |
| `lithium-sim` | `Simulation`, `SimConfig`, `Rule`, `RuleRegistry`, `RuleMode`, `ChangeSink`, `SimView`, `SimRng`, `RulesFile`, `GrowthSource`, `TerrainGrowth` | the active set (`SimState`), the timer wheel |
| `lithium-stream` | `Streamer`, `StreamerConfig`, `StreamerStats` | none |
| `lithium-content` | `ContentPack`, `PackId`, `PackSource`, `ContentError` | none |
| `lithium-net` | `Server`, `ServerConfig`, `Client`, `ClientConfig`, `NetHost`, `NetPeer`, `NetWorld`, `CommandPolicy`, `DefaultPolicy`, `NetIdentity`, `ServerLink`, `ClientLink`, `LocalNet`, `HeadlessWorld`, `Predictor` | the protocol's messages and codec (public for tools and tests) |
| `lithium-render` | `GpuContext`, `Renderer`, `RenderTarget`, `RenderSettings`, `Camera`, `ShaderLoader`, `DebugView`, `Atmosphere`, `TraceBackendChoice` | `GpuWorld`, the passes, the acceleration structures, the G-buffer |
| `lithium-app` | `settings` (`MachineSettings`, `PresetTable`, `Preset`, `DetectRule`, detection, `SettingsFile`), `run` | everything else is the reference client's private code |

## Multiple voxel representations and conversions

No single voxel format serves rendering, physics, editing, networking and storage equally well. Lithium keeps specialised representations for each job and makes converting between them cheap:

- **`PackedChunk` is the interchange format.** Generator output, the edited-chunk store, save records and object brick tables all use it; `World::insert_packed` and `pack_chunk` convert between it and the live pools ([streaming.md](streaming.md), [editing.md](editing.md)).
- **Dense scratch to bricks.** Generators write a flat 64^3 array, which is easy to author; workers convert it to bricks with uniform and empty detection before the world sees it.
- **Levels are conversions.** Each coarse level is the any-rule conversion of the finer one, either generated directly or rebuilt by propagation ([world-model.md](world-model.md)).
- **World and objects convert both ways.** Cutting turns terrain into a rigid body in the same brick format; stamping turns it back ([objects-physics.md](objects-physics.md)).
- **Selective attributes.** `AttributeLayer` allocates per-voxel data only for bricks that need it.
- **Dynamic conversions.** Water converts between column bodies, voxel surfaces and spray particles ([water.md](water.md)); debris objects stamp back into terrain on rest while tiny fragments settle as granular deposits ([destruction.md](destruction.md))..

A game that brings its own assets follows the same pattern: convert them once into chunks (through a generator) or into objects, and let the engine's formats do the rest.

## Deliberately not in scope

From [ARCHITECTURE §1](../../ARCHITECTURE.md#1-goals-and-non-goals): **scripting and skeletal animation** are non-goals, along with a general rigid-body engine. The design does not preclude them: a game brings its own scripting layer calling the Rust API and its own character animation. Audio ([audio.md](audio.md)) and networking ([Multiplayer](#multiplayer), [networking.md](networking.md)) are built in, and a game that wants another audio library can replace `AudioBackend` or read `World`'s `Observer` directly.

## Where to read next

| If you want to | Read |
|---|---|
| Understand the data | [world-model.md](world-model.md), [world-model-math.md](world-model-math.md) |
| Understand rendering and its cost | [traversal.md](traversal.md), [lighting.md](lighting.md) |
| Stream a different world | [streaming.md](streaming.md), [streaming-math.md](streaming-math.md) |
| Change the world at runtime | [editing.md](editing.md), [editing-math.md](editing-math.md) |
| Move things | [objects-physics.md](objects-physics.md), [objects-physics-math.md](objects-physics-math.md) |
| Break things | [destruction.md](destruction.md), [destruction-math.md](destruction-math.md) |
| Make things flow, burn and grow | [water.md](water.md), [wind.md](wind.md), [simulation.md](simulation.md) |
| Make it sound | [audio.md](audio.md), [audio-math.md](audio-math.md) |
| Prepare for multiplayer | [networking-readiness.md](networking-readiness.md) |
| Find code | [../CODEMAP.md](../CODEMAP.md) |
| See all of it in one mod | `examples/mod-sample` (`cargo run --release -p mod-sample`) |
| See every system | [README.md](README.md) |
