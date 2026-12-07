//! Command line arguments for rendering (interactive and offscreen).

use std::path::PathBuf;

use clap::Args;
use glam::{DVec3, UVec2, Vec3};
use lithium_render::context::TraceBackendChoice;
use lithium_render::settings::{MAX_ATROUS_ITERATIONS, gi_interleave};
use lithium_render::{Camera, DebugView, RenderSettings};

/// A camera given on the command line: position in metres, yaw and pitch
/// in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraArg {
    /// Position in metres.
    pub position: DVec3,
    /// Yaw in degrees (0 looks down -Z, positive turns left).
    pub yaw_deg: f32,
    /// Pitch in degrees (positive looks up).
    pub pitch_deg: f32,
}

impl RenderArgs {
    /// The world seed of this run: `--seed`, else the reference seed
    /// (an interactive session fills `seed` with a random one first,
    /// [`RenderArgs::with_session_seed`]).
    pub fn world_seed(&self) -> u64 {
        self.seed.unwrap_or(lithium_gen::REFERENCE_SEED)
    }

    /// These arguments with a random seed (OS entropy, once per session)
    /// when none was given, no save is loaded and this is no `--bench`
    /// (windowed flights measured a new world each run); whether one was
    /// drawn.
    pub fn with_session_seed(&self) -> (Self, bool) {
        let mut a = self.clone();
        if a.seed.is_some() || a.edit.load.is_some() || a.bench {
            return (a, false);
        }
        // std seeds every RandomState from the OS's entropy.
        use std::hash::BuildHasher;
        let seed = std::collections::hash_map::RandomState::new().hash_one(0x5EED_u64);
        a.seed = Some(seed);
        (a, true)
    }
}

impl CameraArg {
    /// The camera this argument describes (default field of view).
    pub fn camera(&self) -> Camera {
        Camera::new(
            self.position,
            self.yaw_deg.to_radians(),
            self.pitch_deg.to_radians(),
        )
    }
}

