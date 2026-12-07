//! "Copy as look.toml" for the A/B panel: the image's current look
//! ([`capture_render_look`]) written to a `looks/ab-look-N.toml` beside
//! the content pack ([`write_copy`]), for `--look`.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use lithium_content::{ContentPack, PackSource};
use lithium_core::look::{
    CameraLook, ExposureLook, FogLook, HazeLook, LookSettings, ToneLook, WaterLook,
};
use lithium_render::{Camera, RenderSettings};

/// Prefix of the files "copy as look.toml" writes.
const COPY_PREFIX: &str = "ab-look-";

/// Where "copy as look.toml" writes: a `looks` directory beside `pack`,
/// never inside it.
pub fn copy_dir(pack: &ContentPack) -> PathBuf {
    match &pack.source {
        PackSource::Dir(p) => p.parent().unwrap_or(Path::new(".")).join("looks"),
        PackSource::Builtin => PathBuf::from("looks"),
    }
}

/// Write `look` with `comment` (each line gets a `# `) to the first free
/// `ab-look-N.toml` in `dir`; returns the path.
pub fn write_copy(dir: &Path, look: &LookSettings, comment: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = (1..)
        .map(|n| dir.join(format!("{COPY_PREFIX}{n}.toml")))
        .find(|p| !p.exists())
        .expect("an unbounded range has a free name");
    let mut text = String::new();
    for line in comment.lines() {
        text.push_str("# ");
        text.push_str(line);
        text.push('\n');
    }
    text.push('\n');
    text.push_str(&look.to_toml());
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// The look `render` and `camera` show now: the fields
/// [`RenderSettings::from_look`] derives from a look read back, with
/// switched-off effects written as their "off" value (no fog density, no
/// bloom intensity, no AO strength, no flames, no caustics).
pub fn capture_render_look(render: &RenderSettings, camera: &Camera) -> LookSettings {
    let r = render;
    let f = &r.fog_settings;
    let round = |x: f32| (x * 1e4).round() / 1e4;
    let mut ao = r.ao_look;
    if !r.ao {
        ao.strength = 0.0;
    }
    let mut bloom = r.bloom_look;
    if !r.bloom {
        bloom.intensity = 0.0;
    }
    let mut fire = r.fire_look;
    if !r.flames {
        fire.height_voxels = 0;
    }
    LookSettings {
        camera: CameraLook {
            fov_deg: (camera.fov_x.to_degrees() * 1e3).round() / 1e3,
        },
        exposure: ExposureLook {
            key: r.exposure_key,
            reference_luminance: r.exposure_reference,
            strength: r.auto_exposure_strength,
            range: [r.auto_exposure_range.0, r.auto_exposure_range.1],
        },
        tone: ToneLook {
            contrast: r.grade[0],
            saturation: r.grade[1],
            warmth: r.grade[2],
            shadow_tint: r.shadow_tint,
        },
        ao,
        bloom,
        haze: HazeLook {
            aerosols: round(r.atmosphere.haze()),
            aerial_scale: r.atmosphere.aerial_distance_scale,
            fog_density: if r.fog { f.density } else { 0.0 },
            fog_height: f.base_height,
            fog_falloff: f.falloff,
            fog_anisotropy: f.anisotropy,
            fog_albedo: f.albedo.to_array(),
            ground_albedo: r.ground_color.to_array(),
            sun_tint: r.haze_tint,
            horizon_blend: r.horizon_blend,
            sky_view: r.sky_view,
        },
        variation: r.variation,
        fire,
        smoke: r.smoke_look,
        fog: FogLook {
            emitters: f.emitters,
            emitter_slices: f.emitter_step,
            emitter_range: f.emitter_range,
            sky_occlusion: f.sky_occlusion,
        },
        water: WaterLook {
            caustics: if r.caustics {
                r.water_look.caustics
            } else {
                0.0
            },
            ..r.water_look
        },
        specular: r.specular_look,
        foliage: r.foliage_look,
        emitters: lithium_core::look::EmitterLook {
            range: r.emitter_range,
        },
    }
}
