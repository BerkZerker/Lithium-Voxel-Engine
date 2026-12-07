//! The load check after rule writes: a rule or burn-out settle that takes
//! support from placed
//! pieces makes the world check their load, as an edit does
//! (`lithium_core::destruct::load`). The tick notes the storage bricks of
//! writes that remove support near structure pages, and after its settle
//! issues one [`CommandKind::CheckLoad`] consequence per cluster
//! ([`World::load_checks_near`]): key order, so a replay regenerates the
//! same checks.

use glam::IVec3;
use lithium_core::consts::brick_index_v;
use lithium_core::{CommandKind, World};

use crate::state::BrickKey;

/// Whether the writes `run` to storage brick `gb` (in order; the last
/// write of a voxel wins) make its voxels stop holding things up. Reads
/// the world before the writes.
pub(crate) fn takes_support(world: &World, gb: IVec3, run: &[(BrickKey, u32, IVec3, u8)]) -> bool {
    let each = run
        .iter()
        .map(|&(_, _, v, m)| (brick_index_v((v & 7).as_uvec3()), m));
    world.brick_writes_remove_support(gb, each)
}

/// Issue the load checks of the bricks in `load` (emptied); returns how
/// many applied.
pub(crate) fn issue_checks(world: &mut World, load: &mut Vec<IVec3>) -> u32 {
    if load.is_empty() {
        return 0;
    }
    let checks = world.load_checks_near(load);
    load.clear();
    let mut applied = 0;
    for check in checks {
        match world.apply_consequence(&CommandKind::CheckLoad(check)) {
            Ok(_) => applied += 1,
            Err(e) => log::debug!("sim: load check refused: {e}"),
        }
    }
    applied
}
