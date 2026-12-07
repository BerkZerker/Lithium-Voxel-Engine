//! 512-bit voxel masks of one brick (`destruction-math.md` §10): bit
//! `x + y*8 + z*64`, so word `z` holds bit `y*8 + x`, the layout of
//! `Brick::occupancy`. Six-connected dilation, flood fill and face
//! planes in a few shifts and ANDs per word, for the connectivity search
//! and the support pass.

use glam::IVec3;

/// A voxel set of one brick.
pub type Mask = [u64; 8];

/// No voxel.
pub const NONE: Mask = [0; 8];
/// Every voxel.
pub const ALL: Mask = [u64::MAX; 8];

/// Bits of a word with `x != 0` (the targets of a `+x` shift).
const NOT_X0: u64 = 0xFEFE_FEFE_FEFE_FEFE;
/// Bits of a word with `x != 7` (the targets of a `-x` shift).
const NOT_X7: u64 = 0x7F7F_7F7F_7F7F_7F7F;
/// Bits of a word with `x == 0`.
const X0: u64 = 0x0101_0101_0101_0101;
/// Bits of a word with `x == 7`.
const X7: u64 = 0x8080_8080_8080_8080;
/// Bits of a word with `y == 0`.
const Y0: u64 = 0xFF;
/// Bits of a word with `y == 7`.
const Y7: u64 = 0xFF << 56;

/// The six face directions in their fixed order: -x, +x, -y, +y, -z, +z.
pub const FACES: [IVec3; 6] = [
    IVec3::NEG_X,
    IVec3::X,
    IVec3::NEG_Y,
    IVec3::Y,
    IVec3::NEG_Z,
    IVec3::Z,
];

/// Whether the mask is empty.
#[inline]
pub fn is_none(m: &Mask) -> bool {
    m.iter().all(|&w| w == 0)
}

/// Number of voxels in the mask.
#[inline]
pub fn count(m: &Mask) -> u32 {
    m.iter().map(|w| w.count_ones()).sum()
}

/// `a & b`.
#[inline]
pub fn and(a: &Mask, b: &Mask) -> Mask {
    std::array::from_fn(|z| a[z] & b[z])
}

/// `a & !b`.
#[inline]
pub fn and_not(a: &Mask, b: &Mask) -> Mask {
    std::array::from_fn(|z| a[z] & !b[z])
}

/// `a | b`.
#[inline]
pub fn or(a: &Mask, b: &Mask) -> Mask {
    std::array::from_fn(|z| a[z] | b[z])
}

/// Whether voxel `vi` is in the mask.
#[inline]
pub fn has(m: &Mask, vi: usize) -> bool {
    m[vi >> 6] >> (vi & 63) & 1 != 0
}

/// Add voxel `vi`.
#[inline]
pub fn set(m: &mut Mask, vi: usize) {
    m[vi >> 6] |= 1 << (vi & 63);
}

/// Remove voxel `vi`.
#[inline]
pub fn clear(m: &mut Mask, vi: usize) {
    m[vi >> 6] &= !(1 << (vi & 63));
}

/// The mask and its six face neighbours inside the brick (one step of a
/// 6-connected dilation; the x masks drop bits that would wrap between
/// rows, y shifts fall off the word on their own).
#[inline]
pub fn grow(l: &Mask) -> Mask {
    std::array::from_fn(|z| {
        let w = l[z];
        let mut n = w | ((w << 1) & NOT_X0) | ((w >> 1) & NOT_X7) | (w << 8) | (w >> 8);
        if z > 0 {
            n |= l[z - 1];
        }
        if z < 7 {
            n |= l[z + 1];
        }
        n
    })
}

/// The voxels of `s` 6-connected to `seed & s` inside the brick (dilate
/// until nothing changes). A full `s` is one node: any seed fills it.
pub fn flood(seed: &Mask, s: &Mask) -> Mask {
    let mut l = and(seed, s);
    if is_none(&l) {
        return l;
    }
    if *s == ALL {
        return ALL;
    }
    loop {
        let n = and(&grow(&l), s);
        if n == l {
            return l;
        }
        l = n;
    }
}

/// `m` shifted so each voxel holds whether its neighbour in direction
/// `f` ([`FACES`]) is in `m` (inside the brick).
#[inline]
pub fn toward(m: &Mask, f: usize) -> Mask {
    match f {
        0 => std::array::from_fn(|z| (m[z] << 1) & NOT_X0),
        1 => std::array::from_fn(|z| (m[z] >> 1) & NOT_X7),
        2 => std::array::from_fn(|z| m[z] << 8),
        3 => std::array::from_fn(|z| m[z] >> 8),
        4 => std::array::from_fn(|z| if z > 0 { m[z - 1] } else { 0 }),
        _ => std::array::from_fn(|z| if z < 7 { m[z + 1] } else { 0 }),
    }
}

/// The voxels of the neighbour brick across face `f` ([`FACES`]) that
/// touch voxels of `l` on that face: the seed handed to the neighbour.
#[inline]
pub fn across(l: &Mask, f: usize) -> Mask {
    match f {
        0 => std::array::from_fn(|z| (l[z] & X0) << 7),
        1 => std::array::from_fn(|z| (l[z] & X7) >> 7),
        2 => std::array::from_fn(|z| (l[z] & Y0) << 56),
        3 => std::array::from_fn(|z| (l[z] & Y7) >> 56),
        4 => {
            let mut o = NONE;
            o[7] = l[0];
            o
        }
        _ => {
            let mut o = NONE;
            o[0] = l[7];
            o
        }
    }
}

