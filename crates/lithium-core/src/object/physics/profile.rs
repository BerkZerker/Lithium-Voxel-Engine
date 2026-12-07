//! Wall time per phase of the physics step, for the `brick_wall` timing
//! example. Recorded only with the bench-only `bench-objects` feature;
//! without it [`Lap`] is empty and every lap compiles away.

/// Phases of [`super::ObjectPhysics::step`] the profile splits.
pub const PHASES: [&str; 9] = [
    "park", "gather", "broad", "support", "forces", "wake", "contacts", "solve", "finish",
];

/// Indices into [`PHASES`].
pub(super) mod phase {
    pub(in crate::object::physics) const PARK: usize = 0;
    pub(in crate::object::physics) const GATHER: usize = 1;
    pub(in crate::object::physics) const BROAD: usize = 2;
    pub(in crate::object::physics) const SUPPORT: usize = 3;
    pub(in crate::object::physics) const FORCES: usize = 4;
    pub(in crate::object::physics) const WAKE: usize = 5;
    pub(in crate::object::physics) const CONTACTS: usize = 6;
    pub(in crate::object::physics) const SOLVE: usize = 7;
    pub(in crate::object::physics) const FINISH: usize = 8;
}

/// Milliseconds spent in each of [`PHASES`], summed over steps.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StepProfile {
    /// Per phase, in [`PHASES`] order.
    pub ms: [f64; PHASES.len()],
    /// Contacts the solver took, summed over steps.
    pub contacts: u64,
    /// Bodies solved (dynamic), summed over steps.
    pub dynamic: u64,
}

/// A stopwatch that adds the time since the previous lap to a phase.
pub(super) struct Lap {
    #[cfg(feature = "bench-objects")]
    t: std::time::Instant,
}

impl Lap {
    #[inline]
    pub(super) fn start() -> Self {
        Self {
            #[cfg(feature = "bench-objects")]
            t: std::time::Instant::now(),
        }
    }

    /// Count a step's solver contacts and dynamic bodies.
    #[inline]
    #[cfg_attr(not(feature = "bench-objects"), allow(unused_variables))] // a no-op without the bench feature
    pub(super) fn count(profile: &mut StepProfile, contacts: usize, dynamic: usize) {
        #[cfg(feature = "bench-objects")]
        {
            profile.contacts += contacts as u64;
            profile.dynamic += dynamic as u64;
        }
    }

    /// Add the time since the last lap to `phase` of `profile`.
    #[inline]
    #[cfg_attr(not(feature = "bench-objects"), allow(unused_variables))] // a no-op without the bench feature
    pub(super) fn lap(&mut self, profile: &mut StepProfile, phase: usize) {
        #[cfg(feature = "bench-objects")]
        {
            let now = std::time::Instant::now();
            profile.ms[phase] += (now - self.t).as_secs_f64() * 1e3;
            self.t = now;
        }
    }
}
