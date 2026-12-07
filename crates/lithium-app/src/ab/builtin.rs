//! The reference client's A/B fields: live tuning and performance
//! switches in panel order. Player-facing settings live in the settings
//! menu.

use lithium_render::settings::RESOLUTION_SCALES;

use super::{AbField, AbKind, AbRegistry, AbValue};

pub(super) fn names<'a>(it: impl IntoIterator<Item = &'a str>) -> AbKind {
    AbKind::Choice(it.into_iter().map(str::to_owned).collect())
}

pub(super) fn index(v: AbValue) -> usize {
    match v {
        AbValue::Index(i) => i,
        AbValue::Bool(b) => b as usize,
        AbValue::Number(x) => x.max(0.0) as usize,
    }
}

pub(super) fn on(v: AbValue) -> bool {
    match v {
        AbValue::Bool(b) => b,
        AbValue::Index(i) => i != 0,
        AbValue::Number(x) => x != 0.0,
    }
}

pub(super) fn number(v: AbValue) -> f32 {
    match v {
        AbValue::Number(x) => x,
        AbValue::Bool(b) => b as u32 as f32,
        AbValue::Index(i) => i as f32,
    }
}

pub(super) fn status(name: &str, on_off: bool) -> String {
    format!("{name} {}", if on_off { "on" } else { "off" })
}

/// The "upscaler" choice (`lithium_render::upscale`): every built-in
/// upscaler; those this build or GPU cannot run are refused (greyed),
/// and the build's reason shows in the option's name.
fn upscaler_field() -> AbField {
    use lithium_render::upscale::{Upscaler, unavailable_reason};
    let options = Upscaler::BUILTIN.map(|u| match u.compiled() {
        Ok(()) => u.label().to_owned(),
        Err(why) => format!("{} ({why})", u.label()),
    });
    AbField::live(
        "Quality",
        "upscaler",
        AbKind::Choice(options.to_vec()),
        |t| {
            let u = t.render.upscaler;
            AbValue::Index(Upscaler::BUILTIN.iter().position(|&b| b == u).unwrap_or(0))
        },
        |t, v| {
            let u = Upscaler::BUILTIN[index(v).min(Upscaler::BUILTIN.len() - 1)];
            t.render.upscaler = u;
            format!("upscaler {}", u.label())
        },
    )
    .accepting(
        |_, v| {
            Upscaler::BUILTIN
                .get(index(v))
                .is_some_and(|&u| unavailable_reason(u).is_none())
        },
        "cannot run here (the log names why: build feature, GPU or platform; docs/systems/upscaling.md)",
    )
    .help("What turns the traced image into the window's: TAA (the engine's own, upscaling below 100 %), FSR 1 (TAA, then AMD's spatial EASU and RCAS), FSR 3 (AMD's temporal upscaler 3.1, WGSL port), DLSS and DLSS Ray Reconstruction (NVIDIA, --features dlss), MetalFX (Apple, --features metalfx). Sharpen strength applies to each")
    .flag("--upscaler")
}

/// The built-in fields. The player settings among the old choices (quality
/// preset, lighting quality, full-resolution sun, sharpness, god rays, fog
/// emitter slices, torch flicker, clouds) are the settings menu's Video tab
/// (`crate::menu`), the time of day the pause menu's World tab.
pub fn builtin() -> AbRegistry {
    let mut r = AbRegistry::default();
    r.push(
        AbField::live(
            "Quality",
            "resolution scale",
            names(["25 %", "33 %", "50 %", "59 %", "67 %", "75 %", "100 %"]),
            |t| {
                let s = lithium_render::settings::resolution_scale(t.render.resolution_scale);
                AbValue::Index(
                    RESOLUTION_SCALES
                        .iter()
                        .position(|&x| x == s)
                        .unwrap_or(RESOLUTION_SCALES.len() - 1),
                )
            },
            |t, v| {
                t.render.resolution_scale =
                    RESOLUTION_SCALES[index(v).min(RESOLUTION_SCALES.len() - 1)];
                format!(
                    "resolution scale {:.0} %",
                    t.render.resolution_scale * 100.0
                )
            },
        )
        .help("Render scale: traced resolution as a fraction of the window (the upscaler fills the rest; 59 % is FSR's and DLSS's balanced mode)")
        .flag("--resolution-scale"),
    );
    r.push(upscaler_field());
    r.push(
        AbField::live(
            "Sky and water",
            "caustics",
            AbKind::Toggle,
            |t| AbValue::Bool(t.render.caustics),
            |t, v| {
                t.render.caustics = on(v);
                status("caustics", on(v))
            },
        )
        .flag("--caustics"),
    );
    r.push(
        AbField::live(
            "Quality",
            "LOD hand-over blend",
            AbKind::Toggle,
            |t| AbValue::Bool(t.render.lod_blend),
            |t, v| {
                t.render.lod_blend = on(v);
                status("LOD hand-over blend", on(v))
            },
        )
        .help("On: each pixel hands a level over to the next coarser one somewhere in a band inside its trace distance (a quarter of it), by a noise that changes each frame, so the TAA ramps from fine to coarse instead of stepping (distant grass reading darker past a ring). Off: the hand-over exactly at the trace distance")
        .flag("--lod-blend"),
    );
    push_sky_fire_and_trees(&mut r);
    super::water_fields::push_look(&mut r);
    super::glider_fields::push(&mut r);
    super::smoke_fields::push(&mut r);
    r
}

