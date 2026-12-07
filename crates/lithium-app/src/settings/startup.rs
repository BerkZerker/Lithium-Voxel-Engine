//! Resolving a session's machine settings from presets, the settings file
//! and flags, and keeping them while the app runs (overlay, calibration).

use std::path::PathBuf;

use anyhow::{Result, bail};
use lithium_render::{GpuContext, RenderSettings, wgpu};

use super::presets::describe_levels;
use super::{
    AdapterFacts, Calibration, Calibrator, DEFAULT_PRESET, MachineSettings, PresetId, PresetTable,
    SettingsFile, UpscalerChoice, ViewSettings, default_settings_path,
};
use crate::cli::RenderArgs;

/// Command line flags that belong to a preset: each overrides one field
/// for this session and is never saved.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CliOverrides {
    /// `--levels`: that many default windows.
    pub levels: Option<usize>,
    /// `--lod-window`.
    pub lod_window: Option<u32>,
    /// `--sim-distance`.
    pub sim_distance: Option<u32>,
    /// `--stream-threads`.
    pub stream_threads: Option<usize>,
    /// `--resolution-scale`.
    pub resolution_scale: Option<f32>,
    /// `--lighting-scale`.
    pub lighting_scale: Option<f32>,
    /// `--taau-sharpen`.
    pub taau_sharpen: Option<f32>,
    /// `--gi-rays`.
    pub gi_rays: Option<u32>,
    /// `--gi-interleave`.
    pub gi_interleave: Option<u32>,
    /// `--gi-distance`.
    pub gi_distance: Option<f32>,
    /// `--atrous`.
    pub atrous: Option<u32>,
    /// `--sun-radius`.
    pub sun_radius: Option<f32>,
    /// `--no-gi`.
    pub no_gi: bool,
    /// `--no-light-pages`.
    pub no_light_pages: bool,
    /// `--no-denoise`.
    pub no_denoise: bool,
    /// `--lighting`.
    pub lighting: Option<lithium_render::settings::LightingRes>,
}

impl CliOverrides {
    /// The preset flags given in `args`.
    pub fn from_args(args: &RenderArgs) -> Self {
        let l = &args.lighting;
        Self {
            levels: args.levels,
            lod_window: args.lod_window,
            sim_distance: args.sim_distance,
            stream_threads: args.stream_threads,
            resolution_scale: args.resolution_scale,
            lighting_scale: args.lighting_scale,
            taau_sharpen: args.taau_sharpen,
            gi_rays: l.gi_rays,
            gi_interleave: l.gi_interleave,
            gi_distance: l.gi_distance,
            atrous: l.atrous,
            sun_radius: l.sun_radius,
            no_gi: l.no_gi,
            no_light_pages: l.no_light_pages,
            no_denoise: l.no_denoise,
            lighting: args.lighting_share,
        }
    }

    /// Whether any flag was given.
    pub fn any(&self) -> bool {
        *self != Self::default()
    }

    /// Apply the flags to `m`.
    pub fn apply(&self, m: &mut MachineSettings) {
        if self.levels.is_some() || self.lod_window.is_some() {
            let v = &m.view;
            let window = self.lod_window.unwrap_or(v.window);
            m.view = ViewSettings {
                lod_bias: v.lod_bias,
                sim_distance_m: v.sim_distance_m,
                ..ViewSettings::with_levels(self.levels.unwrap_or(v.levels.len()), window)
            };
        }
        if let Some(d) = self.sim_distance {
            m.view.sim_distance_m = d;
        }
        let (r, s) = (&mut m.render, &mut m.streaming);
        if let Some(v) = self.stream_threads {
            s.worker_threads = v as u32;
        }
        if let Some(v) = self.resolution_scale {
            r.resolution_scale = v;
        }
        if let Some(v) = self.lighting_scale {
            r.lighting_scale = v;
        }
        if let Some(v) = self.taau_sharpen {
            r.taau_sharpen = v;
        }
        if let Some(v) = self.gi_rays {
            r.gi_rays = v;
        }
        if let Some(v) = self.gi_interleave {
            r.gi_interleave = v;
        }
        if let Some(v) = self.gi_distance {
            r.gi_distance = v;
        }
        if let Some(v) = self.atrous {
            r.atrous_iterations = v;
        }
        if let Some(v) = self.sun_radius {
            r.sun_radius_deg = v;
        }
        r.gi &= !self.no_gi;
        r.light_pages &= !self.no_light_pages;
        r.denoise &= !self.no_denoise;
        if let Some(l) = self.lighting {
            r.lighting_scale = if l == lithium_render::settings::LightingRes::Quarter {
                0.5
            } else {
                1.0
            };
            r.lighting_checker = l == lithium_render::settings::LightingRes::Checker;
        }
    }
}

