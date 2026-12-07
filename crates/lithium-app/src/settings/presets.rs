//! Quality presets and GPU detection.
//!
//! A [`PresetTable`] is a registry: the engine ships
//! [`PresetTable::builtin`] (`low`, `medium`, `high`, `ultra`, with the
//! Apple M3 and the RTX 4070 as the medium and high reference points), and
//! a game builds its own table with its own presets, budgets and
//! detection rules ([`PresetTable::new`], [`PresetTable::push`]).

use std::fmt;

use lithium_render::wgpu;
use serde::{Deserialize, Serialize};

use super::{LevelView, MachineSettings, RenderQuality, StreamingSettings, ViewSettings};

/// The preset offscreen runs and benchmarks use, and the engine's
/// defaults: the RTX 4070 reference point.
pub const DEFAULT_PRESET: &str = "high";

/// The low preset's simulation distance, metres: two chunks of margin.
pub const LOW_SIM_DISTANCE_M: u32 = 64;

/// The name of a preset (stable: it is what settings files store).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PresetId(pub String);

impl PresetId {
    /// The preset called `name`.
    pub fn new(name: &str) -> Self {
        Self(name.to_owned())
    }

    /// Its name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for PresetId {
    fn default() -> Self {
        Self::new(DEFAULT_PRESET)
    }
}

impl fmt::Display for PresetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One preset: settings plus the frame time it is meant to hold.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    /// Settings file name of the preset (`settings.preset` equals it).
    pub id: PresetId,
    /// One line for the overlay.
    pub description: String,
    /// Wall-clock frame time (ms) this preset should hold on the machines
    /// it is detected for; calibration steps down when the mean of the
    /// first measured frames exceeds it ([`super::Calibrator`]).
    pub frame_budget_ms: f32,
    /// The settings.
    pub settings: MachineSettings,
}

/// What detection knows about the GPU (from wgpu, before any window).
#[derive(Debug, Clone, PartialEq)]
pub struct AdapterFacts {
    /// Adapter name, e.g. "NVIDIA GeForce RTX 4070" or "Apple M3".
    pub name: String,
    /// Graphics backend.
    pub backend: wgpu::Backend,
    /// Discrete, integrated, virtual, CPU or other.
    pub device_type: wgpu::DeviceType,
    /// The largest storage buffer binding in bytes (bounds the brick pool).
    pub max_storage_binding: u64,
}

impl AdapterFacts {
    /// The facts of a wgpu adapter.
    pub fn of(info: &wgpu::AdapterInfo, limits: &wgpu::Limits) -> Self {
        Self {
            name: info.name.clone(),
            backend: info.backend,
            device_type: info.device_type,
            max_storage_binding: limits
                .max_storage_buffer_binding_size
                .min(limits.max_buffer_size),
        }
    }

    /// "name (backend)", as stored in the settings file to notice a GPU
    /// change.
    pub fn summary(&self) -> String {
        format!("{} ({:?})", self.name, self.backend)
    }
}

/// A detection rule: an adapter matching every given condition gets
/// `preset`. Rules are tried in order; the first match wins.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectRule {
    /// The preset to pick.
    pub preset: PresetId,
    /// Device types that match (empty: any).
    pub device_types: Vec<wgpu::DeviceType>,
    /// Backends that match (empty: any).
    pub backends: Vec<wgpu::Backend>,
    /// Substrings of the adapter name, case-insensitive; one must match
    /// (empty: any name).
    pub name_contains: Vec<String>,
    /// Least `max_storage_binding` in bytes (the preset's brick pool must
    /// fit in one binding).
    pub min_storage_binding: u64,
}

impl DetectRule {
    fn matches(&self, a: &AdapterFacts) -> bool {
        let name = a.name.to_lowercase();
        (self.device_types.is_empty() || self.device_types.contains(&a.device_type))
            && (self.backends.is_empty() || self.backends.contains(&a.backend))
            && (self.name_contains.is_empty()
                || self
                    .name_contains
                    .iter()
                    .any(|s| name.contains(&s.to_lowercase())))
            && a.max_storage_binding >= self.min_storage_binding
    }
}