/// Arguments of the renderer (the default command).
#[derive(Debug, Clone, Args)]
pub struct RenderArgs {
    /// World seed. Default: random per interactive session (logged and
    /// shown in the overlay); `--offscreen`, `--bench`, `--replay` and
    /// `--gen-preview` use the reference seed (docs/WORLD_SEED.md).
    #[arg(long)]
    pub seed: Option<u64>,
    /// Generate no seas, lakes or rivers (removes the content pack's
    /// `water` generator stage; part of the terrain hash saves check).
    #[arg(long)]
    pub no_water: bool,
    /// Write the generator seen from above and exit: a height map to this
    /// PNG and biome, surface material and cave maps beside it
    /// (`<stem>_biomes.png`, `_materials`, `_caves`), centred on
    /// `--camera`'s position (the origin by default); no GPU needed.
    #[arg(long)]
    pub gen_preview: Option<PathBuf>,
    /// Side of the `--gen-preview` square, metres.
    #[arg(long, default_value_t = 2048.0, value_parser = parse_positive)]
    pub gen_preview_m: f32,
    /// Preview the generator cut after this stage (`relief`, `biomes`,
    /// ...): what the stages up to it make.
    #[arg(long)]
    pub gen_preview_stage: Option<String>,
    /// Number of clipmap levels (1..=8); fewer levels generate faster.
    /// Default: the machine settings' preset (6 levels in "high").
    #[arg(long, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..=8))]
    pub levels: Option<usize>,
    /// Side of every level's cube window in chunks (at most 32: the
    /// chunk walk's limit). Default: the preset's (31).
    #[arg(long, value_parser = clap::builder::RangedU64ValueParser::<u32>::new().range(2..=32))]
    pub lod_window: Option<u32>,
    /// How far around the camera the world simulates (water, fire, rules,
    /// physics), metres: level 0 stays loaded this far for the simulation
    /// only. Rounded up to whole 4 m chunks; at most the window's reach
    /// plus 128 m; 0 or the window's reach (56 m at the default window)
    /// loads nothing extra. Default: the preset's (96).
    #[arg(long)]
    pub sim_distance: Option<u32>,
    /// The brick pool's size in bricks (default: what the view and
    /// simulation distances hold at worst, 2.44M at six levels).
    #[arg(long)]
    pub brick_capacity: Option<u32>,
    /// Render without a window and exit (see --frames, --screenshot, --bench).
    #[arg(long)]
    pub offscreen: bool,
    /// Frames to render in offscreen mode.
    #[arg(long, default_value_t = 32)]
    pub frames: u32,
    /// Offscreen size, WIDTHxHEIGHT (also the initial window size).
    #[arg(long, default_value = "1280x720", value_parser = parse_size)]
    pub size: UVec2,
    /// Camera "x,y,z,yaw,pitch" (metres, degrees). Default: above the
    /// spawn (`--spawn`), looking slightly down.
    #[arg(long, value_parser = parse_camera, allow_hyphen_values = true)]
    pub camera: Option<CameraArg>,
    /// Where a session without `--camera` starts: `random` (the seed's
    /// spawn point: a seeded random start within 3 km and a safe
    /// landing with the eye under the pack's clouds), `origin`, or `X,Z`
    /// metres (a safe landing near it).
    #[arg(long, default_value = "random", value_parser = parse_spawn, allow_hyphen_values = true)]
    pub spawn: SpawnArg,
    /// Horizontal field of view in degrees, 10 to 170. Default: the
    /// content pack's look.toml (90).
    #[arg(long, value_parser = parse_fov)]
    pub fov: Option<f32>,
    /// Debug view: none, normals, depth, iterations, level, material,
    /// albedo, direct, indirect, direct_raw, indirect_raw, history, motion,
    /// variance, pages, ao.
    #[arg(long, default_value = "none", value_parser = parse_debug_view)]
    pub debug_view: DebugView,
    /// Iteration count shown as the hottest colour of the iterations view
    /// (at least 1).
    #[arg(long, default_value_t = 160.0, value_parser = parse_heatmap_max)]
    pub heatmap_max: f32,
    /// Write the last offscreen frame to this PNG.
    #[arg(long)]
    pub screenshot: Option<PathBuf>,
    /// Offscreen: also write these frames (0-based), next to --screenshot
    /// as NAME_fNNN.png: a comma list of frames and FIRST-LAST:STEP ranges,
    /// e.g. "10,20,40,80" or "20-78:2" (sequences, e.g. with --live-sim).
    #[arg(long, value_parser = parse_frame_list, default_value = "")]
    pub screenshot_frames: FrameList,
    /// Print per-pass GPU timings after the offscreen frames; in the
    /// interactive app, print a frame time and streaming summary at exit.
    #[arg(long)]
    pub bench: bool,
    /// With --bench: also write the results as JSON to this file.
    #[arg(long)]
    pub bench_json: Option<PathBuf>,
    /// Offscreen: measure every upscaler at its usual render scales against
    /// native TAA on a fixed set of scenes (GPU time; PSNR, SSIM and FLIP
    /// against a supersampled reference) and write the results to this JSON
    /// file, a Markdown table beside it and centre crops in
    /// `<stem>_crops/`.
    #[arg(long)]
    pub upscale_bench: Option<PathBuf>,
    /// With --upscale-bench: `key=value` options, comma separated:
    /// frames (64), warmup (32), reference (64), ss (2), scenes
    /// (`+`-joined names or `name@x,y,z,yaw,pitch`), upscalers
    /// (`+`-joined `--upscaler` names).
    #[arg(long, value_parser = crate::upscale_bench::parse_options)]
    pub upscale_bench_opts: Option<crate::upscale_bench::BenchOptions>,
    /// With --bench --offscreen: also write every measured frame's GPU
    /// times (total and per pass), CPU wall, CPU work before the GPU wait,
    /// streaming, session update, the simulation's and the water's tick
    /// times, water presentation and water upload bytes as CSV to this file
    /// (the water play-feel bench). Interactive (`--bench` with a window):
    /// every frame after the first second's interval, CPU stages, swapchain
    /// wait, last GPU total, chunks inserted and upload writes and KB (the
    /// frame-time tail), and the frame's own GPU total, the GPU gap before
    /// it and its passes over 0.5 ms.
    #[arg(long)]
    pub bench_frames: Option<PathBuf>,
    /// With --bench --offscreen: frames rendered before timing starts
    /// (default 8, at most half the frames); 0 measures from the first
    /// frame, e.g. a cold start's.
    #[arg(long)]
    pub bench_warmup: Option<u32>,
    /// With --bench in a window: walk the player forward from the camera's
    /// feet, turning this many degrees a second (the walk-feel bench;
    /// `--bench-frames` has the eye's path).
    #[arg(long, value_parser = parse_finite, allow_hyphen_values = true)]
    pub bench_walk: Option<f32>,
    /// With --bench in a window: once the view is in, drop this many 0.5 m
    /// stone boxes 15 m behind the starting camera, and again every 4 s (a
    /// heavy physics load for the walk-feel bench).
    #[arg(long)]
    pub bench_objects: Option<u32>,
    /// Move the camera every frame by this velocity "dx,dy,dz" in metres
    /// per second (world axes), e.g. "0,0,-50" to fly north at 50 m/s.
    #[arg(long, value_parser = parse_vec3, allow_hyphen_values = true)]
    pub fly: Option<Vec3>,
    /// Offscreen: fly (`--fly`) for the first N frames only, then hold
    /// the camera and the wind still, e.g. to measure how fast the
    /// light settles where the camera arrived.
    #[arg(long, requires = "fly")]
    pub fly_frames: Option<u32>,
    /// Offscreen: with `--fly-frames N`, fly back the same way for the
    /// next N frames, retracing the outbound positions, then hold (a
    /// return to exactly where the flight started, e.g. to check the
    /// light kept in RAM or the water after it left the reach).
    #[arg(long, requires = "fly_frames")]
    pub fly_back: bool,
    /// Offscreen: start the `--fly` flight after this many frames (hold
    /// still until then).
    #[arg(long, requires = "fly", default_value_t = 0)]
    pub fly_after: u32,
    /// Interactive: save an F12 screenshot (to screenshots/) after this
    /// many seconds; repeatable.
    #[arg(long, value_parser = parse_non_negative)]
    pub screenshot_at: Vec<f32>,
    /// Close the interactive app after this many seconds.
    #[arg(long, value_parser = parse_non_negative)]
    pub exit_after: Option<f32>,
    /// Carve a sphere at the camera's look point once the world has
    /// streamed in (offscreen: before rendering).
    #[arg(long)]
    pub carve: bool,
    /// Offscreen: carve from this camera "x,y,z,yaw,pitch" (the world is
    /// streamed in around it first), then stream and render at --camera:
    /// shows how a carve propagated to the coarser levels looks from afar.
    #[arg(long, value_parser = parse_camera, allow_hyphen_values = true)]
    pub carve_from: Option<CameraArg>,
    /// Offscreen: carve a --carve-radius sphere at the look point before
    /// rendering frame N (repeatable; light settling after an edit).
    #[arg(long)]
    pub carve_at: Vec<u32>,
    /// Radius in metres of the --carve sphere (0 to 64).
    #[arg(long, default_value_t = 3.0, value_parser = parse_edit_radius)]
    pub carve_radius: f32,
    /// Mixed chunks inserted per frame by the streamer.
    #[arg(long, default_value_t = 32)]
    pub max_inserts: usize,
    /// Chunk requests outstanding at once (generating or waiting).
    #[arg(long, default_value_t = 512)]
    pub in_flight: usize,
    /// Chunks generated at once on the work pool (0: every back tier
    /// thread, cores - 2; default: the preset's).
    #[arg(long)]
    pub stream_threads: Option<usize>,
    /// Offscreen: check the level transitions of the view with the CPU
    /// tracer and print per-level hit distances.
    #[arg(long)]
    pub lod_report: bool,
    /// Offscreen: trace the view with the CPU tracer and print the
    /// traversal cost (iterations per ray) by sky/surface, hit level and
    /// screen band.
    #[arg(long)]
    pub trace_report: bool,
    /// Interactive: stream the whole view in before opening the window (to
    /// benchmark rendering without streaming). Offscreen with --fly: stream
    /// the starting view in before flying.
    #[arg(long)]
    pub preload: bool,
    /// Seconds to wait for the world to stream in (offscreen, --preload).
    #[arg(long, default_value_t = 120.0, value_parser = parse_positive)]
    pub stream_timeout: f32,
    /// Internal resolution scale (0.25..=1, snapped to 1/4, 1/3, 1/2,
    /// 1/1.7, 2/3, 3/4 or 1; default: the preset's). `--render-scale` is
    /// the same option.
    #[arg(long, visible_alias = "render-scale", value_parser = parse_resolution_scale)]
    pub resolution_scale: Option<f32>,
    /// Lighting resolution as a fraction of the internal one per axis: 1
    /// or 0.5 (half-resolution lighting, upsampled along the G-buffer's
    /// edges; default: the preset's).
    #[arg(long, value_parser = parse_lighting_scale)]
    pub lighting_scale: Option<f32>,
    /// Strength of the final sharpen, 0 to 1 (default: the preset's,
    /// 0.25).
    #[arg(long, value_parser = parse_unit)]
    pub taau_sharpen: Option<f32>,
    /// The share of pixels lit: 1/4 (one of each 2x2 block), 1/2 (a fixed
    /// checker) or 1. Takes precedence over --lighting-scale.
    #[arg(long = "lighting", value_parser = parse_lighting)]
    pub lighting_share: Option<lithium_render::settings::LightingRes>,
    /// Offscreen: render the view with the beam pre-pass on and off and
    /// require identical primary hits (depth, normal, material, level) and
    /// identical final images; exits with an error otherwise.
    #[arg(long)]
    pub beam_check: bool,
    /// Time the lighting pass's bounce rays and the radiance cache's
    /// sample rays on their own (bench rows `bounce` and `cache_update`,
    /// inside `lighting` and `cache`); for profiling.
    #[arg(long)]
    pub split_timing: bool,
    /// World-trace backend of the lighting, fog and emissive passes:
    /// compute (default: the DDA, everywhere), rq (hardware ray queries
    /// where the GPU offers them, else compute) or auto (ray queries only
    /// where measured faster: NVIDIA under Vulkan; else compute).
    #[arg(long, value_parser = parse_trace_backend, default_value = "compute")]
    pub trace_backend: TraceBackendChoice,
    /// Ray-query backend: chunk acceleration structures rebuilt per frame
    /// at most while streaming (default 64).
    #[arg(long)]
    pub rq_build_budget: Option<u32>,
    /// Lighting flags; unset values keep the RenderSettings defaults.
    #[command(flatten)]
    pub lighting: LightingArgs,
    /// Multiplayer flags (`crate::net`).
    #[command(flatten)]
    pub net: crate::net::NetArgs,
    /// Offscreen: run the registered demo scene NAME (with its argument ARG) once
    /// the world has streamed in; repeatable. The engine's: glow, objects=N,
    /// stack=N, drop=D, flotsam=N; the game's: fire, glass, float.
    #[arg(long, value_name = "NAME[=ARG]")]
    pub demo: Vec<String>,
    /// Offscreen: seconds of physics `--demo objects=N`, `--demo stack=N`,
    /// `--demo flotsam=N` and `--demo-player` simulate before the frames (0 with
    /// `--live-sim` shows them falling or starting to walk).
    #[arg(long, default_value_t = crate::objects::DEMO_SECONDS, value_parser = parse_non_negative)]
    pub demo_seconds: f32,
    /// Offscreen: spawn the pack's player on the ground under the camera
    /// and drive it by a scripted input for --demo-seconds, then render
    /// from its eye; recorded with --record.
    #[arg(long, value_enum)]
    pub demo_player: Option<DemoPlayer>,
    /// Offscreen: after the edits and demos, run the session (physics,
    /// tick simulation, water) for this many seconds before the
    /// recording ends and the frames render, e.g. to record water
    /// flowing for `--record` / `--replay`.
    #[arg(long, value_parser = parse_finite)]
    pub simulate: Option<f32>,
    /// Offscreen: turn the camera by this many degrees per second
    /// (simulated 60 fps), e.g. to check reprojection for ghosting; with
    /// `--fly-after` and `--fly-frames` only during the flight's frames.
    #[arg(long, allow_hyphen_values = true, value_parser = parse_finite)]
    pub spin: Option<f32>,
    /// Offscreen: advance the world clock 1/60 s per rendered frame (fire
    /// spreads, embers burn out, objects move) instead of freezing the
    /// world while rendering, e.g. to watch the renderer follow changes.
    #[arg(long)]
    pub live_sim: bool,
    /// Offscreen: every N frames, log the light pages' state (pages,
    /// bricks waiting for room, builds, entries on screen still
    /// converging). A blocking readback each time: for convergence
    /// checks, not with `--bench`.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pub light_report: Option<u32>,
    /// Shader directory (default: crates/lithium-render/shaders, else embedded).
    #[arg(long)]
    pub shader_dir: Option<PathBuf>,
    /// Start with the F1 debug overlay shown (hidden by default: the
    /// hotbar and the top line are the everyday GUI).
    #[arg(long)]
    pub overlay: bool,
    /// Start playing at once instead of at the title screen (benches,
    /// flights, timed screenshots, --load, --record, --camera, --carve
    /// and --inventory skip it too).
    #[arg(long)]
    pub no_title: bool,
    /// A console command run at start, as typed in the console (`/` or
    /// T): "time set night", "/tp 0 80 0", "fill ~ ~ ~ ~4 ~2 ~4 stone".
    /// Repeatable, run in order once the view has streamed in (offscreen
    /// before rendering; a failing one stops the run). World changes go
    /// through the command path, so `--record` records them.
    #[arg(long = "command", value_name = "LINE")]
    pub commands: Vec<String>,
    /// The hotbar, top line, performance overlay and inventory.
    #[command(flatten)]
    pub gui: crate::hud::GuiArgs,
    /// Start with the A/B panel open (toggle with F3).
    #[arg(long)]
    pub ab_panel: bool,
    /// Start flying instead of walking (F switches;
    /// implied by --offscreen, --fly, --camera and --bench).
    #[arg(long)]
    pub flying: bool,
    /// Start with vsync on (toggle with F2).
    #[arg(long)]
    pub vsync: bool,
    /// Editing, saving and loading.
    #[command(flatten)]
    pub edit: crate::edits_cli::EditArgs,
    /// Machine settings file (default: settings.toml in the OS config
    /// directory, e.g. ~/.config/lithium on Linux).
    #[arg(long)]
    pub settings: Option<std::path::PathBuf>,
    /// Quality preset: low, medium, high or ultra (overrides the settings
    /// file and detection for this session; offscreen default: high).
    #[arg(long)]
    pub preset: Option<String>,
    /// Ignore the settings file (detect the preset, save nothing).
    #[arg(long)]
    pub no_settings: bool,
    /// Scripted break-tool events and their bench.
    #[command(flatten)]
    pub destroy: crate::destroy_cli::DestroyArgs,
    /// Content pack directory: pack.toml and materials.toml, optionally
    /// generator.toml, rules.toml, tools.toml, sounds.toml, sway.toml,
    /// sky.toml and particles.toml (default:
    /// $LITHIUM_CONTENT_DIR, else the built-in pack's directory,
    /// crates/lithium-content/pack, else the copy built into the binary; a game binary
    /// names its own pack, `lithium_app::Game::content_dir`).
    #[arg(long)]
    pub content: Option<PathBuf>,
    /// A look.toml to use instead of the content pack's (the image
    /// defaults).
    #[arg(long)]
    pub look: Option<PathBuf>,
    /// Tick simulation flags (`--no-sim`, `--sim-tps`, `--sim-threads`).
    #[command(flatten)]
    pub sim: crate::sim::SimArgs,
    /// Wind flags (`--wind-dir`, `--wind-speed`, `--wind-gust`, ...).
    #[command(flatten)]
    pub wind: crate::wind::WindArgs,
    /// Sky and time flags (`--time-of-day`, `--day-length`, ...).
    #[command(flatten)]
    pub sky: crate::sky::SkyArgs,
    /// Sound flags (`--no-audio`, `--audio-render`, `--audio-report`, ...).
    #[command(flatten)]
    pub audio: crate::audio::AudioArgs,
    #[command(flatten)]
    pub water: crate::water::WaterArgs,
    #[command(flatten)]
    pub particles: crate::particles::ParticleArgs,
    /// Torch flags (`--place-torch`, `--held-torch`).
    #[command(flatten)]
    pub torch: crate::torch::TorchArgs,
    /// Held view flags (`--view-model`, `--view-model-item`,
    /// `--view-model-pose`).
    #[command(flatten)]
    pub view_model: crate::view_model::ViewModelArgs,
}

