//! The look of the image: a content pack's `look.toml`, the defaults of
//! the image pipeline — the camera's field of view, exposure and the
//! display transform, the haze and the ground fog, the per-voxel colour
//! variation and the glossy surfaces. The renderer starts from these
//! (`RenderSettings::from_look`); command line flags and the overlay
//! change its copy, never the pack.

use thiserror::Error;

mod smoke;
mod waves;
pub use smoke::SmokeLook;
pub use waves::{MAX_WAVE_HEIGHT, WaterWavesLook};

/// The camera (`[camera]`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraLook {
    /// Horizontal field of view in degrees.
    pub fov_deg: f32,
}

impl Default for CameraLook {
    fn default() -> Self {
        Self { fov_deg: 90.0 }
    }
}

/// Auto exposure (`[exposure]`; the night floor is `sky.toml`'s).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExposureLook {
    /// The exposure multiplier of the reference scene (one metering
    /// `reference_luminance`): with it, the brightness of every view.
    pub key: f32,
    /// Metered scene luminance (the trimmed geometric mean of the lit
    /// scene before exposure) of the reference scene.
    pub reference_luminance: f32,
    /// How much of a metering difference from the reference the exposure
    /// follows, 0 to 1 (1: every scene ends up equally bright; 0: a fixed
    /// exposure, a cave as dark as it is).
    pub strength: f32,
    /// Bounds of the auto exposure multiplier.
    pub range: [f32; 2],
}

impl Default for ExposureLook {
    fn default() -> Self {
        Self {
            key: 0.85,
            reference_luminance: 0.065,
            strength: 0.5,
            range: [0.03, 8.0],
        }
    }
}

/// The display transform (`[tone]`): AgX (Sobotka; hue-stable, bright
/// colours desaturate gracefully towards white) with a per-pack grade
/// (a grade of 1, 1, 0 is plain AgX).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToneLook {
    /// The grade's contrast: its power in AgX's encoded domain.
    pub contrast: f32,
    /// The grade's saturation in that domain.
    pub saturation: f32,
    /// The white balance before the tone map: red up and blue down by
    /// this share.
    pub warmth: f32,
    /// The indirect light's own colour, 0 to 1 (1: as traced): below 1 it
    /// moves towards the key light's hue at the same brightness, so open
    /// shade keeps the albedo's hue or warms it instead of turning
    /// sky-blue.
    pub shadow_tint: f32,
}

impl Default for ToneLook {
    fn default() -> Self {
        Self {
            contrast: 1.0,
            saturation: 1.35,
            warmth: 0.0,
            shadow_tint: 1.0,
        }
    }
}

/// Short-range ambient occlusion (`[ao]`): contact darkness
/// the GI's filter washes out, multiplied into the indirect light.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AoLook {
    /// Reach of the AO rays in voxels of the surface's level.
    pub radius_voxels: f32,
    /// Cosine-weighted rays per pixel per frame (1 or 2).
    pub rays: u32,
    /// How much of the occlusion darkens the indirect light, 0 to 1.
    pub strength: f32,
    /// Frames the resolve averages at most.
    pub history_frames: u32,
}

impl Default for AoLook {
    fn default() -> Self {
        Self {
            radius_voxels: 4.0,
            rays: 1,
            strength: 1.0,
            history_frames: 16,
        }
    }
}

/// Bloom (`[bloom]`): a wide soft glow around bright light,
/// the sun's disc and emitters.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BloomLook {
    /// Exposed brightness (1: AgX's upper mid-tones) above which light
    /// blooms.
    pub threshold: f32,
    /// Width of the soft knee around the threshold, as a share of it.
    pub knee: f32,
    /// Share of the blooming light added back as glow.
    pub intensity: f32,
    /// Weight of each wider level against the one below it (1: every
    /// width alike; higher: a wider glow).
    pub spread: f32,
}

impl Default for BloomLook {
    fn default() -> Self {
        Self {
            threshold: 1.0,
            knee: 0.5,
            intensity: 0.1,
            spread: 1.5,
        }
    }
}

