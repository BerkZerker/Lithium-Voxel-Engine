//! The coarse pass (`destruction-math.md` §9, as built): a cheap lower
//! bound on every label that proves whole uniform bricks break, so the
//! fine fill never visits their inside and the result clears them with
//! one brick write.
//!
//! Brick-node bounds with worst-case per-voxel costs lose, against the
//! exact fill, so much force per brick hop (the worst-case noise and
//! confinement factors compound) that a dirt crater keeps far less than
//! 95 % of its volume. This pass instead runs
//! a *monotone* max-path DP from the origin: in each octant, a voxel's
//! label is the best over its up to seven neighbours one step closer to
//! the origin on every axis, with the exact per-voxel costs. That is the
//! max over a subset of paths, so every label is a lower bound (§6
//! monotonicity), but in solid material the best path is nearly monotone,
//! so the bound is tight. It costs a few table lookups per voxel and no
//! queue. Rows, planes and octants stop where the labels vanish.
//!
//! A uniform brick of a breakable material is **interior** when every
//! voxel breaks under its lower-bound label. Interior voxels are final
//! (broken, never popped); the voxels of interior bricks that touch
//! non-interior space seed the fine fill with their lower-bound labels.
//! Every label the fine fill then computes is a path label, so the broken
//! set is a subset of the exact one.

use glam::IVec3;

use super::fill::{FillScratch, MAX_FINE_POPS, Outcome, decide, voxel_id};
use super::grain::voxel_axis;
use super::region::Region;
use super::tables::{FillTables, KIND_BLOCK, KIND_BREAK};
use crate::consts::{BRICK_VOXELS, brick_coord, brick_index_v};
use crate::refs::BrickRefKind;

/// Run the coarse pass only when the reach exceeds this many metres.
/// Benchmarks showed the pass adds overhead below ~3 m
/// reach and saves ~20 % from ~4.5 m up, so smaller events stay on the
/// exact fill.
pub const COARSE_MIN_REACH_M: f32 = 4.0;

const NONE: u32 = u32::MAX;

/// Reusable memory of the coarse pass.
#[derive(Debug, Default)]
pub struct CoarseScratch {
    /// Propagating labels of one octant (k fastest).
    lab: Vec<u32>,
    /// Materials of the same voxels.
    mat: Vec<u8>,
    /// Per (i, j) row: one past the last propagating k.
    rows: Vec<u32>,
    /// Per plane i: one past the last row with a propagating voxel.
    planes: Vec<u32>,
    cand_of: Vec<u32>,
    /// Candidate bricks: slot, broken bits, lower-bound labels.
    cands: Vec<(usize, [u64; 8], [u32; BRICK_VOXELS])>,
    /// Slots proven interior, ascending.
    pub(crate) interior: Vec<usize>,
    interior_set: Vec<bool>,
}

/// Index in `DIRS` of offset `d` (a unit step, not zero).
#[inline]
fn dir_index(d: IVec3) -> usize {
    let i = ((d.z + 1) * 9 + (d.y + 1) * 3 + (d.x + 1)) as usize;
    if i > 13 { i - 1 } else { i }
}

