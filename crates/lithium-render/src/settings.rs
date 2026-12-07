//! Runtime render settings (what a game sets every frame); their GPU
//! uniform is `uniform.rs`.

use glam::{UVec2, Vec3};
use lithium_core::consts::MAX_LEVELS;

use crate::sun;

/// What the composite pass shows. The discriminant is the WGSL `DEBUG_*`
/// constant in `common.wgsl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[repr(u32)]
pub enum DebugView {
    /// The lit image.
    #[default]
    None = 0,
    /// Surface normals.
    Normals = 1,
    /// Hit distance, log scale.
    Depth = 2,
    /// Primary ray DDA steps as a heat map.
    Iterations = 3,
    /// Clipmap level of the primary hit.
    Level = 4,
    /// Material id as a hash colour.
    Material = 5,
    /// Albedo only.
    Albedo = 6,
    /// Direct sun light after temporal accumulation.
    DirectOnly = 7,
    /// Indirect light (one-bounce GI) after denoising.
    IndirectOnly = 8,
    /// Direct sun light of this frame only (one jittered shadow ray).
    DirectRaw = 9,
    /// Indirect light of this frame only (one bounce ray, no denoising).
    IndirectRaw = 10,
    /// Temporal history length per pixel (black: just disoccluded).
    History = 11,
    /// Screen-space motion vectors (hue: direction, brightness: length).
    Motion = 12,
    /// Indirect luminance variance that steers the à-trous filter.
    Variance = 13,
    /// The light pages' baked light at each pixel's voxel face (the
    /// emitters' and their bounces, and the sky; black where the face has
    /// no page or no sample yet).
    Pages = 14,
    /// The resolved short-range ambient occlusion (white: open).
    Ao = 15,
}

impl DebugView {
    /// Every view, in menu order.
    pub const ALL: [DebugView; 16] = [
        DebugView::None,
        DebugView::Normals,
        DebugView::Depth,
        DebugView::Iterations,
        DebugView::Level,
        DebugView::Material,
        DebugView::Albedo,
        DebugView::DirectOnly,
        DebugView::IndirectOnly,
        DebugView::DirectRaw,
        DebugView::IndirectRaw,
        DebugView::History,
        DebugView::Motion,
        DebugView::Variance,
        DebugView::Pages,
        DebugView::Ao,
    ];

    /// Display / CLI name.
    pub fn name(self) -> &'static str {
        match self {
            DebugView::None => "none",
            DebugView::Normals => "normals",
            DebugView::Depth => "depth",
            DebugView::Iterations => "iterations",
            DebugView::Level => "level",
            DebugView::Material => "material",
            DebugView::Albedo => "albedo",
            DebugView::DirectOnly => "direct",
            DebugView::IndirectOnly => "indirect",
            DebugView::DirectRaw => "direct_raw",
            DebugView::IndirectRaw => "indirect_raw",
            DebugView::History => "history",
            DebugView::Motion => "motion",
            DebugView::Variance => "variance",
            DebugView::Pages => "pages",
            DebugView::Ao => "ao",
        }
    }

    /// Parse a [`DebugView::name`].
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|v| v.name().eq_ignore_ascii_case(s))
    }
}

/// Upper bound of [`RenderSettings::atrous_iterations`].
pub const MAX_ATROUS_ITERATIONS: u32 = 4;