/// The air (`[haze]`): the atmosphere's aerosols and aerial perspective,
/// and the ground fog the froxel volume lights.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HazeLook {
    /// Aerosol (Mie) density relative to Earth's clear day.
    pub aerosols: f32,
    /// Aerial perspective distance scale (1 is physical).
    pub aerial_scale: f32,
    /// Ground fog extinction per metre at and below `fog_height`.
    pub fog_density: f32,
    /// Absolute height (m) below which the ground fog is densest.
    pub fog_height: f32,
    /// Height (m) over which the fog thins by e above `fog_height`.
    pub fog_falloff: f32,
    /// Henyey-Greenstein g of the fog (forward scattering > 0).
    pub fog_anisotropy: f32,
    /// Single-scattering albedo of the fog (linear).
    pub fog_albedo: [f32; 3],
    /// Albedo of the planet's ground below the horizon (linear): what
    /// the sky shows past the world's edge and bounces up into the
    /// ambient light from below.
    pub ground_albedo: [f32; 3],
    /// How much of the haze's colour (the aerial perspective, the ground
    /// fog's sky light, the horizon) turns to the sun's hue at its own
    /// brightness, 0 to 1 (0: as the atmosphere scatters it, blue-grey;
    /// higher values warm the air towards the sun).
    pub sun_tint: f32,
    /// How far the sky's horizon colour reaches down over that ground,
    /// 0 to 1 (0: the ground as the atmosphere shows it, a flat plane
    /// past the world's edge; 1: haze fading into it over a few degrees).
    pub horizon_blend: f32,
    /// Gain on the clear sky the eye sees (the sky behind the world and
    /// the clouds, and in reflections and refractions), not on the light
    /// it gives: values above 1 raise the sky into a pale, bright
    /// highlight above mid-tones. 1: physical. The gain fades to 1 while
    /// the sun sets (between 6 degrees above and below the horizon).
    pub sky_view: f32,
}

impl Default for HazeLook {
    fn default() -> Self {
        Self {
            aerosols: 1.0,
            aerial_scale: 16.0,
            fog_density: 0.003,
            fog_height: 4.0,
            fog_falloff: 12.0,
            fog_anisotropy: 0.6,
            fog_albedo: [0.9; 3],
            ground_albedo: [0.12, 0.16, 0.08],
            sun_tint: 0.0,
            horizon_blend: 0.85,
            sky_view: 1.0,
        }
    }
}

/// Per-voxel colour variation (`[variation]`), scaled per material by
/// its `variation` (`materials.toml`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VariationLook {
    /// Value (brightness) variation per voxel: +- this fraction.
    pub value: f32,
    /// Hue shift (yellow to blue-green) per voxel on grass and foliage.
    pub hue: f32,
    /// Hue shift shared by a cluster of voxels (a clump of grass, a
    /// cluster of leaves) on grass and foliage, on top of the per-voxel
    /// one.
    pub cluster_hue: f32,
    /// Edge of a cluster in level 0 voxels (a power of two, 1 to 64).
    pub cluster_voxels: u32,
}

impl Default for VariationLook {
    fn default() -> Self {
        Self {
            value: 0.08,
            hue: 0.10,
            cluster_hue: 0.04,
            cluster_voxels: 4,
        }
    }
}

/// Fire (`[fire]`): the presentation-only flames and sparks the renderer
/// draws above every voxel of a material flagged `"fire"` whose top face
/// is open; its smoke is [`SmokeLook`].
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FireLook {
    /// Tallest flame, level 0 voxels above the burning one (0: none).
    pub height_voxels: u32,
    /// How often a flame's shape changes, per second.
    pub flicker_hz: f32,
    /// Emitted radiance (linear) of a flame's core, just above the
    /// burning voxel: yellow-white.
    pub core: [f32; 3],
    /// Halfway up: orange.
    pub mid: [f32; 3],
    /// At the tip: red.
    pub tip: [f32; 3],
    /// Sparks rising above each burning voxel at a time.
    pub sparks: u32,
    /// The share of them that fly, drawn again at each spark life so the
    /// burning voxels take turns (0 to 1, keeping large fires readable
    /// without covering the flames in sparks).
    pub spark_share: f32,
    /// The flame budget: internal pixels per flame unit a frame expects
    /// to draw at most (coarser cells take over first). Fewer pixels a
    /// unit: finer far flames for more GPU.
    pub pixels_per_unit: f32,
}

