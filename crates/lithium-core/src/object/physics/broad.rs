//! The broad phase: a hashed uniform grid over the step's body boxes, so
//! pair tests, wake tests and support checks visit only the bodies near a
//! box or a point instead of every body.
//!
//! Each body is entered in every [`CELL_M`] cell its world box touches.
//! Cells hash into a power-of-two table of buckets, filled by a counting
//! sort in body order, so every bucket lists its bodies ascending and the
//! build is linear in the entries; neighbour lists are sorted, so nothing
//! depends on slots or hashing order. Two cells sharing a bucket (or a
//! wrapped key, 21 bits per axis, so any world size works) only add
//! candidates the exact box test drops. Built at most once per step and
//! only when something needs it ([`BroadPhase::ensure`]), and kept while
//! no box changed (a field of sleepers builds it once).

use glam::{IVec3, Vec3};

use super::body::Body;

/// Grid cell edge (metres): about two masonry bricks (8x4x4 voxels is
/// 0.5 m long), so a brick touches one to eight cells and a 4 m object at
/// most 125.
const CELL_M: f32 = 1.0;
/// Bits of each axis in a cell key.
const KEY_BITS: u32 = 21;
const KEY_MASK: i64 = (1 << KEY_BITS) - 1;
/// A box wider than this many cells (bad data: no object is) is entered
/// in its centre cell only rather than flood the grid.
const MAX_CELLS_PER_AXIS: i32 = 16;

/// The grid and the overlapping pairs of one step.
#[derive(Debug, Clone, Default)]
pub(super) struct BroadPhase {
    built: bool,
    /// The boxes the grid was built from, by body index.
    boxes: Vec<(Vec3, Vec3)>,
    /// (cell key, body index) in body order, before bucketing.
    raw: Vec<(u64, u32)>,
    /// The same, grouped by bucket: `entries[bucket[h]..bucket[h + 1]]`.
    entries: Vec<(u64, u32)>,
    bucket: Vec<u32>,
    shift: u32,
    fill: Vec<u32>,
}

fn cell_of(p: Vec3) -> IVec3 {
    (p / CELL_M).floor().as_ivec3()
}

fn key(c: IVec3) -> u64 {
    let k = |v: i32| (v as i64 & KEY_MASK) as u64;
    k(c.x) | (k(c.y) << KEY_BITS) | (k(c.z) << (2 * KEY_BITS))
}

impl BroadPhase {
    /// Forget the last step's grid (the bodies changed).
    pub(super) fn reset(&mut self) {
        self.built = false;
    }

    /// Build the grid over `bodies` unless this step already did, or the
    /// last build had the same boxes.
    pub(super) fn ensure(&mut self, bodies: &[Body]) {
        if self.built {
            return;
        }
        self.built = true;
        let same = self.boxes.len() == bodies.len()
            && self
                .boxes
                .iter()
                .zip(bodies)
                .all(|(&(lo, hi), b)| lo == b.lo && hi == b.hi);
        if !same {
            self.boxes.clear();
            self.boxes.extend(bodies.iter().map(|b| (b.lo, b.hi)));
            self.build();
        }
    }

    #[inline]
    fn bucket_of(&self, key: u64) -> usize {
        (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> self.shift) as usize
    }

    fn build(&mut self) {
        self.raw.clear();
        for (i, &(blo, bhi)) in self.boxes.iter().enumerate() {
            let (lo, hi) = (cell_of(blo), cell_of(bhi));
            if (hi - lo).max_element() > MAX_CELLS_PER_AXIS {
                self.raw.push((key(cell_of((blo + bhi) * 0.5)), i as u32));
                continue;
            }
            for z in lo.z..=hi.z {
                for y in lo.y..=hi.y {
                    for x in lo.x..=hi.x {
                        self.raw.push((key(IVec3::new(x, y, z)), i as u32));
                    }
                }
            }
        }
        let size = (self.raw.len() * 2).next_power_of_two().max(64);
        self.shift = 64 - size.trailing_zeros();
        self.bucket.clear();
        self.bucket.resize(size + 1, 0);
        for k in 0..self.raw.len() {
            let h = self.bucket_of(self.raw[k].0);
            self.bucket[h + 1] += 1;
        }
        for h in 0..size {
            self.bucket[h + 1] += self.bucket[h];
        }
        self.entries.clear();
        self.entries.resize(self.raw.len(), (0, 0));
        self.fill.clear();
        self.fill.extend_from_slice(&self.bucket[..size]);
        for k in 0..self.raw.len() {
            let e = self.raw[k];
            let h = self.bucket_of(e.0);
            self.entries[self.fill[h] as usize] = e;
            self.fill[h] += 1;
        }
    }

    /// The other bodies whose boxes overlap body `i`'s, ascending, into
    /// `out` (cleared first). Each is found once: in the cell holding the
    /// low corner of the two boxes' intersection.
    pub(super) fn neighbours(&self, i: usize, out: &mut Vec<u32>) {
        let (lo, hi) = self.boxes[i];
        self.overlapping(lo, hi, i, out);
    }

    /// The bodies other than `except` whose boxes overlap the box
    /// `alo..ahi`, ascending, into `out` (cleared first).
    pub(super) fn overlapping(&self, alo: Vec3, ahi: Vec3, except: usize, out: &mut Vec<u32>) {
        debug_assert!(self.built, "broad phase used before ensure");
        out.clear();
        let (lo, hi) = (cell_of(alo), cell_of(ahi));
        let huge = (hi - lo).max_element() > MAX_CELLS_PER_AXIS;
        let (lo, hi) = if huge {
            let c = cell_of((alo + ahi) * 0.5);
            (c, c)
        } else {
            (lo, hi)
        };
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let k = key(IVec3::new(x, y, z));
                    let h = self.bucket_of(k);
                    for &(kb, j) in
                        &self.entries[self.bucket[h] as usize..self.bucket[h + 1] as usize]
                    {
                        if kb != k || j as usize == except {
                            continue;
                        }
                        let (blo, bhi) = self.boxes[j as usize];
                        let overlap = alo.cmple(bhi).all() && blo.cmple(ahi).all();
                        if overlap && (huge || key(cell_of(alo.max(blo))) == k) {
                            out.push(j);
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        if huge {
            out.dedup();
        }
    }

    /// A superset of the bodies whose boxes contain `p`, ascending (the
    /// bucket of `p`'s cell).
    pub(super) fn near_point(&self, p: Vec3) -> impl Iterator<Item = u32> + '_ {
        debug_assert!(self.built, "broad phase used before ensure");
        let h = self.bucket_of(key(cell_of(p)));
        self.entries[self.bucket[h] as usize..self.bucket[h + 1] as usize]
            .iter()
            .map(|e| e.1)
    }
}
