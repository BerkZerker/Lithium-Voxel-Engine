//! Sets of voxels as brick bit masks ([`Cells`]): the set operations
//! the bodies' refresh, discovery and patches share, and the fill a set
//! holds at a level.

use glam::IVec3;

use super::flood::{Cells, bkey, count, layers};
use super::shape;
use crate::water::FILL;

pub(super) const F: i64 = FILL as i64;

/// The voxel of bit `i` of word `z` of brick `gb`.
#[inline]
pub(super) fn voxel_of(gb: IVec3, z: usize, i: u32) -> IVec3 {
    gb * 8 + IVec3::new((i & 7) as i32, (i >> 3) as i32, z as i32)
}

/// Remove voxel `v` from `cells`.
pub(super) fn remove(cells: &mut Cells, v: IVec3) {
    let k = bkey(v >> 3);
    if let Some(m) = cells.get_mut(&k) {
        let l = v & 7;
        m[l.z as usize] &= !(1u64 << (l.x + 8 * l.y));
        if *m == [0; 8] {
            cells.remove(&k);
        }
    }
}

/// `a` and `b` together.
pub(super) fn union(a: &mut Cells, b: &Cells) {
    for (k, m) in b {
        let s = a.entry(*k).or_insert([0; 8]);
        for z in 0..8 {
            s[z] |= m[z];
        }
    }
}

/// `a` and `b` together, in place: the smaller is merged into the larger (a
/// flood's reach, 200, 000 bricks, put into empty held water a tree insert
/// a brick).
pub(super) fn union_owned(a: &mut Cells, mut b: Cells) {
    if a.len() < b.len() {
        std::mem::swap(a, &mut b);
    }
    union(a, &b);
}

/// The voxels of `a` also in `b` (cost: the smaller's bricks).
pub(super) fn both(a: &Cells, b: &Cells) -> Cells {
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut out = Cells::new();
    for (k, m) in a {
        if let Some(o) = b.get(k) {
            let mut r = [0u64; 8];
            for z in 0..8 {
                r[z] = m[z] & o[z];
            }
            if r != [0; 8] {
                out.insert(*k, r);
            }
        }
    }
    out
}

/// Take the voxels of `b` out of `a`, in place (cost: `b`'s bricks).
pub(super) fn take_out(a: &mut Cells, b: &Cells) {
    for (k, m) in b {
        if let Some(s) = a.get_mut(k) {
            for z in 0..8 {
                s[z] &= !m[z];
            }
            if *s == [0; 8] {
                a.remove(k);
            }
        }
    }
}

/// The fill of a body's voxels `cells` at `level`: a full voxel each, but
/// those of the layer the level is inside of hold that layer's share.
pub(super) fn share(level: i64, cells: &Cells) -> i64 {
    let (ly, part) = (level.div_euclid(F) as i32, level.rem_euclid(F));
    let top = if part > 0 {
        layers(cells)
            .get(&ly)
            .map_or(0, |l| l.values().map(|m| m.count_ones() as i64).sum())
    } else {
        0
    };
    (count(cells) as i64 - top) * F + top * part
}

/// The level `volume` fill stands at in the voxels `cells` alone, filled
/// from their lowest layer up (the top of the highest layer when it holds
/// more).
pub(super) fn fill_level(cells: &Cells, volume: i64) -> i64 {
    let mut left = volume.max(0);
    let mut top = 0;
    for (y, l) in layers(cells) {
        let n: i64 = l.values().map(|m| m.count_ones() as i64).sum();
        if n > 0 && left < n * F {
            return y as i64 * F + left / n;
        }
        left -= n * F;
        top = y as i64 + 1;
    }
    top * F
}

/// The voxels of `owned` at layer `y` or over, but held ones.
pub(super) fn over_cap(owned: &Cells, y: i32, held: &[shape::Held]) -> Cells {
    let mut out = Cells::new();
    for (k, m) in owned {
        let ly = y - k.1 * 8;
        if ly >= 8 {
            continue;
        }
        let keep = if ly <= 0 { !0u64 } else { !0u64 << (8 * ly) };
        let mut r = [0u64; 8];
        for z in 0..8 {
            r[z] = m[z] & keep;
        }
        if r != [0; 8] {
            out.insert(*k, r);
        }
    }
    for h in held {
        take_out(&mut out, &h.cells);
    }
    out
}

/// The highest layer of `cells` (a pass over its bricks rather than its
/// layers, avoiding multi-millisecond sea scans).
pub(super) fn top_y(cells: &Cells) -> Option<i32> {
    cells
        .iter()
        .filter_map(|(k, m)| {
            (0..8)
                .rev()
                .find(|&ly| m.iter().any(|w| (w >> (8 * ly)) & 0xFF != 0))
                .map(|ly| k.1 * 8 + ly)
        })
        .max()
}

/// Whether every voxel of `a` is in `b` (stops at the first that is not).
pub(super) fn within(a: &Cells, b: &Cells) -> bool {
    a.iter()
        .all(|(k, m)| b.get(k).is_some_and(|o| (0..8).all(|z| m[z] & !o[z] == 0)))
}
