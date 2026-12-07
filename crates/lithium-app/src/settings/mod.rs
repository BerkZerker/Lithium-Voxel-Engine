//! Per-machine settings and quality presets (`docs/systems/settings.md`).
//!
//! A [`MachineSettings`] is everything a machine may choose for itself:
//! what it draws ([`ViewSettings`], [`RenderQuality`]) and how much it
//! keeps resident ([`StreamingSettings`]). It never changes what the world
//! does: simulation reach, tick budgets and rule parameters are world or
//! session settings, and `lithium-core`, `lithium-gen` and `lithium-sim`
//! never read this module (it lives in the app crate for that reason).
//!
//! Where the values come from, in order:
//! 1. a preset of the [`PresetTable`] (`--preset NAME`, else the one
//!    stored in the settings file, else [`detect_preset`] for the GPU);
//! 2. the settings file, which stores a whole `MachineSettings`
//!    ([`mod@file`]; `--settings PATH`, `--no-settings`);
//! 3. command line flags that belong to a preset (`CliOverrides`),
//!    applied on top without being saved;
//! 4. while the app runs, the overlay's settings panel and the first-run
//!    calibration ([`calibrate`]), which save the file.
//!
//! `--offscreen` and `--bench` never read the file or calibrate: they use
//! the [`DEFAULT_PRESET`] (or `--preset`) plus flags, so screenshots and
//! benchmarks are reproducible on any machine.
//!
//! Adding a knob: a field in the struct it belongs to with
//! a `#[serde(default)]` value, its value in every built-in preset
//! ([`PresetTable::builtin`]), the mapping in
//! [`MachineSettings::apply_render`] and [`MachineSettings::capture_render`]
//! (or the world / streamer config), and a CLI override if the knob had a
//! flag. See `docs/systems/extending.md`, "Machine settings".

use lithium_core::consts::MAX_LEVELS;
use lithium_core::{DEFAULT_WINDOW, LevelConfig, WorldConfig};
use lithium_render::RenderSettings;
use lithium_stream::StreamerConfig;
use serde::{Deserialize, Serialize};

pub mod calibrate;
pub mod file;
pub(crate) mod prefs;
pub mod presets;
mod startup;
pub mod upscaler;

pub use calibrate::{CALIBRATION_FRAMES, Calibration, Calibrator};
pub use file::{SettingsFile, default_settings_path};
pub use presets::{AdapterFacts, DEFAULT_PRESET, PresetId, PresetTable};
pub use startup::LiveSettings;
pub use upscaler::UpscalerChoice;

/// The preset [`PresetTable::builtin`] would pick for `adapter` (see
/// [`PresetTable::detect`]).
pub fn detect_preset(adapter: &wgpu::AdapterInfo, limits: &wgpu::Limits) -> PresetId {
    PresetTable::builtin().detect(&AdapterFacts::of(adapter, limits))
}

use lithium_render::wgpu;

/// One clipmap level as a machine draws it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LevelView {
    /// Metres where rays hand over to the next level; `None` traces to
    /// infinity.
    pub max_trace_distance: Option<f32>,
}

/// What a machine draws: the clipmap levels (view distance and detail)
/// and how far each level reaches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    /// Window side in chunks of every level's cube (at most 32: the chunk
    /// walk's limit; [`DEFAULT_WINDOW`]).
    pub window: u32,
    /// Levels from finest to coarsest (1..=`MAX_LEVELS`).
    pub levels: Vec<LevelView>,
    /// Scales every level's trace distance at draw time
    /// (`RenderSettings::lod_bias`).
    pub lod_bias: f32,
    /// How far the world simulates around the camera, metres
    /// ([`lithium_core::config::DEFAULT_SIM_REACH_M`]): level 0's window is
    /// widened past its traced cube by the simulation margin that reaches
    /// it ([`lithium_core::config::sim_margin_for`]), loaded for the
    /// simulation only. Not drawn, but it changes what the world does (how
    /// far water moves), so a recording keeps it.
    pub sim_distance_m: u32,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self::with_level_count(6)
    }
}

impl ViewSettings {
    /// `n` default windows, each with its inscribed trace distance and
    /// the last one tracing to infinity ([`LevelConfig::cubes`]).
    pub fn with_level_count(n: usize) -> Self {
        Self::with_levels(n, DEFAULT_WINDOW)
    }

    /// `n` cubes of side `window`, each with its inscribed trace distance
    /// and the last one tracing to infinity ([`LevelConfig::cubes`]).
    pub fn with_levels(n: usize, window: u32) -> Self {
        let levels = LevelConfig::cubes(n, window)
            .iter()
            .map(|l| LevelView {
                max_trace_distance: l
                    .max_trace_distance
                    .is_finite()
                    .then_some(l.max_trace_distance),
            })
            .collect();
        Self {
            window,
            levels,
            lod_bias: 1.0,
            sim_distance_m: lithium_core::config::DEFAULT_SIM_REACH_M,
        }
    }
}