/// Whether `l` has a voxel on face `f` of the brick.
#[inline]
pub fn on_face(l: &Mask, f: usize) -> bool {
    match f {
        0 => l.iter().any(|&w| w & X0 != 0),
        1 => l.iter().any(|&w| w & X7 != 0),
        2 => l.iter().any(|&w| w & Y0 != 0),
        3 => l.iter().any(|&w| w & Y7 != 0),
        4 => l[0] != 0,
        _ => l[7] != 0,
    }
}

/// The smallest and largest brick-local voxel of a non-empty mask.
pub fn bounds(m: &Mask) -> (IVec3, IVec3) {
    let (mut z0, mut z1) = (8, 0);
    let mut rows = 0u64;
    for (z, &w) in m.iter().enumerate() {
        if w != 0 {
            z0 = z0.min(z as i32);
            z1 = z as i32;
            rows |= w;
        }
    }
    let mut xs = 0u8;
    let (mut y0, mut y1) = (8, 0);
    for y in 0..8 {
        let r = (rows >> (8 * y)) as u8;
        if r != 0 {
            y0 = y0.min(y);
            y1 = y;
            xs |= r;
        }
    }
    let x0 = xs.trailing_zeros() as i32;
    let x1 = 7 - xs.leading_zeros() as i32;
    (IVec3::new(x0, y0, z0), IVec3::new(x1, y1, z1))
}

/// Every voxel index of the mask in ascending order.
pub fn indices(m: &Mask) -> impl Iterator<Item = usize> + '_ {
    m.iter().enumerate().flat_map(|(z, &w)| {
        let mut w = w;
        std::iter::from_fn(move || {
            if w == 0 {
                return None;
            }
            let b = w.trailing_zeros() as usize;
            w &= w - 1;
            Some(z * 64 + b)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consts::{brick_coord, brick_index_v};
    use crate::testutil::Rng;

    fn random(rng: &mut Rng, density: u32) -> Mask {
        let mut m = NONE;
        for vi in 0..512 {
            if rng.below(100) < density {
                set(&mut m, vi);
            }
        }
        m
    }

    /// A scalar 6-connected search from the seed voxels.
    fn scalar_flood(seed: &Mask, s: &Mask) -> Mask {
        let mut out = NONE;
        let mut stack: Vec<usize> = indices(seed).filter(|&i| has(s, i)).collect();
        while let Some(i) = stack.pop() {
            if has(&out, i) {
                continue;
            }
            set(&mut out, i);
            let p = brick_coord(i).as_ivec3();
            for f in FACES {
                let n = p + f;
                if n.cmpge(IVec3::ZERO).all() && n.cmplt(IVec3::splat(8)).all() {
                    let j = brick_index_v(n.as_uvec3());
                    if has(s, j) && !has(&out, j) {
                        stack.push(j);
                    }
                }
            }
        }
        out
    }

    #[test]
    fn bitmask_dilation_equals_a_scalar_search() {
        let mut rng = Rng(5);
        for case in 0..400 {
            let s = random(&mut rng, [30, 55, 70, 90][case % 4]);
            let mut seed = NONE;
            for _ in 0..1 + rng.below(3) {
                set(&mut seed, rng.below(512) as usize);
            }
            // Wrap cases: seeds on the x = 0/7 and y = 0/7 edges.
            if case % 5 == 0 {
                set(&mut seed, brick_index_v(glam::UVec3::new(7, 3, 2)));
                set(&mut seed, brick_index_v(glam::UVec3::new(0, 7, 5)));
            }
            assert_eq!(flood(&seed, &s), scalar_flood(&seed, &s), "case {case}");
        }
        assert_eq!(flood(&[1, 0, 0, 0, 0, 0, 0, 0], &ALL), ALL);
    }

    #[test]
    fn grow_never_wraps_rows() {
        // x = 7 must not spill into x = 0 of the next row and back.
        let mut m = NONE;
        set(&mut m, brick_index_v(glam::UVec3::new(7, 2, 3)));
        let g = grow(&m);
        assert!(!has(&g, brick_index_v(glam::UVec3::new(0, 3, 3))));
        assert_eq!(count(&g), 6);
        let mut m = NONE;
        set(&mut m, brick_index_v(glam::UVec3::new(0, 0, 0)));
        assert_eq!(count(&grow(&m)), 4);
    }

    #[test]
    fn faces_hand_over_the_touching_plane() {
        let mut rng = Rng(9);
        for _ in 0..50 {
            let m = random(&mut rng, 40);
            for (f, d) in FACES.iter().enumerate() {
                let a = across(&m, f);
                for vi in 0..512 {
                    let p = brick_coord(vi).as_ivec3();
                    // Neighbour voxel p (at brick + d) touches voxel
                    // p + 7d of this brick, if that is inside it.
                    let back = p + *d * 7;
                    let inside = back.cmpge(IVec3::ZERO).all() && back.cmplt(IVec3::splat(8)).all();
                    let src = inside && has(&m, brick_index_v(back.as_uvec3()));
                    assert_eq!(has(&a, vi), src, "face {f} voxel {p}");
                }
                assert_eq!(on_face(&m, f), !is_none(&a));
            }
            if !is_none(&m) {
                let (lo, hi) = bounds(&m);
                let pts: Vec<IVec3> = indices(&m).map(|i| brick_coord(i).as_ivec3()).collect();
                let elo = pts.iter().fold(IVec3::splat(9), |a, &b| a.min(b));
                let ehi = pts.iter().fold(IVec3::splat(-1), |a, &b| a.max(b));
                assert_eq!((lo, hi), (elo, ehi));
                assert_eq!(pts.len() as u32, count(&m));
            }
        }
    }
}