/// Where a session's settings came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsOrigin {
    /// Offscreen or `--bench`: the default preset or `--preset`, no file.
    Fixed,
    /// `--preset NAME` in the interactive app.
    Flag,
    /// The settings file.
    File,
    /// Detected for this GPU (no file yet, another GPU, or
    /// `--no-settings`).
    Detected,
}

/// A session's machine settings while the app runs.
#[derive(Debug)]
pub struct LiveSettings {
    /// The preset registry.
    pub table: PresetTable,
    /// What detection picked for this GPU (`None`: not probed).
    pub detected: Option<PresetId>,
    /// The GPU, when probed.
    pub adapter: Option<AdapterFacts>,
    /// What the file holds or would hold (no flag overrides).
    pub base: MachineSettings,
    /// What this session runs: `base` plus the flag overrides. The world
    /// was built from it; view and memory changes need a restart.
    pub effective: MachineSettings,
    /// The flag overrides.
    pub overrides: CliOverrides,
    /// The settings file, `None` when this session never saves.
    pub path: Option<PathBuf>,
    /// Running first-run calibration, if any.
    pub calibrator: Option<Calibrator>,
    /// Whether calibration finished on this GPU (stored in the file).
    pub calibrated: bool,
    /// Where the settings came from.
    pub origin: SettingsOrigin,
    /// The last thing that happened, for the overlay.
    pub status: String,
}

/// The adapter a window-less probe picks (the same instance descriptor as
/// the renderer's), for detection before the world is built.
fn probe_adapter() -> Option<(wgpu::AdapterInfo, wgpu::Limits)> {
    let instance = GpuContext::instance_for(None);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .ok()?;
    Some((adapter.get_info(), adapter.limits()))
}

impl LiveSettings {
    /// Offscreen runs and benchmarks: the default preset (or `--preset`)
    /// plus flags; no file, no detection, no calibration, so results are
    /// the same on every machine.
    pub fn fixed(args: &RenderArgs) -> Result<Self> {
        let table = PresetTable::builtin();
        let id = PresetId::new(args.preset.as_deref().unwrap_or(DEFAULT_PRESET));
        let base = preset_settings(&table, &id)?;
        Ok(Self::assemble(
            table,
            None,
            None,
            base,
            args,
            None,
            SettingsOrigin::Fixed,
        ))
    }

