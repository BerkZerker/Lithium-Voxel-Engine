//! The per-frame GPU uniform the settings become (split from
//! `settings.rs`): `FrameUniform` and its flag bits, the look's
//! `LookUniform` and the caustics' world anchor. WGSL twins in
//! `common.wgsl` and `frame.wgsl`.

use bytemuck::{Pod, Zeroable};
use glam::{UVec2, Vec3};

use super::{MAX_ATROUS_ITERATIONS, RenderSettings, gi_interleave};
use crate::sun;

/// `FrameUniform.flags` bit: the composite target is not an sRGB format,
/// so the shader encodes sRGB itself.
pub const FRAME_FLAG_ENCODE_SRGB: u32 = 1;
/// `FrameUniform.flags` bit: draw the crosshair.
pub const FRAME_FLAG_CROSSHAIR: u32 = 2;
/// `FrameUniform.flags` bit: one-bounce GI on.
pub const FRAME_FLAG_GI: u32 = 4;
/// `FrameUniform.flags` bit: temporal accumulation and spatial filter on.
pub const FRAME_FLAG_DENOISE: u32 = 8;
/// `FrameUniform.flags` bit: discard the temporal history this frame.
pub const FRAME_FLAG_HISTORY_RESET: u32 = 16;
/// `FrameUniform.flags` bit: primary rays use the beam pre-pass tiles.
pub const FRAME_FLAG_BEAM: u32 = 32;
// FrameUniform.flags bit 64 is unused (reserved).
/// `FrameUniform.flags` bit: ReSTIR DI lights the frame from emissive
/// voxels (set by the renderer while lights exist; the temporal pass adds
/// its light, bounce rays skip the emission it covers).
pub const FRAME_FLAG_EMISSIVE_DI: u32 = 128;
/// `FrameUniform.flags` bit: the composite applies the froxel fog.
pub const FRAME_FLAG_FOG: u32 = 256;
/// `FrameUniform.flags` bit: the composite adds the GGX specular light.
pub const FRAME_FLAG_SPECULAR: u32 = 512;
/// `FrameUniform.flags` bit: the composite shows the TAA output.
pub const FRAME_FLAG_TAA: u32 = 1024;
/// `FrameUniform.flags` bit, internal frame: the primary pass also writes
/// the lighting checker's G-buffer ([`RenderSettings::lighting_checker`];
/// set by the renderer).
pub const FRAME_FLAG_LIGHT_CHECKER: u32 = 2048;
/// `FrameUniform.flags` bit, lighting frame: the lighting passes run in
/// the checker's half-width image (`frame.wgsl` `view_pixel`; set by
/// `passes::light_res`).
pub const FRAME_FLAG_CHECKER_SPACE: u32 = 4096;
// FrameUniform.flags bit 8192 is unused (reserved).
/// `FrameUniform.flags` bit: TAA on below the output resolution: the TAA
/// pass upscales into an output-size history (`taa.wgsl` `taau`) and the
/// composite shows it pixel for pixel.
pub const FRAME_FLAG_TAAU: u32 = 16384;
/// `FrameUniform.flags` bit: lighting runs at half resolution
/// ([`RenderSettings::lighting_scale`] 0.5): the primary pass also writes
/// the lighting G-buffer at the top-left pixel of each 2x2 block. Never
/// set in the lighting frame's own uniform.
pub const FRAME_FLAG_LIGHT_HALF: u32 = 32768;
/// `FrameUniform.flags` bit: lighting runs at half resolution with the
/// sun at the internal one ([`RenderSettings::full_res_direct`]): the
/// half-resolution passes leave the sun out of the direct light and the
/// upsample adds the full-resolution sun (`lighting.wgsl`
/// `main_full`). Set by the renderer, in both frame uniforms.
pub const FRAME_FLAG_DIRECT_FULL: u32 = 131072;
// FrameUniform.flags bit 262144 is unused (the AO pass reads a settled
// face's AO from its light page entry whenever pages run, live near
// anything moving).
// FrameUniform.flags bit 1 << 24 is unused (under-water rendering always
// uses single scattering).
/// `FrameUniform.flags` bit: [`RenderSettings::lod_blend`], the LOD
/// hand-over blend (set by default; `trace.wgsl` `trace_lod_cut`).
pub const FRAME_FLAG_LOD_BLEND: u32 = 1 << 25;
/// `FrameUniform.flags` bit: [`RenderSettings::page_emit_bounce`] off,
/// the baked emitter light without its bounces (`emissive.wgsl`
/// `baked_emitters`; clear by default).
pub const FRAME_FLAG_NO_EMIT_BOUNCE: u32 = 1 << 27;
// FrameUniform.flags bit 1 << 28 is unused (unseen bounce faces use the
// openness estimate).