impl Default for FireLook {
    fn default() -> Self {
        Self {
            height_voxels: 10,
            flicker_hz: 12.0,
            core: [14.0, 9.0, 3.0],
            mid: [10.0, 3.2, 0.5],
            tip: [3.5, 0.5, 0.08],
            sparks: 1,
            spark_share: 0.1,
            pixels_per_unit: 4.0,
        }
    }
}

/// The froxel fog's light sources beyond the sun and sky (`[fog]`):
/// emitters (torches, lava, crystals) scattering their colour into the
/// surrounding air.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FogLook {
    /// Emitters light the fog (one light sample and one short shadow ray
    /// per froxel; needs emissive lighting on).
    pub emitters: bool,
    /// Froxel slices per emitter sample in depth, 1 to 4 (2 halves the
    /// cost for slower GPUs).
    pub emitter_slices: u32,
    /// Farthest emitter that lights the air at a point (m).
    pub emitter_range: f32,
    /// The sky lights the air only where it is seen (one probe ray per
    /// froxel): a closed room or a cave holds no sky-blue haze.
    pub sky_occlusion: bool,
}

impl Default for FogLook {
    fn default() -> Self {
        Self {
            emitters: false,
            emitter_slices: 1,
            emitter_range: 16.0,
            sky_occlusion: false,
        }
    }
}

/// Emitters' light on surfaces (`[emitters]`): how far a torch, lava or
/// a crystal lights the walls around it. The emitter itself glows at any
/// distance.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmitterLook {
    /// Metres at which an emitter's light on surfaces has faded to
    /// nothing, smoothly (`(1 - (d / range)^4)^2`, as the fog's
    /// `emitter_range`); 0: no limit (the inverse square alone).
    pub range: f32,
}

impl Default for EmitterLook {
    fn default() -> Self {
        Self { range: 16.0 }
    }
}

/// Water's look (`[water]`): the caustics the sun's light makes on
/// surfaces under water and how still water's wind waves look
/// (`[water.waves]`; the waves themselves are the world's sea,
/// `wind.toml` `[sea]`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WaterLook {
    /// How strongly the caustic network modulates the sunlight on
    /// surfaces under water (0: none; 1: the bright lines carry about
    /// three times the mean, the dark cells about half).
    pub caustics: f32,
    /// Size of one caustic cell at the surface, metres.
    pub caustic_size_m: f32,
    /// How fast the network moves (cells per second, roughly).
    pub caustic_speed: f32,
    /// How clear liquids look: their absorption and scattering divided by
    /// it (1: the materials' own; presentation only).
    pub clarity: f32,
    /// Level 0 voxels of liquid a view ray into still water crosses
    /// before it stops (0: no limit): past them the water keeps the colour
    /// it has there instead of darkening on, and nothing deeper is traced.
    pub depth_cutoff_voxels: f32,
    /// Still water's wind waves.
    pub waves: WaterWavesLook,
}

impl Default for WaterLook {
    fn default() -> Self {
        Self {
            caustics: 1.0,
            caustic_size_m: 0.8,
            caustic_speed: 0.35,
            clarity: 1.0,
            depth_cutoff_voxels: 64.0,
            waves: WaterWavesLook::default(),
        }
    }
}

/// Glossy surfaces (`[specular]`): which materials reflect and how their
/// reflections look.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpecularLook {
    /// Opaque materials with a perceptual roughness below this are glossy:
    /// a traced reflection and the sun's highlight; rougher ones stay
    /// Lambertian.
    pub max_roughness: f32,
}

impl Default for SpecularLook {
    fn default() -> Self {
        Self { max_roughness: 0.5 }
    }
}