/// Lighting and denoiser flags; each overrides one [`RenderSettings`]
/// field when given.
#[derive(Debug, Clone, Args)]
pub struct LightingArgs {
    /// Fix the drawn sun instead of following the world's hour:
    /// "azimuth,elevation" in degrees, or a direction "x,y,z" (the moon
    /// stands opposite; the world's hour runs on).
    #[arg(long, value_parser = parse_sun, allow_hyphen_values = true)]
    pub sun: Option<Vec3>,
    /// Sun intensity (0 or more).
    #[arg(long, value_parser = parse_non_negative)]
    pub sun_intensity: Option<f32>,
    /// Sun angular radius in degrees (soft shadow size), 0 to 10.
    #[arg(long, value_parser = parse_sun_radius)]
    pub sun_radius: Option<f32>,
    /// Manual exposure multiplier before tone mapping (0 or more); turns
    /// auto exposure off.
    #[arg(long, value_parser = parse_non_negative)]
    pub exposure: Option<f32>,
    /// Turn auto exposure off (the manual exposure applies).
    #[arg(long)]
    pub no_auto_exposure: bool,
    /// Exposure compensation in EV, -16 to 16 (+1 doubles the brightness).
    #[arg(long, allow_hyphen_values = true, value_parser = parse_compensation)]
    pub exposure_compensation: Option<f32>,
    /// Auto exposure adaptation rate (1/s, 0 or more; 0 freezes it).
    #[arg(long, value_parser = parse_non_negative)]
    pub exposure_speed: Option<f32>,
    /// How much of a brightness difference auto exposure corrects, 0 to 1.
    #[arg(long, value_parser = parse_unit)]
    pub auto_exposure_strength: Option<f32>,
    /// Disable one-bounce GI (unoccluded sky ambient instead).
    #[arg(long)]
    pub no_gi: bool,
    /// Disable the light pages (every pixel traces its sky and emitter
    /// light live instead of reading the voxel face's bake; for
    /// comparisons).
    #[arg(long)]
    pub no_light_pages: bool,
    /// While lighting runs at half resolution, trace the sun at the full
    /// internal resolution so shadows stay crisp: on or off (default).
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub full_res_direct: Option<bool>,
    /// God rays: light shafts in the fog from the sun and from emitters:
    /// on (default) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub god_rays: Option<bool>,
    /// Torch flicker: the waver of flickering lights' brightness: on
    /// (default) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub torch_flicker: Option<bool>,
    /// Metres within which pixels on or shadowed by swaying foliage trace
    /// their emitter light live (default 16).
    #[arg(long, value_parser = parse_non_negative)]
    pub sway_shadow_near: Option<f32>,
    /// The light pages' pool in MB (0: automatic, 1 GiB or half of
    /// the GPU's largest storage binding).
    #[arg(long)]
    pub light_pool_mb: Option<u32>,
    /// Most light pages built a frame, 1 to 4096 (default 1024).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=4096))]
    pub light_builds: Option<u32>,
    /// Most samples a converging light page entry takes a frame while the
    /// refresh budget has room, 1 to 8 (default 8; 1: one a frame).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=8))]
    pub light_batch: Option<u32>,
    /// Samples at which a light page entry's light freezes, 8 to 255
    /// (default 255).
    #[arg(long, value_parser = clap::value_parser!(u32).range(8..=255))]
    pub light_samples: Option<u32>,
    /// MB of RAM for baked light that left the window, put back when it
    /// returns (default 2048; 0: off).
    #[arg(long)]
    pub light_park_mb: Option<u32>,
    /// Stepped light, a look: the light on surfaces shown on N brightness
    /// steps, 0 to 64 (default 0: off).
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=64))]
    pub light_levels: Option<u32>,
    /// Diffuse bounce (GI) rays per traced pixel per frame, 1 to 16.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=16))]
    pub gi_rays: Option<u32>,
    /// Temporal anti-aliasing (sub-pixel jitter, clipped history): on
    /// (default) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub taa: Option<bool>,
    /// The upscaler after the exposure (runs while TAA is on): taau (the
    /// engine's TAA, default), fsr1, fsr3, dlss, dlss-rr or metalfx. One
    /// that cannot run here (DLSS without the `dlss` build or an NVIDIA
    /// GPU, MetalFX off macOS) falls back to taau with a warning.
    #[arg(long, value_parser = parse_upscaler)]
    pub upscaler: Option<lithium_render::upscale::Upscaler>,
    /// GGX specular on glossy materials (roughness below 0.5): on
    /// (default) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub specular: Option<bool>,
    /// Froxel volumetric fog and god rays: on (default) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub fog: Option<bool>,
    /// Caustics (the sunlight a rippled water surface focuses on the bed
    /// under it): on (default, `look.toml` `[water]`) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub caustics: Option<bool>,
    /// The LOD hand-over blend (the A/B panel's "LOD hand-over blend"):
    /// primary rays hand each level over somewhere in a band inside its
    /// trace distance, so the TAA blends a fine and a coarse level into a
    /// ramp; on (default) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub lod_blend: Option<bool>,
    /// Short-range ambient occlusion (contact darkness multiplied into
    /// the indirect light): on (default) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub ao: Option<bool>,
    /// Bloom (a wide glow around bright light): on (default) or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub bloom: Option<bool>,
    /// Fire's flames, sparks and smoke over burning voxels: on (default)
    /// or off.
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub flames: Option<bool>,
    /// The indirect light's own colour, 0 to 1 (1: as traced; lower moves
    /// it towards the sun's hue, so open shade keeps the albedo's hue).
    /// Default: the content pack's.
    #[arg(long, value_parser = parse_shadow_tint)]
    pub shadow_tint: Option<f32>,
    /// Fog extinction per metre at and below --fog-height (0 or more;
    /// default 0.003; 0 turns the fog off).
    #[arg(long, value_parser = parse_non_negative)]
    pub fog_density: Option<f32>,
    /// Absolute height in metres below which the fog is densest (default 4).
    #[arg(long, allow_hyphen_values = true, value_parser = parse_finite)]
    pub fog_height: Option<f32>,
    /// Height in metres over which the fog thins by e above --fog-height
    /// (default 12).
    #[arg(long, value_parser = parse_non_negative)]
    pub fog_falloff: Option<f32>,
    /// Fog forward scattering (Henyey-Greenstein g), -0.95 to 0.95
    /// (default 0.6: bright shafts towards the sun).
    #[arg(long, allow_hyphen_values = true, value_parser = parse_anisotropy)]
    pub fog_anisotropy: Option<f32>,
    /// Emitters (torches, lava, crystals) light the fog: on or off.
    /// Default: the content pack's `[fog] emitters` (off).
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub fog_emitters: Option<bool>,
    /// The sky lights the fog only where a probe ray per froxel sees it
    /// (closed rooms and caves hold no sky haze): on or off. Default: the
    /// content pack's `[fog] sky_occlusion` (off).
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub fog_sky_occlusion: Option<bool>,
    /// ReSTIR DI for emissive voxels: on (default) or off (emitters light
    /// their surroundings only through bounce rays).
    #[arg(long, value_parser = crate::wind::parse_on_off)]
    pub emissive_di: Option<bool>,
    /// Pixels sharing one GI bounce sample per frame: 1 (default), 2 or 4.
    #[arg(long, value_parser = parse_gi_interleave)]
    pub gi_interleave: Option<u32>,
    /// Longest GI bounce ray in metres (at least 0.1).
    #[arg(long, value_parser = parse_gi_distance)]
    pub gi_distance: Option<f32>,
    /// Disable temporal accumulation and the à-trous filter (raw
    /// one-sample lighting).
    #[arg(long)]
    pub no_denoise: bool,
    /// Lower bound of the temporal blend factor, 0.001 to 1 (default
    /// 0.05; 1 / it is the frames a converged pixel averages).
    #[arg(long, value_parser = parse_alpha)]
    pub temporal_alpha_min: Option<f32>,
    /// À-trous filter iterations (0..=4).
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=MAX_ATROUS_ITERATIONS as i64))]
    pub atrous: Option<u32>,
    /// Per-voxel colour variation amount (1 = +-8 %, 0 or more).
    #[arg(long, value_parser = parse_non_negative)]
    pub color_variation: Option<f32>,
    /// Foliage edge stopping in the à-trous filter (smoother moving
    /// grass, flatter contact shading).
    #[arg(long)]
    pub foliage_filter: bool,
    /// Aerial perspective distance scale (0 turns the haze on surfaces
    /// off, 1 is physical; default 16).
    #[arg(long, value_parser = parse_non_negative)]
    pub aerial_scale: Option<f32>,
    /// Aerosol (Mie) density relative to Earth's clear day (0 or more):
    /// more haze, a whiter sky and a larger glow around the sun.
    #[arg(long, value_parser = parse_non_negative)]
    pub haze: Option<f32>,
    /// How much of the haze's colour (aerial perspective, ground fog,
    /// horizon) turns to the sun's hue, 0 to 1. Default: the content
    /// pack's. `--haze 0` turns it and the horizon blend off (the
    /// physical sky).
    #[arg(long, value_parser = parse_unit)]
    pub haze_tint: Option<f32>,
    /// Gain on the clear sky as seen, not as light (1: the physical
    /// sky). Default: the content pack's. `--haze 0` sets it to 1.
    #[arg(long, value_parser = parse_sky_view)]
    pub sky_view: Option<f32>,
}