    /// The interactive app: detect the GPU's preset, read the settings
    /// file (unless `--no-settings`), apply `--preset` and flags, and
    /// start calibration on a first run.
    pub fn interactive(args: &RenderArgs) -> Result<Self> {
        if args.bench {
            return Self::fixed(args);
        }
        // A game with its own table would call `table.detect` here.
        let table = PresetTable::builtin();
        let probed = probe_adapter();
        let detected = probed.as_ref().map(|(i, l)| super::detect_preset(i, l));
        let adapter = probed.as_ref().map(|(i, l)| AdapterFacts::of(i, l));
        let path = if args.no_settings {
            None
        } else {
            args.settings.clone().or_else(default_settings_path)
        };
        let summary = adapter.as_ref().map(AdapterFacts::summary);
        let stored = match &path {
            Some(p) => match SettingsFile::load(p) {
                Ok(Some(f)) if Some(&f.adapter) == summary.as_ref() => Some(f),
                Ok(Some(f)) => {
                    log::info!(
                        "settings: {} was made for {}, this GPU is {}; detecting again",
                        p.display(),
                        f.adapter,
                        summary.as_deref().unwrap_or("unknown")
                    );
                    None
                }
                Ok(None) => None,
                Err(e) => {
                    log::warn!("settings: ignoring {}: {e:#}", p.display());
                    None
                }
            },
            None => None,
        };
        let fallback = detected
            .clone()
            .unwrap_or_else(|| PresetId::new(DEFAULT_PRESET));
        let (base, origin, calibrated) = match (&args.preset, stored) {
            (Some(name), stored) => (
                preset_settings(&table, &PresetId::new(name))?,
                SettingsOrigin::Flag,
                stored.is_some_and(|f| f.calibrated),
            ),
            (None, Some(f)) => (f.settings, SettingsOrigin::File, f.calibrated),
            (None, None) => (
                preset_settings(&table, &fallback)?,
                SettingsOrigin::Detected,
                false,
            ),
        };
        let mut live = Self::assemble(table, detected, adapter, base, args, path, origin);
        live.calibrated = calibrated;
        // Calibrate only on a first run with an auto-detected preset and
        // nothing that distorts frame times (vsync caps them; --fly
        // streams all the time).
        let calibrate = live.path.is_some()
            && !calibrated
            && live.origin == SettingsOrigin::Detected
            && !args.vsync
            && args.fly.is_none();
        if calibrate {
            let budget = live.preset_budget();
            live.calibrator = Some(Calibrator::new(budget));
            live.status = format!("calibrating {} (budget {budget:.1} ms)", live.base.preset);
        }
        log::info!(
            "machine settings: preset {} ({:?}; detected {} for {}, largest binding {} MiB), {}, resolution {:.2}, file {}",
            live.effective.preset,
            live.origin,
            live.detected.as_ref().map_or("-".into(), |d| d.to_string()),
            live.adapter
                .as_ref()
                .map_or("an unknown GPU".into(), AdapterFacts::summary),
            live.adapter
                .as_ref()
                .map_or(0, |a| a.max_storage_binding >> 20),
            describe_levels(&live.effective.view.levels),
            live.effective.render.resolution_scale,
            live.path
                .as_ref()
                .map_or("none".into(), |p| p.display().to_string())
        );
        Ok(live)
    }

    fn assemble(
        table: PresetTable,
        detected: Option<PresetId>,
        adapter: Option<AdapterFacts>,
        base: MachineSettings,
        args: &RenderArgs,
        path: Option<PathBuf>,
        origin: SettingsOrigin,
    ) -> Self {
        let overrides = CliOverrides::from_args(args);
        let mut effective = base.clone();
        overrides.apply(&mut effective);
        Self {
            table,
            detected,
            adapter,
            base,
            effective,
            overrides,
            path,
            calibrator: None,
            calibrated: false,
            origin,
            status: String::new(),
        }
    }

    /// The frame budget of the base preset (or the default's if the
    /// preset is not in the table).
    pub fn preset_budget(&self) -> f32 {
        self.table
            .get(&self.base.preset)
            .or_else(|| self.table.get(&PresetId::new(DEFAULT_PRESET)))
            .map_or(1000.0 / 60.0, |p| p.frame_budget_ms)
    }

    /// What this session would run from the saved settings: the base
    /// under the flag overrides.
    fn wanted(&self) -> MachineSettings {
        let mut next = self.base.clone();
        self.overrides.apply(&mut next);
        next
    }

    /// Whether saved settings the session takes live differ from the
    /// ones it runs ([`LiveSettings::apply`]).
    pub fn apply_pending(&self) -> bool {
        self.effective.applied(&self.wanted()) != self.effective
    }

    /// Take the saved settings the session takes live as the running
    /// ones: returns what ran before and what runs now, for the app to
    /// apply the difference; `None` when nothing changed.
    pub fn apply(&mut self) -> Option<(MachineSettings, MachineSettings)> {
        let next = self.effective.applied(&self.wanted());
        (next != self.effective).then(|| {
            let old = std::mem::replace(&mut self.effective, next);
            (old, self.effective.clone())
        })
    }

    /// Write `base` to the settings file, if this session has one.
    pub fn save(&mut self) {
        let Some(path) = &self.path else {
            self.status = "not saved: this session has no settings file".into();
            return;
        };
        let file = SettingsFile {
            version: super::file::SETTINGS_VERSION,
            adapter: self
                .adapter
                .as_ref()
                .map_or("unknown".into(), AdapterFacts::summary),
            calibrated: self.calibrated,
            settings: self.base.clone(),
        };
        self.status = match file.save(path) {
            Ok(()) => {
                log::info!("settings: saved {}", path.display());
                format!("saved {}", path.display())
            }
            Err(e) => {
                log::error!("settings: {e:#}");
                format!("save failed: {e:#}")
            }
        };
    }