/// The registry of presets, ordered from the cheapest to the most
/// expensive, with the rules that pick one for a GPU.
#[derive(Debug, Clone, PartialEq)]
pub struct PresetTable {
    presets: Vec<Preset>,
    rules: Vec<DetectRule>,
    fallback: PresetId,
}

impl PresetTable {
    /// An empty table whose detection falls back to `fallback` (which
    /// must be pushed before use).
    pub fn new(fallback: PresetId) -> Self {
        Self {
            presets: Vec::new(),
            rules: Vec::new(),
            fallback,
        }
    }

    /// Add a preset, more expensive than the ones before it (calibration
    /// steps down to the previous one). Replaces a preset of the same id
    /// in place.
    pub fn push(&mut self, preset: Preset) {
        match self.presets.iter_mut().find(|p| p.id == preset.id) {
            Some(p) => *p = preset,
            None => self.presets.push(preset),
        }
    }

    /// Add a detection rule, tried after the ones before it.
    pub fn add_rule(&mut self, rule: DetectRule) {
        self.rules.push(rule);
    }

    /// The presets, cheapest first.
    pub fn presets(&self) -> &[Preset] {
        &self.presets
    }

    /// The preset called `id`.
    pub fn get(&self, id: &PresetId) -> Option<&Preset> {
        self.presets.iter().find(|p| &p.id == id)
    }

    /// The next cheaper preset than `id`, if any.
    pub fn lower(&self, id: &PresetId) -> Option<&Preset> {
        let i = self.presets.iter().position(|p| &p.id == id)?;
        i.checked_sub(1).map(|j| &self.presets[j])
    }

    /// The preset for `adapter`: the first matching rule, else the
    /// fallback.
    pub fn detect(&self, adapter: &AdapterFacts) -> PresetId {
        self.rules
            .iter()
            .find(|r| r.matches(adapter))
            .map_or_else(|| self.fallback.clone(), |r| r.preset.clone())
    }

