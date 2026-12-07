//! The fine force fill (`destruction-math.md` §4-§8): a max-path
//! label-setting fill over level 0 voxels with 26-connectivity, integer
//! labels and a bucket queue. Every voxel takes the best force any single
//! path brings; at its pop it breaks, takes damage or does nothing, and
//! propagates or stops (§7). The labels are the unique greatest solution
//! of §4's equations, so a brute-force relaxation finds the same ones
//! (the reference test in `destruct/tests.rs`). Since phase an edge
//! across a piece seam costs the weaker material's entry, and natural
//! voxels on a fracture cell wall carry the wall factor in their
//! multiplier (§3a); both keep every step map monotone and non-increasing
//! (§6). Since phase a voxel's stored grain axis replaces its brick's
//! inferred one.

use glam::IVec3;

use super::fracture::CellCache;
use super::grain::{GrainCache, VERTICAL, inferred, voxel_axis};
use super::queue::BucketQueue;
use super::region::Region;
use super::tables::{DIRS, FillTables, KIND_BLOCK, KIND_BREAK, KIND_TRANSMIT};
use super::wear::{WEAR_STAGES, wear_stage};
use crate::consts::{BRICK_VOXELS, brick_coord, brick_index_v};

/// Most voxels one event's fine fill pops (`V_fine`,
/// `destruction-math.md` §16); the rest of the queue counts
/// as unreached. About 100 ms of one worker.
pub const MAX_FINE_POPS: u32 = 500_000;

/// No page for this slot yet.
const NO_PAGE: u32 = u32::MAX;

/// What a popped voxel does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Untouched.
    Nothing,
    /// Becomes air.
    Break,
    /// Keeps its material and holds this much wear (`wear.rs`).
    Wear(u8),
}

/// Per-brick fill state: labels, cost multipliers, popped bits.
#[derive(Debug, Clone)]
pub(crate) struct Page {
    pub best: [u32; BRICK_VOXELS],
    pub mult: [u32; BRICK_VOXELS],
    pub done: [u64; 8],
    pub axis: u8,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            best: [0; BRICK_VOXELS],
            mult: [0; BRICK_VOXELS],
            done: [0; 8],
            axis: VERTICAL,
        }
    }
}

impl Page {
    #[inline]
    pub(crate) fn is_done(&self, vi: usize) -> bool {
        self.done[vi >> 6] >> (vi & 63) & 1 != 0
    }

    #[inline]
    pub(crate) fn set_done(&mut self, vi: usize) {
        self.done[vi >> 6] |= 1 << (vi & 63);
    }
}

/// Reusable memory of the fill (kept by whoever runs events, so a stream
/// of events allocates nothing once warmed up).
#[derive(Debug, Default)]
pub struct FillScratch {
    pub(crate) page_of: Vec<u32>,
    pub(crate) pages: Vec<Page>,
    pub(crate) used: usize,
    pub(crate) queue: BucketQueue,
    pub(crate) grain: GrainCache,
    /// Fracture cells of the brick being paged in.
    cells: CellCache,
    counts: Vec<u8>,
    /// Voxel ids (`slot << 9 | voxel index`) that break, in pop order.
    pub(crate) broken: Vec<u32>,
    /// Voxel ids that were worn, and their wear after the event.
    pub(crate) worn: Vec<(u32, u8)>,
    /// Voxels popped by the fine fill.
    pub(crate) pops: u32,
    /// The pop cap was reached.
    pub(crate) capped: bool,
}

/// Voxel id of voxel index `vi` of `slot`.
#[inline]
pub(crate) fn voxel_id(slot: usize, vi: usize) -> u32 {
    ((slot as u32) << 9) | vi as u32
}

impl FillScratch {
    /// Forget the last event and size for `region`.
    pub(crate) fn reset(&mut self, region: &Region) {
        self.page_of.clear();
        self.page_of.resize(region.slot_count(), NO_PAGE);
        self.used = 0;
        self.queue.clear();
        self.grain.reset(region.slot_count());
        self.broken.clear();
        self.worn.clear();
        self.pops = 0;
        self.capped = false;
    }

