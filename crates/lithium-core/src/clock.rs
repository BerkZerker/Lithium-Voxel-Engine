//! Integer simulation time.
//!
//! A world's time is one counter, [`WorldClock::step`], at the physics
//! rate of [`STEPS_PER_SECOND`]. The simulation tick of (20 per second)
//! is `step / STEPS_PER_TICK`, so the two rates can never drift apart.
//! Nothing that changes world state reads the wall clock: physics timers
//! count steps, commands are stamped with the step they apply at, and the
//! only bridge from real time is the [`StepPacer`], which decides how
//! many whole steps a frame runs (like input pacing, it chooses *when*
//! things happen, never *what* they compute).
//!
//! The clock also carries the time of day ([`DayCycle`]): derived from
//! the step with integers, changed only by the `SetTime` and
//! `SetDayLength` commands.

use std::time::Duration;

mod day;

pub use day::{DEFAULT_DAY_LENGTH_S, DEFAULT_START_HOUR, DayCycle, DayPhase};

/// Fixed steps per simulated second.
pub const STEPS_PER_SECOND: u32 = 120;
/// Steps per simulation tick (20 ticks per second).
pub const STEPS_PER_TICK: u64 = 6;
/// Length of one step in seconds (what physics integrates with).
pub const STEP_SECONDS: f32 = 1.0 / STEPS_PER_SECOND as f32;

/// Whole steps closest to `seconds` (for configuring timers in seconds).
pub fn steps_from_seconds(seconds: f32) -> u32 {
    (seconds.max(0.0) * STEPS_PER_SECOND as f32).round() as u32
}

/// The simulation time of a world: whole fixed steps since it started,
/// and the time of day they give.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorldClock {
    /// Steps taken.
    pub step: u64,
    /// How the time of day follows the steps (world state: saved,
    /// recorded, hashed).
    pub day: DayCycle,
}

impl WorldClock {
    /// A clock at `step` with the default day ([`DayCycle::DEFAULT`]).
    pub const fn at(step: u64) -> Self {
        Self {
            step,
            day: DayCycle::DEFAULT,
        }
    }

    /// The time of day now.
    pub fn day_phase(&self) -> DayPhase {
        self.day.phase_at(self.step)
    }

    /// The time of day now in hours, 0 to 24 (presentation and rules
    /// read it; the integer [`WorldClock::day_phase`] is the state).
    pub fn hour(&self) -> f64 {
        self.day_phase().hours()
    }

    /// The simulation tick this step belongs to.
    pub const fn tick(self) -> u64 {
        self.step / STEPS_PER_TICK
    }

    /// Whether this step starts a simulation tick.
    pub const fn is_tick_boundary(self) -> bool {
        self.step.is_multiple_of(STEPS_PER_TICK)
    }

    /// Move one step forward.
    pub fn advance(&mut self) {
        self.step += 1;
    }

    /// Simulated seconds (for display; never feed it back into state).
    pub fn seconds(self) -> f64 {
        self.step as f64 / STEPS_PER_SECOND as f64
    }
}

/// Default [`StepPacer::max_steps_per_frame`]: 0.1 s of simulation.
pub const DEFAULT_MAX_STEPS_PER_FRAME: u32 = 12;
/// Default [`StepPacer::max_backlog_steps`]: one second.
pub const DEFAULT_MAX_BACKLOG_STEPS: u32 = STEPS_PER_SECOND;

/// Turns real frame time into whole steps. The remainder of a frame
/// carries over to the next (no fraction is ever dropped), at most
/// `max_steps_per_frame` run per frame, and real time beyond a backlog of
/// `max_backlog_steps` is not turned into steps: past that backlog the
/// simulation runs slower than real time instead of spiralling into ever
/// longer frames. Integer arithmetic throughout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepPacer {
    /// Unconverted real time, in units of 1e-9 steps (nanoseconds times
    /// [`STEPS_PER_SECOND`]).
    backlog: u128,
    /// Most steps one frame runs.
    pub max_steps_per_frame: u32,
    /// Most steps of real time kept waiting.
    pub max_backlog_steps: u32,
}

impl Default for StepPacer {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_STEPS_PER_FRAME, DEFAULT_MAX_BACKLOG_STEPS)
    }
}