impl CoarseScratch {
    /// Run the pass, then the fine fill from its seeds and the origin
    /// (unless the origin is itself interior).
    pub(crate) fn run(&mut self, fill: &mut FillScratch, region: &Region, t: &FillTables) {
        fill.reset(region);
        self.interior.clear();
        self.interior_set.clear();
        self.interior_set.resize(region.slot_count(), false);
        if !region.contains(t.origin) || t.force == 0 {
            return;
        }
        if t.kind[region.material(t.origin) as usize] == KIND_BLOCK {
            return;
        }
        self.cand_of.clear();
        self.cand_of.resize(region.slot_count(), NONE);
        self.cands.clear();
        let reach = (t.reach_q8 >> 8) as i32 + 2;
        for oct in 0..8 {
            let s = IVec3::new(
                if oct & 1 == 0 { 1 } else { -1 },
                if oct & 2 == 0 { 1 } else { -1 },
                if oct & 4 == 0 { 1 } else { -1 },
            );
            self.octant(fill, region, t, s, reach);
        }
        // Interior bricks: every voxel broken by its lower bound.
        for (slot, bits, labels) in &self.cands {
            if bits.iter().all(|&w| w == u64::MAX) {
                let p = fill.page(region, t, *slot);
                let page = &mut fill.pages[p];
                page.best = *labels;
                page.done = [u64::MAX; 8];
                self.interior.push(*slot);
                self.interior_set[*slot] = true;
            }
        }
        self.interior.sort_unstable();
        // Seeds: voxels of interior bricks next to non-interior space.
        for &slot in &self.interior {
            let b = region.slot_coord(slot);
            let mut open = [false; 27];
            for (k, o) in open.iter_mut().enumerate() {
                let d = IVec3::new(k as i32 % 3 - 1, (k as i32 / 3) % 3 - 1, k as i32 / 9 - 1);
                let n = b + d;
                *o = d != IVec3::ZERO
                    && !(n.cmpge(IVec3::ZERO).all()
                        && n.cmplt(region.dims).all()
                        && self.interior_set[region.slot_of(n)]);
            }
            if !open.iter().any(|&o| o) {
                continue;
            }
            let p = fill.page_of[slot] as usize;
            for vi in 0..BRICK_VOXELS {
                let l = brick_coord(vi).as_ivec3();
                let lo = IVec3::select(l.cmpeq(IVec3::ZERO), IVec3::NEG_ONE, IVec3::ZERO);
                let hi = IVec3::select(l.cmpeq(IVec3::splat(7)), IVec3::ONE, IVec3::ZERO);
                let mut touches = false;
                'n: for z in lo.z..=hi.z {
                    for y in lo.y..=hi.y {
                        for x in lo.x..=hi.x {
                            if open[((z + 1) * 9 + (y + 1) * 3 + (x + 1)) as usize] {
                                touches = true;
                                break 'n;
                            }
                        }
                    }
                }
                if touches {
                    let f = fill.pages[p].best[vi];
                    let v = b * 8 + l;
                    fill.relax(region, t, v, region.material_at(slot, vi), f);
                }
            }
        }
        let o_slot = region.slot_of(t.origin >> 3);
        if !self.interior_set[o_slot] {
            let vi = brick_index_v((t.origin & 7).as_uvec3());
            let p = fill.page(region, t, o_slot);
            if t.force > fill.pages[p].best[vi] {
                fill.pages[p].best[vi] = t.force;
                fill.queue.push(voxel_id(o_slot, vi), t.force);
            }
        }
        fill.drain(region, t, MAX_FINE_POPS);
    }

    /// The monotone DP over one octant (signs `s`).
    fn octant(
        &mut self,
        fill: &mut FillScratch,
        region: &Region,
        t: &FillTables,
        s: IVec3,
        reach: i32,
    ) {
        let o = t.origin;
        let size = region.size_vox();
        let lim = |axis: usize| -> i32 {
            let room = if s[axis] > 0 {
                size[axis] - 1 - o[axis]
            } else {
                o[axis]
            };
            room.min(reach)
        };
        let n = IVec3::new(lim(0), lim(1), lim(2));
        let (ny, nz) = ((n.y + 1) as usize, (n.z + 1) as usize);
        let cells = (n.x + 1) as usize * ny * nz;
        if self.lab.len() < cells {
            self.lab.resize(cells, 0);
            self.mat.resize(cells, 0);
        }
        if self.rows.len() < (n.x + 1) as usize * ny {
            self.rows.resize((n.x + 1) as usize * ny, 0);
        }
        self.planes.clear();
        self.planes.resize((n.x + 1) as usize, 0);
        let idx = |i: i32, j: i32, k: i32| -> usize {
            (k as usize) + nz * (j as usize + ny * i as usize)
        };
        let row = |i: i32, j: i32| -> usize { j as usize + ny * i as usize };
        for i in 0..=n.x {
            if i > 0 && self.planes[i as usize - 1] == 0 {
                break;
            }
            let prev_plane = if i > 0 {
                self.planes[i as usize - 1] as i32
            } else {
                0
            };
            let mut plane_end = 0u32;
            for j in 0..=n.y {
                // One past the last propagating k of a row already done.
                let extent = |this: &Self, ii: i32, jj: i32| -> u32 {
                    if ii < 0 || jj < 0 {
                        return 0;
                    }
                    if ii < i && jj >= this.planes[ii as usize] as i32 {
                        return 0;
                    }
                    this.rows[row(ii, jj)]
                };
                let src = extent(self, i - 1, j)
                    .max(extent(self, i, j - 1))
                    .max(extent(self, i - 1, j - 1));
                let mut row_end = 0u32;
                for k in 0..=n.z {
                    let w = o + s * IVec3::new(i, j, k);
                    let m = region.material(w);
                    let mut label = 0u32;
                    if t.kind[m as usize] != KIND_BLOCK {
                        if i == 0 && j == 0 && k == 0 {
                            label = t.force;
                        } else {
                            let slot = region.slot_of(w >> 3);
                            let vi = brick_index_v((w & 7).as_uvec3());
                            let p = fill.page(region, t, slot);
                            let (axis, mult) = (fill.pages[p].axis, fill.pages[p].mult[vi] as u64);
                            let axis = if region.has_structure() && t.grain[m as usize] != u8::MAX {
                                voxel_axis(region, slot, vi, axis)
                            } else {
                                axis
                            };
                            for step in 1..8 {
                                let (a, b, c) = (step & 1, (step >> 1) & 1, step >> 2);
                                if (a == 1 && i == 0) || (b == 1 && j == 0) || (c == 1 && k == 0) {
                                    continue;
                                }
                                let (pi, pj, pk) = (i - a, j - b, k - c);
                                if pk as u32
                                    >= extent(self, pi, pj).max(if pi == i && pj == j {
                                        k as u32
                                    } else {
                                        0
                                    })
                                {
                                    continue;
                                }
                                let q = idx(pi, pj, pk);
                                let f = self.lab[q];
                                if f == 0 {
                                    continue;
                                }
                                let from = o + s * IVec3::new(pi, pj, pk);
                                if !t.passes(self.mat[q], m, from) {
                                    continue;
                                }
                                let d = dir_index(s * IVec3::new(a, b, c));
                                let cost = t.cost(m, d, axis, mult);
                                label = label.max(t.transfer(f, cost, self.mat[q], d));
                            }
                        }
                    }
                    let (outcome, propagate) = if label > 0 {
                        decide(t, w, m, label, 0)
                    } else {
                        (Outcome::Nothing, false)
                    };
                    let q = idx(i, j, k);
                    self.lab[q] = if propagate { label } else { 0 };
                    self.mat[q] = m;
                    if propagate {
                        row_end = k as u32 + 1;
                    }
                    if outcome == Outcome::Break {
                        self.mark(region, t, w, m, label);
                    }
                    if !propagate && k as u32 >= src {
                        break;
                    }
                }
                self.rows[row(i, j)] = row_end;
                if row_end > 0 {
                    plane_end = j as u32 + 1;
                } else if j >= prev_plane {
                    break;
                }
            }
            self.planes[i as usize] = plane_end;
        }
    }

    /// Record that voxel `w` breaks with lower-bound label `label` if its
    /// brick is a candidate (uniform and breakable).
    fn mark(&mut self, region: &Region, t: &FillTables, w: IVec3, m: u8, label: u32) {
        let slot = region.slot_of(w >> 3);
        let c = match self.cand_of[slot] {
            NONE => {
                let BrickRefKind::Uniform(u) = region.slot_ref(slot).kind() else {
                    return;
                };
                if u != m || t.kind[m as usize] != KIND_BREAK {
                    return;
                }
                self.cands.push((slot, [0; 8], [0; BRICK_VOXELS]));
                self.cand_of[slot] = self.cands.len() as u32 - 1;
                self.cands.len() - 1
            }
            c => c as usize,
        };
        let vi = brick_index_v((w & 7).as_uvec3());
        let e = &mut self.cands[c];
        e.1[vi >> 6] |= 1 << (vi & 63);
        e.2[vi] = e.2[vi].max(label);
    }
}