/// How a machine shades: per-machine rendering quality knobs. Each maps to a
/// [`RenderSettings`] field of the same meaning.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderQuality {
    /// Internal resolution as a fraction of the output (0.25..=1).
    pub resolution_scale: f32,
    /// Lighting resolution as a fraction of the internal one per axis: 1 or
    /// 0.5 (half-resolution lighting).
    pub lighting_scale: f32,
    /// Sharpening of the upscaling TAA below resolution scale 1 (0..=1).
    pub taau_sharpen: f32,
    /// One-bounce diffuse GI on.
    pub gi: bool,
    /// Bounce rays per traced pixel per frame (1..=16).
    pub gi_rays: u32,
    /// Pixels sharing one bounce sample per frame: 1, 2 or 4.
    pub gi_interleave: u32,
    /// Longest bounce ray in metres.
    pub gi_distance: f32,
    /// The light pages (the static light baked per voxel face).
    pub light_pages: bool,
    /// Temporal accumulation and à-trous filtering on.
    pub denoise: bool,
    /// À-trous iterations (0..=4).
    pub atrous_iterations: u32,
    /// Sun angular radius in degrees (soft shadow size).
    pub sun_radius_deg: f32,
    /// While lighting runs at half resolution, trace the sun at the
    /// internal resolution after all (crisper shadows; higher-end GPUs).
    pub full_res_direct: bool,
    /// Light shafts in the fog from the sun and from emitters.
    pub god_rays: bool,
    /// The lighting checker (half the pixels lit; see
    /// `RenderSettings::lighting_checker`).
    pub lighting_checker: bool,
    /// Levels still water's ocean is drawn at (1..=5,
    /// `RenderSettings::wave_levels`).
    pub wave_levels: u32,
}

impl Default for RenderQuality {
    fn default() -> Self {
        Self::capture(&RenderSettings::default())
    }
}

impl RenderQuality {
    /// The quality knobs of `s`.
    pub fn capture(s: &RenderSettings) -> Self {
        Self {
            resolution_scale: s.resolution_scale,
            lighting_scale: s.lighting_scale,
            taau_sharpen: s.taau_sharpen,
            gi: s.gi,
            gi_rays: s.gi_rays,
            gi_interleave: s.gi_interleave,
            gi_distance: s.gi_distance,
            light_pages: s.light_pages,
            denoise: s.denoise,
            atrous_iterations: s.atrous_iterations,
            sun_radius_deg: s.sun_radius_deg,
            full_res_direct: s.full_res_direct,
            god_rays: s.god_rays,
            lighting_checker: s.lighting_checker,
            wave_levels: s.wave_levels,
        }
    }

    /// Write the knobs into `s`.
    pub fn apply(&self, s: &mut RenderSettings) {
        s.resolution_scale = lithium_render::settings::resolution_scale(self.resolution_scale);
        s.lighting_scale = lithium_render::settings::lighting_scale(self.lighting_scale);
        s.taau_sharpen = self.taau_sharpen.clamp(0.0, 1.0);
        s.gi = self.gi;
        s.gi_rays = self.gi_rays.clamp(1, 16);
        s.gi_interleave = lithium_render::settings::gi_interleave(self.gi_interleave);
        s.gi_distance = self.gi_distance.max(0.1);
        s.light_pages = self.light_pages;
        s.denoise = self.denoise;
        s.atrous_iterations = self
            .atrous_iterations
            .min(lithium_render::settings::MAX_ATROUS_ITERATIONS);
        s.sun_radius_deg = self.sun_radius_deg.clamp(0.0, 10.0);
        s.full_res_direct = self.full_res_direct;
        s.god_rays = self.god_rays;
        s.lighting_checker = self.lighting_checker;
        s.wave_levels = self
            .wave_levels
            .clamp(1, lithium_render::water::WAVE_LEVELS);
    }
}

/// How much a machine keeps resident and how fast it fills it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamingSettings {
    /// GPU upload budget per frame in MiB (`GpuWorld::budget_bytes`).
    pub upload_budget_mib: u32,
    /// Main-thread milliseconds per frame the GPU upload may spend writing
    /// pool entries (`GpuWorld::budget_ms`; 0: no limit). The rest waits
    /// for the next frame, as with the byte budget.
    pub upload_budget_ms: f32,
    /// Chunks generated at once at most on the work pool (0: as many as
    /// its back tier has threads, the core count minus 2).
    pub worker_threads: u32,
    /// Brick pool size in bricks; `None` sizes it for the densest view of
    /// the windows (`WorldConfig::worst_brick_pool`). A game whose terrain
    /// is denser or sparser than the measured worst sets its own. Fixed
    /// while a world runs: Apply reloads the world at it.
    pub brick_pool_capacity: Option<u32>,
    /// Chunk pool capacity; `None` sizes it from the windows.
    pub chunk_pool_capacity: Option<u32>,
    /// Soft cap on edited chunks kept outside their window, in MiB.
    pub edited_store_cap_mib: u32,
}