    /// The page of `slot`, created (labels 0, multipliers and inferred
    /// grain axis computed) on first use. A voxel with a stored grain
    /// axis uses it instead of the page's ([`voxel_axis`]).
    pub(crate) fn page(&mut self, region: &Region, t: &FillTables, slot: usize) -> usize {
        let p = self.page_of[slot];
        if p != NO_PAGE {
            return p as usize;
        }
        let p = self.used;
        self.used += 1;
        if self.pages.len() < self.used {
            self.pages.push(Page::default());
        }
        self.counts.resize(BRICK_VOXELS, 0);
        let counts: &mut [u8; BRICK_VOXELS] = (&mut self.counts[..])
            .try_into()
            .expect("fill invariant: counts holds one brick");
        region.solid_counts(slot, &t.confines, counts);
        let base = region.slot_coord(slot) * 8;
        let page = &mut self.pages[p];
        page.best = [0; BRICK_VOXELS];
        page.done = [0; 8];
        let mut grained = false;
        let mut weak = false;
        let stored = region.structure_page(slot);
        for (i, m) in page.mult.iter_mut().enumerate() {
            let mat = region.material_at(slot, i);
            grained |= inferred(&t.grained, mat, stored, i);
            weak |= t.weakens(mat);
            *m = if t.kind[mat as usize] == KIND_BLOCK {
                0
            } else {
                t.mult(base + brick_coord(i).as_ivec3(), mat, counts[i]) as u32
            };
        }
        if weak {
            // Natural voxels on a fracture cell wall (§3a), from the
            // brick's cached feature points.
            let global = region.voxel_min() + base;
            for (i, m) in page.mult.iter_mut().enumerate() {
                let mat = region.material_at(slot, i);
                if !t.weakens(mat) || region.colour_at(slot, i) != 0 {
                    continue;
                }
                let s = t.fracture_cell[mat as usize];
                self.cells.prepare(t.fracture_seed, s, global);
                if self.cells.at(global + brick_coord(i).as_ivec3()).on_wall(s) {
                    *m = ((*m as u64 * t.fracture_weak[mat as usize]) >> 16) as u32;
                }
            }
        }
        page.axis = if grained {
            self.grain.axis(region, slot, &t.grained)
        } else {
            VERTICAL
        };
        self.page_of[slot] = p as u32;
        p
    }

    /// The label of local voxel `v` after the fill (0 if never reached).
    pub fn label(&self, region: &Region, v: IVec3) -> u32 {
        if !region.contains(v) {
            return 0;
        }
        let p = self.page_of[region.slot_of(v >> 3)];
        if p == NO_PAGE {
            return 0;
        }
        self.pages[p as usize].best[brick_index_v((v & 7).as_uvec3())]
    }

    /// Relax the 26 neighbours of local voxel `v` (material `m`, label
    /// `f`): push every neighbour whose label improves.
    #[inline]
    pub(crate) fn relax(&mut self, region: &Region, t: &FillTables, v: IVec3, m: u8, f: u32) {
        let seams = region.has_structure();
        let colour = if seams { region.colour(v) } else { 0 };
        for (d, off) in DIRS.iter().enumerate() {
            let n = v + *off;
            if !region.contains(n) {
                continue;
            }
            let slot = region.slot_of(n >> 3);
            let vi = brick_index_v((n & 7).as_uvec3());
            let mn = region.material_at(slot, vi);
            if t.kind[mn as usize] == KIND_BLOCK || !t.passes(m, mn, v) {
                continue;
            }
            let p = self.page(region, t, slot);
            let page = &mut self.pages[p];
            if page.is_done(vi) {
                continue;
            }
            // The entered voxel's axis (a seam also prices the source
            // material with it); only grained materials read it.
            let axis =
                if seams && (t.grain[mn as usize] != u8::MAX || t.grain[m as usize] != u8::MAX) {
                    voxel_axis(region, slot, vi, page.axis)
                } else {
                    page.axis
                };
            let c = if colour != 0 {
                let cn = region.colour_at(slot, vi);
                t.edge_cost(m, colour, mn, cn, d, axis, page.mult[vi] as u64)
            } else {
                t.cost(mn, d, axis, page.mult[vi] as u64)
            };
            let f2 = t.transfer(f, c, m, d);
            if f2 > page.best[vi] {
                page.best[vi] = f2;
                self.queue.push(voxel_id(slot, vi), f2);
            }
        }
    }