impl LightingArgs {
    /// Apply the given flags to `s`. Values were range-checked when
    /// parsed; `FrameUniform::new` clamps again for the GPU.
    pub fn apply(&self, s: &mut RenderSettings) {
        s.gi &= !self.no_gi;
        s.light_pages &= !self.no_light_pages;
        s.denoise &= !self.no_denoise;
        s.foliage_filter |= self.foliage_filter;
        if let Some(d) = self.sun {
            s.sun_override = Some(d);
        }
        if let Some(v) = self.sun_intensity {
            s.sun_intensity = v;
        }
        if let Some(v) = self.sun_radius {
            s.sun_radius_deg = v;
        }
        if let Some(v) = self.exposure {
            s.exposure = v;
            s.auto_exposure = false;
        }
        s.auto_exposure &= !self.no_auto_exposure;
        if let Some(v) = self.exposure_compensation {
            s.exposure_compensation = v;
        }
        if let Some(v) = self.exposure_speed {
            s.exposure_speed = v;
        }
        if let Some(v) = self.auto_exposure_strength {
            s.auto_exposure_strength = v;
        }
        if let Some(v) = self.aerial_scale {
            s.atmosphere.aerial_distance_scale = v;
        }
        if let Some(v) = self.haze {
            s.atmosphere.set_haze(v);
            if v == 0.0 {
                s.haze_tint = 0.0;
                s.horizon_blend = 0.0;
                s.sky_view = 1.0;
            }
        }
        if let Some(v) = self.haze_tint {
            s.haze_tint = v;
        }
        if let Some(v) = self.sky_view {
            s.sky_view = v;
        }
        if let Some(v) = self.gi_rays {
            s.gi_rays = v;
        }
        if let Some(v) = self.full_res_direct {
            s.full_res_direct = v;
        }
        if let Some(v) = self.god_rays {
            s.god_rays = v;
        }
        if let Some(v) = self.torch_flicker {
            s.torch_flicker = v;
        }
        if let Some(v) = self.sway_shadow_near {
            s.sway_shadow_near = v;
        }
        if let Some(v) = self.light_pool_mb {
            s.light_pool_mb = v;
        }
        if let Some(v) = self.light_builds {
            s.light_page_builds = v;
        }
        if let Some(v) = self.light_batch {
            s.light_batch = v;
        }
        if let Some(v) = self.light_samples {
            s.light_samples = v;
        }
        if let Some(v) = self.light_park_mb {
            s.light_park_mb = v;
        }
        if let Some(v) = self.light_levels {
            s.light_levels = v;
        }
        if let Some(v) = self.gi_interleave {
            s.gi_interleave = v;
        }
        if let Some(v) = self.emissive_di {
            s.emissive_di = v;
        }
        if let Some(v) = self.fog {
            s.fog = v;
        }
        if let Some(v) = self.specular {
            s.specular = v;
        }
        if let Some(v) = self.caustics {
            s.caustics = v;
        }
        if let Some(v) = self.lod_blend {
            s.lod_blend = v;
        }
        if let Some(v) = self.ao {
            s.ao = v;
        }
        if let Some(v) = self.bloom {
            s.bloom = v;
        }
        if let Some(v) = self.flames {
            s.flames = v;
        }
        if let Some(v) = self.shadow_tint {
            s.shadow_tint = v;
        }
        if let Some(v) = self.taa {
            s.taa = v;
        }
        if let Some(v) = self.upscaler {
            s.upscaler = v;
        }
        if let Some(v) = self.fog_density {
            s.fog_settings.density = v;
        }
        if let Some(v) = self.fog_height {
            s.fog_settings.base_height = v;
        }
        if let Some(v) = self.fog_falloff {
            s.fog_settings.falloff = v;
        }
        if let Some(v) = self.fog_anisotropy {
            s.fog_settings.anisotropy = v;
        }
        if let Some(v) = self.fog_emitters {
            s.fog_settings.emitters = v;
        }
        if let Some(v) = self.fog_sky_occlusion {
            s.fog_settings.sky_occlusion = v;
        }
        if let Some(v) = self.gi_distance {
            s.gi_distance = v;
        }
        if let Some(v) = self.atrous {
            s.atrous_iterations = v;
        }
        if let Some(v) = self.temporal_alpha_min {
            s.temporal_alpha_min = v;
        }
        if let Some(v) = self.color_variation {
            s.color_variation = v;
        }
    }
}

