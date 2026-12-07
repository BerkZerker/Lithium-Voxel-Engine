//! Falling foliage in the tick (`lithium_core::foliage`): rule writes that
//! take wood
//! away queue foliage checks of their storage bricks after the tick's
//! settle (as the load check's, key order, so a replay queues the same),
//! and each tick runs the queued checks and the falling jobs under the
//! [`crate::SimConfig`] budgets before propagation.

use glam::IVec3;
use lithium_core::World;

use crate::state::BrickKey;

/// Whether the writes `run` (one storage brick's) take wood away.
/// Reads the world before the writes.
pub(crate) fn takes_wood(world: &World, run: &[(BrickKey, u32, IVec3, u8)]) -> bool {
    run.iter()
        .any(|&(_, _, v, m)| !world.holds_foliage(m) && world.holds_foliage(world.level0_voxel(v)))
}