/// Everything the user can tweak about rendering, per frame. Every field
/// reaches the shaders through [`FrameUniform`]; none rebuilds a pipeline.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderSettings {
    /// Debug visualisation.
    pub debug_view: DebugView,
    /// A fixed direction *towards* the sun (normalised when uploaded)
    /// instead of the one the world's hour gives (`--sun`, the overlay's
    /// "fix the sun"; presentation only, the world's hour runs on).
    pub sun_override: Option<Vec3>,
    /// The content pack's sky (`sky.toml`): the sun's path, the moon, the
    /// stars, the clouds and the night exposure (its `[time]` table is
    /// the world's, read from `World::clock`).
    pub sky: lithium_core::sky::SkySettings,
    /// Sun irradiance scale.
    pub sun_intensity: f32,
    /// Sun colour (linear) above the atmosphere; the atmosphere warms it
    /// towards the horizon ([`sun::sun_color_at`]).
    pub sun_color: Vec3,
    /// Angular radius of the sun disc in degrees: soft shadow penumbrae.
    pub sun_radius_deg: f32,
    /// Albedo of the planet's surface below the horizon (linear): what
    /// the sky shows under the horizon and bounces up into the ambient.
    pub ground_color: Vec3,
    /// How far the horizon's sky colour reaches down over the planet's
    /// ground, 0 to 1 (`look.toml` `[haze] horizon_blend`).
    pub horizon_blend: f32,
    /// How much of the haze's colour turns to the sun's hue, 0 to 1
    /// (`look.toml` `[haze] sun_tint`).
    pub haze_tint: f32,
    /// Gain on the clear sky as seen (not as light; `look.toml` `[haze]
    /// sky_view`, 1: physical).
    pub sky_view: f32,
    /// Scale of the sky's radiance (primary sky, GI misses, ambient and
    /// aerial perspective); 1 is physical for the sun intensity.
    pub sky_intensity: f32,
    /// The atmosphere the sky, the sun's colour and the aerial
    /// perspective come from (Earth by default).
    pub atmosphere: sun::Atmosphere,
    /// Manual exposure multiplier, used when `auto_exposure` is off.
    pub exposure: f32,
    /// Meter the lit scene each frame and adapt the exposure to it
    /// (`passes::exposure`); off uses `exposure`.
    pub auto_exposure: bool,
    /// Exposure compensation in EV (stops), on top of auto or manual
    /// exposure: +1 doubles the brightness.
    pub exposure_compensation: f32,
    /// Adaptation rate of auto exposure (1/s): it covers 63 % of the way
    /// to a new target in 1 / rate seconds.
    pub exposure_speed: f32,
    /// How much of a brightness difference auto exposure corrects, 0 to
    /// 1: at 1 every scene is brought to the same mean, at 0.5 a scene 4
    /// stops darker than the reference view ends up 2 stops darker.
    pub auto_exposure_strength: f32,
    /// Bounds of the auto exposure multiplier: the darkest scene is
    /// brightened at most `max`, the brightest darkened to at least `min`
    /// (so night stays dark).
    pub auto_exposure_range: (f32, f32),
    /// Auto exposure of the reference scene (`look.toml` `[exposure]
    /// key`): with `exposure_reference`, the brightness of every view.
    pub exposure_key: f32,
    /// Metered luminance of the reference scene (`look.toml`
    /// `[exposure] reference_luminance`).
    pub exposure_reference: f32,
    /// One-bounce diffuse GI; off: an unoccluded sky ambient term.
    pub gi: bool,
    /// Diffuse bounce rays per pixel per frame (1 is the design point;
    /// the denoiser makes up the rest).
    pub gi_rays: u32,
    /// Longest bounce ray in metres; rays that reach it see the sky.
    pub gi_distance: f32,
    /// The light pages: the light nothing moving changes, baked per voxel
    /// face (the emitters' light and its bounces, the sky each face sees),
    /// so a settled scene costs almost nothing and the bounce rays carry
    /// only the sun. Off, every pixel traces its sky and emitter light live
    /// (for comparisons). Needs `gi`.
    pub light_pages: bool,
    /// The baked emitter light a face shows keeps the bake's bounces
    /// (`lpage_emit_bounce`; on by default). Off for comparisons with
    /// ReSTIR DI's traced direct light, which has none.
    pub page_emit_bounce: bool,
    /// Metres within which static pixels on swaying foliage (grass, trees),
    /// or on faces whose baked emitter light the foliage stops, trace their
    /// emitter light live so its shadows move with the wind (16 by
    /// default).
    pub sway_shadow_near: f32,
    /// The light pages' pool in megabytes (a machine setting; 0: automatic,
    /// 1 GiB or half the GPU's largest storage binding). A full pool
    /// leaves the bricks it cannot hold unbaked (their pixels trace their
    /// light live).
    pub light_pool_mb: u32,
    /// Most light pages built a frame (1 to 4096).
    pub light_page_builds: u32,
    /// Most light page entries refreshed a frame (two bounce rays and an
    /// emitter sample each; at most 262144; read every frame). At 262144,
    /// faces the camera turns or walks to bake twice as fast as at 131072,
    /// for about 0.3 ms of GPU in a flight and 0.9 ms walking in a forest
    /// at 1080p while they bake.
    pub light_refresh: u32,
    /// Most samples a converging light page entry takes a frame: while the
    /// refresh budget has room, each queued entry takes
    /// `min(light_batch, light_refresh / queued)` consecutive points of
    /// its stratified sequence a frame, so a fresh edit converges in an
    /// eighth of the frames. 1 to 8 (8 by default; 1: one sample a frame).
    pub light_batch: u32,
    /// Bytes of RAM, in megabytes, for baked light pages that left the
    /// window: kept and put back when their chunk returns, instead of
    /// baking again. 0: off. 2048 by default (a machine setting).
    pub light_park_mb: u32,
    /// Samples at which a light page entry's indirect and emitter light
    /// freeze, 8 to 255 (255 by default: a frozen entry keeps its noise
    /// for good, and fewer leave the voxels of a flat wall visibly
    /// different).
    pub light_samples: u32,
    /// Stepped light: the light on a surface (direct plus indirect, before
    /// the albedo) is quantized to this many brightness steps of its
    /// exposed luminance for a stepped/cel-shaded look; 0 (the default)
    /// shows it as computed. No bake speed-up.
    pub light_levels: u32,
    /// Temporal anti-aliasing (`passes::taa`): sub-pixel camera jitter and
    /// a neighbourhood-clipped history after the exposure.
    pub taa: bool,
    /// Sharpening of TAA's output (`taa.wgsl` `taau`): 0 none, 1 the
    /// strongest; a contrast-adaptive 5-tap kernel in the composite, at
    /// every resolution scale while TAA runs.
    pub taau_sharpen: f32,
    /// The upscaler after the exposure pass (`crate::upscale`,
    /// `--upscaler`): the engine's TAA (default), FSR 1, FSR 3.1, DLSS,
    /// DLSS Ray Reconstruction, MetalFX or a game's own. Runs while
    /// [`RenderSettings::taa`] is on; the others sharpen with
    /// `taau_sharpen` as their strength.
    pub upscaler: crate::upscale::Upscaler,
    /// The reactive and transparency masks the temporal upscalers get
    /// (`crate::upscale::UpscaleMasks`; the engine's TAA ignores them).
    pub upscale_masks: crate::upscale::UpscaleMasks,
    /// GGX specular (`passes::specular`): opaque materials with a roughness
    /// below `specular_look.max_roughness` get a traced reflection and the
    /// sun's highlight; rougher ones stay Lambertian.
    pub specular: bool,
    /// The glossy threshold and per-voxel reflections (`look.toml`
    /// `[specular]`).
    pub specular_look: lithium_core::look::SpecularLook,
    /// Sunlight through trees' leaves (`look.toml` `[foliage]`;
    /// `GpuWorld::tree_transmission`).
    pub foliage_look: lithium_core::look::FoliageLook,
    /// Metres at which emitters' light on surfaces has faded to nothing
    /// (`look.toml` `[emitters] range`; 0: no limit).
    pub emitter_range: f32,
    /// Froxel volumetric fog and god rays (`passes::fog`): a height fog lit
    /// by the sun through one shadow ray per froxel.
    pub fog: bool,
    /// The voxel cloud layer (`passes::clouds`; its look is `sky.clouds`):
    /// blocky cells in the world above the terrain, shading the ground and
    /// the fog. Off renders exactly as without clouds.
    pub clouds: bool,
    /// The fog medium.
    pub fog_settings: crate::passes::fog::FogSettings,
    /// ReSTIR DI for emissive voxels: emitters in the level 0 window light
    /// surfaces directly through a light list, reservoir resampling and one
    /// shadow ray per pixel, instead of only when a bounce ray happens to
    /// hit them (`passes::emissive`). Costs nothing while no emissive voxel
    /// is loaded.
    pub emissive_di: bool,
    /// Pixels sharing one bounce sample per frame: 1 (every pixel, the
    /// default), 2 (2x1 blocks) or 4 (2x2 blocks); the traced pixel of a
    /// block rotates per frame and the temporal pass fills the others.
    /// Trades GI cost for convergence time.
    pub gi_interleave: u32,
    /// Temporal accumulation and à-trous filtering; off shows the raw
    /// one-sample-per-pixel lighting.
    pub denoise: bool,
    /// Lower bound of the temporal blend factor: 1/alpha is the effective
    /// number of frames a converged pixel averages.
    pub temporal_alpha_min: f32,
    /// À-trous iterations on the indirect light (steps 1, 2, 4, 8).
    pub atrous_iterations: u32,
    /// Levels still water's ocean is drawn at (1 to
    /// [`crate::water::WAVE_LEVELS`]): each holds a wave map and its water
    /// columns, 40 MB of GPU memory (the low preset 4, out to about 500 m;
    /// the others 5, about 1 km).
    pub wave_levels: u32,
    /// Foliage edge stopping in the à-trous filter: foliage pixels blend
    /// with foliage neighbours facing the same way at a similar distance
    /// (within 5 %) instead of only their own plane. Smoother moving
    /// grass, flatter grass contact shading (off by default: measured
    /// further from ground truth).
    pub foliage_filter: bool,
    /// Scale of the per-voxel albedo variation (1: `variation`).
    pub color_variation: f32,
    /// Short-range ambient occlusion (`passes::ao`): contact darkness
    /// multiplied into the indirect light.
    pub ao: bool,
    /// Its reach, rays, strength and history (`look.toml` `[ao]`).
    pub ao_look: lithium_core::look::AoLook,
    /// Bloom (`passes::bloom`): a wide glow around bright light, added
    /// before the tone map.
    pub bloom: bool,
    /// Its threshold, knee, intensity and spread (`look.toml` `[bloom]`).
    pub bloom_look: lithium_core::look::BloomLook,
    /// Fire's presentation-only flames, sparks and smoke above burning
    /// voxels (`crate::flames`; needs `emissive_di`, whose light list finds
    /// them).
    pub flames: bool,
    /// Their height, flicker, colours and sparks (`look.toml`
    /// `[fire]`).
    pub fire_look: lithium_core::look::FireLook,
    /// Fire's smoke volume (`look.toml` `[smoke]`; none at density 0).
    pub smoke_look: lithium_core::look::SmokeLook,
    /// Caustics on surfaces under water (`--caustics`): on when `look.toml`
    /// `[water] caustics` is above 0.
    pub caustics: bool,
    /// Their strength, cell size and speed (`look.toml` `[water]`).
    pub water_look: lithium_core::look::WaterLook,
    /// How much of the indirect light keeps its own colour (`look.toml`
    /// `[tone] shadow_tint`; 1: as traced, the rest takes the key light's
    /// hue).
    pub shadow_tint: f32,
    /// The tone curve's grade (graded AgX): contrast, saturation and warmth
    /// (`look.toml` `[tone]`).
    pub grade: [f32; 3],
    /// Per-voxel colour variation at `color_variation` 1 (`look.toml`
    /// `[variation]`), scaled per material by its `variation`.
    pub variation: lithium_core::look::VariationLook,
    /// Internal resolution as a fraction of the output (0.25..=1).
    pub resolution_scale: f32,
    /// Lighting resolution as a fraction of the internal one, per axis: 1
    /// lights every pixel, 0.5 (the default) lights one pixel of each 2x2
    /// block and upsamples the filtered light guided by the
    /// full-resolution G-buffer (`passes::light_res`). Values are rounded
    /// to the supported ones ([`lighting_scale`]); ignored in checkerboard
    /// mode.
    pub lighting_scale: f32,
    /// While lighting runs at half resolution: trace the sun at the
    /// internal resolution after all, one ray per pixel's voxel face, so
    /// the shadows stay as crisp as the image; the bounce light and the
    /// emitters' light stay at half. Off by default.
    pub full_res_direct: bool,
    /// God rays: light shafts in the fog, from the sun (one shadow ray per
    /// froxel) and from emitters (`[fog] emitters`). Off, the fog keeps
    /// only the sky's haze: cheaper, and no shafts. On by default.
    pub god_rays: bool,
    /// Torch flicker: the waver of `FLAG_FLICKER` lights' brightness, at
    /// the torch settings' amplitude. Off, they burn steady. On by
    /// default.
    pub torch_flicker: bool,
    /// The torch flicker's amplitude (`tools.toml` `[torch] flicker`, the
    /// scene sets it from the pack; the A/B panel's strength slider): the
    /// light and the head's own glow waver by this share.
    pub torch_flicker_amount: f32,
    /// How fast the torch flicker wavers: about this many swings a second
    /// (`tools.toml` `[torch] flicker_speed`; the A/B panel's speed
    /// slider). Each torch wavers on its own seed.
    pub torch_flicker_speed: f32,
    /// Per-level `max_trace_distance` overrides in metres (`None` keeps the
    /// world's value).
    pub max_trace_distance: [Option<f32>; MAX_LEVELS],
    /// Scales every level's trace distance (after overrides): above 1 keeps
    /// finer levels further out, below 1 switches to coarser levels sooner.
    pub lod_bias: f32,
    /// The LOD hand-over blend (`--lod-blend`, on by default): each primary
    /// ray hands a level over somewhere in a band inside its trace
    /// distance, picked by a per-pixel, per-frame noise, so the TAA turns
    /// the step between a fine and a coarse level (distant grass reading
    /// darker past a ring, chunks popping as they stream) into a ramp
    /// (`trace.wgsl` `trace_lod_cut`, traversal.md "The hand-over blend").
    pub lod_blend: bool,
    /// Draw the centre crosshair.
    pub crosshair: bool,
    /// Iteration count shown as the hottest heat-map colour.
    pub heatmap_max: f32,
    /// Beam pre-pass: a conservative start distance per 8x8 tile lets
    /// primary rays skip the empty cells in front of the first hit. Hits
    /// and the image are unchanged, so it is always on; off only for
    /// `--beam-check`, which proves that.
    pub beam: bool,
    /// The lighting checker: light every other pixel in a fixed checker,
    /// half the internal pixels, and fill the others from their four
    /// neighbours on the same surface. Between full lighting and
    /// [`RenderSettings::lighting_scale`] 0.5 (a quarter of the pixels);
    /// it takes precedence over the scale. Off by default.
    pub lighting_checker: bool,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self::from_look(&lithium_core::look::LookSettings::default())
    }
}