fn parse_anisotropy(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (-0.95..=0.95).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside -0.95..=0.95"))
    }
}

fn parse_alpha(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (0.001..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside 0.001..=1"))
    }
}

fn parse_compensation(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (-16.0..=16.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside -16..=16 EV"))
    }
}

fn parse_unit(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (0.0..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside 0..=1"))
    }
}

fn parse_trace_backend(s: &str) -> Result<TraceBackendChoice, String> {
    match s {
        "compute" => Ok(TraceBackendChoice::Compute),
        "rq" => Ok(TraceBackendChoice::RayQuery),
        "auto" => Ok(TraceBackendChoice::Auto),
        _ => Err(format!("{s:?} is not one of compute, rq, auto")),
    }
}

/// `--screenshot-frames`: sorted frame numbers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameList(Vec<u32>);

impl FrameList {
    /// Whether frame `i` is listed.
    pub fn contains(&self, i: &u32) -> bool {
        self.0.binary_search(i).is_ok()
    }
}

fn parse_frame_list(s: &str) -> Result<FrameList, String> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let num = |t: &str| {
            t.trim()
                .parse::<u32>()
                .map_err(|_| format!("{t:?} is not a frame number"))
        };
        match part.split_once('-') {
            None => out.push(num(part)?),
            Some((a, rest)) => {
                let (b, step) = rest.split_once(':').unwrap_or((rest, "1"));
                let (a, b, step) = (num(a)?, num(b)?, num(step)?.max(1));
                if b < a || (b - a) / step > 100_000 {
                    return Err(format!("{part:?} is not a range FIRST-LAST:STEP"));
                }
                out.extend((a..=b).step_by(step as usize));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(FrameList(out))
}

/// A finite `f32`: clap's own `f32` parser accepts "nan" and "inf", which
/// would corrupt frame uniforms.
pub(crate) fn parse_finite(s: &str) -> Result<f32, String> {
    let v: f32 = s.trim().parse().map_err(|e| format!("{s:?}: {e}"))?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(format!("{s:?} is not a finite number"))
    }
}