impl StepPacer {
    /// One step in backlog units.
    const STEP: u128 = 1_000_000_000;

    /// A pacer with the given caps.
    pub fn new(max_steps_per_frame: u32, max_backlog_steps: u32) -> Self {
        Self {
            backlog: 0,
            max_steps_per_frame,
            max_backlog_steps,
        }
    }

    /// Add `dt` of real time and return how many steps to run now.
    pub fn steps_for(&mut self, dt: Duration) -> u32 {
        self.backlog += dt.as_nanos() * STEPS_PER_SECOND as u128;
        let cap = self.max_backlog_steps.max(self.max_steps_per_frame) as u128 * Self::STEP;
        self.backlog = self.backlog.min(cap + Self::STEP - 1);
        let n = (self.backlog / Self::STEP).min(self.max_steps_per_frame as u128) as u32;
        self.backlog -= n as u128 * Self::STEP;
        n
    }

    /// Return `steps` an update did not run (a step limit, a frame that
    /// waits for the world) to the backlog: they run in later updates,
    /// or, past the backlog cap, the world slows down. Simulated time is
    /// never dropped.
    pub fn give_back(&mut self, steps: u32) {
        let cap = self.max_backlog_steps.max(self.max_steps_per_frame) as u128 * Self::STEP;
        self.backlog = (self.backlog + steps as u128 * Self::STEP).min(cap + Self::STEP - 1);
    }

    /// Whether the backlog holds a whole step.
    pub fn has_step(&self) -> bool {
        self.backlog >= Self::STEP
    }

    /// Take one whole step from the backlog if it holds one (a step run
    /// outside [`crate::Session::update`]: a server's checkpoint step).
    pub fn take_step(&mut self) -> bool {
        let whole = self.has_step();
        if whole {
            self.backlog -= Self::STEP;
        }
        whole
    }

    /// Real time waiting to be simulated, in steps.
    pub fn backlog_steps(&self) -> f32 {
        (self.backlog as f64 / Self::STEP as f64) as f32
    }

    /// Forget the backlog (after a pause or a load).
    pub fn reset(&mut self) {
        self.backlog = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_are_whole_steps() {
        let mut c = WorldClock::default();
        assert!(c.is_tick_boundary());
        for _ in 0..13 {
            c.advance();
        }
        assert_eq!((c.step, c.tick()), (13, 2));
        assert!(!c.is_tick_boundary());
        assert_eq!(steps_from_seconds(5.0), 600);
        assert_eq!(steps_from_seconds(0.4), 48);
    }

    #[test]
    fn pacer_keeps_fractions_and_caps_the_backlog() {
        // 60 fps for one second: exactly 120 steps, whatever the order.
        let mut p = StepPacer::default();
        let frame = Duration::from_nanos(16_666_667);
        let total: u32 = (0..60).map(|_| p.steps_for(frame)).sum();
        assert_eq!(total, 120);
        // 144 fps: 120 steps a second too (fractions carry over).
        let mut p = StepPacer::default();
        let frame = Duration::from_secs(1) / 144;
        let total: u32 = (0..144).map(|_| p.steps_for(frame)).sum();
        assert!((119..=120).contains(&total), "{total}");
        // A 5 s stall runs at most 12 steps per frame and keeps at most a
        // second of backlog.
        let mut p = StepPacer::default();
        assert_eq!(p.steps_for(Duration::from_secs(5)), 12);
        assert!(p.backlog_steps() <= 120.0);
        let mut drained = 0;
        loop {
            let n = p.steps_for(Duration::ZERO);
            if n == 0 {
                break;
            }
            drained += n;
        }
        assert_eq!(drained, 108);
    }

    #[test]
    fn steps_given_back_are_taken_one_at_a_time() {
        let mut p = StepPacer::default();
        assert_eq!(p.steps_for(Duration::from_micros(27_500)), 3);
        p.give_back(3);
        assert!(p.take_step() && p.take_step() && p.take_step());
        assert!(!p.take_step(), "0.3 of a step stays");
        assert_eq!(p.steps_for(Duration::from_nanos(6_250_000)), 1);
    }
}
