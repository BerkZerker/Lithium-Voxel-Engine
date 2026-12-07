//! `lithium-app`: the Lithium reference client, the `lithium` binary
//! (`src/main.rs` calls [`run`]). Interactive renderer by default,
//! `--offscreen` for screenshots and benchmarks, `gen-stats` for world
//! memory statistics (ARCHITECTURE §9).
//!
//! As a library it exports what a game would otherwise copy: the machine settings
//! and quality presets ([`settings`]), [`run`] itself, and [`run_game`], the
//! client with a game's pack and demo scenes ([`Game`], [`demos`]). Everything
//! else is the reference client's own code, a worked example of wiring the engine
//! crates (`scene.rs` builds a session from a content pack; `app.rs` is the
//! per-frame order).
//!
//! - `app` / `gfx`: the winit event loop, window, surface and egui
//!   (`app/input.rs` does the actions `actions` binds keys, mouse and
//!   wheel to); `fly` and `walk` move the camera, `brush` / `editing` /
//!   `edit_overlay` are the brush tools, `objects` the dynamic objects
//!   (the grab and throw items, `--demo objects=N`), `overlay` the F1
//!   panel, `persist` F5/F9 saves.
//! - `scene`: the world, content pack, generator, streamer, camera and
//!   settings a session starts with; `cli` / `edits_cli`: every command
//!   line flag.
//! - `offscreen`: windowless rendering, screenshots and the verification
//!   tools (`lod_report`, `trace_report`, `carve`), and
//!   `demos`, the registry of demo scenes (`--demo NAME`; a game adds
//!   its own through [`Game::demos`]).
//! - `ab`: the A/B panel's registry of settings (F3) and the look sources
//!   it captures and applies a look through.
//! - `hud`: the in-game GUI: hotbar, top line, performance overlay (F6),
//!   inventory (E); the items come from the pack's `items.toml`.
//! - `menu`: the game menus and their theme (the pack's `ui.toml`).
//! - `bench`, `offscreen_bench`, `profile`, `report`: frame statistics
//!   and `--bench` reports (mean, p50, p99, max; JSON).

#![warn(missing_docs)]
#![warn(unreachable_pub)]

pub mod ab;
mod actions;
mod app;
mod apply;
mod audio;
mod audio_offline;
mod beam_check;
mod bench;
mod brush;
mod build_overlay;
mod building;
mod carry;
mod carve;
mod cli;
mod console;
mod controls;
pub mod demos;
mod destroy_cli;
mod destroying;
mod edit_overlay;
mod editing;
mod edits_cli;
mod fly;
mod gen_preview;
mod gen_stages;
mod gen_stats;
mod gfx;
pub mod glider;
mod hud;
mod lod_report;
mod menu;
mod net;
mod new_world;
mod objects;
mod offscreen;
mod offscreen_bench;
mod overlay;
mod particles;
mod persist;
mod player;
mod profile;
#[cfg(test)]
mod readme_cli;
mod record;
mod report;
mod scene;
pub mod settings;
mod sim;
mod sky;
mod timed_edits;
mod torch;
mod trace_report;
#[cfg(test)]
mod ui_shots;
mod upscale_bench;
mod view_model;
mod water;
mod water_bench;
mod water_core;
mod water_trace;
mod wind;
mod worldgen;

use clap::{Parser, Subcommand};

/// Everything a game takes from the reference client: the machine
/// settings and presets, and [`run`].
pub mod prelude {
    pub use crate::ab::{AbField, AbKind, AbRegistry, AbTarget, AbValue};
    pub use crate::demos::{Demo, DemoCtx, DemoRegistry, DemoScene};
    pub use crate::settings::presets::{DetectRule, Preset};
    pub use crate::settings::{
        AdapterFacts, MachineSettings, PresetId, PresetTable, RenderQuality, SettingsFile,
        StreamingSettings, ViewSettings, detect_preset,
    };
    pub use crate::{Game, run, run_game};
}

