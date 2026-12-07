//! The wind's slow cycle (`docs/systems/wind.md` §3,
//! `wind-math.md` §2a): without weather the wind would blow at one
//! strength from one direction forever, so its strength and direction
//! wander slowly, a gentle gust cycle of tens of seconds on top of the
//! gust octave's metres-wide waves.
//!
//! Integer and a pure function of the world clock's step: one-dimensional
//! value noise on the wind's lattice ([`crate::wind::lattice_hash`], Q12
//! like the sway's), so every machine and every replay sees the same
//! cycle. Presentation and object drag read it; the tick simulation
//! (fire, the clouds' drift) reads the settings without it
//! ([`crate::wind::PrevailingWind`]).

use serde::{Deserialize, Serialize};

use super::lattice_hash;
use crate::clock::STEPS_PER_SECOND;
use crate::sway::noise::{ONE, Q, smooth12};

/// Salts of the cycle's noises: the strength's two octaves and the veer.
const STRENGTH_SALT: u32 = 0x57E1_6A11;
const STRENGTH_FAST_SALT: u32 = 0x57E1_6A12;
const VEER_SALT: u32 = 0x7EE2_0D1F;
const STORM_SALT: u32 = 0x5702_3A55;

/// Share of a storm its wind takes to rise, and to die down at its end.
pub const STORM_RAMP: f32 = 0.25;

/// How the wind's strength and direction wander over time (`wind.toml`
/// `[cycle]`, part of [`super::WindSettings`]). The defaults are off: a
/// pack turns the cycle on.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindCycle {
    /// Seconds between the strength noise's lattice points: about how
    /// long a strong or a calm spell lasts (a third as long again for the
    /// faster octave on top; the direction wanders over twice as long).
    pub period_s: f32,
    /// How far the strength wanders, as a share of the wind (0 off, 1:
    /// from calm to double): speed, gusts and turbulence are scaled by
    /// `1 + strength * n` with `n` in `[-1, 1)`.
    pub strength: f32,
    /// How far the direction wanders either way, degrees (0 off).
    pub veer_deg: f32,
    /// Storms: one in every spell of this many seconds, at a time the
    /// wind's seed picks (0: none).
    pub storm_every_s: f32,
    /// How long a storm blows, seconds: its wind rises over the first
    /// quarter and dies down over the last.
    pub storm_s: f32,
    /// How many times as strong the wind blows at a storm's height
    /// (speed, gusts and turbulence; 1: no storm).
    pub storm_strength: f32,
}

impl Default for WindCycle {
    fn default() -> Self {
        Self {
            period_s: 40.0,
            strength: 0.0,
            veer_deg: 0.0,
            storm_every_s: 0.0,
            storm_s: 120.0,
            storm_strength: 1.0,
        }
    }
}

/// The cycle at one clock step: what [`WindCycle::at`] returns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CycleNow {
    /// Multiplier of speed, gusts and turbulence (1 with the cycle off).
    pub strength: f32,
    /// Turn of the direction, degrees (0 with the cycle off).
    pub veer_deg: f32,
}

impl CycleNow {
    /// The cycle off.
    pub const STILL: Self = Self {
        strength: 1.0,
        veer_deg: 0.0,
    };
}

/// `s` seconds in clock steps (at least one).
fn steps(s: f32) -> u64 {
    (s.max(0.0) as f64 * STEPS_PER_SECOND as f64)
        .round()
        .max(1.0) as u64
}

/// One-dimensional value noise in `[-4096, 4096)` (Q12) at clock `step`
/// on a lattice of `period` steps under `seed`: the wind lattice's values
/// at the two cells around the step, smoothstep-interpolated in Q12.
fn noise1(seed: u32, step: u64, period: u64) -> i32 {
    let period = period.max(1);
    let cell = step / period;
    let f = (((step % period) << Q) / period) as i32;
    // Cells wrap like the field's (after 2^32 periods).
    let v = |c: u64| (lattice_hash(seed, c as u32 as i32, 0) >> 20) as i32;
    let (a, b) = (v(cell), v(cell.wrapping_add(1)));
    let n = a + (((b - a) * smooth12(f)) >> Q);
    2 * n - ONE
}

