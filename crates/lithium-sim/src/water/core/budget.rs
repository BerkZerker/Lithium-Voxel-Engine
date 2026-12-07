//! The budget's hold and the far wakes: the columns' work is bounded
//! whatever floods.
//!
//! - **Work** is the span-substeps the solver ran in a water step (each
//!   span counts the substeps its class ran: `ColumnStats::work` over the
//!   tick's steps), a count of the state, so every decision here is the
//!   same on every machine, thread count and replay.
//! - **The hold**: each water step, when
//!   the step's planned work (each span at its tile's class) passes
//!   [`FluidParams::budget_work`], the wet groups (spans joined by faces open
//!   under their water, and stacks) whose nearest tile lies past
//!   [`FluidParams::budget_near_m`] from every player are held, the farthest
//!   first, until what is left runs at most half the cap. Held groups take
//!   turns (`Classes::hold`): far water runs slower while the near water is
//!   busy, every fill unit where it was, nothing snapped.
//! - **Far wakes wait.** While a step's work is over half the cap, water
//!   piling against a body more than [`FluidParams::budget_near_m`] from
//!   every player does not wake it (a far body stays a body);
//!   near the players, and when the work is low, every wake runs.

use glam::IVec3;

use super::column::tile::TKey;
use super::fluid::FluidParams;

/// Voxels per tile side (8 cells of 4 voxels).
const TILE_VOXELS: i64 = 32;

/// The squared horizontal distance (voxels) from tile `k`'s centre to
/// the nearest anchor chunk's centre (`i64::MAX` with no anchors).
pub(super) fn tile_dist2(k: TKey, anchors: &[IVec3]) -> i64 {
    let (x, z) = (
        k.1 as i64 * TILE_VOXELS + TILE_VOXELS / 2,
        k.0 as i64 * TILE_VOXELS + TILE_VOXELS / 2,
    );
    anchors
        .iter()
        .map(|a| {
            let (ax, az) = (a.x as i64 * 64 + 32, a.z as i64 * 64 + 32);
            (x - ax) * (x - ax) + (z - az) * (z - az)
        })
        .min()
        .unwrap_or(i64::MAX)
}

/// Whether a wake of tile `k` waits (see the module docs) after a step
/// whose work was `work` a water step.
pub(super) fn far_wake_waits(k: TKey, work: u64, anchors: &[IVec3], p: &FluidParams) -> bool {
    if p.budget_work == 0 || work * 2 <= p.budget_work as u64 {
        return false;
    }
    let near = p.budget_near_m as i64 * 16;
    tile_dist2(k, anchors) > near * near
}