impl Default for StreamingSettings {
    fn default() -> Self {
        let w = WorldConfig::default();
        Self {
            upload_budget_mib: (lithium_render::gpu_world::DEFAULT_UPLOAD_BUDGET >> 20) as u32,
            upload_budget_ms: lithium_render::gpu_world::DEFAULT_UPLOAD_BUDGET_MS,
            worker_threads: 0,
            brick_pool_capacity: None,
            chunk_pool_capacity: None,
            edited_store_cap_mib: w.edited_store_cap_bytes.map_or(0, |b| (b >> 20) as u32),
        }
    }
}

/// Everything a machine chooses for itself, plus the preset it started
/// from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineSettings {
    /// The preset these values started from (they may differ from it
    /// after overlay edits).
    pub preset: PresetId,
    /// Levels and view distance.
    pub view: ViewSettings,
    /// Shading quality.
    pub render: RenderQuality,
    /// Memory and streaming.
    pub streaming: StreamingSettings,
    /// Sound: volumes, voice budget, panning, acoustics rate.
    pub audio: lithium_audio::AudioSettings,
    /// The upscaler, or none (the settings menu; presets leave it as it
    /// is, [`LiveSettings::select_preset`]).
    pub upscaler: UpscalerChoice,
}

impl Default for MachineSettings {
    fn default() -> Self {
        PresetTable::builtin()
            .get(&PresetId::new(DEFAULT_PRESET))
            .map(|p| p.settings.clone())
            .expect("the built-in table holds the default preset")
    }
}

impl MachineSettings {
    /// The world config these settings ask for: their levels, simulation
    /// distance and chunk pool, everything else at the `WorldConfig`
    /// defaults (session fields are never taken from machine settings).
    /// The brick pool holds the densest view of the windows unless the
    /// settings give a size (ARCHITECTURE §6.3).
    pub fn world_config(&self) -> anyhow::Result<WorldConfig> {
        let n = self.view.levels.len();
        if !(1..=MAX_LEVELS).contains(&n) {
            anyhow::bail!("machine settings: {n} levels; 1..={MAX_LEVELS} are supported");
        }
        let reach = self.view.sim_distance_m as f32;
        let levels = self.level_configs();
        let margin = lithium_core::config::sim_margin_for(levels[0].dims, reach);
        let mut c = WorldConfig::from_levels(levels).with_sim_margin(margin);
        c.brick_pool_capacity = self
            .streaming
            .brick_pool_capacity
            .unwrap_or_else(|| c.worst_brick_pool());
        if let Some(chunks) = self.streaming.chunk_pool_capacity {
            c.chunk_pool_capacity = chunks.max(c.chunk_pool_capacity);
        }
        c.edited_store_cap_bytes = self.world_config_edited_cap();
        c.validate()?;
        Ok(c)
    }

    /// The world's levels these settings ask for (the view distance).
    pub fn level_configs(&self) -> Vec<LevelConfig> {
        self.view
            .levels
            .iter()
            .map(|l| LevelConfig {
                dims: glam::UVec3::splat(self.view.window),
                max_trace_distance: l.max_trace_distance.unwrap_or(f32::INFINITY),
            })
            .collect()
    }

    /// [`WorldConfig::edited_store_cap_bytes`] from these settings.
    pub fn world_config_edited_cap(&self) -> Option<usize> {
        (self.streaming.edited_store_cap_mib > 0)
            .then_some((self.streaming.edited_store_cap_mib as usize) << 20)
    }

    /// The streamer config: `base` (the non-machine fields, from flags)
    /// with these settings' worker threads.
    pub fn streamer_config(&self, base: StreamerConfig) -> StreamerConfig {
        StreamerConfig {
            worker_threads: self.streaming.worker_threads as usize,
            ..base
        }
    }

    /// The GPU upload budget in bytes.
    pub fn upload_budget_bytes(&self) -> u64 {
        (self.streaming.upload_budget_mib.max(1) as u64) << 20
    }

    /// The GPU upload time budget in milliseconds (0: none).
    pub fn upload_budget_ms(&self) -> f32 {
        self.streaming.upload_budget_ms.max(0.0)
    }

    /// Write the draw-time knobs (render quality and LOD bias) into `s`.
    pub fn apply_render(&self, s: &mut RenderSettings) {
        self.render.apply(s);
        s.lod_bias = self.view.lod_bias.max(0.01);
    }

    /// Take the draw-time knobs from `s` (overlay edits).
    pub fn capture_render(&mut self, s: &RenderSettings) {
        self.render = RenderQuality::capture(s);
        self.view.lod_bias = s.lod_bias;
    }

    /// These settings with the parts the session takes live (Apply)
    /// from `next`: the view (the view and simulation distances) and the
    /// streaming knobs.
    pub fn applied(&self, next: &MachineSettings) -> MachineSettings {
        let mut s = self.clone();
        s.streaming = next.streaming;
        s.view = next.view.clone();
        s
    }
}

#[cfg(test)]
mod tests;