/// Trees' leaves (`[foliage]`).
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FoliageLook {
    /// The share of the sun a back face lets through (`transmission`)
    /// for every opaque material flagged both `foliage` and `tree` that
    /// sets no `transmission` of its own in `materials.toml` (a
    /// material's own value wins). 0: none.
    pub tree_transmission: f32,
}

/// A content pack's `look.toml` (see the module docs).
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LookSettings {
    /// The camera.
    pub camera: CameraLook,
    /// Auto exposure.
    pub exposure: ExposureLook,
    /// The display transform.
    pub tone: ToneLook,
    /// Short-range ambient occlusion.
    pub ao: AoLook,
    /// Bloom.
    pub bloom: BloomLook,
    /// The air.
    pub haze: HazeLook,
    /// Per-voxel colour variation.
    pub variation: VariationLook,
    /// Fire's flames and sparks.
    pub fire: FireLook,
    /// Fire's smoke.
    pub smoke: SmokeLook,
    /// The fog's emitters.
    pub fog: FogLook,
    /// How far emitters light surfaces.
    pub emitters: EmitterLook,
    /// Water's caustics.
    pub water: WaterLook,
    /// Glossy surfaces.
    pub specular: SpecularLook,
    /// Trees' leaves.
    pub foliage: FoliageLook,
}

/// Why a `look.toml` was refused.
#[derive(Debug, Error)]
pub enum LookFileError {
    /// Not valid TOML for [`LookSettings`].
    #[error("look.toml: {0}")]
    Parse(#[from] toml::de::Error),
    /// A value out of range.
    #[error("look.toml: {0}")]
    Invalid(String),
}

impl LookSettings {
    /// Parse and check a `look.toml`.
    pub fn from_toml(text: &str) -> Result<Self, LookFileError> {
        let s: Self = toml::from_str(text)?;
        s.check().map_err(LookFileError::Invalid)?;
        Ok(s)
    }

