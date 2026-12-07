//! The A/B panel's water fields (`docs/systems/settings.md` "A/B panel"):
//! the "Water" group's live look choices on [`super::water::WaterLive`],
//! and the still water's waves: the world's sea and its look.

use super::builtin::{number, on, status};
use super::{AbField, AbKind, AbRegistry, AbTarget, AbValue};
use lithium_core::CommandKind;
use lithium_core::sea::SeaSettings;
use lithium_render::passes::spray::water::{WATER_SPRAY_MAX, WATER_SPRAY_MIN};

const GROUP: &str = "Water";

/// Change the world's sea through its command.
fn set_sea(t: &mut AbTarget<'_>, change: impl FnOnce(&mut SeaSettings)) {
    let mut sea = t.world.sea;
    change(&mut sea);
    if let Err(e) = t.world.issue(CommandKind::SetSea(sea)) {
        log::warn!("the sea was not changed: {e}");
    }
}

/// A live range field on the scene's water look: `get` reads the value,
/// `set` writes it (clamped to `min..=max`).
fn range(
    name: &'static str,
    min: f32,
    max: f32,
    get: fn(&AbTarget<'_>) -> f32,
    set: fn(&mut AbTarget<'_>, f32),
) -> AbField {
    AbField::live(
        GROUP,
        name,
        AbKind::Range { min, max },
        move |t| AbValue::Number(get(t)),
        move |t, v| {
            let x = number(v).clamp(min, max);
            set(t, x);
            format!("{name} {x:.2}")
        },
    )
}

/// A live toggle on the scene's water look.
fn toggle(
    name: &'static str,
    get: fn(&AbTarget<'_>) -> bool,
    set: fn(&mut AbTarget<'_>, bool),
) -> AbField {
    AbField::live(
        GROUP,
        name,
        AbKind::Toggle,
        move |t| AbValue::Bool(get(t)),
        move |t, v| {
            set(t, on(v));
            status(name, on(v))
        },
    )
}

/// A slider of the sea (`wind.toml` `[sea]`) or of its look (`look.toml`
/// `[water.waves]`): its label, range, getter and setter, its pack key
/// and its help.
///
/// The sea is the world's (its waves push what floats and swims), so its
/// sliders change it through [`CommandKind::SetSea`].
type WaveField = (
    &'static str,
    f32,
    f32,
    fn(&AbTarget<'_>) -> f32,
    fn(&mut AbTarget<'_>, f32),
    &'static str,
    &'static str,
);

/// The "Water" group's live fields: spray, white rings, falls and the
/// moving water's drawing.
pub(crate) fn push_look(r: &mut AbRegistry) {
    let sea: [WaveField; 10] = [
        (
            "wave height per (m/s)^power",
            0.0,
            0.0625,
            |t| t.world.sea.height_per_ms,
            |t, x| set_sea(t, |s| s.height_per_ms = x),
            "height_per_ms",
            "The sea's significant height for the wind: this times the wind (m/s) to wind.toml [sea] height_power, metres (TFL 0.01325 with 2.17: a calm 3 m/s 0.14 m, a storm's 13.5 m/s 3.75 m)",
        ),
        (
            "wave height max m",
            0.0,
            lithium_core::sea::MAX_SEA_HEIGHT_M,
            |t| t.world.sea.height_max_m,
            |t, x| set_sea(t, |s| s.height_max_m = x),
            "height_max_m",
            "The sea's largest significant height, metres (wind.toml [sea] height_max_m)",
        ),
        (
            "wave steepness",
            0.005,
            0.15,
            |t| t.world.sea.steepness,
            |t, x| set_sea(t, |s| s.steepness = x),
            "steepness",
            "Significant height over peak wavelength: higher is shorter, steeper waves (a real wind sea 0.02-0.05; wind.toml [sea] steepness)",
        ),
        (
            "swell share",
            0.0,
            1.0,
            |t| t.world.sea.swell,
            |t, x| set_sea(t, |s| s.swell = x),
            "swell",
            "The share of the sea's height in a long-crested swell rolling under the wind sea's chop: 0 a wind sea only, 1 swell only (wind.toml [sea] swell)",
        ),
        (
            "swell steepness",
            0.005,
            0.15,
            |t| t.world.sea.swell_steepness,
            |t, x| set_sea(t, |s| s.swell_steepness = x),
            "swell_steepness",
            "The swell's significant height over its peak wavelength: higher is shorter, steeper swell (wind.toml [sea] swell_steepness)",
        ),
        (
            "swell spread",
            1.0,
            128.0,
            |t| t.world.sea.swell_spread,
            |t, x| set_sea(t, |s| s.swell_spread = x),
            "swell_spread",
            "How narrowly the swell follows the wind: the s of cos^2s, 32 and up long parallel crests (wind.toml [sea] swell_spread)",
        ),
        (
            "wave choppiness",
            0.0,
            2.0,
            |t| t.world.sea.choppiness,
            |t, x| set_sea(t, |s| s.choppiness = x),
            "choppiness",
            "How far crests lean in over the troughs: 0 round swells, 1 sharp crests and broad troughs, past 1.5 crests fold (wind.toml [sea] choppiness)",
        ),
        (
            "wave spread",
            1.0,
            32.0,
            |t| t.world.sea.spread,
            |t, x| set_sea(t, |s| s.spread = x),
            "spread",
            "How narrowly the waves follow the wind: the s of cos^2s, 2 a confused sea, 16 long-crested swell (wind.toml [sea] spread)",
        ),
        (
            "wave shoal ratio",
            0.05,
            1.0,
            |t| t.world.sea.shoal_ratio,
            |t, x| set_sea(t, |s| s.shoal_ratio = x),
            "shoal_ratio",
            "The highest a crest stands per metre of water under it (real waves break near 0.78; wind.toml [sea] shoal_ratio)",
        ),
        (
            "wave shoal depth m",
            0.0625,
            32.0,
            |t| t.world.sea.shoal_depth_m,
            |t, x| set_sea(t, |s| s.shoal_depth_m = x),
            "shoal_depth_m",
            "The depth from which waves have their full height, metres: shallower water shrinks them in proportion (wind.toml [sea] shoal_depth_m)",
        ),
    ];
    for (name, min, max, get, set, key, help) in sea {
        r.push(
            range(name, min, max, get, set)
                .help(help)
                .pack("wind.toml", "sea", key),
        );
    }
    let waves: [WaveField; 5] = [
        (
            "whitecaps",
            0.0,
            1.0,
            |t| t.render.water_look.waves.whitecaps,
            |t, x| t.render.water_look.waves.whitecaps = x,
            "whitecaps",
            "How white steep and breaking crests are, from a fresh breeze up (look.toml [water.waves] whitecaps)",
        ),
        (
            "wave foam light",
            0.0,
            8.0,
            |t| t.render.water_look.waves.foam_light,
            |t, x| t.render.water_look.waves.foam_light = x,
            "foam_light",
            "How much light a wave's white water gives back over a lit face's: above 1 it reads white over the reflective sea (look.toml [water.waves] foam_light)",
        ),
        (
            "wave surf",
            0.0,
            4.0,
            |t| t.render.water_look.waves.surf,
            |t, x| t.render.water_look.waves.surf = x,
            "surf",
            "How much white water the sea throws onto beaches and rocks: the top voxel where it runs into shallows or against land within a metre, more in a higher sea (look.toml [water.waves] surf)",
        ),
        (
            "wave crest spray",
            0.0,
            4.0,
            |t| t.render.water_look.waves.spray,
            |t, x| t.render.water_look.waves.spray = x,
            "spray",
            "How much spray a storm blows off the white crests: water drops thrown downwind, from 8 m/s, the most from 14 (look.toml [water.waves] spray)",
        ),
        (
            "wave trough shade",
            0.0,
            8.0,
            |t| t.render.water_look.waves.trough_shade,
            |t, x| t.render.water_look.waves.trough_shade = x,
            "trough_shade",
            "How much darker a trough is per metre under the surface, e^(-this x depth): the swells around hide the low sky and shade its water (look.toml [water.waves] trough_shade)",
        ),
    ];
    for (name, min, max, get, set, key, help) in waves {
        r.push(
            range(name, min, max, get, set)
                .help(help)
                .pack("look.toml", "water.waves", key),
        );
    }
    r.push(
        range("clarity", 0.25, 4.0, |t| t.render.water_look.clarity, |t, x| {
            t.render.water_look.clarity = x
        })
        .help("How clear water looks: its absorption and scattering divided by this (1: the material's own; look.toml [water] clarity)")
        .pack("look.toml", "water", "clarity"),
    );
    r.push(
        range(
            "depth cutoff voxels",
            0.0,
            256.0,
            |t| t.render.water_look.depth_cutoff_voxels,
            |t, x| t.render.water_look.depth_cutoff_voxels = x.round(),
        )
        .help("How many voxels deep below the surface a view into still water is traced (a depth: a shallow bed shows at any angle; 0: no limit): past it the water keeps its colour there instead of darkening, and nothing deeper is traced (look.toml [water] depth_cutoff_voxels)")
        .pack("look.toml", "water", "depth_cutoff_voxels"),
    );
    r.push(
        toggle("water spray", |t| t.water.spray.enabled, |t, b| t.water.spray.enabled = b)
            .help("The water's GPU spray: drops along falls, splashes where they land, bursts at impacts, spray off fast water")
            .flag("--water-spray"),
    );
    r.push(
        range("spray density", 0.0, 4.0, |t| t.water.spray_density, |t, x| t.water.spray_density = x)
            .help("One multiplier over the spray's arc, landing, impact and fast-surface rates (1 = default)"),
    );
    r.push(
        range(
            "spray drop size",
            0.25,
            3.0,
            |t| t.water.spray.size,
            |t, x| t.water.spray.size = x,
        )
        .help("Edge of a spray drop, voxels"),
    );
    r.push(
        toggle("spray snap to voxels", |t| t.water.spray.snap, |t, b| t.water.spray.snap = b)
            .help("Drops drawn at the centre of the voxel holding them (whole voxels), else where they are"),
    );
    r.push(
        range(
            "spray drag",
            0.0,
            3.0,
            |t| t.water.spray.drag,
            |t, x| t.water.spray.drag = x,
        )
        .help("Air drag on the drops, per water second"),
    );
    r.push(
        range(
            "spray run-up",
            0.0,
            1.5,
            |t| t.water.spray.runup,
            |t, x| t.water.spray.runup = x,
        )
        .help("Share of a drop's horizontal speed a wall turns into upward speed"),
    );
    r.push(
        range(
            "spray max distance",
            16.0,
            256.0,
            |t| t.water.spray.max_distance_m,
            |t, x| {
                t.water.spray.max_distance_m = x;
            },
        )
        .help("Drops farther from the camera are not drawn, metres"),
    );
    r.push(
        AbField::live(
            GROUP,
            "spray drop cap",
            AbKind::Range {
                min: WATER_SPRAY_MIN as f32,
                max: WATER_SPRAY_MAX as f32,
            },
            |t| AbValue::Number(t.water.spray.cap as f32),
            |t, v| {
                let n = (number(v).round() as u32).clamp(WATER_SPRAY_MIN, WATER_SPRAY_MAX);
                t.water.spray.cap = n;
                format!("spray drop cap {n}")
            },
        )
        .help("Drops alive at most (the GPU ring's slots); more cost GPU time while spray flies, a change drops the spray in flight")
        .flag("--water-spray-cap"),
    );
    r.push(
        toggle(
            "white rings",
            |t| t.water.surface.white_rings,
            |t, b| {
                t.water.surface.white_rings = b;
            },
        )
        .help("White rings where water lands hard and where it vanished"),
    );
    r.push(
        range(
            "ring speed",
            1.0,
            16.0,
            |t| t.water.surface.ring_speed,
            |t, x| t.water.surface.ring_speed = x,
        )
        .help("How fast a white ring spreads, voxels a second"),
    );
    r.push(
        range(
            "ring width",
            0.25,
            4.0,
            |t| t.water.surface.ring_width,
            |t, x| t.water.surface.ring_width = x,
        )
        .help("A white ring's width, voxels"),
    );
    r.push(
        range(
            "ring life",
            0.25,
            5.0,
            |t| t.water.surface.ring_life_s,
            |t, x| {
                t.water.surface.ring_life_s = x;
            },
        )
        .help("A white ring's life, seconds"),
    );
    r.push(
        range(
            "ring whiteness",
            0.0,
            1.0,
            |t| t.water.surface.ring_white,
            |t, x| {
                t.water.surface.ring_white = x;
            },
        )
        .help("A new ring's whiteness at strength 1 (it fades to 0 over its life)"),
    );
    r.push(
        toggle("fall streaks", |t| t.water.surface.fall_streaks, |t, b| {
            t.water.surface.fall_streaks = b;
        })
        .help("Falling water in bands of white and clear water riding down the fall with its water; off: a fall is solid white"),
    );
    r.push(
        range(
            "fall streak time",
            0.05,
            1.5,
            |t| t.water.surface.fall_streak_s,
            |t, x| {
                t.water.surface.fall_streak_s = x;
            },
        )
        .help("How long a streak takes to pass a point, seconds: a streak is longer where the water falls faster"),
    );
    r.push(
        range(
            "fall clear streaks",
            0.0,
            1.0,
            |t| t.water.surface.fall_clear,
            |t, x| {
                t.water.surface.fall_clear = x;
            },
        )
        .help("The foam of the fall's clearest streaks: 0 clear water, 1 all white"),
    );
    r.push(
        range("foam speed", 0.25, 8.0, |t| t.water.foam_speed_m_s.unwrap_or(t.water.liquid_foam_m_s), |t, x| {
            t.water.foam_speed_m_s = Some(x);
        })
        .help("Moving water foams (drawn white, throws fast-surface spray) at this speed, m/s (starts at the liquid's foam_threshold; a liquid without foam has none)"),
    );
    r.push(
        range("foam drop", 0.25, 4.0, |t| t.water.foam_drop_voxels, |t, x| t.water.foam_drop_voxels = x)
            .help("Moving water foams where its surface drops this many voxels to a neighbouring cell, voxels (2: a slope of a half)"),
    );
}