impl RenderSettings {
    /// The torch flicker's amplitude this frame: 0 with the flicker off.
    pub fn flicker_amount(&self) -> f32 {
        if self.torch_flicker {
            self.torch_flicker_amount.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The settings a content pack's `look.toml` starts a session with;
    /// everything the look does not name at its default.
    pub fn from_look(look: &lithium_core::look::LookSettings) -> Self {
        let h = &look.haze;
        let mut atmosphere = sun::Atmosphere::earth();
        atmosphere.set_haze(h.aerosols);
        atmosphere.aerial_distance_scale = h.aerial_scale;
        let e = &look.exposure;
        Self {
            debug_view: DebugView::None,
            sun_override: None,
            sky: lithium_core::sky::SkySettings::default(),
            sun_intensity: 3.2,
            sun_color: Vec3::ONE,
            sun_radius_deg: 0.3,
            ground_color: Vec3::from_array(h.ground_albedo),
            horizon_blend: h.horizon_blend,
            haze_tint: h.sun_tint,
            sky_view: h.sky_view,
            sky_intensity: 1.0,
            atmosphere,
            exposure: 0.85,
            auto_exposure: true,
            exposure_compensation: 0.0,
            exposure_speed: 2.0,
            auto_exposure_strength: e.strength,
            auto_exposure_range: (e.range[0], e.range[1]),
            exposure_key: e.key,
            exposure_reference: e.reference_luminance,
            gi: true,
            gi_rays: 1,
            gi_distance: 48.0,
            light_pages: true,
            page_emit_bounce: true,
            sway_shadow_near: 16.0,
            light_pool_mb: 0,
            light_page_builds: 1024,
            light_refresh: 1 << 18,
            light_batch: crate::passes::light_pages::MAX_BATCH,
            light_park_mb: 2048,
            light_samples: crate::passes::light_pages::LIGHT_SAMPLES,
            light_levels: 0,
            taa: true,
            taau_sharpen: 0.25,
            upscaler: crate::upscale::Upscaler::Taau,
            upscale_masks: crate::upscale::UpscaleMasks::default(),
            specular: true,
            specular_look: look.specular,
            foliage_look: look.foliage,
            emitter_range: look.emitters.range,
            fog: true,
            clouds: true,
            fog_settings: crate::passes::fog::FogSettings {
                density: h.fog_density,
                base_height: h.fog_height,
                falloff: h.fog_falloff,
                anisotropy: h.fog_anisotropy,
                albedo: Vec3::from_array(h.fog_albedo),
                emitters: look.fog.emitters,
                emitter_step: look.fog.emitter_slices,
                emitter_range: look.fog.emitter_range,
                sky_occlusion: look.fog.sky_occlusion,
                ..crate::passes::fog::FogSettings::default()
            },
            emissive_di: true,
            gi_interleave: 1,
            denoise: true,
            temporal_alpha_min: 0.05,
            atrous_iterations: 4,
            wave_levels: 2,
            foliage_filter: false,
            color_variation: 1.0,
            variation: look.variation,
            ao: look.ao.strength > 0.0,
            ao_look: look.ao,
            bloom: look.bloom.intensity > 0.0,
            bloom_look: look.bloom,
            shadow_tint: look.tone.shadow_tint,
            caustics: look.water.caustics > 0.0,
            water_look: look.water,
            flames: look.fire.height_voxels > 0,
            fire_look: look.fire,
            smoke_look: look.smoke,
            grade: [look.tone.contrast, look.tone.saturation, look.tone.warmth],
            resolution_scale: 1.0,
            lighting_scale: 0.5,
            full_res_direct: false,
            god_rays: true,
            torch_flicker: true,
            torch_flicker_amount: lithium_core::torch::TorchSettings::default().flicker,
            torch_flicker_speed: lithium_core::torch::TorchSettings::default().flicker_speed,
            max_trace_distance: [None; MAX_LEVELS],
            lod_bias: 1.0,
            lod_blend: true,
            crosshair: true,
            heatmap_max: 160.0,
            beam: true,
            lighting_checker: false,
        }
    }

    /// Fix the sun at azimuth `azimuth` (radians, from +X towards +Z)
    /// and elevation `elevation` above the horizon (radians)
    /// ([`RenderSettings::sun_override`]).
    pub fn set_sun_angles(&mut self, azimuth: f32, elevation: f32) {
        let (se, ce) = elevation.sin_cos();
        self.sun_override = Some(Vec3::new(ce * azimuth.cos(), se, ce * azimuth.sin()));
    }

    /// `(azimuth, elevation)` in radians of the direction `dir`.
    pub fn angles_of(dir: Vec3) -> (f32, f32) {
        let d = dir.normalize_or(Vec3::Y);
        (d.z.atan2(d.x), d.y.clamp(-1.0, 1.0).asin())
    }

    /// The direction towards the sun at `hours`: the override, or the
    /// sky's sun path.
    pub fn sun_dir_at(&self, hours: f64) -> Vec3 {
        self.sun_override
            .unwrap_or_else(|| self.sky.sun.sun_dir(hours as f32))
    }

    /// The trace distance of a level whose configured distance is
    /// `configured`, after the override for `level` and the LOD bias.
    pub fn trace_distance(&self, level: usize, configured: f32) -> f32 {
        let d = self
            .max_trace_distance
            .get(level)
            .copied()
            .flatten()
            .unwrap_or(configured);
        d * self.lod_bias.max(0.0)
    }

    /// Whether the froxel fog runs this frame: on, with a medium.
    pub fn fog_active(&self) -> bool {
        self.fog && self.fog_settings.density > 0.0
    }

    /// Internal (traced) resolution for an output of `output` pixels.
    pub fn internal_size(&self, output: UVec2) -> UVec2 {
        let s = resolution_scale(self.resolution_scale);
        (output.as_vec2() * s).ceil().as_uvec2().max(UVec2::ONE)
    }

    /// Lighting resolution for an internal resolution of `internal`
    /// pixels: `internal` itself, half as wide with the lighting checker,
    /// or half of it per axis (rounded up) at [`lighting_scale`] 0.5.
    pub fn lighting_size(&self, internal: UVec2) -> UVec2 {
        if self.lighting_checker {
            UVec2::new(internal.x.div_ceil(2), internal.y).max(UVec2::ONE)
        } else if lighting_scale(self.lighting_scale) == 1.0 {
            internal
        } else {
            UVec2::new(internal.x.div_ceil(2), internal.y.div_ceil(2)).max(UVec2::ONE)
        }
    }
}

/// The resolution scales the renderer offers: simple fractions so the
/// upscale lines up evenly (1/4, 1/3, 1/2, 2/3, 3/4, 1), and 1/1.7, the
/// "balanced" mode of FSR and DLSS (`crate::upscale::UpscaleQuality`), so
/// every upscaler's usual modes can be compared.
pub const RESOLUTION_SCALES: [f32; 7] = [0.25, 1.0 / 3.0, 0.5, 1.0 / 1.7, 2.0 / 3.0, 0.75, 1.0];

/// [`RenderSettings::resolution_scale`] snapped to the nearest of
/// [`RESOLUTION_SCALES`].
pub fn resolution_scale(requested: f32) -> f32 {
    let r = if requested.is_finite() {
        requested
    } else {
        1.0
    };
    RESOLUTION_SCALES
        .into_iter()
        .min_by(|a, b| (a - r).abs().total_cmp(&(b - r).abs()))
        .unwrap_or(1.0)
}

/// How many internal pixels the lighting passes light (three tiers): a
/// quarter ([`RenderSettings::lighting_scale`] 0.5, one pixel of each 2x2
/// block), half (the lighting checker) or all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightingRes {
    /// One pixel of each 2x2 block.
    Quarter,
    /// Every other pixel in a fixed checker.
    Checker,
    /// Every pixel.
    Full,
}

impl LightingRes {
    /// Cheapest first, as the slider shows them.
    pub const ALL: [LightingRes; 3] = [
        LightingRes::Quarter,
        LightingRes::Checker,
        LightingRes::Full,
    ];

