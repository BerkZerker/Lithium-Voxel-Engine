//! The faces between the spans of neighbouring cells (water-math §23):
//! the open faces per layer two spans share, the floor they share them
//! from, a covered neck inside a cell, and a face table's open area
//! under a level.

use super::geom::{SX0, SX3, SZ0, SpanGeom};
use crate::water::FILL;

const F: i64 = FILL as i64;

/// The face between span `a` and span `b` of the next cell along x
/// (`z_axis` false) or z: the first layer where they share an open
/// voxel face and the open faces per layer from it (0 to 4), trailing
/// layers with none trimmed. `None` when they share none.
pub(crate) fn face(a: &SpanGeom, b: &SpanGeom, z_axis: bool) -> Option<(i32, Vec<u8>)> {
    let lo = a.floor.max(b.floor);
    let hi = a.top().min(b.top());
    let mut counts = Vec::new();
    let mut first = None;
    for y in lo..hi {
        let ma = a.masks[(y - a.floor) as usize];
        let mb = b.masks[(y - b.floor) as usize];
        let c = if z_axis {
            ((ma >> 12) & mb & SZ0).count_ones()
        } else {
            ((ma >> 3) & mb & SX0).count_ones()
        };
        if c > 0 && first.is_none() {
            first = Some(y);
        }
        if first.is_some() {
            counts.push(c as u8);
        }
    }
    let y = first?;
    while counts.last() == Some(&0) {
        counts.pop();
    }
    Some((y, counts))
}

/// The first layer of [`face`] alone (`face(a, b, z_axis).map(|f| f.0)`
/// without its table): a face opens under a level over that layer's floor,
/// the test a spill's spread walk makes.
pub(crate) fn face_floor(a: &SpanGeom, b: &SpanGeom, z_axis: bool) -> Option<i32> {
    let lo = a.floor.max(b.floor);
    let hi = a.top().min(b.top());
    (lo..hi).find(|&y| {
        let ma = a.masks[(y - a.floor) as usize];
        let mb = b.masks[(y - b.floor) as usize];
        let shared = if z_axis {
            (ma >> 12) & mb & SZ0
        } else {
            (ma >> 3) & mb & SX0
        };
        shared != 0
    })
}

/// The covered neck between spans `a` and `b` of one cell: the first layer
/// where their voxels share an open face, the open faces per layer from it
/// (x and z faces both), trailing layers with none trimmed, whether most of
/// them face along z, and whether `b` lies on the plus side of `a` along
/// that axis for most. `None` when they share none (spans of one cell touch
/// only across a neck: [`layer_parts`]).
pub(crate) fn neck(a: &SpanGeom, b: &SpanGeom) -> Option<(i32, Vec<u8>, bool, bool)> {
    let lo = a.floor.max(b.floor);
    let hi = a.top().min(b.top());
    let mut counts = Vec::new();
    let mut first = None;
    let mut dirs = [0u32; 4];
    for y in lo..hi {
        let ma = a.masks[(y - a.floor) as usize];
        let mb = b.masks[(y - b.floor) as usize];
        let d = [
            ((ma << 1) & !SX0 & mb).count_ones(),
            ((ma >> 1) & !SX3 & mb).count_ones(),
            ((ma << 4) & mb).count_ones(),
            ((ma >> 4) & mb).count_ones(),
        ];
        let c: u32 = d.iter().sum();
        for (s, x) in dirs.iter_mut().zip(d) {
            *s += x;
        }
        if c > 0 && first.is_none() {
            first = Some(y);
        }
        if first.is_some() {
            counts.push(c as u8);
        }
    }
    let y = first?;
    while counts.last() == Some(&0) {
        counts.pop();
    }
    let z_axis = dirs[2] + dirs[3] > dirs[0] + dirs[1];
    let plus = if z_axis {
        dirs[2] >= dirs[3]
    } else {
        dirs[0] >= dirs[1]
    };
    Some((y, counts, z_axis, plus))
}

/// A face's table: its open faces per layer from its first layer (it derefs
/// to them), with the running sums its open area under a level is read from
/// in one step (walking the layers took 6.3 ms of a tick of the drop's
/// substeps, 27 layers a face). Shared (a clone is a reference) between a
/// tile's face and the solver's form, made once per face, one allocation:
/// the counts, then per number of layers `k` (0 to the length) a
/// little-endian word, the open faces of the first `k` layers << 8 | the
/// most in one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FaceTable(std::sync::Arc<[u8]>);

impl FaceTable {
    /// The table of open faces per layer `counts`.
    pub(crate) fn new(mut counts: Vec<u8>) -> Self {
        let len = counts.len();
        counts.reserve_exact(4 * (len + 1));
        let (mut sum, mut most) = (0u32, 0u32);
        counts.extend_from_slice(&0u32.to_le_bytes());
        for i in 0..len {
            let c = counts[i] as u32;
            sum += c;
            most = most.max(c);
            counts.extend_from_slice(&(sum << 8 | most).to_le_bytes());
        }
        assert!(sum < 1 << 24, "a face table's open faces fit 24 bits");
        Self(counts.into())
    }

