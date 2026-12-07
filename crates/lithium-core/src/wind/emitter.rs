//! Local wind sources (`docs/systems/wind.md` §5, `wind-math.md` §4):
//! added to the field like lights, each with a compact smooth falloff and
//! an attack-hold-release envelope in clock steps.

use glam::{DVec3, Vec3};

/// How an emitter's wind points around its centre (wind-math §4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EmitterKind {
    /// The same direction everywhere (a fan, a helicopter's downwash);
    /// the vector is normalised when sampled.
    Directional(Vec3),
    /// Outward from the centre (an explosion).
    Blast,
    /// Around a vertical axis through the centre (a whirlwind),
    /// counter-clockwise seen from above.
    Vortex,
    /// Straight up (a fire plume).
    Updraft,
}

/// A local wind source: added to the field like a light, with a compact
/// smooth falloff `(1 - rho^2)^2` and an attack-hold-release envelope in
/// clock steps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindEmitter {
    /// Identifier the owner chose (`lithium_sim::wind` hands them out).
    pub id: u64,
    /// Direction field.
    pub kind: EmitterKind,
    /// Centre, world metres.
    pub centre: DVec3,
    /// Radius of influence, metres (above 0).
    pub radius: f32,
    /// Peak speed at the centre, m/s.
    pub strength: f32,
    /// Clock step at which the envelope starts.
    pub start_step: u64,
    /// Steps to full strength.
    pub attack: u32,
    /// Steps at full strength.
    pub hold: u32,
    /// Steps fading out.
    pub release: u32,
}

impl WindEmitter {
    /// Envelope in `[0, 1]` at clock time `step` (fractional steps allowed).
    pub fn envelope(&self, step: f64) -> f32 {
        let t = step - self.start_step as f64;
        if t < 0.0 {
            return 0.0;
        }
        let up = if self.attack == 0 {
            1.0
        } else {
            (t / self.attack as f64).min(1.0)
        };
        let fade_t = t - self.attack as f64 - self.hold as f64;
        let down = if fade_t <= 0.0 {
            1.0
        } else if self.release == 0 {
            0.0
        } else {
            (1.0 - fade_t / self.release as f64).max(0.0)
        };
        (up * down) as f32
    }

    /// The first step at which the envelope is over for good.
    pub fn end_step(&self) -> u64 {
        self.start_step + self.attack as u64 + self.hold as u64 + self.release as u64
    }

    /// The emitter's wind at `pos` (world metres) and clock time `step`.
    pub fn sample(&self, pos: DVec3, step: f64) -> Vec3 {
        let r = pos - self.centre;
        let radius = self.radius.max(1e-3) as f64;
        let rho2 = r.length_squared() / (radius * radius);
        if rho2 >= 1.0 {
            return Vec3::ZERO;
        }
        let a = self.strength * self.envelope(step);
        if a == 0.0 {
            return Vec3::ZERO;
        }
        let fall = ((1.0 - rho2) * (1.0 - rho2)) as f32;
        let core = radius / 8.0;
        let u = match self.kind {
            EmitterKind::Directional(d) => d.normalize_or_zero(),
            EmitterKind::Blast => (r / r.length().max(core)).as_vec3(),
            EmitterKind::Vortex => (DVec3::new(-r.z, 0.0, r.x) / r.length().max(core)).as_vec3(),
            EmitterKind::Updraft => Vec3::Y,
        };
        u * (a * fall)
    }
}