    /// The share of pixels lit, as the UI and `--lighting` write it.
    pub fn name(self) -> &'static str {
        match self {
            LightingRes::Quarter => "1/4",
            LightingRes::Checker => "1/2",
            LightingRes::Full => "1",
        }
    }

    /// Parse a [`LightingRes::name`] (or "1/1").
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "1/4" | "0.25" => Some(LightingRes::Quarter),
            "1/2" | "0.5" => Some(LightingRes::Checker),
            "1" | "1/1" => Some(LightingRes::Full),
            _ => None,
        }
    }

    /// What `s` lights.
    pub fn of(s: &RenderSettings) -> Self {
        if s.lighting_checker {
            LightingRes::Checker
        } else if lighting_scale(s.lighting_scale) < 1.0 {
            LightingRes::Quarter
        } else {
            LightingRes::Full
        }
    }

    /// Set `s` to light this share.
    pub fn apply(self, s: &mut RenderSettings) {
        s.lighting_checker = self == LightingRes::Checker;
        s.lighting_scale = if self == LightingRes::Quarter {
            0.5
        } else {
            1.0
        };
    }
}

/// [`RenderSettings::lighting_scale`] rounded to a supported value: 1 or
/// 0.5 (an integer block keeps each lighting pixel on one traced pixel's
/// ray, `CameraUniform::for_lighting`).
pub fn lighting_scale(requested: f32) -> f32 {
    if requested >= 0.75 { 1.0 } else { 0.5 }
}

