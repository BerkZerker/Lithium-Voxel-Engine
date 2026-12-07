//! The time of day as world state (`docs/systems/simulation.md` "Time of
//! day").
//!
//! The hour is derived from the integer clock: a [`DayCycle`] holds an
//! anchor (a step and the [`DayPhase`] at that step) and the length of a
//! day in steps, and the phase at any later step is the anchor's plus the
//! elapsed share of a day, computed with integers, so every machine and
//! every replay derives the same hour from the same commands. Changing the
//! hour or the day length (`CommandKind::SetTime`, `SetDayLength`)
//! re-anchors at the current step; nothing else ever changes it.

use super::STEPS_PER_SECOND;

/// One turn of [`DayPhase`]: a whole day.
const TURN: u64 = 1 << 32;

/// A time of day as a fraction of a day in units of 2^-32 (about 20 us):
/// 0 is midnight, `2^31` noon. Wraps at midnight.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DayPhase(pub u32);

impl DayPhase {
    /// Midnight.
    pub const MIDNIGHT: DayPhase = DayPhase(0);

    /// The phase of `hours` (wrapped into 0..24; the nearest unit).
    pub fn from_hours(hours: f64) -> Self {
        let h = if hours.is_finite() {
            hours.rem_euclid(24.0)
        } else {
            0.0
        };
        let units = (h / 24.0 * TURN as f64).round() as u64;
        DayPhase((units % TURN) as u32)
    }

    /// Hours since midnight, 0 to 24.
    pub fn hours(self) -> f64 {
        self.0 as f64 / TURN as f64 * 24.0
    }
}

/// The engine's default length of a day in real (simulated) seconds:
/// 24 minutes.
pub const DEFAULT_DAY_LENGTH_S: u32 = 1440;
/// The engine's default hour at the start of a world: 09:00, a low warm
/// morning sun.
pub const DEFAULT_START_HOUR: f64 = 9.0;

/// How the time of day advances with the clock: the [`DayPhase`] at an
/// anchor step and the steps a day lasts (0: the time stands still).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DayCycle {
    /// The step the anchor phase holds at.
    pub anchor_step: u64,
    /// The time of day at `anchor_step`.
    pub anchor: DayPhase,
    /// Steps per day; 0 stops the time of day.
    pub day_steps: u64,
}

impl Default for DayCycle {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl DayCycle {
    /// The engine default: 09:00 at step 0, 24 minutes a day.
    pub const DEFAULT: DayCycle = DayCycle {
        anchor_step: 0,
        anchor: DayPhase(0x6000_0000),
        day_steps: DEFAULT_DAY_LENGTH_S as u64 * STEPS_PER_SECOND as u64,
    };

    /// A cycle at `phase` from `step` on, with days of `day_length_s`
    /// seconds (0: stopped).
    pub fn new(step: u64, phase: DayPhase, day_length_s: u32) -> Self {
        Self {
            anchor_step: step,
            anchor: phase,
            day_steps: day_length_s as u64 * STEPS_PER_SECOND as u64,
        }
    }

    /// The time of day at `step` (the anchor's at or before the anchor).
    pub fn phase_at(&self, step: u64) -> DayPhase {
        if self.day_steps == 0 || step <= self.anchor_step {
            return self.anchor;
        }
        let elapsed = (step - self.anchor_step) as u128;
        let advance = (elapsed << 32) / self.day_steps as u128;
        DayPhase(self.anchor.0.wrapping_add(advance as u32))
    }

    /// Set the time of day to `phase` at `step` (the length stays).
    pub fn set_phase(&mut self, step: u64, phase: DayPhase) {
        self.anchor_step = step;
        self.anchor = phase;
    }

    /// Set the length of a day at `step`, keeping the hour continuous.
    pub fn set_day_length(&mut self, step: u64, day_length_s: u32) {
        let now = self.phase_at(step);
        *self = Self::new(step, now, day_length_s);
    }

    /// Seconds per day (0: stopped).
    pub fn day_length_s(&self) -> u32 {
        (self.day_steps / STEPS_PER_SECOND as u64) as u32
    }

    /// Whether the time of day advances.
    pub fn is_running(&self) -> bool {
        self.day_steps > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_round_trip_and_wrap() {
        assert_eq!(DayPhase::from_hours(0.0), DayPhase::MIDNIGHT);
        assert_eq!(DayPhase::from_hours(24.0), DayPhase::MIDNIGHT);
        assert_eq!(DayPhase::from_hours(12.0), DayPhase(1 << 31));
        assert_eq!(DayPhase::from_hours(-6.0), DayPhase::from_hours(18.0));
        assert_eq!(DayPhase::from_hours(f64::NAN), DayPhase::MIDNIGHT);
        assert_eq!(
            DayPhase::from_hours(DEFAULT_START_HOUR),
            DayCycle::DEFAULT.anchor
        );
        for h in [0.25, 7.5, 13.75, 23.9] {
            assert!((DayPhase::from_hours(h).hours() - h).abs() < 1e-6, "{h}");
        }
    }

    #[test]
    fn the_hour_follows_the_clock_in_integers() {
        // One day of 24 s: an hour per second, 120 steps.
        let mut d = DayCycle::new(1000, DayPhase::from_hours(6.0), 24);
        assert_eq!(d.phase_at(0), d.anchor);
        assert_eq!(d.phase_at(1000), d.anchor);
        assert!((d.phase_at(1120).hours() - 7.0).abs() < 1e-6);
        // A full day later the same phase, exactly; midnight wraps.
        assert_eq!(d.phase_at(1000 + 24 * 120), d.anchor);
        assert!((d.phase_at(1000 + 20 * 120).hours() - 2.0).abs() < 1e-6);
        // A longer day keeps the hour where it is.
        let before = d.phase_at(1060);
        d.set_day_length(1060, 48);
        assert_eq!(d.phase_at(1060), before);
        assert!((d.phase_at(1060 + 240).hours() - (before.hours() + 1.0)).abs() < 1e-6);
        // Stopped: the hour stands; restarted: it moves on from there.
        d.set_day_length(2000, 0);
        let held = d.phase_at(2000);
        assert_eq!(d.phase_at(9_999_999), held);
        assert!(!d.is_running() && d.day_length_s() == 0);
        d.set_day_length(3000, 24);
        assert_eq!(d.phase_at(3000), held);
        d.set_phase(3100, DayPhase::from_hours(21.0));
        assert_eq!(d.phase_at(3100).hours(), 21.0);
        assert_eq!(d.day_length_s(), 24);
        // Months of steps stay exact (u128 intermediate).
        let long = DayCycle::new(0, DayPhase::MIDNIGHT, 1440);
        let days = 10_000u64;
        assert_eq!(long.phase_at(days * 1440 * 120), DayPhase::MIDNIGHT);
    }
}