/// Per-frame settings for the shaders.
///
/// WGSL twin: `FrameUniform` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct FrameUniform {
    /// Unit direction towards the key light: the sun, or the moon at
    /// night ([`sun::SkyLights`]).
    pub sun_dir: [f32; 3],
    /// Key light irradiance scale.
    pub sun_intensity: f32,
    /// Key light colour after the atmosphere (zero below the horizon).
    pub sun_color: [f32; 3],
    /// Manual exposure multiplier before tone mapping.
    pub exposure: f32,
    /// Output (surface) size.
    pub output_size: [u32; 2],
    /// Internal (traced) size.
    pub internal_size: [u32; 2],
    /// Frame counter.
    pub frame: u32,
    /// `FRAME_FLAG_*` bits.
    pub flags: u32,
    /// Iterations mapped to the hottest heat-map colour.
    pub heatmap_max: f32,
    /// Diffuse bounce rays per pixel.
    pub gi_rays: u32,
    /// Tangent of the sun's angular radius (shadow ray jitter).
    pub sun_tan_radius: f32,
    /// Cosine of the angular radius of the *drawn* sun disc.
    pub sun_disc_cos: f32,
    /// Lower bound of the temporal blend factor.
    pub temporal_alpha_min: f32,
    /// À-trous iterations (0 = temporal only).
    pub atrous_iterations: u32,
    /// [`RenderSettings::taau_sharpen`], clamped to 0..=1.
    pub taau_sharpen: f32,
    /// Longest bounce ray (m).
    pub gi_distance: f32,
    /// Pixels per bounce sample (1, 2 or 4), see [`gi_interleave`].
    pub gi_interleave: u32,
    /// [`DebugView`] as u32.
    pub debug_view: u32,
    /// The wind's global term ([`crate::wind::WindUniform`], set by the
    /// renderer after [`FrameUniform::new`]). Offset 96.
    pub wind: crate::wind::WindUniform,
    /// The look's per-frame terms. Offset 176.
    pub look: LookUniform,
    /// The caustic network's world anchor (set by the renderer,
    /// [`CausticOrigin::new`]). Offset 288.
    pub caustic: CausticOrigin,
}

/// The render origin in caustic cells, per layer of the caustic network:
/// whole cells (wrapping `i32`) and the fraction, computed in `f64` so the
/// pattern stays fixed to the world at any distance.
///
/// WGSL twin: `CausticOrigin` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CausticOrigin {
    /// Whole cells of the first layer (x, z).
    pub cell_a: [i32; 2],
    /// Whole cells of the second layer (the first scaled by
    /// [`CAUSTIC_LAYER_SCALE`] and offset by [`CAUSTIC_LAYER_OFFSET`]).
    pub cell_b: [i32; 2],
    /// The first layer's fraction of a cell.
    pub frac_a: [f32; 2],
    /// The second layer's fraction of a cell.
    pub frac_b: [f32; 2],
}

const _: () = assert!(size_of::<CausticOrigin>() == 32);

/// Scale of the caustic network's second layer (`caustics.wgsl`).
pub const CAUSTIC_LAYER_SCALE: f64 = 1.6;
/// Offset of the second layer, cells (`caustics.wgsl`).
pub const CAUSTIC_LAYER_OFFSET: [f64; 2] = [3.1, 7.7];

impl CausticOrigin {
    /// The anchor for render origin `origin` (world metres) and cells of
    /// `cell_m` metres.
    pub fn new(origin: glam::DVec3, cell_m: f32) -> Self {
        let split = |v: f64| {
            let w = v.floor();
            (w as i64 as i32, (v - w) as f32)
        };
        let s = cell_m.max(1e-3) as f64;
        let (ax, fx) = split(origin.x / s);
        let (az, fz) = split(origin.z / s);
        let [ox, oz] = CAUSTIC_LAYER_OFFSET;
        let (bx, gx) = split(origin.x / s * CAUSTIC_LAYER_SCALE + ox);
        let (bz, gz) = split(origin.z / s * CAUSTIC_LAYER_SCALE + oz);
        Self {
            cell_a: [ax, az],
            cell_b: [bx, bz],
            frac_a: [fx, fz],
            frac_b: [gx, gz],
        }
    }
}