/// Command line interface.
#[derive(Debug, Parser)]
#[command(name = "lithium", version, about = "Lithium micro-voxel engine")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    render: cli::RenderArgs,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Generate every chunk of every level window around the origin and
    /// print world statistics.
    GenStats(gen_stats::GenStatsArgs),
    /// Print every generator stage kind with its parameters (types,
    /// units, defaults, ranges) as TOML and check the content pack's
    /// generator.toml.
    GenStages(gen_stages::GenStagesArgs),
}

/// A game on the reference client: what [`run_game`] adds to the engine's
/// client. Everything else (the command line, rendering, simulation, saves)
/// is the engine's; a game that needs more registers it through the engine
/// crates' registries or writes its own client from the same crates.
#[derive(Debug, Clone, Copy)]
pub struct Game {
    /// The window title.
    pub name: &'static str,
    /// The game's content pack directory, used when neither `--content`
    /// nor `$LITHIUM_CONTENT_DIR` names one (`None`: the engine's own
    /// lookup, ending at the built-in pack).
    pub content_dir: Option<&'static str>,
    /// Registers the game's demo scenes after the engine's (`--demo
    /// NAME`).
    pub demos: fn(&mut demos::DemoRegistry),
    /// Registers the game's console commands (`docs/systems/console.md`)
    /// beside the engine's `/time` and `/fill` and the client's own.
    pub console: fn(&mut lithium_core::console::Console<dyn lithium_core::console::ConsoleWorld>),
}

impl Game {
    /// The engine's own client: the built-in default pack, the engine's
    /// demos.
    pub const ENGINE: Self = Self {
        name: "Lithium",
        content_dir: None,
        demos: no_demos,
        console: no_console,
    };
}

/// [`Game::ENGINE`]'s console commands: none beyond the engine's.
fn no_console(_: &mut lithium_core::console::Console<dyn lithium_core::console::ConsoleWorld>) {}

/// [`Game::ENGINE`]'s demos: none beyond the engine's.
fn no_demos(_: &mut demos::DemoRegistry) {}

/// The game this process runs ([`run_game`]; [`Game::ENGINE`] until set).
static GAME: std::sync::OnceLock<Game> = std::sync::OnceLock::new();

/// The game this process runs.
pub(crate) fn game() -> Game {
    GAME.get().copied().unwrap_or(Game::ENGINE)
}

/// Parse the command line and run the reference client: the window, an
/// offscreen render, or `gen-stats`.
pub fn run() -> anyhow::Result<()> {
    run_game(Game::ENGINE)
}

/// [`run`] for `game`: its pack when the command line names none, its
/// demos registered after the engine's, its name on the window.
pub fn run_game(game: Game) -> anyhow::Result<()> {
    // A second call in one process keeps the first game (a programmer
    // error with no effect on the run's own arguments below).
    let _ = GAME.set(game);
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,wgpu_core=warn,wgpu_hal=warn,naga=warn,symphonia_format_ogg=warn,symphonia_core=warn",
    ))
    .init();
    let mut cli = Cli::parse();
    // The game's pack stands in for the engine's lookup unless the
    // command line or the environment names one.
    let env_dir = std::env::var_os(lithium_content::CONTENT_DIR_ENV).filter(|v| !v.is_empty());
    let game_dir = game
        .content_dir
        .filter(|_| env_dir.is_none())
        .map(std::path::PathBuf::from);
    if cli.render.content.is_none() {
        cli.render.content = game_dir.clone();
    }
    match cli.command {
        Some(Command::GenStats(mut args)) => {
            if args.content.is_none() {
                args.content = game_dir;
            }
            gen_stats::run(&args)
        }
        Some(Command::GenStages(mut args)) => {
            if args.content.is_none() {
                args.content = game_dir;
            }
            gen_stages::run(&args)
        }
        None if cli.render.water.water_report => water::report(&cli.render.water),
        None if cli.render.gen_preview.is_some() => {
            let path = cli.render.gen_preview.clone().unwrap_or_default();
            gen_preview::run(&cli.render, &path)
        }
        None if cli.render.offscreen => offscreen::run(&cli.render),
        None => app::run(&cli.render),
    }
}
