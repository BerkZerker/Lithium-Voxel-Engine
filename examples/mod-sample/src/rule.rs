//! The clay drying tick rule: a game's Rust rule.

use glam::IVec3;
use lithium_sim::prelude::*;

use crate::Clay;

/// The rule's stable id (games use 1000 and up; never reuse one).
pub const CLAY_DRIES: RuleId = RuleId(1100);

/// Wet clay a command or rule touched dries into fired clay, unless water
/// touches one of its faces. Each awake brick draws 4 voxels a tick; a
/// drawn wet clay voxel dries with probability 1/8, so on average once in
/// 512 / (4/8) = 1024 ticks, about 51 s at 20 ticks per second.
#[derive(Debug, Clone, Copy)]
pub struct ClayDries {
    /// The mod's materials.
    pub clay: Clay,
}

impl Rule for ClayDries {
    fn id(&self) -> RuleId {
        CLAY_DRIES
    }

    fn name(&self) -> &str {
        "mod_clay_dries" // saves map rules by this name
    }

    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.clay.wet])
    }

    fn mode(&self) -> RuleMode {
        RuleMode::Random {
            threshold: threshold(1, 8),
        }
    }

    /// The clay pits are generated wet clay: only disturbed clay dries,
    /// so a generated world never changes.
    fn fixed_point(&self) -> FixedPoint {
        FixedPoint::NeedsDisturbed
    }

    fn tick(
        &self,
        view: &SimView,
        v: IVec3,
        _cause: Cause,
        _rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity {
        if view.get(v) != self.clay.wet || !view.disturbed(v) {
            return Activity::Idle;
        }
        let faces = [
            IVec3::X,
            IVec3::NEG_X,
            IVec3::Y,
            IVec3::NEG_Y,
            IVec3::Z,
            IVec3::NEG_Z,
        ];
        if !faces.iter().any(|d| view.get(v + *d) == self.clay.water) {
            out.set(v, self.clay.fired); // no wall clock, no RNG state
        }
        Activity::Active // keeps the brick awake while clay is wet
    }
}