/// The look's terms in [`FrameUniform`] (`look.toml`).
///
/// WGSL twin: `LookUniform` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct LookUniform {
    /// Per-voxel value variation (+- fraction) per unit of a material's
    /// `variation`, times [`RenderSettings::color_variation`].
    pub variation_value: f32,
    /// Per-voxel hue shift on grass and foliage, likewise.
    pub variation_hue: f32,
    /// How far the horizon's colour reaches down over the planet's
    /// ground below it (`sky.wgsl` `sky_clear`).
    pub horizon_blend: f32,
    /// Reach of the AO rays, voxels of the surface's level.
    pub ao_radius: f32,
    /// How much of the occlusion darkens the indirect light.
    pub ao_strength: f32,
    /// AO rays per pixel.
    pub ao_rays: u32,
    /// Frames the AO resolve averages at most.
    pub ao_history: u32,
    /// How much of the indirect light keeps its own colour (1: as
    /// traced; the rest takes the key light's hue).
    pub shadow_tint: f32,
    /// Bloom: the exposed brightness above which light blooms.
    pub bloom_threshold: f32,
    /// Bloom: the soft knee's half width, exposed.
    pub bloom_knee: f32,
    /// Bloom: the glow's scale over the chain's total weight (0: off).
    pub bloom_intensity: f32,
    /// Bloom: the weight of each wider level against the one below.
    pub bloom_spread: f32,
    /// How much of the haze's colour turns to the sun's hue.
    pub haze_tint: f32,
    /// Per-cluster hue shift on grass and foliage, likewise.
    pub variation_cluster_hue: f32,
    /// log2 of the cluster edge in level 0 voxels.
    pub variation_cluster_shift: u32,
    /// Gain on the clear sky as seen ([`RenderSettings::sky_view`]).
    pub sky_view: f32,
    /// Caustic strength on surfaces under water (0: off;
    /// [`RenderSettings::caustics`], `look.toml` `[water]`).
    pub caustics: f32,
    /// Size of one caustic cell, metres.
    pub caustic_size: f32,
    /// Caustic animation speed (cells per second, roughly).
    pub caustic_speed: f32,
    /// Depth of the camera below a still water surface, metres (0 above
    /// water; set by the renderer from the world, `water::camera_depth`).
    pub water_depth: f32,
    /// Opaque materials with a roughness below this are glossy (`look.toml`
    /// `[specular] max_roughness`).
    pub specular_max_roughness: f32,
    /// The torch flicker's amplitude while it is on, else 0
    /// ([`RenderSettings::torch_flicker_amount`]).
    pub flicker: f32,
    /// [`RenderSettings::light_levels`] (0: off).
    pub light_levels: u32,
    /// The flicker's clock, seconds (the renderer sets it: the light
    /// list's `time_s`).
    pub flicker_time: f32,
    /// Longest path a view ray into still water crosses, metres (0: no
    /// limit; `look.toml` `[water] depth_cutoff_voxels`).
    pub water_cutoff: f32,
    /// A trough's darkening per metre under the surface (`[water.waves]
    /// trough_shade`).
    pub wave_trough: f32,
    /// A wave's white water's light over a lit face's (`[water.waves]
    /// foam_light`).
    pub wave_foam_light: f32,
    /// Padding to 16 bytes (the WGSL struct's size).
    pub _pad: f32,
}

const _: () = assert!(size_of::<LookUniform>() == 112);

/// Hermite step from 0 at `a` to 1 at `b`.
fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

const _: () = assert!(size_of::<FrameUniform>() == 320);

/// Smallest drawn sun disc radius (degrees): the physical 0.27 degrees is
/// barely a pixel at 1080p.
const MIN_DISC_RADIUS_DEG: f32 = 0.6;

