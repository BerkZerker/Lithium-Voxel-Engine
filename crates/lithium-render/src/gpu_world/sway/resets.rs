//! The signature resets of the sway state ([`SwayMasks`]): which brick
//! slots the GPU's check must rewrite whatever the wind does, because
//! their content, a neighbour's content or their chunk changed.

use glam::IVec3;
use lithium_core::World;
use lithium_core::refs::BrickRefKind;

use super::{SWAY_NONE, SwayMasks};

impl SwayMasks {
    /// Queue the signature resets of every pool brick of chunk `ci` (as
    /// `world` holds it) and of its receiving bricks (an upload of the
    /// chunk drops their links).
    fn reset_chunk(&mut self, world: &World, ci: u32) {
        if ci < world.chunks.len() && world.chunks.is_live(ci) {
            self.q_sig.extend(world.chunks.get(ci).pool_bricks());
        }
        self.q_sig.extend_from_slice(self.recv.of_chunk(ci));
    }

    /// Queue the signature reset of the brick (pool or receiving) at level
    /// `li`'s absolute brick `b`, if the window holds one there.
    fn reset_brick_at(&mut self, world: &World, li: u8, b: IVec3) {
        let Some(ci) = self.pool_chunk(li as usize, b >> 3i32) else {
            return;
        };
        if ci >= world.chunks.len() || !world.chunks.is_live(ci) {
            return;
        }
        let q = b & 7;
        let bi = (q.x + q.y * 8 + q.z * 64) as u32;
        let r = world.chunks.get(ci).bricks[bi as usize];
        if let BrickRefKind::Pool(p) = r.kind() {
            self.q_sig.push(p);
        } else if let Some(s) = self.recv.at(ci, bi) {
            self.q_sig.push(s);
        }
    }

    /// Queue the signature resets of the bricks of the cells around level
    /// `li`'s chunk `c` beside its bricks set in `sway` (per z, bit
    /// `x + y * 8`): a brick draws from its eight horizontal neighbours, and the
    /// GPU keeps what they hold (`sway_rewrite.wgsl` `sway_classes`, the
    /// rows a rewrite keeps), so a change of those rewrites it.
    fn reset_border(&mut self, world: &World, li: u8, c: IVec3, sway: &[u64; 8]) {
        let o = c * 8;
        for z in -1..=8 {
            for x in -1..=8 {
                if (0..8).contains(&x) && (0..8).contains(&z) {
                    continue;
                }
                // The chunk's bricks beside (x, z), as a mask of heights.
                let mut ys = 0u64;
                for nz in (z - 1).max(0)..=(z + 1).min(7) {
                    for nx in (x - 1).max(0)..=(x + 1).min(7) {
                        ys |= sway[nz as usize] >> nx;
                    }
                }
                for y in 0..8 {
                    if ys >> (y * 8) & 1 != 0 {
                        self.reset_brick_at(world, li, o + IVec3::new(x, y, z));
                    }
                }
            }
        }
    }

    /// Queue the signature resets of uploaded chunks' bricks, of the
    /// bricks beside the sway bricks of changed cells, and of the
    /// neighbours of uploaded sway bricks.
    pub(super) fn flush_resets(&mut self, world: &World) {
        let mut chunks = std::mem::take(&mut self.uploaded_chunks);
        chunks.sort_unstable();
        chunks.dedup();
        for &ci in &chunks {
            self.reset_chunk(world, ci);
        }
        chunks.clear();
        self.uploaded_chunks = chunks;
        let mut cells = std::mem::take(&mut self.borders);
        // Cells without sway bricks reset nothing (most of a moved window's
        // new cells, a ring walk each).
        cells.retain(|(_, _, sway)| *sway != [0; 8]);
        cells.sort_unstable_by_key(|&(li, c, _)| (li, c.x, c.y, c.z));
        for &(li, c, sway) in &cells {
            self.reset_border(world, li, c, &sway);
        }
        cells.clear();
        self.borders = cells;
        let mut slots = std::mem::take(&mut self.q_neighbours);
        for &slot in &slots {
            let owner = self
                .brick_owner
                .get(slot as usize)
                .copied()
                .unwrap_or(SWAY_NONE);
            if owner == SWAY_NONE {
                continue;
            }
            let ci = owner >> 9;
            let Some(Some((li, c))) = self.chunk_pos.get(ci as usize).copied() else {
                continue;
            };
            let bi = (owner & 511) as i32;
            let b = c * 8 + IVec3::new(bi & 7, (bi >> 3) & 7, bi >> 6);
            for dz in -1..=1 {
                for dx in -1..=1 {
                    self.reset_brick_at(world, li, b + IVec3::new(dx, 0, dz));
                }
            }
        }
        slots.clear();
        self.q_neighbours = slots;
    }
}