    /// The engine's table. Every level keeps the default 31-wide cube;
    /// the presets differ in level count (the view distance), the
    /// simulation distance (level 0's margin past its cube), resolution,
    /// GI and denoising. They set distances, and the brick pool follows
    /// them: one fixed size, what the windows hold at worst
    /// (`WorldConfig::worst_brick_pool`, ARCHITECTURE §4.5).
    ///
    /// | preset | reference | frame budget | levels | view | simulation | resolution | GI interleave | bounce | à-trous |
    /// |---|---|---|---|---|---|---|---|---|---|
    /// | low | integrated GPUs | 33.3 ms | 5 | 960 m | 64 m | 0.5 | 4 | 24 m | 2 |
    /// | medium | Apple M3 | 33.3 ms | 6 | 1.9 km | 96 m | 0.5 | 2 | 32 m | 3 |
    /// | high | RTX 4070 (the engine defaults) | 8.3 ms | 6 | 1.9 km | 96 m | 1.0 | 1 | 48 m | 4 |
    /// | ultra | RTX 4080/4090/5080/5090 class | 8.3 ms | 7 | 3.8 km | 96 m | 1.0 | 1 (2 rays) | 64 m | 4 |
    ///
    /// Every preset lights at half the internal resolution per axis
    /// (`lighting_scale` 0.5); below resolution 1 the TAA upscales (low,
    /// medium).
    pub fn builtin() -> Self {
        let mut t = Self::new(PresetId::new("medium"));
        let make = |levels: usize, render: RenderQuality, streaming: StreamingSettings| {
            (ViewSettings::with_level_count(levels), render, streaming)
        };
        // Low keeps a shorter simulation distance.
        let short_sim =
            |(view, render, streaming): (ViewSettings, RenderQuality, StreamingSettings)| {
                (
                    ViewSettings {
                        sim_distance_m: LOW_SIM_DISTANCE_M,
                        ..view
                    },
                    render,
                    streaming,
                )
            };
        let base_render = RenderQuality::default();
        let base_stream = StreamingSettings::default();
        let entries = [
            (
                "low",
                "integrated GPUs: 5 levels, half resolution, sparse GI",
                1000.0 / 30.0,
                short_sim(make(
                    5,
                    RenderQuality {
                        resolution_scale: 0.5,
                        gi_interleave: 4,
                        gi_distance: 24.0,
                        atrous_iterations: 2,
                        ..base_render
                    },
                    StreamingSettings {
                        upload_budget_mib: 32,
                        edited_store_cap_mib: 512,
                        ..base_stream
                    },
                )),
            ),
            (
                "medium",
                "Apple M3 class: half resolution, GI on every other pixel",
                1000.0 / 30.0,
                make(
                    6,
                    RenderQuality {
                        resolution_scale: 0.5,
                        gi_interleave: 2,
                        gi_distance: 32.0,
                        atrous_iterations: 3,
                        ..base_render
                    },
                    base_stream,
                ),
            ),
            (
                "high",
                "RTX 4070 class: the engine defaults, full resolution",
                1000.0 / 120.0,
                make(6, base_render, base_stream),
            ),
            (
                "ultra",
                "RTX 4090 class: 7 levels, 2 bounce rays per pixel",
                1000.0 / 120.0,
                make(
                    7,
                    RenderQuality {
                        gi_rays: 2,
                        gi_distance: 64.0,
                        ..base_render
                    },
                    StreamingSettings {
                        upload_budget_mib: 128,
                        ..base_stream
                    },
                ),
            ),
        ];
        for (name, description, budget, (view, render, streaming)) in entries {
            t.push(Preset {
                id: PresetId::new(name),
                description: description.into(),
                frame_budget_ms: budget,
                settings: MachineSettings {
                    preset: PresetId::new(name),
                    view,
                    render,
                    streaming,
                    audio: Default::default(),
                    upscaler: Default::default(),
                },
            });
        }
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let gib = 1u64 << 30;
        let rule = |preset: &str, types: &[wgpu::DeviceType], n: &[&str], min: u64| DetectRule {
            preset: PresetId::new(preset),
            device_types: types.to_vec(),
            backends: Vec::new(),
            name_contains: names(n),
            min_storage_binding: min,
        };
        use wgpu::DeviceType::{DiscreteGpu, IntegratedGpu};
        // The brick pool needs one large binding: below 512 MiB only low fits.
        t.add_rule(rule(
            "ultra",
            &[DiscreteGpu],
            &[
                "rtx 4080", "rtx 4090", "rtx 5080", "rtx 5090", "rx 7900", "rx 9070",
            ],
            gib,
        ));
        t.add_rule(rule(
            "high",
            &[DiscreteGpu],
            &[
                "rtx 30", "rtx 40", "rtx 50", "rx 6", "rx 7", "rx 9", "arc b",
            ],
            gib / 2,
        ));
        t.add_rule(rule("medium", &[DiscreteGpu], &[], gib / 2));
        t.add_rule(rule(
            "medium",
            &[IntegratedGpu],
            &["apple m3", "apple m4", "apple m5"],
            gib / 2,
        ));
        t.add_rule(rule("low", &[], &[], 0));
        t
    }
}

/// The view of a preset's levels, for the overlay and logs.
pub fn describe_levels(levels: &[LevelView]) -> String {
    let far: Vec<String> = levels
        .iter()
        .map(|l| {
            l.max_trace_distance
                .map_or("inf".into(), |d| format!("{d:.0}"))
        })
        .collect();
    format!("{} levels ({} m)", levels.len(), far.join("/"))
}
