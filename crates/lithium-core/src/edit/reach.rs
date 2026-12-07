//! The connected fill: a place that writes only the voxels inside the
//! shape reachable from its start voxel through face-connected voxels it
//! may write, so placed water lands where the player aimed and never in
//! air the shape reaches only through rock.

use glam::IVec3;

use super::{EditSpan, LocalEdit, Writable};
use crate::consts::{BRICK_SHIFT, brick_index_v};
use crate::world::World;

/// The voxels a connected fill writes, as one 512-bit mask per level 0
/// brick of the edit's span (bit `i` of word `i >> 6`, the linear index
/// convention).
pub(super) struct Reach {
    bmin: IVec3,
    dims: IVec3,
    masks: Vec<[u64; 8]>,
}

const FACES: [IVec3; 6] = [
    IVec3::NEG_X,
    IVec3::X,
    IVec3::NEG_Y,
    IVec3::Y,
    IVec3::NEG_Z,
    IVec3::Z,
];

impl Reach {
    fn new(span: &EditSpan) -> Self {
        let dims = span.bmax - span.bmin + 1;
        let n = (dims.x * dims.y * dims.z) as usize;
        Self {
            bmin: span.bmin,
            dims,
            masks: vec![[0; 8]; n],
        }
    }

    /// Slot and bit of level 0 voxel `v` (inside the span).
    fn slot(&self, v: IVec3) -> (usize, usize) {
        let b = (v >> BRICK_SHIFT as i32) - self.bmin;
        let s = b.x + b.y * self.dims.x + b.z * self.dims.x * self.dims.y;
        (s as usize, brick_index_v((v & 7).as_uvec3()))
    }

    fn marked(&self, v: IVec3) -> bool {
        let (s, i) = self.slot(v);
        self.masks[s][i >> 6] >> (i & 63) & 1 != 0
    }

    fn mark(&mut self, v: IVec3) {
        let (s, i) = self.slot(v);
        self.masks[s][i >> 6] |= 1 << (i & 63);
    }

    /// The voxels of global brick `gb` (inside the span) the fill writes;
    /// `None` when there are none.
    pub(super) fn brick(&self, gb: IVec3) -> Option<&[u64; 8]> {
        let (s, _) = self.slot(gb << BRICK_SHIFT as i32);
        let m = &self.masks[s];
        (*m != [0; 8]).then_some(m)
    }
}

impl World {
    /// The voxels inside `edit` (clipped to `span`) reachable from level
    /// 0 voxel `start` through face-connected voxels that `writable` lets
    /// the fill write; empty when `start` is outside the shape or not
    /// writable. The set is a connected component, so it is the same
    /// whatever order the walk takes.
    pub(super) fn connected_reach(
        &self,
        edit: &LocalEdit,
        span: &EditSpan,
        writable: &Writable,
        material: u8,
        start: IVec3,
    ) -> Reach {
        let mut reach = Reach::new(span);
        let (lo, hi) = edit.voxel_bounds();
        let lo = lo.max(span.bmin << BRICK_SHIFT as i32);
        let hi = hi.min((span.bmax << BRICK_SHIFT as i32) + 7);
        let open = |reach: &Reach, v: IVec3| {
            if v.cmplt(lo).any() || v.cmpgt(hi).any() || reach.marked(v) {
                return false;
            }
            let m = self.get_voxel(0, v);
            m != material && writable.0[m as usize] && edit.contains_voxel(v)
        };
        if !open(&reach, start) {
            return reach;
        }
        reach.mark(start);
        let mut stack = vec![start];
        while let Some(v) = stack.pop() {
            for d in FACES {
                let n = v + d;
                if open(&reach, n) {
                    reach.mark(n);
                    stack.push(n);
                }
            }
        }
        reach
    }
}