impl FrameUniform {
    /// Build from settings and the frame's sky lights. `history_reset`
    /// drops the temporal history this frame (`Renderer::reset_history`,
    /// a one-shot).
    pub fn new(
        s: &RenderSettings,
        lights: &sun::SkyLights,
        output: UVec2,
        internal: UVec2,
        frame: u32,
        encode_srgb: bool,
        history_reset: bool,
    ) -> Self {
        let mut flags = 0;
        if encode_srgb {
            flags |= FRAME_FLAG_ENCODE_SRGB;
        }
        if s.crosshair {
            flags |= FRAME_FLAG_CROSSHAIR;
        }
        if s.gi {
            flags |= FRAME_FLAG_GI;
        }
        if s.denoise {
            flags |= FRAME_FLAG_DENOISE;
        }
        if history_reset {
            flags |= FRAME_FLAG_HISTORY_RESET;
        }
        if s.beam {
            flags |= FRAME_FLAG_BEAM;
        }
        if s.fog_active() {
            flags |= FRAME_FLAG_FOG;
        }
        if s.specular {
            flags |= FRAME_FLAG_SPECULAR;
        }
        if s.taa {
            flags |= FRAME_FLAG_TAA;
            if output != internal {
                flags |= FRAME_FLAG_TAAU;
            }
        }
        if s.lod_blend {
            flags |= FRAME_FLAG_LOD_BLEND;
        }
        if !s.page_emit_bounce {
            flags |= FRAME_FLAG_NO_EMIT_BOUNCE;
        }
        let radius = lights.key_radius_deg.clamp(0.0, 10.0).to_radians();
        let disc = lights.key_radius_deg.max(MIN_DISC_RADIUS_DEG).to_radians();
        Self {
            sun_dir: lights.key_dir.normalize_or(Vec3::Y).to_array(),
            sun_intensity: lights.key_intensity.max(0.0),
            sun_color: lights.key_color.to_array(),
            exposure: s.exposure.max(0.0),
            debug_view: s.debug_view as u32,
            output_size: output.to_array(),
            internal_size: internal.to_array(),
            frame,
            flags,
            heatmap_max: s.heatmap_max.max(1.0),
            gi_rays: s.gi_rays.clamp(1, 16),
            sun_tan_radius: radius.tan(),
            sun_disc_cos: disc.cos(),
            temporal_alpha_min: s.temporal_alpha_min.clamp(0.001, 1.0),
            atrous_iterations: s.atrous_iterations.min(MAX_ATROUS_ITERATIONS),
            // Upscalers other than the engine's TAA sharpen their own
            // output (or not at all): the composite leaves it alone.
            taau_sharpen: if s.upscaler.composite_sharpens() {
                s.taau_sharpen.clamp(0.0, 1.0)
            } else {
                0.0
            },
            gi_distance: s.gi_distance.max(0.1),
            gi_interleave: gi_interleave(s.gi_interleave),
            wind: crate::wind::WindUniform::OFF,
            look: LookUniform {
                variation_value: s.variation.value * s.color_variation.max(0.0),
                variation_hue: s.variation.hue * s.color_variation.max(0.0),
                horizon_blend: s.horizon_blend.clamp(0.0, 1.0),
                ao_radius: s.ao_look.radius_voxels.clamp(0.5, 16.0),
                ao_strength: if s.ao {
                    s.ao_look.strength.clamp(0.0, 1.0)
                } else {
                    0.0
                },
                ao_rays: s.ao_look.rays.clamp(1, 2),
                ao_history: s.ao_look.history_frames.clamp(1, 64),
                shadow_tint: s.shadow_tint.clamp(0.0, 1.0),
                bloom_threshold: s.bloom_look.threshold.max(0.0),
                bloom_knee: s.bloom_look.threshold.max(0.0) * s.bloom_look.knee.clamp(0.0, 1.0),
                bloom_intensity: if s.bloom {
                    s.bloom_look.intensity.clamp(0.0, 1.0)
                        / crate::passes::bloom::chain_weight(s.bloom_look.spread)
                } else {
                    0.0
                },
                bloom_spread: s.bloom_look.spread.clamp(0.0, 4.0),
                haze_tint: s.haze_tint.clamp(0.0, 1.0),
                variation_cluster_hue: s.variation.cluster_hue * s.color_variation.max(0.0),
                variation_cluster_shift: s.variation.cluster_voxels.clamp(1, 64).ilog2(),
                // The gain fades out with the sun between 6 degrees above
                // and below the horizon: the night sky stays blue-black.
                sky_view: 1.0
                    + (s.sky_view.clamp(0.0, 64.0) - 1.0)
                        * smoothstep(-6f32.to_radians(), 6f32.to_radians(), lights.sun_elevation),
                caustics: if s.caustics {
                    s.water_look.caustics.clamp(0.0, 4.0)
                } else {
                    0.0
                },
                caustic_size: s.water_look.caustic_size_m.clamp(0.1, 16.0),
                caustic_speed: s.water_look.caustic_speed.clamp(0.0, 8.0),
                water_depth: 0.0,
                specular_max_roughness: s.specular_look.max_roughness.clamp(0.0, 1.0),
                flicker: s.flicker_amount(),
                light_levels: s.light_levels,
                flicker_time: 0.0,
                water_cutoff: s.water_look.depth_cutoff_voxels.clamp(0.0, 1536.0)
                    / lithium_core::consts::VOXELS_PER_METER as f32,
                wave_trough: s.water_look.waves.trough_shade.clamp(0.0, 8.0),
                wave_foam_light: s.water_look.waves.foam_light.clamp(0.0, 8.0),
                _pad: 0.0,
            },
            caustic: CausticOrigin::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caustic_cells_are_fixed_to_the_world() {
        let size = 0.8f32;
        for base in [glam::DVec3::ZERO, glam::DVec3::new(1.0e6, 0.0, -4.7e5)] {
            let point = base + glam::DVec3::new(13.3, 0.0, -7.9);
            let mut cells = Vec::new();
            for step in 0..4 {
                let origin = base + glam::DVec3::new(-24.0 + 4.0 * step as f64, 0.0, -24.0);
                let o = CausticOrigin::new(origin, size);
                // As caustics.wgsl does: render-relative cells plus the
                // fraction, the whole cells added to the floor.
                let p = ((point - origin) / size as f64).as_vec3();
                let la = glam::Vec2::new(p.x, p.z) + glam::Vec2::from(o.frac_a);
                let ca = la.floor().as_ivec2() + glam::IVec2::from(o.cell_a);
                let lb = glam::Vec2::new(p.x, p.z) * CAUSTIC_LAYER_SCALE as f32
                    + glam::Vec2::from(o.frac_b);
                let cb = lb.floor().as_ivec2() + glam::IVec2::from(o.cell_b);
                cells.push((ca, cb));
            }
            assert!(cells.windows(2).all(|w| w[0] == w[1]), "{cells:?}");
        }
    }

    #[test]
    fn taau_flag_only_below_the_output_size() {
        let s = RenderSettings::default();
        let lights = crate::sun::SkyLights::new(&s, 12.0);
        let out = UVec2::new(1920, 1080);
        let full = FrameUniform::new(&s, &lights, out, out, 0, true, false);
        assert_eq!(full.flags & FRAME_FLAG_TAAU, 0);
        let scaled = FrameUniform::new(&s, &lights, out, UVec2::new(1287, 724), 0, true, false);
        assert_ne!(scaled.flags & FRAME_FLAG_TAAU, 0);
    }

    #[test]
    fn frame_uniform_flags() {
        let mut s = RenderSettings::default();
        let size = UVec2::new(64, 32);
        let f = FrameUniform::new(
            &s,
            &sun::SkyLights::new(&s, 12.0),
            size,
            size,
            0,
            true,
            false,
        );
        assert_eq!(
            f.flags,
            FRAME_FLAG_ENCODE_SRGB
                | FRAME_FLAG_CROSSHAIR
                | FRAME_FLAG_GI
                | FRAME_FLAG_DENOISE
                | FRAME_FLAG_BEAM
                | FRAME_FLAG_FOG
                | FRAME_FLAG_SPECULAR
                | FRAME_FLAG_TAA
                | FRAME_FLAG_LOD_BLEND
        );
        // The LOD hand-over blend is on by default and only sets its bit.
        s.lod_blend = false;
        let no_blend = FrameUniform::new(
            &s,
            &sun::SkyLights::new(&s, 12.0),
            size,
            size,
            0,
            true,
            false,
        );
        assert_eq!(no_blend.flags, f.flags & !FRAME_FLAG_LOD_BLEND);
        s.lod_blend = false;
        s.gi = false;
        s.fog = false;
        s.specular = false;
        s.taa = false;
        s.beam = false;
        s.denoise = false;
        s.crosshair = false;
        s.atrous_iterations = 99;
        let f = FrameUniform::new(
            &s,
            &sun::SkyLights::new(&s, 12.0),
            size,
            size,
            0,
            false,
            true,
        );
        assert_eq!(f.flags, FRAME_FLAG_HISTORY_RESET);
        assert_eq!(f.atrous_iterations, MAX_ATROUS_ITERATIONS);
        assert!(f.sun_disc_cos < 1.0 && f.sun_tan_radius > 0.0);
    }
}