/// A finite `f32` in `lo..=hi`.
fn parse_in(s: &str, lo: f32, hi: f32) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (lo..=hi).contains(&v) {
        Ok(v)
    } else if hi == f32::MAX {
        Err(format!("{v} is below the minimum {lo}"))
    } else {
        Err(format!("{v} is outside {lo}..={hi}"))
    }
}

fn parse_non_negative(s: &str) -> Result<f32, String> {
    parse_in(s, 0.0, f32::MAX)
}

fn parse_positive(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if v > 0.0 {
        Ok(v)
    } else {
        Err(format!("{v} must be above 0"))
    }
}

fn parse_heatmap_max(s: &str) -> Result<f32, String> {
    parse_in(s, 1.0, f32::MAX)
}

fn parse_sky_view(s: &str) -> Result<f32, String> {
    parse_in(s, 0.0, 64.0)
}

fn parse_sun_radius(s: &str) -> Result<f32, String> {
    parse_in(s, 0.0, 10.0)
}

fn parse_shadow_tint(s: &str) -> Result<f32, String> {
    parse_in(s, 0.0, 1.0)
}

fn parse_fov(s: &str) -> Result<f32, String> {
    parse_in(s, 10.0, 170.0)
}

fn parse_resolution_scale(s: &str) -> Result<f32, String> {
    parse_in(s, 0.25, 1.0)
}

