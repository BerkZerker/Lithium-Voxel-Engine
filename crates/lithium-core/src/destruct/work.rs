//! The event's working copy of the world after the fill: the region's
//! bricks with every later step's changes (broken voxels, detached
//! pieces, granular moves) written over them, brick by brick. At the end,
//! the bricks that changed are the plan's writes.

use glam::IVec3;

use super::mask::Mask;
use super::region::Region;
use crate::brick::Brick;
use crate::consts::brick_index_v;
use crate::refs::BrickRefKind;

const NO_PAGE: u32 = u32::MAX;

/// Changed bricks over a [`Region`].
#[derive(Debug, Default)]
pub(crate) struct Work {
    page_of: Vec<u32>,
    bricks: Vec<Brick>,
    /// Slots with a page, in the order they were first written.
    slots: Vec<usize>,
}

impl Work {
    /// Forget the last event and size for `region`.
    pub(super) fn reset(&mut self, region: &Region) {
        self.page_of.clear();
        self.page_of.resize(region.slot_count(), NO_PAGE);
        self.bricks.clear();
        self.slots.clear();
    }

    /// Material of voxel `vi` of `slot`.
    #[inline]
    pub(super) fn material_at(&self, region: &Region, slot: usize, vi: usize) -> u8 {
        match self.page_of[slot] {
            NO_PAGE => region.material_at(slot, vi),
            p => self.bricks[p as usize].voxels[vi],
        }
    }

    /// Material of local voxel `v`; air outside the region.
    #[inline]
    pub(super) fn material(&self, region: &Region, v: IVec3) -> u8 {
        if !region.contains(v) {
            return 0;
        }
        self.material_at(
            region,
            region.slot_of(v >> 3),
            brick_index_v((v & 7).as_uvec3()),
        )
    }

    /// Set voxel `vi` of `slot` to `m`.
    #[inline]
    pub(super) fn set_at(&mut self, region: &Region, slot: usize, vi: usize, m: u8) {
        let p = self.page(region, slot);
        self.bricks[p].set_index(vi, m);
    }

    /// Set local voxel `v` (inside the region) to `m`.
    #[inline]
    pub(super) fn set(&mut self, region: &Region, v: IVec3, m: u8) {
        self.set_at(
            region,
            region.slot_of(v >> 3),
            brick_index_v((v & 7).as_uvec3()),
            m,
        );
    }

    /// The brick of `slot` as it is now.
    pub(super) fn brick(&self, region: &Region, slot: usize) -> Brick {
        match self.page_of[slot] {
            NO_PAGE => region.brick(slot),
            p => self.bricks[p as usize],
        }
    }

    /// The voxels of `slot` whose material is marked in `table`, as a
    /// mask (uniform and empty bricks without a voxel loop).
    pub(super) fn mask_of(&self, region: &Region, slot: usize, table: &[bool; 256]) -> Mask {
        let brick = match self.page_of[slot] {
            NO_PAGE => match region.slot_ref(slot).kind() {
                BrickRefKind::Empty => return [0; 8],
                BrickRefKind::Uniform(m) => {
                    return if table[m as usize] {
                        [u64::MAX; 8]
                    } else {
                        [0; 8]
                    };
                }
                BrickRefKind::Pool(_) => region.brick(slot),
            },
            p => self.bricks[p as usize],
        };
        let mut out = [0u64; 8];
        for (z, w) in out.iter_mut().enumerate() {
            let mut occ = brick.occupancy[z];
            while occ != 0 {
                let b = occ.trailing_zeros() as usize;
                occ &= occ - 1;
                if table[brick.voxels[z * 64 + b] as usize] {
                    *w |= 1 << b;
                }
            }
        }
        out
    }

    /// Slots that were written, ascending (global (z, y, x) brick order).
    pub(super) fn changed_slots(&self) -> Vec<usize> {
        let mut s = self.slots.clone();
        s.sort_unstable();
        s
    }

    fn page(&mut self, region: &Region, slot: usize) -> usize {
        match self.page_of[slot] {
            NO_PAGE => {
                self.bricks.push(region.brick(slot));
                self.slots.push(slot);
                let p = self.bricks.len() - 1;
                self.page_of[slot] = p as u32;
                p
            }
            p => p as usize,
        }
    }
}
