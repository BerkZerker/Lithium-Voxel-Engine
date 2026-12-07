//! Undoing a placement that displaced water: once a water tick has run
//! the water core has displaced that water from the journal, and it may
//! have moved the water around the pieces too (it wakes a pond a wall is
//! laid into: its water leaves the voxels for the columns), so a restore
//! that writes the recorded liquid back would count it twice. Where a
//! restore deletes a placement record a tick has seen
//! ([`World::mark_placements_taken`]), the liquid it would write into a
//! voxel that holds none now is written as air instead, and the water the
//! simulation holds flows back. A placement no tick has seen yet has its
//! water written back as recorded: it never moved.
//!
//! The rest of the restore's bricks are the simulation's too: the water
//! that rose beside the pieces, or flowed back into their space after an
//! undo. Where such a restore, or one bringing a record back (a redo, the
//! undo of a removal), would write liquid or air into a voxel that holds
//! liquid or air now, the voxel keeps what it holds; a redo's pieces
//! displace the water they cover as the placement did.

use glam::IVec3;

use super::PlacementPatch;
use crate::brick::Brick;
use crate::consts::{BRICK_VOXELS, brick_coord};
use crate::world::World;

/// Whether a restore's liquid and air are the simulation's rather than
/// the record's to write back (see the module docs).
pub(crate) struct Released {
    /// Whether it undoes a placement whose displaced water the simulation
    /// took.
    taken: bool,
    /// Whether it brings a record back (a redo, or the undo of a
    /// removal): its bricks' liquid and air are the simulation's.
    back: bool,
}

impl Released {
    /// Whether the restore writes its bricks as recorded.
    pub(crate) fn is_empty(&self) -> bool {
        !self.taken && !self.back
    }
}

impl World {
    /// Before a restore writing `patches`: for each record it deletes,
    /// forget it if no water tick has seen it (its water is written back
    /// as recorded) or, when one has, mark the restore
    /// so [`World::keep_fluids`] writes air for liquid the world no
    /// longer holds; and mark a restore bringing a record back.
    pub(crate) fn undo_displacements(&mut self, patches: &[PlacementPatch]) -> Released {
        let mut taken = false;
        for p in patches {
            if p.record.is_some() || self.placements.get(p.serial).is_none() {
                continue;
            }
            match self.untaken.iter().position(|&s| s == p.serial) {
                Some(i) => {
                    self.untaken.remove(i);
                }
                None => taken |= self.record_box(p.serial).is_some(),
            }
        }
        let back = patches
            .iter()
            .any(|p| p.record.is_some() && self.placements.get(p.serial).is_none());
        Released { taken, back }
    }

    /// Keep the world's liquid or air where `brick` (level 0, global
    /// storage brick `key`) would write liquid or air, when `released`;
    /// liquid it would write over a solid (the pieces an undo removes) is
    /// air after a tick took the placement's water. Returns whether it
    /// changed anything.
    pub(crate) fn keep_fluids(&self, released: &Released, key: IVec3, brick: &mut Brick) -> bool {
        if released.is_empty() {
            return false;
        }
        let fluid = |m: u8| m == crate::materials::AIR || self.materials.flows(m);
        let mut changed = false;
        for i in 0..BRICK_VOXELS {
            let m = brick.get_index(i);
            if !fluid(m) {
                continue;
            }
            let now = self.get_voxel(0, key * 8 + brick_coord(i).as_ivec3());
            let keep = if fluid(now) {
                now
            } else if released.taken {
                crate::materials::AIR
            } else {
                m
            };
            if keep != m {
                brick.set_index(i, keep);
                changed = true;
            }
        }
        changed
    }
}