    /// Every value in range (the message names the first that is not).
    pub fn check(&self) -> Result<(), String> {
        let range = |name: &str, v: f32, lo: f32, hi: f32| {
            if v.is_finite() && (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(format!("{name} must be in {lo}..={hi}, not {v}"))
            }
        };
        range("camera.fov_deg", self.camera.fov_deg, 10.0, 170.0)?;
        let e = &self.exposure;
        range("exposure.key", e.key, 1e-4, 1e4)?;
        range(
            "exposure.reference_luminance",
            e.reference_luminance,
            1e-6,
            1e4,
        )?;
        range("exposure.strength", e.strength, 0.0, 1.0)?;
        range("exposure.range", e.range[0], 1e-6, 1e4)?;
        range("exposure.range", e.range[1], e.range[0], 1e4)?;
        let h = &self.haze;
        range("haze.aerosols", h.aerosols, 0.0, 100.0)?;
        range("haze.aerial_scale", h.aerial_scale, 0.0, 1000.0)?;
        range("haze.fog_density", h.fog_density, 0.0, 10.0)?;
        range("haze.fog_height", h.fog_height, -1e5, 1e5)?;
        range("haze.fog_falloff", h.fog_falloff, 0.01, 1e5)?;
        range("haze.fog_anisotropy", h.fog_anisotropy, -0.95, 0.95)?;
        for a in h.fog_albedo {
            range("haze.fog_albedo", a, 0.0, 1.0)?;
        }
        for a in h.ground_albedo {
            range("haze.ground_albedo", a, 0.0, 1.0)?;
        }
        range("haze.horizon_blend", h.horizon_blend, 0.0, 1.0)?;
        range("haze.sun_tint", h.sun_tint, 0.0, 1.0)?;
        range("haze.sky_view", h.sky_view, 0.0, 64.0)?;
        range("tone.shadow_tint", self.tone.shadow_tint, 0.0, 1.0)?;
        range("tone.contrast", self.tone.contrast, 0.25, 4.0)?;
        range("tone.saturation", self.tone.saturation, 0.0, 4.0)?;
        range("tone.warmth", self.tone.warmth, -0.5, 0.5)?;
        let a = &self.ao;
        range("ao.radius_voxels", a.radius_voxels, 0.5, 16.0)?;
        range("ao.rays", a.rays as f32, 1.0, 2.0)?;
        range("ao.strength", a.strength, 0.0, 1.0)?;
        range("ao.history_frames", a.history_frames as f32, 1.0, 64.0)?;
        let b = &self.bloom;
        range("bloom.threshold", b.threshold, 0.0, 64.0)?;
        range("bloom.knee", b.knee, 0.0, 1.0)?;
        range("bloom.intensity", b.intensity, 0.0, 1.0)?;
        range("bloom.spread", b.spread, 0.0, 4.0)?;
        range(
            "fog.emitter_slices",
            self.fog.emitter_slices as f32,
            1.0,
            4.0,
        )?;
        range("fog.emitter_range", self.fog.emitter_range, 0.0, 256.0)?;
        range("emitters.range", self.emitters.range, 0.0, 256.0)?;
        let f = &self.fire;
        range("fire.height_voxels", f.height_voxels as f32, 0.0, 32.0)?;
        range("fire.flicker_hz", f.flicker_hz, 0.0, 120.0)?;
        for c in [f.core, f.mid, f.tip].iter().flatten() {
            range("fire colours", *c, 0.0, 1000.0)?;
        }
        range("fire.sparks", f.sparks as f32, 0.0, 16.0)?;
        range("fire.spark_share", f.spark_share, 0.0, 1.0)?;
        range("fire.pixels_per_unit", f.pixels_per_unit, 1.0, 64.0)?;
        self.smoke.check()?;
        range("water.caustics", self.water.caustics, 0.0, 4.0)?;
        range("water.caustic_size_m", self.water.caustic_size_m, 0.1, 16.0)?;
        range("water.caustic_speed", self.water.caustic_speed, 0.0, 8.0)?;
        range("water.clarity", self.water.clarity, 0.05, 20.0)?;
        range(
            "water.depth_cutoff_voxels",
            self.water.depth_cutoff_voxels,
            0.0,
            1536.0,
        )?;
        self.water.waves.check()?;
        range(
            "specular.max_roughness",
            self.specular.max_roughness,
            0.0,
            1.0,
        )?;
        range(
            "foliage.tree_transmission",
            self.foliage.tree_transmission,
            0.0,
            1.0,
        )?;
        range("variation.value", self.variation.value, 0.0, 1.0)?;
        range("variation.hue", self.variation.hue, 0.0, 1.0)?;
        range(
            "variation.cluster_hue",
            self.variation.cluster_hue,
            0.0,
            1.0,
        )?;
        let c = self.variation.cluster_voxels;
        if !(1..=64).contains(&c) || !c.is_power_of_two() {
            return Err(format!(
                "variation.cluster_voxels must be a power of two in 1..=64, not {c}"
            ));
        }
        Ok(())
    }

    /// The settings as TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// The example pack's `look.toml`: the defaults with a header.
    pub fn default_toml() -> String {
        format!(
            "# The look of the image (docs/systems/lighting.md): the defaults of\n\
             # the image pipeline. Command line flags and the overlay change a\n\
             # session's copy.\n\n{}",
            Self::default().to_toml()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn look_round_trips_and_refuses_bad_values() {
        let d = LookSettings::default();
        assert_eq!(
            LookSettings::from_toml(&LookSettings::default_toml()).unwrap(),
            d
        );
        assert_eq!(LookSettings::from_toml("").unwrap(), d);
        for bad in [
            "[camera]\nfov_deg = 200.0\n",
            "[exposure]\nstrength = 1.5\n",
            "[tone]\ncurve = \"unknown\"\n",
            "[haze]\nfog_anisotropy = 1.0\n",
            "[sun]\nradius_deg = 1.0\n",
            "[objects]\nmotion = \"free\"\n",
            "[specular]\nmax_roughness = 1.5\n",
            "[water.waves]\nfoam_light = 9.0\n",
            "[water.waves]\nheight_max = 2.0\n",
        ] {
            assert!(LookSettings::from_toml(bad).is_err(), "{bad}");
        }
    }
}