fn parse_upscaler(s: &str) -> Result<lithium_render::upscale::Upscaler, String> {
    lithium_render::upscale::Upscaler::parse(s)
        .ok_or_else(|| format!("{s}: expected taau, fsr1, fsr3, dlss, dlss-rr or metalfx"))
}

fn parse_lighting(s: &str) -> Result<lithium_render::settings::LightingRes, String> {
    lithium_render::settings::LightingRes::from_name(s)
        .ok_or_else(|| format!("{s}: expected 1/4, 1/2 or 1"))
}

fn parse_lighting_scale(s: &str) -> Result<f32, String> {
    match s {
        "1" | "1.0" => Ok(1.0),
        "0.5" => Ok(0.5),
        _ => Err(format!("lighting scale must be 1 or 0.5, not {s}")),
    }
}

fn parse_gi_distance(s: &str) -> Result<f32, String> {
    parse_in(s, 0.1, f32::MAX)
}

/// An edit or carve radius in metres, as `--edits` accepts: (0, 64].
fn parse_edit_radius(s: &str) -> Result<f32, String> {
    let v = parse_positive(s)?;
    if v <= 64.0 {
        Ok(v)
    } else {
        Err(format!("{v} is above 64 m"))
    }
}

fn parse_gi_interleave(s: &str) -> Result<u32, String> {
    match s.trim().parse::<u32>() {
        Ok(n) if gi_interleave(n) == n => Ok(n),
        _ => Err(format!("{s:?}: expected 1, 2 or 4")),
    }
}
fn parse_size(s: &str) -> Result<UVec2, String> {
    let (w, h) = s.split_once(['x', 'X']).ok_or("expected WIDTHxHEIGHT")?;
    let w: u32 = w.trim().parse().map_err(|e| format!("width: {e}"))?;
    let h: u32 = h.trim().parse().map_err(|e| format!("height: {e}"))?;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return Err("size must be 1..=16384 per axis".into());
    }
    Ok(UVec2::new(w, h))
}

fn parse_floats(s: &str, n: usize) -> Result<Vec<f64>, String> {
    let v: Result<Vec<f64>, _> = s.split(',').map(|p| p.trim().parse::<f64>()).collect();
    let v = v.map_err(|e| e.to_string())?;
    if v.len() != n || v.iter().any(|x| !x.is_finite()) {
        return Err(format!("expected {n} comma-separated numbers"));
    }
    Ok(v)
}

/// `--spawn`: where a session without a camera starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpawnArg {
    /// The seed's spawn point (`GeneratorPipeline::spawn_point`).
    Random,
    /// The origin, as it is.
    Origin,
    /// A safe landing near `X,Z` metres.
    At(f32, f32),
}

fn parse_spawn(s: &str) -> Result<SpawnArg, String> {
    match s {
        "random" => Ok(SpawnArg::Random),
        "origin" => Ok(SpawnArg::Origin),
        _ => {
            let v = parse_floats(s, 2)?;
            Ok(SpawnArg::At(v[0] as f32, v[1] as f32))
        }
    }
}

pub(crate) fn parse_camera(s: &str) -> Result<CameraArg, String> {
    let v = parse_floats(s, 5)?;
    let limit = lithium_core::consts::WORLD_LIMIT_M;
    if v[..3].iter().any(|c| c.abs() > limit) {
        return Err(format!(
            "the position lies past the world's edge (±{limit} m on every axis)"
        ));
    }
    Ok(CameraArg {
        position: DVec3::new(v[0], v[1], v[2]),
        yaw_deg: v[3] as f32,
        pitch_deg: v[4] as f32,
    })
}

fn parse_vec3(s: &str) -> Result<Vec3, String> {
    let v = parse_floats(s, 3)?;
    Ok(Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32))
}

/// `--sun`: "azimuth,elevation" in degrees (azimuth from +x towards +z)
/// or a direction "x,y,z" (kept as given; it is normalised for the GPU).
fn parse_sun(s: &str) -> Result<Vec3, String> {
    match s.split(',').count() {
        2 => {
            let v = parse_floats(s, 2)?;
            let (az, el) = ((v[0] as f32).to_radians(), (v[1] as f32).to_radians());
            let (se, ce) = el.sin_cos();
            Ok(Vec3::new(ce * az.cos(), se, ce * az.sin()))
        }
        3 => {
            let d = parse_vec3(s)?;
            if d.length_squared() > 0.0 {
                Ok(d)
            } else {
                Err("the sun direction must not be zero".into())
            }
        }
        _ => Err("expected azimuth,elevation or x,y,z".into()),
    }
}

fn parse_debug_view(s: &str) -> Result<DebugView, String> {
    DebugView::from_name(s).ok_or_else(|| {
        let names: Vec<&str> = DebugView::ALL.iter().map(|v| v.name()).collect();
        format!("unknown debug view {s:?}; one of {}", names.join(", "))
    })
}