/// The clouds' coverage and reach and the flames' density, saved to the
/// pack's `sky.toml` and `look.toml` by "save to pack".
fn push_sky_fire_and_trees(r: &mut AbRegistry) {
    r.push(
        AbField::live(
            "Sky and water",
            "cloud coverage",
            AbKind::Range { min: 0.0, max: 1.0 },
            |t| AbValue::Number(t.render.sky.clouds.coverage),
            |t, v| {
                t.render.sky.clouds.coverage = number(v).clamp(0.0, 1.0);
                format!("cloud coverage {:.2}", t.render.sky.clouds.coverage)
            },
        )
        .help("Share of the sky the cloud field fills: 0 clear, 1 overcast (sky.toml [clouds] coverage)")
        .flag("--cloud-coverage")
        .pack("sky.toml", "clouds", "coverage"),
    );
    r.push(
        AbField::live(
            "Sky and water",
            "cloud reach",
            AbKind::Range { min: 0.5, max: 3.0 },
            |t| AbValue::Number(t.render.sky.clouds.reach),
            |t, v| {
                t.render.sky.clouds.reach = number(v).clamp(0.25, 8.0);
                format!("cloud reach {:.2}", t.render.sky.clouds.reach)
            },
        )
        .help("How far the clouds reach as a multiple of the terrain's reach (sky.toml [clouds] reach; 1: whole over the loaded world). Farther adds coarser cloud levels, up to 6, the same big cells near the camera: more GPU time and about 20 MB of GPU memory a level")
        .pack("sky.toml", "clouds", "reach"),
    );
    r.push(
        AbField::live(
            "Fire",
            "flame density",
            AbKind::Range { min: 2.0, max: 8.0 },
            |t| AbValue::Number(t.render.fire_look.pixels_per_unit),
            |t, v| {
                t.render.fire_look.pixels_per_unit = number(v).clamp(1.0, 64.0);
                format!(
                    "flames: {:.1} pixels a unit",
                    t.render.fire_look.pixels_per_unit
                )
            },
        )
        .help("Internal pixels per flame unit of the frame's budget (look.toml [fire] pixels_per_unit): fewer pixels a unit draw far flames finer for more GPU time; more go coarser sooner (blockier from 40-60 m, sparks like confetti)")
        .pack("look.toml", "fire", "pixels_per_unit"),
    );
    r.push(
        AbField::live(
            "Fire",
            "spark share",
            AbKind::Range { min: 0.0, max: 1.0 },
            |t| AbValue::Number(t.render.fire_look.spark_share),
            |t, v| {
                t.render.fire_look.spark_share = number(v).clamp(0.0, 1.0);
                format!("sparks: {:.2} of the burning voxels", t.render.fire_look.spark_share)
            },
        )
        .help("The share of burning voxels whose spark flies at a time, drawn again each spark life (look.toml [fire] spark_share): 1 sends one from every burning voxel, which covers a big fire's flames")
        .pack("look.toml", "fire", "spark_share"),
    );
    r.push(
        AbField::live(
            "Trees",
            "leaf transmission",
            AbKind::Range { min: 0.0, max: 1.0 },
            |t| AbValue::Number(t.render.foliage_look.tree_transmission),
            |t, v| {
                t.render.foliage_look.tree_transmission = number(v).clamp(0.0, 1.0);
                format!(
                    "leaf transmission {:.2}",
                    t.render.foliage_look.tree_transmission
                )
            },
        )
        .help("Share of the sun a tree leaf's back face lets through, for leaves without a transmission of their own in materials.toml (look.toml [foliage] tree_transmission): 0 none, higher lights a canopy's underside green. Costs a little lighting time while above 0")
        .pack("look.toml", "foliage", "tree_transmission"),
    );
}