    /// Whether `other` is this very table (one allocation, shared).
    pub(crate) fn same(&self, other: &FaceTable) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }

    /// Layers.
    fn layers(&self) -> usize {
        (self.0.len() - 4) / 5
    }

    /// The running word of the first `k` layers.
    fn run(&self, k: usize) -> u32 {
        let at = self.layers() + 4 * k;
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }
}

impl Default for FaceTable {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl std::ops::Deref for FaceTable {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0[..self.layers()]
    }
}

/// Open face area and wet width of face table `t` from layer `y_lo`
/// under level `l`: area in sub-rows times fill units of height, width
/// the most open faces of a layer under `l`.
pub(crate) fn area(y_lo: i32, t: &FaceTable, l: i64) -> (i64, u32) {
    let d = l - y_lo as i64 * F;
    if d <= 0 {
        return (0, 0);
    }
    // The layers wholly under `l`, then the one it stands in.
    let full = (d / F).min(t.layers() as i64) as usize;
    let r = t.run(full);
    let (mut a, mut w) = ((r >> 8) as i64 * F, r & 0xFF);
    if let Some(&c) = t.get(full) {
        let part = d - full as i64 * F;
        if part > 0 {
            a += c as i64 * part;
            w = w.max(c as u32);
        }
    }
    (a, w)
}

/// A face's layer its last [`area_hinted`] read: the layer the level
/// stood in, the table's running word under it and its open faces.
/// Invalid (`k` `u32::MAX`) until read, and again whenever the flat form
/// is rebuilt or relinked (`Work::size`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LayerHint {
    k: u32,
    run: u32,
    c: u8,
}

impl Default for LayerHint {
    fn default() -> Self {
        Self {
            k: u32::MAX,
            run: 0,
            c: 0,
        }
    }
}

/// [`area`], the table read only when the level stands in another layer
/// than at the last read (`hint`, the face's): a level moving within its
/// layer, most faces at most substeps, takes no read of the table, whose
/// own allocation was the area pass's cache miss.
pub(crate) fn area_hinted(y_lo: i32, t: &FaceTable, l: i64, hint: &mut LayerHint) -> (i64, u32) {
    let d = l - y_lo as i64 * F;
    if d <= 0 {
        return (0, 0);
    }
    let full = (d / F).min(t.layers() as i64) as usize;
    if hint.k != full as u32 {
        *hint = LayerHint {
            k: full as u32,
            run: t.run(full),
            c: t.get(full).copied().unwrap_or(0),
        };
    }
    let (mut a, mut w) = ((hint.run >> 8) as i64 * F, hint.run & 0xFF);
    let part = d - full as i64 * F;
    if hint.c > 0 && part > 0 {
        a += hint.c as i64 * part;
        w = w.max(hint.c as u32);
    }
    (a, w)
}

/// [`area`] read through `hint` without changing it: the table only when
/// the level stands in another layer than the hint's (a reader beside the
/// solver's area pass, which keeps the hints).
pub(crate) fn area_peek(y_lo: i32, t: &FaceTable, l: i64, hint: &LayerHint) -> (i64, u32) {
    let mut h = *hint;
    area_hinted(y_lo, t, l, &mut h)
}

/// A table's open faces in all, through `hint` (see [`area_hinted`]).
pub(crate) fn open_hinted(t: &FaceTable, hint: &mut LayerHint) -> u32 {
    let k = t.layers();
    if hint.k != k as u32 {
        *hint = LayerHint {
            k: k as u32,
            run: t.run(k),
            c: 0,
        };
    }
    hint.run >> 8
}

/// [`area`] layer by layer (its reference in the tests).
#[cfg(test)]
pub(crate) fn area_walked(y_lo: i32, counts: &[u8], l: i64) -> (i64, u32) {
    let mut a = 0i64;
    let mut w = 0u32;
    for (i, &c) in counts.iter().enumerate() {
        let base = (y_lo + i as i32) as i64 * F;
        if l <= base {
            break;
        }
        a += c as i64 * (l - base).min(F);
        w = w.max(c as u32);
    }
    (a, w)
}

#[cfg(test)]
mod table_tests {
    use super::*;

    /// The running sums give what walking the layers gives, on random
    /// tables at every level around them.
    #[test]
    fn a_tables_area_is_its_layers_walked() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        for _ in 0..500 {
            let len = next(40) as usize;
            let counts: Vec<u8> = (0..len).map(|_| next(5) as u8).collect();
            let y_lo = next(64) as i32 - 32;
            let t = FaceTable::new(counts.clone());
            let mut hint = LayerHint::default();
            for _ in 0..40 {
                let l = (y_lo as i64 - 2) * F + next(((len + 4) as u64) * F as u64) as i64;
                assert_eq!(
                    area(y_lo, &t, l),
                    area_walked(y_lo, &counts, l),
                    "{counts:?} {y_lo} {l}"
                );
                assert_eq!(
                    area_hinted(y_lo, &t, l, &mut hint),
                    area(y_lo, &t, l),
                    "hinted {counts:?} {y_lo} {l}"
                );
            }
        }
        assert_eq!(area(0, &FaceTable::default(), 5 * F), (0, 0));
    }
}
