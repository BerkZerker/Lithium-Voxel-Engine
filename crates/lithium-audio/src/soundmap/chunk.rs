//! One chunk's counts (see the parent module).

use glam::{IVec3, Vec3};
use lithium_core::consts::brick_coord;
use lithium_core::refs::ChunkRef;

use super::{BRICK_M, BrickCounts, CHUNK_M, MAX_SLOTS};

/// One chunk's counts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChunkSound {
    /// The chunk reference the counts were made from.
    pub cref: Option<ChunkRef>,
    /// Voxels per slot.
    pub counts: [u32; MAX_SLOTS],
    /// Per slot, the sum over counted voxels of their brick's position in
    /// the chunk (bricks, 0..7 per axis): the centroid in bricks is
    /// `sums / counts`.
    pub sums: [[u32; 3]; MAX_SLOTS],
    /// Bit `s`: `counts[s] > 0`.
    pub nonzero: u32,
    /// Bricks with any count, by brick index (sorted).
    pub(crate) bricks: Vec<(u16, BrickCounts)>,
}

impl ChunkSound {
    fn add(&mut self, index: u16, c: &BrickCounts, sign: i64) {
        let p = brick_coord(index as usize);
        for (s, &n) in c.iter().enumerate() {
            if n == 0 {
                continue;
            }
            let n = n as i64 * sign;
            self.counts[s] = (self.counts[s] as i64 + n) as u32;
            for (a, &q) in self.sums[s].iter_mut().zip(&[p.x, p.y, p.z]) {
                *a = (*a as i64 + n * q as i64) as u32;
            }
            if self.counts[s] == 0 {
                self.nonzero &= !(1 << s);
            } else {
                self.nonzero |= 1 << s;
            }
        }
    }

    /// Replace brick `index`'s counts.
    pub(crate) fn set_brick(&mut self, index: u16, c: &BrickCounts) {
        match self.bricks.binary_search_by_key(&index, |e| e.0) {
            Ok(at) => {
                let old = self.bricks[at].1;
                self.add(index, &old, -1);
                if c.iter().any(|&n| n > 0) {
                    self.bricks[at].1 = *c;
                } else {
                    self.bricks.remove(at);
                }
            }
            Err(at) => {
                if c.iter().all(|&n| n == 0) {
                    return;
                }
                self.bricks.insert(at, (index, *c));
            }
        }
        self.add(index, c, 1);
    }

    /// Centroid of slot `s` for chunk `coord`, in metres from the corner
    /// of chunk zero (callers pass the chunk relative to their frame's,
    /// [`crate::frame::AudioFrame::chunk`], for frame metres).
    pub fn centroid(&self, s: usize, coord: IVec3) -> Vec3 {
        let n = self.counts[s].max(1) as f32;
        let b = Vec3::new(
            self.sums[s][0] as f32,
            self.sums[s][1] as f32,
            self.sums[s][2] as f32,
        ) / n;
        coord.as_vec3() * CHUNK_M + (b + 0.5) * BRICK_M
    }
}