/// The smoothstep of `x` clamped to `[0, 1]`.
pub(super) fn smoothstep(x: f32) -> f32 {
    let u = x.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

impl WindCycle {
    /// Whether the cycle changes anything.
    pub fn is_on(&self) -> bool {
        self.strength > 0.0 || self.veer_deg != 0.0 || self.storms()
    }

    /// Whether storms blow.
    pub fn storms(&self) -> bool {
        self.storm_every_s > 0.0 && self.storm_strength != 1.0
    }

    /// The period in clock steps (at least one).
    fn period_steps(&self) -> u64 {
        steps(self.period_s)
    }

    /// The storms' multiplier of the wind at clock `step` (1 between
    /// them): each spell of `storm_every_s` holds one storm of `storm_s`,
    /// starting where the seed's hash of the spell puts it, its strength
    /// rising and falling by a smoothstep over [`STORM_RAMP`] of it.
    pub fn storm_at(&self, seed: u32, step: u64) -> f32 {
        let Some((start, end)) = self.storm_spell(seed, step) else {
            return 1.0;
        };
        if step < start {
            return 1.0;
        }
        let x = (step - start) as f32 / (end - start) as f32;
        let rise = |x: f32| smoothstep(x / STORM_RAMP);
        1.0 + (self.storm_strength - 1.0) * rise(x).min(rise(1.0 - x))
    }

    /// The clock steps `[start, end)` of the scheduled storm blowing at
    /// `step`, or of the next one (`None` without storms).
    pub fn storm_spell(&self, seed: u32, step: u64) -> Option<(u64, u64)> {
        if !self.storms() {
            return None;
        }
        let every = steps(self.storm_every_s);
        let len = steps(self.storm_s).min(every);
        let at = |spell: u64| {
            let start = spell.saturating_mul(every).saturating_add(
                lattice_hash(seed ^ STORM_SALT, spell as u32 as i32, 0) as u64 % (every - len + 1),
            );
            (start, start.saturating_add(len))
        };
        let spell = step / every;
        let this = at(spell);
        Some(if step < this.1 { this } else { at(spell + 1) })
    }

    /// The cycle at clock `step` under the wind's `seed`: the strength
    /// noise is two octaves (the period, weight 2/3, and a third of it,
    /// weight 1/3), the veer one octave of twice the period. Integer
    /// arithmetic up to the final scaling.
    pub fn at(&self, seed: u32, step: u64) -> CycleNow {
        self.at_with_storm(seed, step, self.storm_at(seed, step))
    }

    /// [`Self::at`] under the storms' multiplier `storm` (the schedule's
    /// or a command's weather, [`super::Weather::storm`]).
    pub fn at_with_storm(&self, seed: u32, step: u64, storm: f32) -> CycleNow {
        if self.strength <= 0.0 && self.veer_deg == 0.0 {
            return CycleNow {
                strength: storm,
                veer_deg: 0.0,
            };
        }
        let p = self.period_steps();
        let slow = noise1(seed ^ STRENGTH_SALT, step, p);
        let fast = noise1(seed ^ STRENGTH_FAST_SALT, step, p.div_ceil(3));
        let s = (2 * slow + fast) / 3;
        let v = noise1(seed ^ VEER_SALT, step, 2 * p);
        CycleNow {
            strength: (1.0 + self.strength.clamp(0.0, 1.0) * s as f32 / ONE as f32).max(0.0)
                * storm,
            veer_deg: self.veer_deg * v as f32 / ONE as f32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> WindCycle {
        WindCycle {
            period_s: 40.0,
            strength: 0.5,
            veer_deg: 15.0,
            ..WindCycle::default()
        }
    }

    #[test]
    fn off_is_still() {
        for step in [0, 1, 4800, 1 << 40] {
            assert_eq!(WindCycle::default().at(7, step), CycleNow::STILL);
        }
    }

    #[test]
    fn the_cycle_wanders_slowly_within_its_bounds() {
        let c = on();
        let (mut lo, mut hi, mut veer) = (f32::MAX, f32::MIN, 0f32);
        let mut prev = c.at(3, 0);
        for step in 0..120 * 600 {
            let n = c.at(3, step);
            assert!((0.5..1.5).contains(&n.strength), "{n:?}");
            assert!(n.veer_deg.abs() <= 15.0);
            // Smooth: at most a small change per step (the Q12 steps of
            // the interpolation, a few hundredths of a degree).
            assert!((n.strength - prev.strength).abs() < 0.002, "step {step}");
            assert!((n.veer_deg - prev.veer_deg).abs() < 0.05, "step {step}");
            (lo, hi) = (lo.min(n.strength), hi.max(n.strength));
            veer = veer.max(n.veer_deg.abs());
            prev = n;
        }
        // Over ten minutes it really swings both ways and turns.
        assert!(lo < 0.85 && hi > 1.15, "{lo} {hi}");
        assert!(veer > 5.0, "{veer}");
    }

    /// The cycle scales and turns the wind of the moment but neither the
    /// scroll of its patterns nor what the simulation reads.
    #[test]
    fn the_cycle_scales_and_turns_the_field_not_the_scroll() {
        use crate::wind::{WindField, WindSettings};
        use glam::DVec3;
        let still = WindField::new(WindSettings {
            seed: 3,
            direction_deg: 30.0,
            ..WindSettings::default()
        });
        let mut cycling = still.clone();
        cycling.settings.cycle = on();
        let t = 1234.5;
        let (a, b) = (still.now(t), cycling.now(t));
        assert_eq!(a.strength, 1.0);
        let c = on().at(3, crate::wind::step_of(t));
        assert_eq!(b.strength, c.strength);
        assert!((b.speed - 3.0 * c.strength).abs() < 1e-6);
        let turned = libm::atan2f(b.direction.y, b.direction.x).to_degrees();
        assert!((turned - 30.0 - c.veer_deg).abs() < 1e-3, "{turned}");
        assert_eq!(still.octave_offsets(t), cycling.octave_offsets(t));
        assert_eq!(still.prevailing(), cycling.prevailing());
        let x = DVec3::new(5.0, 0.0, -7.0);
        assert_ne!(still.sample(x, t), cycling.sample(x, t));
    }

    /// Storms come once a spell, rise and fall smoothly to their
    /// strength, and leave the wind as it was between them.
    #[test]
    fn storms_blow_once_a_spell_and_rise_and_fall_smoothly() {
        let c = WindCycle {
            storm_every_s: 600.0,
            storm_s: 120.0,
            storm_strength: 4.5,
            ..WindCycle::default()
        };
        assert!(c.is_on());
        let spell = 600 * STEPS_PER_SECOND as u64;
        for k in 0..4u64 {
            let (mut peak, mut on, mut prev) = (1f32, 0u64, 1f32);
            for step in k * spell..(k + 1) * spell {
                let m = c.storm_at(7, step);
                assert!((1.0..=4.5).contains(&m), "{m}");
                assert!((m - prev).abs() < 0.01, "smooth at step {step}");
                peak = peak.max(m);
                on += (m > 1.0) as u64;
                prev = m;
            }
            assert!(peak > 4.49, "spell {k} peaks at {peak}");
            let len = 120 * STEPS_PER_SECOND as u64;
            assert!(
                on > len * 9 / 10 && on <= len,
                "spell {k}: {on} steps of storm"
            );
        }
        assert_eq!(c.storm_at(7, 12_345), c.storm_at(7, 12_345));
        assert_eq!(WindCycle::default().storm_at(7, 12_345), 1.0);
        let calm_cycle = on();
        assert_eq!(
            calm_cycle.storm_at(7, 12_345),
            1.0,
            "no storms unless asked"
        );
    }

    #[test]
    fn the_cycle_is_a_function_of_seed_and_step() {
        let c = on();
        assert_eq!(c.at(3, 12_345), c.at(3, 12_345));
        assert_ne!(c.at(3, 12_345), c.at(4, 12_345));
        // Far into a session the lattice keeps working.
        let far = c.at(3, u64::MAX - 7);
        assert!(far.strength.is_finite() && far.veer_deg.is_finite());
    }
}
