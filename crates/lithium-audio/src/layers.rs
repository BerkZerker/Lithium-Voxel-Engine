//! The built-in ambience layers: how each default category turns its
//! aggregate and the world into a level and voice parameters
//! (`docs/systems/audio-math.md` §3).
//!
//! Levels are $\tanh$ of a normalised square root of the energy (incoherent
//! sources add in energy, so amplitude grows as $\sqrt{n}$), times the
//! driver (wind, gusts, the hour). Each layer's parameters are the ones
//! its default voice reads (`voices/`); a game pairing its own voice with
//! a built-in layer reads the same slots.

use std::sync::Arc;

use glam::Vec3;

use crate::category::{
    AmbienceLayer, AmbienceRegistry, ChunkInfo, Drive, DriveContext, EmitterInput,
};

/// $\tanh(\sqrt{E / E_{ref}})$: about linear in amplitude while quiet,
/// saturating at 1.
#[inline]
pub fn energy_level(energy: f32, reference: f32) -> f32 {
    (energy.max(0.0) / reference.max(1e-6)).sqrt().tanh()
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 1 by day, 0 by night, with dawn (4:30-6:00) and dusk (19:30-21:00)
/// ramps.
pub fn daylight(hour: f32) -> f32 {
    let h = hour.rem_euclid(24.0);
    smoothstep(4.5, 6.0, h) * (1.0 - smoothstep(19.5, 21.0, h))
}

/// Birdsong activity by hour: dawn and dusk choruses over a quieter day,
/// none at night.
pub fn bird_activity(hour: f32) -> f32 {
    let h = hour.rem_euclid(24.0);
    let bump = |c: f32, w: f32| (-((h - c) / w).powi(2)).exp();
    (daylight(h) * (0.35 + 0.65 * (bump(6.2, 1.3) + bump(18.6, 1.1)).min(1.0))).clamp(0.0, 1.0)
}

/// Night insects by hour (dusk to dawn).
pub fn insect_activity(hour: f32) -> f32 {
    1.0 - daylight(hour.rem_euclid(24.0) + 0.5)
}

fn wind_at(cx: &DriveContext<'_>, p: Vec3) -> (f32, f32) {
    wind_at_frame(cx.wind, cx.frame, p, cx.time_s)
}

/// The wind's speed (m/s) and gust wave (0..1) at `p` in `frame`.
pub(crate) fn wind_at_frame(
    wind: &lithium_core::wind::WindField,
    frame: crate::frame::AudioFrame,
    p: Vec3,
    time_s: f64,
) -> (f32, f32) {
    let pos = frame.to_world(p);
    let w = wind.sample(pos, time_s);
    let speed = glam::Vec2::new(w.x, w.z).length();
    let gust = 0.5 + 0.5 * wind.gust_noise(pos, time_s);
    (speed, gust)
}

/// Reference wind speed of the rustle levels, m/s.
pub const WIND_REF: f32 = 5.0;

/// The open-air wind bed at the listener: level $\propto o\,u^{1.5}$.
/// Voice parameters: 0 wind speed, 1 gust (0..1).
#[derive(Debug, Default)]
pub struct OpenAir;

impl AmbienceLayer for OpenAir {
    fn drive(&self, cx: &DriveContext<'_>, _e: &EmitterInput) -> Drive {
        let (u, g) = wind_at(cx, cx.listener);
        let mut d = Drive {
            level: cx.openness * (u / WIND_REF).powf(1.5).min(3.0),
            ..Default::default()
        };
        d.params[0] = u;
        d.params[1] = g;
        d
    }
}

/// Airspeed of the glide rush's reference level, m/s.
pub const RUSH_REF: f32 = 20.0;

/// The air rushing past a gliding player: level $(v / v_r)^{1.5}$ with
/// the airspeed $v$, whatever the sky (it is the air at the ears), the
/// wind voice brightening with it. Voice parameters: 0 airspeed, 1 gust.
#[derive(Debug, Default)]
pub struct GlideRush;

impl AmbienceLayer for GlideRush {
    fn drive(&self, cx: &DriveContext<'_>, _e: &EmitterInput) -> Drive {
        if cx.rush <= 0.0 {
            return Drive::default();
        }
        let (_, g) = wind_at(cx, cx.listener);
        let mut d = Drive {
            level: (cx.rush / RUSH_REF).powf(1.5).min(4.0),
            ..Default::default()
        };
        d.params[0] = cx.rush;
        d.params[1] = g;
        d
    }
}

/// Leaves rustling: $\sqrt{E}$ times $u_c^{1.5}$ with the wind at the
/// cluster. Voice parameters: 0 wind speed at the cluster, 1 gust,
/// 2 brightness (0..1).
#[derive(Debug, Default)]
pub struct WindRustle;

/// Energy at which the leaves reach about 3/4 of full level.
pub const LEAVES_REF: f32 = 20_000.0;

impl AmbienceLayer for WindRustle {
    fn drive(&self, cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let (u, g) = wind_at(cx, e.position);
        let mut d = Drive {
            level: energy_level(e.energy, LEAVES_REF) * (u / WIND_REF).powf(1.5).min(3.0),
            ..Default::default()
        };
        d.params[0] = u;
        d.params[1] = g;
        d.params[2] = (0.35 + u / 15.0).min(1.0);
        d
    }
}

/// Grass rustling with the gust octave at the cluster, so the audible
/// swell travels with the visible gust wave. Voice parameters: 0 wind
/// speed, 1 gust, 2 brightness.
#[derive(Debug, Default)]
pub struct GustRustle;

/// Energy reference of grass.
pub const GRASS_REF: f32 = 8_000.0;

impl AmbienceLayer for GustRustle {
    fn drive(&self, cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let (u, g) = wind_at(cx, e.position);
        let swell = 0.25 + 0.75 * g * g;
        let mut d = Drive {
            level: energy_level(e.energy, GRASS_REF) * swell * (u / WIND_REF).powf(1.5).min(3.0),
            ..Default::default()
        };
        d.params[0] = u;
        d.params[1] = g;
        d.params[2] = (0.5 + 0.5 * g).min(1.0);
        d
    }
}

/// Fire: roar $\propto \log(1+n)$, crackle rate $\propto n^{0.7}$.
/// Voice parameters: 0 roar (0..1), 1 crackles per second.
#[derive(Debug, Default)]
pub struct Fire;

/// Energy reference of fire (burning voxels times attenuation).
pub const FIRE_REF: f32 = 300.0;

impl AmbienceLayer for Fire {
    fn drive(&self, _cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let mut d = Drive {
            level: energy_level(e.energy, FIRE_REF),
            ..Default::default()
        };
        d.params[0] = ((1.0 + e.count).ln() / 9.0).min(1.0);
        d.params[1] = (e.count.powf(0.7) * 0.15).clamp(0.5, 60.0);
        d
    }
}

/// Flowing water from the simulation's flux: level $\propto
/// \log(1+\Phi)$. Voice parameters: 0 flow (0..1).
#[derive(Debug, Default)]
pub struct Flow;

impl AmbienceLayer for Flow {
    fn drive(&self, _cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let mut d = Drive {
            level: ((1.0 + e.energy).ln() / 8.0).min(1.5),
            ..Default::default()
        };
        d.params[0] = ((1.0 + e.count).ln() / 10.0).min(1.0);
        d
    }
}

/// White water from foam. Voice parameters: 0 foam (0..1).
#[derive(Debug, Default)]
pub struct WhiteWater;

/// Energy reference of foam.
pub const FOAM_REF: f32 = 20_000.0;

impl AmbienceLayer for WhiteWater {
    fn drive(&self, _cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let mut d = Drive {
            level: energy_level(e.energy, FOAM_REF),
            ..Default::default()
        };
        d.params[0] = (e.count / (FOAM_REF * 4.0)).min(1.0);
        d
    }
}

/// Still water lapping at shorelines, gently moved by the wind. Voice
/// parameters: 0 wind speed, 1 lapping rate (Hz).
#[derive(Debug, Default)]
pub struct Shore;

/// Energy reference of shoreline surface voxels.
pub const SHORE_REF: f32 = 3_000.0;

impl AmbienceLayer for Shore {
    fn drive(&self, cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let (u, _) = wind_at(cx, e.position);
        let mut d = Drive {
            level: energy_level(e.energy, SHORE_REF) * (0.5 + 0.5 * (u / WIND_REF).min(2.0)),
            ..Default::default()
        };
        d.params[0] = u;
        d.params[1] = 0.2 + 0.06 * u.min(5.0);
        d
    }
}

/// Least leaf voxels in a chunk for it to hold birds.
pub const CANOPY_MIN: f32 = 2_000.0;
/// Least height of a canopy above its column's ground, metres.
pub const CANOPY_HEIGHT_M: f32 = 3.0;

/// Birds in the canopy by the hour, quiet while startled. Voice
/// parameters: 0 calls per minute, 1 activity (0..1).
#[derive(Debug, Default)]
pub struct Birds;

/// Energy reference of canopy.
pub const BIRDS_REF: f32 = 30_000.0;

impl AmbienceLayer for Birds {
    fn chunk_weight(&self, chunk: &ChunkInfo, _cx: &DriveContext<'_>) -> f32 {
        let high = chunk
            .ground_y
            .is_none_or(|g| chunk.centroid.y - g >= CANOPY_HEIGHT_M);
        if chunk.count >= CANOPY_MIN && high {
            chunk.count
        } else {
            0.0
        }
    }

    fn drive(&self, cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let activity = bird_activity(cx.hour) * (1.0 - cx.startle).clamp(0.0, 1.0);
        let presence = energy_level(e.energy, BIRDS_REF);
        let mut d = Drive {
            level: presence * activity.sqrt(),
            ..Default::default()
        };
        d.params[0] = 30.0 * activity * presence;
        d.params[1] = activity;
        d
    }
}

/// Night insects in grass and leaves. Voice parameters: 0 density (0..1).
#[derive(Debug, Default)]
pub struct Insects;

/// Energy reference of insect habitat.
pub const INSECTS_REF: f32 = 20_000.0;

impl AmbienceLayer for Insects {
    fn drive(&self, cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let night = insect_activity(cx.hour);
        let mut d = Drive {
            level: energy_level(e.energy, INSECTS_REF) * night,
            ..Default::default()
        };
        d.params[0] = night;
        d
    }
}

/// The cave bed: on when enclosed and closed to the sky. Voice
/// parameters: 0 drips per second.
#[derive(Debug, Default)]
pub struct Cave;

impl AmbienceLayer for Cave {
    fn drive(&self, cx: &DriveContext<'_>, _e: &EmitterInput) -> Drive {
        let inside =
            smoothstep(0.75, 0.95, cx.enclosure) * (1.0 - smoothstep(0.03, 0.12, cx.openness));
        let mut d = Drive {
            level: inside,
            ..Default::default()
        };
        d.params[0] = 0.4 * inside;
        d
    }
}

/// A plain count: $\tanh(\sqrt{E/1000})$, for game categories that need
/// no driver. Voice parameters: 0 the same level.
#[derive(Debug, Default)]
pub struct Count;

impl AmbienceLayer for Count {
    fn drive(&self, _cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let level = energy_level(e.energy, 1_000.0);
        let mut d = Drive {
            level,
            ..Default::default()
        };
        d.params[0] = level;
        d
    }
}

/// Register the built-in layers under their `sounds.toml` names.
pub fn register_builtins(r: &mut AmbienceRegistry) {
    r.register_layer("open_air", Arc::new(OpenAir));
    r.register_layer("wind_rustle", Arc::new(WindRustle));
    r.register_layer("glide_rush", Arc::new(GlideRush));
    r.register_layer("gust_rustle", Arc::new(GustRustle));
    r.register_layer("fire", Arc::new(Fire));
    r.register_layer("flow", Arc::new(Flow));
    r.register_layer("white_water", Arc::new(WhiteWater));
    r.register_layer("shore", Arc::new(Shore));
    r.register_layer("birds", Arc::new(Birds));
    r.register_layer("insects", Arc::new(Insects));
    r.register_layer("cave", Arc::new(Cave));
    r.register_layer("count", Arc::new(Count));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn birds_sing_at_dawn_and_dusk_and_sleep_at_night() {
        assert_eq!(bird_activity(1.0), 0.0);
        assert_eq!(bird_activity(23.0), 0.0);
        assert!(bird_activity(6.2) > bird_activity(13.0));
        assert!(bird_activity(18.6) > bird_activity(13.0));
        assert!(bird_activity(13.0) > 0.2);
        assert!(insect_activity(23.0) > 0.9 && insect_activity(13.0) < 0.05);
    }

    #[test]
    fn energy_levels_saturate() {
        assert!(energy_level(0.0, 10.0) == 0.0);
        assert!(energy_level(1e9, 10.0) > 0.999);
        assert!(energy_level(40.0, 10.0) > energy_level(10.0, 10.0));
    }
}