/// What `--demo-player` scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum DemoPlayer {
    /// Stand where spawned.
    Stand,
    /// Walk forward, turn, jump, walk on.
    Walk,
    /// Fly forward and up, then turn.
    Fly,
    /// Fall from the camera, open the wings, boost and bank left (A/D
    /// bank steering).
    Glide,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_lists_parse() {
        let l = parse_frame_list("80, 10,20-26:2,40").unwrap();
        assert_eq!(l, FrameList(vec![10, 20, 22, 24, 26, 40, 80]));
        assert!(l.contains(&24) && !l.contains(&25));
        assert_eq!(parse_frame_list("").unwrap(), FrameList::default());
        for bad in ["x", "5-3", "1-2:y"] {
            assert!(parse_frame_list(bad).is_err(), "{bad}");
        }
    }

    /// An interactive session without `--seed` draws a random seed (the
    /// reference seed otherwise); `--seed` and `--load` keep theirs.
    #[test]
    fn session_seeds() {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            render: RenderArgs,
        }
        use clap::Parser as _;
        let parse = |v: &[&str]| {
            Cli::parse_from(std::iter::once("lithium").chain(v.iter().copied())).render
        };
        let plain = parse(&[]);
        assert_eq!(plain.world_seed(), lithium_gen::REFERENCE_SEED);
        let (a, ra) = plain.with_session_seed();
        let (b, rb) = plain.with_session_seed();
        assert!(ra && rb);
        assert_ne!(a.world_seed(), b.world_seed(), "random per session");
        let (c, rc) = parse(&["--seed", "42"]).with_session_seed();
        assert!(!rc);
        assert_eq!(c.world_seed(), 42);
        let (d, rd) = parse(&["--bench"]).with_session_seed();
        assert!(!rd, "a bench measures the reference world");
        assert_eq!(d.world_seed(), lithium_gen::REFERENCE_SEED);
    }

    #[test]
    fn parsers() {
        assert_eq!(parse_size("1920x1080").unwrap(), UVec2::new(1920, 1080));
        assert!(parse_size("0x5").is_err());
        let c = parse_camera("1,-2.5,3,90,-10").unwrap();
        assert_eq!(c.position, DVec3::new(1.0, -2.5, 3.0));
        assert_eq!((c.yaw_deg, c.pitch_deg), (90.0, -10.0));
        assert!(parse_camera("1,2,3").is_err());
        assert_eq!(parse_vec3("0,-1,50").unwrap(), Vec3::new(0.0, -1.0, 50.0));
        assert_eq!(
            parse_debug_view("Iterations").unwrap(),
            DebugView::Iterations
        );
        assert!(parse_debug_view("nope").is_err());
    }

    #[derive(clap::Parser)]
    struct Cli {
        #[command(flatten)]
        args: RenderArgs,
    }

    fn parse(flags: &[&str]) -> Result<RenderArgs, clap::Error> {
        use clap::Parser as _;
        Cli::try_parse_from(std::iter::once("lithium").chain(flags.iter().copied())).map(|c| c.args)
    }

    #[test]
    fn non_finite_and_out_of_range_flags_are_refused() {
        // Every float flag rejects NaN and infinity at parse time, and the
        // documented ranges hold.
        for flag in [
            "--sun-radius",
            "--resolution-scale",
            "--exposure",
            "--sun-intensity",
            "--time-of-day",
            "--gi-distance",
            "--color-variation",
            "--heatmap-max",
            "--carve-radius",
            "--stream-timeout",
            "--exit-after",
            "--screenshot-at",
            "--spin",
            "--exposure-compensation",
            "--exposure-speed",
            "--auto-exposure-strength",
        ] {
            for bad in ["nan", "inf", "-inf", "NaN"] {
                assert!(parse(&[flag, bad]).is_err(), "{flag} {bad}");
            }
        }
        for (flag, bad) in [
            ("--sun-radius", "11"),
            ("--resolution-scale", "0.1"),
            ("--resolution-scale", "2"),
            ("--exposure", "-1"),
            ("--gi-rays", "0"),
            ("--gi-rays", "17"),
            ("--gi-interleave", "3"),
            ("--atrous", "5"),
            ("--gi-distance", "0.05"),
            ("--carve-radius", "0"),
            ("--stream-timeout", "0"),
            ("--exposure-compensation", "17"),
            ("--exposure-speed", "-1"),
            ("--auto-exposure-strength", "1.5"),
        ] {
            assert!(parse(&[flag, bad]).is_err(), "{flag} {bad}");
        }
        let a = parse(&[
            "--gi-rays",
            "16",
            "--exposure",
            "12",
            "--sun",
            "-30,-20",
            "--gi-interleave",
            "4",
        ])
        .unwrap();
        let mut s = RenderSettings::default();
        a.lighting.apply(&mut s);
        assert_eq!((s.gi_rays, s.exposure, s.gi_interleave), (16, 12.0, 4));
        assert!(parse(&["--sun", "nan,10"]).is_err());
        assert!(s.sun_override.is_some_and(|d| d.y < 0.0));
        // The pre-20b default sun, exactly as given (old frames reproduce
        // with --clouds off --sun 0.45,0.6,0.35).
        let mut s = RenderSettings::default();
        parse(&["--sun", "0.45,0.6,0.35"])
            .unwrap()
            .lighting
            .apply(&mut s);
        assert_eq!(s.sun_override, Some(Vec3::new(0.45, 0.6, 0.35)));
        assert!(parse(&["--sun", "0,0,0"]).is_err() && parse(&["--sun", "1"]).is_err());
        let a = parse(&["--time-of-day", "-1", "--day-length", "600"]).unwrap();
        assert_eq!(
            (a.sky.time_of_day, a.sky.day_length),
            (Some(-1.0), Some(600))
        );
    }

    #[test]
    fn exposure_flags() {
        let mut s = RenderSettings::default();
        assert!(s.auto_exposure && !s.foliage_filter);
        let a = parse(&[
            "--exposure-compensation",
            "-1.5",
            "--auto-exposure-strength",
            "0.25",
            "--foliage-filter",
        ])
        .unwrap();
        a.lighting.apply(&mut s);
        assert_eq!(
            (s.exposure_compensation, s.auto_exposure_strength),
            (-1.5, 0.25)
        );
        assert!(s.auto_exposure && s.foliage_filter);
        // A manual exposure turns auto exposure off.
        parse(&["--exposure", "2"]).unwrap().lighting.apply(&mut s);
        assert!(!s.auto_exposure && s.exposure == 2.0);
        let mut s = RenderSettings::default();
        parse(&["--no-auto-exposure"])
            .unwrap()
            .lighting
            .apply(&mut s);
        assert!(!s.auto_exposure);
        parse(&["--haze", "3", "--aerial-scale", "0"])
            .unwrap()
            .lighting
            .apply(&mut s);
        assert!((s.atmosphere.haze() - 3.0).abs() < 1e-5);
        assert_eq!(s.atmosphere.aerial_distance_scale, 0.0);
        assert!(parse(&["--haze", "-1"]).is_err());
    }

    #[test]
    fn light_pages_flag() {
        let mut s = RenderSettings::default();
        assert!(s.light_pages);
        parse(&["--no-light-pages"]).unwrap().lighting.apply(&mut s);
        assert!(!s.light_pages);
        assert!(parse(&["--live-sim"]).unwrap().live_sim);
    }
}
