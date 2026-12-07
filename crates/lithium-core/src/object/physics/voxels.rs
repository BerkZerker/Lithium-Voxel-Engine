//! Level 0 voxel reads for the contact tests: the same answer as
//! [`World::get_voxel`] at level 0, remembering the last chunk looked up,
//! so the many reads of one body (its samples and their exit searches,
//! nearly all in one chunk) skip the window's toroidal slot arithmetic.

use std::cell::Cell;

use glam::IVec3;

use crate::consts::brick_index_v;
use crate::coords::split_voxel;
use crate::refs::{BrickRefKind, ChunkRef, ChunkRefKind};
use crate::world::World;

/// A level 0 reader with a one-chunk memory. Cheap to make: make one per
/// body (or per query) and drop it.
pub(super) struct Level0<'w> {
    world: &'w World,
    last: Cell<(IVec3, ChunkRef)>,
}

impl<'w> Level0<'w> {
    pub(super) fn new(world: &'w World) -> Self {
        // A coordinate no lookup produces (chunk coordinates are voxel
        // coordinates over 64), so the first read always looks up.
        Self {
            world,
            last: Cell::new((IVec3::splat(i32::MIN), ChunkRef::UNLOADED)),
        }
    }

    /// Material of level 0 voxel `v`; air if not loaded.
    #[inline]
    pub(super) fn get(&self, v: IVec3) -> u8 {
        let (c, b, vx) = split_voxel(v);
        let (lc, lr) = self.last.get();
        let r = if lc == c {
            lr
        } else {
            let r = if self.world.levels.is_empty() || !self.world.level0_resident(c) {
                ChunkRef::UNLOADED
            } else {
                self.world.chunk_ref(0, c)
            };
            self.last.set((c, r));
            r
        };
        let ci = match r.kind() {
            ChunkRefKind::Pool(ci) => ci,
            ChunkRefKind::Uniform(m) => return m,
            ChunkRefKind::Empty | ChunkRefKind::Unloaded => return 0,
        };
        match self.world.chunk_data(ci).bricks[brick_index_v(b)].kind() {
            BrickRefKind::Empty => 0,
            BrickRefKind::Uniform(m) => m,
            BrickRefKind::Pool(i) => self.world.brick_data(i).get(vx.x, vx.y, vx.z),
        }
    }
}
