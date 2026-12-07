//! Per-chunk tight brick box (ARCHITECTURE §5, "Tight brick boxes").
//!
//! The box of a chunk's non-empty bricks, in brick cells `0..8` per axis.
//! Inside a chunk's brick walk, the cells before the box are stepped over
//! without reading the brick mask and the walk ends as soon as it passes
//! the box. Every cell outside the box is empty, so the walk visits the
//! same cells with the same arithmetic and finds the same hit, bit for
//! bit; only the mask reads and the iteration count change. (A slab test
//! that skipped whole chunks whose box the ray misses was measured too and
//! cost more than it saved.) The GPU reads the box, packed by
//! [`pack_brick_box`], from `chunk_boxes` (one `u32` per chunk pool slot,
//! `world.wgsl`), written with every uploaded chunk.

use glam::IVec3;

/// Inclusive box of non-empty brick cells of a chunk, `lo <= hi` per axis
/// (cells `0..8`). A chunk without bricks gets the full box: the brick
/// mask, not the box, decides hits, so the box only has to contain every
/// non-empty brick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrickBox {
    /// Lowest non-empty brick cell per axis.
    pub lo: IVec3,
    /// Highest non-empty brick cell per axis.
    pub hi: IVec3,
}

impl BrickBox {
    /// The whole chunk.
    pub const FULL: Self = Self {
        lo: IVec3::ZERO,
        hi: IVec3::splat(7),
    };

    /// The box of the set bits of a chunk's brick mask (`ChunkData::
    /// brick_occupancy`, word `z`, bit `y*8 + x`).
    pub fn of_mask(mask: &[u64; 8]) -> Self {
        let Some(z_lo) = mask.iter().position(|&w| w != 0) else {
            return Self::FULL;
        };
        let z_hi = mask.iter().rposition(|&w| w != 0).unwrap_or(z_lo);
        let any = mask.iter().fold(0u64, |a, &w| a | w);
        // Byte y of the OR holds row y; the OR of the rows holds the columns.
        let rows = any.to_le_bytes();
        let y_lo = rows.iter().position(|&b| b != 0).unwrap_or(0);
        let y_hi = rows.iter().rposition(|&b| b != 0).unwrap_or(7);
        let cols = rows.iter().fold(0u8, |a, &b| a | b);
        Self {
            lo: IVec3::new(cols.trailing_zeros() as i32, y_lo as i32, z_lo as i32),
            hi: IVec3::new(7 - cols.leading_zeros() as i32, y_hi as i32, z_hi as i32),
        }
    }

    /// Whether brick cell `c` is inside the box.
    pub fn contains(&self, c: IVec3) -> bool {
        c.cmpge(self.lo).all() && c.cmple(self.hi).all()
    }
}

/// Pack a box into the `u32` the GPU reads (WGSL twin: `unpack_box_lo` /
/// `unpack_box_hi` in `trace.wgsl`): 3 bits per coordinate,
/// `lo.x, lo.y, lo.z, hi.x, hi.y, hi.z` from bit 0 up.
pub fn pack_brick_box(b: BrickBox) -> u32 {
    let c = |v: i32, i: u32| ((v as u32) & 7) << (3 * i);
    c(b.lo.x, 0) | c(b.lo.y, 1) | c(b.lo.z, 2) | c(b.hi.x, 3) | c(b.hi.y, 4) | c(b.hi.z, 5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Rng;

    fn brute(mask: &[u64; 8]) -> Option<BrickBox> {
        let mut lo = IVec3::splat(8);
        let mut hi = IVec3::splat(-1);
        for i in 0..512usize {
            if (mask[i >> 6] >> (i & 63)) & 1 != 0 {
                let c = IVec3::new((i & 7) as i32, ((i >> 3) & 7) as i32, (i >> 6) as i32);
                lo = lo.min(c);
                hi = hi.max(c);
            }
        }
        (hi.x >= 0).then_some(BrickBox { lo, hi })
    }

    #[test]
    fn box_matches_brute_force_on_random_masks() {
        let mut rng = Rng(0xB0C5);
        assert_eq!(BrickBox::of_mask(&[0; 8]), BrickBox::FULL);
        for n in 0..4000 {
            let mut mask = [0u64; 8];
            // From one bit to dense, clustered and scattered.
            for _ in 0..1 + n % 40 {
                let i = rng.below(512) as usize;
                mask[i >> 6] |= 1 << (i & 63);
            }
            let b = BrickBox::of_mask(&mask);
            assert_eq!(Some(b), brute(&mask), "mask {mask:x?}");
            for i in 0..512usize {
                let c = IVec3::new((i & 7) as i32, ((i >> 3) & 7) as i32, (i >> 6) as i32);
                if (mask[i >> 6] >> (i & 63)) & 1 != 0 {
                    assert!(b.contains(c));
                }
            }
            let p = pack_brick_box(b);
            let un = |i: u32| ((p >> (3 * i)) & 7) as i32;
            assert_eq!(IVec3::new(un(0), un(1), un(2)), b.lo);
            assert_eq!(IVec3::new(un(3), un(4), un(5)), b.hi);
        }
    }
}