/// Emission over albedo (brightest channels) from which an emitter is lit
/// by its own light alone ([`bright_emitter`]). WGSL twin:
/// `BRIGHT_EMISSION` in `common.wgsl`.
pub const BRIGHT_EMISSION: f32 = 16.0;

/// Whether material `m` is a bright emitter: what it emits outshines what
/// it could reflect (a flame, albedo 0), so it is lit by its own light
/// alone, with no rays. WGSL twin: `bright_emitter` in `common.wgsl`.
pub fn bright_emitter(m: &lithium_core::materials::GpuMaterial) -> bool {
    let e = m.emission.iter().copied().fold(0.0, f32::max);
    let a = m.albedo.iter().copied().fold(0.0, f32::max);
    e > 0.0 && e >= BRIGHT_EMISSION * a
}

/// [`RenderSettings::gi_interleave`] rounded to a supported value (1, 2, 4).
pub fn gi_interleave(requested: u32) -> u32 {
    match requested {
        0 | 1 => 1,
        2 | 3 => 2,
        _ => 4,
    }
}

mod uniform;
pub use uniform::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_emitters_that_outshine_their_albedo_are_bright() {
        use lithium_core::materials::GpuMaterial;
        let m = |albedo: [f32; 3], emission: [f32; 3]| GpuMaterial {
            albedo,
            emission,
            ..bytemuck::Zeroable::zeroed()
        };
        // A flame (the default pack's torch_flame): black, emitting.
        assert!(bright_emitter(&m([0.0; 3], [36.0, 11.0, 1.6])));
        // A glow block and lava reflect what lands on them.
        assert!(!bright_emitter(&m([1.0, 0.86, 0.62], [8.0, 4.4, 1.6])));
        assert!(!bright_emitter(&m([0.95, 0.3, 0.05], [1.6, 0.36, 0.03])));
        // Black and dark: nothing to skip for.
        assert!(!bright_emitter(&m([0.0; 3], [0.0; 3])));
    }

    #[test]
    fn lighting_size_follows_the_scale_and_the_checker() {
        let mut s = RenderSettings {
            lighting_scale: 1.0,
            ..RenderSettings::default()
        };
        let internal = UVec2::new(1281, 721);
        assert_eq!(s.lighting_size(internal), internal);
        s.lighting_scale = 0.5;
        assert_eq!(s.lighting_size(internal), UVec2::new(641, 361));
        s.lighting_scale = 0.8;
        assert_eq!(s.lighting_size(internal), internal, "rounds to 1");
        s.lighting_scale = 0.5;
        s.lighting_checker = true;
        assert_eq!(s.lighting_size(internal), UVec2::new(641, 721));
        for r in LightingRes::ALL {
            r.apply(&mut s);
            assert_eq!(LightingRes::of(&s), r);
            assert_eq!(LightingRes::from_name(r.name()), Some(r));
        }
    }

    /// A world point lands in the same caustic cell from any render origin,
    /// 1,000 km out as well.
    #[test]
    fn names_roundtrip_and_sun_angles() {
        for v in DebugView::ALL {
            assert_eq!(DebugView::from_name(v.name()), Some(v));
            assert_eq!(
                DebugView::ALL[v as usize],
                v,
                "ALL is in discriminant order"
            );
        }
        let mut s = RenderSettings::default();
        assert!(s.sun_dir_at(1.0).y < 0.0 && s.sun_dir_at(12.0).y > 0.5);
        s.set_sun_angles(0.5, 0.7);
        let (a, e) = RenderSettings::angles_of(s.sun_dir_at(1.0));
        assert!((a - 0.5).abs() < 1e-5 && (e - 0.7).abs() < 1e-5);
        s.resolution_scale = 0.5;
        assert_eq!(s.internal_size(UVec2::new(1281, 720)), UVec2::new(641, 360));
        s.resolution_scale = 0.7;
        assert_eq!(s.internal_size(UVec2::new(1200, 600)), UVec2::new(800, 400));
        for (asked, got) in [(0.3, 1.0 / 3.0), (0.8, 0.75), (0.9, 1.0), (0.1, 0.25)] {
            assert_eq!(resolution_scale(asked), got, "{asked}");
        }
    }
}
