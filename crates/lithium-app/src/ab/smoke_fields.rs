//! The A/B panel's "Smoke" group (`docs/systems/settings.md` "A/B
//! panel"): fire's smoke volume, `look.toml` `[smoke]`, live and saved
//! to the pack.

use super::builtin::{number, on, status};
use super::{AbField, AbKind, AbRegistry, AbTarget, AbValue};
use lithium_core::look::SmokeLook;

const GROUP: &str = "Smoke";

/// A live range on the smoke look saved as `[smoke] key`: `get` reads
/// the value, `set` writes it (clamped to `min..=max`).
fn range(
    name: &'static str,
    key: &'static str,
    min: f32,
    max: f32,
    get: fn(&SmokeLook) -> f32,
    set: fn(&mut SmokeLook, f32),
) -> AbField {
    AbField::live(
        GROUP,
        name,
        AbKind::Range { min, max },
        move |t: &AbTarget<'_>| AbValue::Number(get(&t.render.smoke_look)),
        move |t, v| {
            let x = number(v).clamp(min, max);
            set(&mut t.render.smoke_look, x);
            format!("smoke {name} {x:.2}")
        },
    )
    .pack("look.toml", "smoke", key)
}

/// A live toggle on the smoke look saved as `[smoke] key`.
fn toggle(
    name: &'static str,
    key: &'static str,
    get: fn(&SmokeLook) -> bool,
    set: fn(&mut SmokeLook, bool),
) -> AbField {
    AbField::live(
        GROUP,
        name,
        AbKind::Toggle,
        move |t: &AbTarget<'_>| AbValue::Bool(get(&t.render.smoke_look)),
        move |t, v| {
            set(&mut t.render.smoke_look, on(v));
            status(name, on(v))
        },
    )
    .pack("look.toml", "smoke", key)
}

/// The "Smoke" group's fields.
pub(crate) fn push(r: &mut AbRegistry) {
    r.push(
        range("cell size", "cell_m", 0.25, 1.0, |s| s.cell_m, |s, x| {
            // The three sizes the volume is tuned for.
            s.cell_m = [0.25, 0.5, 1.0]
                .into_iter()
                .min_by(|a: &f32, b: &f32| (a - x).abs().total_cmp(&(b - x).abs()))
                .unwrap_or(0.5);
        })
        .help("Edge of a near smoke cell, metres: 0.25, 0.5 or 1 (the far level's are four times as big, out to four times the reach). A change starts the smoke over"),
    );
    r.push(
        range(
            "density",
            "density",
            0.0,
            4.0,
            |s| s.density,
            |s, x| s.density = x,
        )
        .help(
            "Extinction per metre of smoke at density 1 (0: no smoke): how dark and opaque it is",
        ),
    );
    r.push(
        range("emission", "emit", 0.0, 8.0, |s| s.emit, |s, x| s.emit = x)
            .help("Density a fully burning 1 m cell feeds a second into the metre of air over its flames: how much smoke a fire makes"),
    );
    r.push(
        range(
            "rise",
            "rise_m_s",
            0.0,
            6.0,
            |s| s.rise_m_s,
            |s, x| s.rise_m_s = x,
        )
        .help("How fast the smoke rises, m/s (the wind carries it sideways)"),
    );
    r.push(
        range("lifetime", "lifetime_s", 0.25, 30.0, |s| s.lifetime_s, |s, x| s.lifetime_s = x)
            .help("Seconds for the density to fall by e: how fast the smoke thins out, and so how tall the plume stands"),
    );
    r.push(
        range(
            "spread",
            "spread",
            0.0,
            16.0,
            |s| s.spread,
            |s, x| s.spread = x,
        )
        .help("How fast a 0.5 m cell mixes with its six neighbours, per second (the same per metre at any cell size): how fast a plume widens"),
    );
    r.push(
        range("wind", "wind", 0.0, 2.0, |s| s.wind, |s, x| s.wind = x)
            .help("Share of the prevailing wind the smoke drifts with"),
    );
    r.push(
        range("cutoff", "cutoff", 0.0, 0.5, |s| s.cutoff, |s, x| s.cutoff = x)
            .help("Density under which a cell is drawn empty: higher shows harder cube edges and a smaller plume, near 0 soft thin edges (and more cells walked)"),
    );
    r.push(
        range(
            "albedo",
            "albedo",
            0.0,
            1.0,
            |s| s.albedo,
            |s, x| s.albedo = x,
        )
        .help("Single-scattering albedo: 0 black soot, 1 white steam"),
    );
    r.push(
        toggle("far level", "far", |s| s.far, |s, b| s.far = b)
            .help("The far level: cells four times as big out to four times the reach (128 m at 0.5 m cells). Off: smoke only 32 m round the camera. A change starts the smoke over"),
    );
    r.push(
        toggle("ground shadow", "shadow", |s| s.shadow, |s, b| s.shadow = b)
            .help("The smoke shades what lies under it (and the fog's light) from the sun"),
    );
    r.push(
        toggle("smooth light", "smooth_light", |s| s.smooth_light, |s, b| {
            s.smooth_light = b
        })
        .help("The sun's light in the smoke and its shadow blended between the centres of the light field's 1 m blocks (eight lookups for one). Off: each block's own, which shows 1 m bands of light in dense smoke"),
    );
}