    /// Run the label-setting fill until the queue is empty or `max_pops`
    /// voxels were popped. The caller has pushed the seeds (the origin,
    /// and the faces of interior bricks after a coarse pass).
    pub(crate) fn drain(&mut self, region: &Region, t: &FillTables, max_pops: u32) {
        while let Some((id, f)) = self.queue.pop() {
            let slot = (id >> 9) as usize;
            let vi = (id & 511) as usize;
            let p = self.page_of[slot] as usize;
            let page = &mut self.pages[p];
            if page.is_done(vi) || page.best[vi] != f {
                continue;
            }
            if self.pops >= max_pops {
                self.capped = true;
                break;
            }
            page.set_done(vi);
            self.pops += 1;
            let v = region.slot_coord(slot) * 8 + brick_coord(vi).as_ivec3();
            let m = region.material_at(slot, vi);
            let (outcome, propagate) = decide(t, v, m, f, region.wear_at(slot, vi));
            match outcome {
                Outcome::Nothing => {}
                Outcome::Break => self.broken.push(id),
                Outcome::Wear(w) => self.worn.push((id, w)),
            }
            if propagate {
                self.relax(region, t, v, m, f);
            }
        }
    }

    /// The exact fine fill from the origin alone (no coarse pass).
    pub(crate) fn run_fine(&mut self, region: &Region, t: &FillTables, max_pops: u32) {
        self.reset(region);
        if !region.contains(t.origin) || t.force == 0 {
            return;
        }
        let slot = region.slot_of(t.origin >> 3);
        let vi = brick_index_v((t.origin & 7).as_uvec3());
        if t.kind[region.material_at(slot, vi) as usize] == KIND_BLOCK {
            return;
        }
        let p = self.page(region, t, slot);
        self.pages[p].best[vi] = t.force;
        self.queue.push(voxel_id(slot, vi), t.force);
        self.drain(region, t, max_pops);
    }
}

/// The break test, wear jump and propagation rule at the pop of local
/// voxel `v` of material `m` with label `f` and wear `wear`
/// (`destruction-math.md` §7, §7a for a hits tool).
#[inline]
pub(super) fn decide(t: &FillTables, v: IVec3, m: u8, f: u32, wear: u8) -> (Outcome, bool) {
    let ft = ((f as u64 * t.falloff(v)) >> 16) as u32;
    let mi = m as usize;
    match t.kind[mi] {
        KIND_TRANSMIT => (Outcome::Nothing, ft > 0),
        KIND_BREAK if t.hits => wear_hit(t, mi, ft, wear),
        KIND_BREAK => {
            // Worn voxels break at the share of the threshold their
            // toughness has left.
            let tough = t.tough[mi] as u64;
            let left = tough - (wear as u64).min(tough - 1);
            let thresh = ((t.thresh[mi] as u64 * left / tough) as u32).max(1);
            if ft >= thresh {
                return (Outcome::Break, true);
            }
            if ft == 0 {
                return (Outcome::Nothing, false);
            }
            let propagate = t.halo[mi];
            let stages = WEAR_STAGES as u64;
            // Too fragile to hold a stage: left alone below the threshold.
            if tough < stages {
                return (Outcome::Nothing, propagate);
            }
            // Wear jumps to the top of a later stage.
            let s = wear_stage(wear, tough as u8) as u64;
            let jump = (t.brittle[mi] * stages * ft as u64) / (thresh as u64 * 65536);
            let s2 = s + 1 + jump;
            let w = s2 * tough / stages;
            if s2 > stages || w >= tough {
                (Outcome::Break, propagate)
            } else {
                (Outcome::Wear(w as u8), propagate)
            }
        }
        _ => (Outcome::Nothing, false),
    }
}

/// A hits tool's outcome for a voxel of material `mi` with wear `wear`
/// at falloff label `ft` (`destruction-math.md` §7a): inside the swing
/// (`ft` at the threshold) it takes the full hit and passes the swing on
/// as if broken, so every hit covers the same volume; in the halo it
/// takes the share `ft / T` of a hit. It breaks once its wear reaches
/// its toughness.
#[inline]
fn wear_hit(t: &FillTables, mi: usize, ft: u32, wear: u8) -> (Outcome, bool) {
    if ft == 0 {
        return (Outcome::Nothing, false);
    }
    let thresh = t.thresh[mi];
    let full = ft >= thresh;
    let hit = t.wear_hit[mi] as u32;
    let add = if full {
        hit
    } else {
        (hit as u64 * ft as u64 / thresh as u64) as u32
    };
    let propagate = full || t.halo[mi];
    if add == 0 {
        return (Outcome::Nothing, propagate);
    }
    let w = wear as u32 + add;
    let tough = t.tough[mi] as u32;
    if w >= tough {
        return (Outcome::Break, propagate);
    }
    (Outcome::Wear(w as u8), propagate)
}