    /// Switch the base to preset `id`: its draw-time knobs apply to
    /// `render` now (flag overrides stay on top), the distances and memory
    /// when applied ([`LiveSettings::apply`]). Not saved until [`LiveSettings::save`].
    pub fn select_preset(&mut self, id: &PresetId, render: &mut RenderSettings) {
        let Some(p) = self.table.get(id) else {
            return;
        };
        self.base = MachineSettings {
            upscaler: self.base.upscaler,
            ..p.settings.clone()
        };
        let mut now = self.base.clone();
        self.overrides.apply(&mut now);
        now.apply_render(render);
        self.status = format!("preset {id}");
    }

    /// Run `choice` from now on: into `render` at once (a switch is live)
    /// and into the base and this session's settings, saved with them.
    pub fn set_upscaler(&mut self, choice: UpscalerChoice, render: &mut RenderSettings) {
        self.base.upscaler = choice;
        self.effective.upscaler = choice;
        choice.apply(render);
        self.status = format!("upscaler {}", choice.label());
    }

    /// A saved upscaler this build or GPU cannot run goes back to TAA
    /// (persisted), and `render` updates with it unless a flag chose
    /// another for this session. Returns whether it fell back.
    pub fn drop_unrunnable_upscaler(&mut self, render: &mut RenderSettings) -> bool {
        let saved = self.base.upscaler;
        let Some(why) = saved.unavailable() else {
            return false;
        };
        log::warn!(
            "settings: the saved upscaler {} cannot run here ({why}); TAA from now on",
            saved.label()
        );
        if UpscalerChoice::of(render) == Some(saved) {
            UpscalerChoice::Taa.apply(render);
        }
        self.base.upscaler = UpscalerChoice::Taa;
        self.effective.upscaler = UpscalerChoice::Taa;
        self.save();
        true
    }

    /// The base takes the current draw-time knobs of `render` (overlay
    /// edits), then is saved.
    pub fn save_from(&mut self, render: &RenderSettings) {
        self.base.capture_render(render);
        self.save();
    }

    /// Back to the detected preset, saved.
    pub fn reset_to_detected(&mut self, render: &mut RenderSettings) {
        if let Some(d) = self.detected.clone() {
            self.select_preset(&d, render);
            self.save();
        }
    }

    /// The renderer built pipelines this frame: restart the calibration
    /// round.
    pub fn interrupt_calibration(&mut self) {
        if let Some(cal) = &mut self.calibrator {
            cal.interrupt();
        }
    }

    /// Feed one interactive frame to calibration: may step the preset
    /// down (draw-time knobs at once, `render` updated) and saves when it
    /// finishes.
    pub fn on_frame(&mut self, interval_ms: f32, ready: bool, render: &mut RenderSettings) {
        let Some(cal) = &mut self.calibrator else {
            return;
        };
        let lower = self.table.lower(&self.base.preset).map(|p| p.id.clone());
        match cal.frame(interval_ms, ready, lower.is_some()) {
            Calibration::Measuring => {}
            Calibration::StepDown { mean_ms } => {
                let lower = lower.expect("a cheaper preset exists");
                log::info!(
                    "calibration: {:.1} ms per frame over {}'s budget; stepping down to {lower}",
                    mean_ms,
                    self.base.preset
                );
                self.select_preset(&lower, render);
                let budget = self.preset_budget();
                if let Some(cal) = &mut self.calibrator {
                    cal.restart(budget);
                }
            }
            Calibration::Done {
                mean_ms,
                step_downs,
            } => {
                log::info!(
                    "calibration: {mean_ms:.1} ms per frame with {} after {step_downs} step down(s); saved",
                    self.base.preset
                );
                self.calibrator = None;
                self.calibrated = true;
                self.save();
                self.status = format!(
                    "calibrated: {} ({mean_ms:.1} ms per frame)",
                    self.base.preset
                );
            }
        }
    }
}

/// The settings of preset `id`, or an error naming the table's presets.
fn preset_settings(table: &PresetTable, id: &PresetId) -> Result<MachineSettings> {
    match table.get(id) {
        Some(p) => Ok(p.settings.clone()),
        None => {
            let names: Vec<&str> = table.presets().iter().map(|p| p.id.as_str()).collect();
            bail!("unknown preset {id:?}; one of {}", names.join(", "))
        }
    }
}
