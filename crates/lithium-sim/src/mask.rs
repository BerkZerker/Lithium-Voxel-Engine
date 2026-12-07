//! 512-bit masks over a brick's voxels or a chunk's bricks, in the
//! occupancy layout: bit `x + y*8 + z*64`, word `z`, bit `y*8 + x` in
//! the word (`lithium_core::Brick::occupancy`). Dilations are bit
//! operations: a shift by 1 along x, by 8 along y, a word offset along z.

use glam::{IVec3, UVec3};

/// 512 bits, one per cell of an 8^3 grid.
pub type Mask = [u64; 8];

/// The empty mask.
pub const EMPTY: Mask = [0; 8];
/// The full mask.
pub const FULL: Mask = [u64::MAX; 8];

/// Bits with x == 0 in a word.
const COL0: u64 = 0x0101_0101_0101_0101;
/// Bits with x == 7 in a word.
const COL7: u64 = 0x8080_8080_8080_8080;
/// Bits with y == 0 in a word.
const ROW0: u64 = 0xFF;
/// Bits with y == 7 in a word.
const ROW7: u64 = 0xFF00_0000_0000_0000;

/// Whether cell `i` is set.
#[inline]
pub fn get(m: &Mask, i: usize) -> bool {
    (m[i >> 6] >> (i & 63)) & 1 != 0
}

/// Set cell `i`.
#[inline]
pub fn set(m: &mut Mask, i: usize) {
    m[i >> 6] |= 1 << (i & 63);
}

/// Clear cell `i`.
#[inline]
pub fn clear(m: &mut Mask, i: usize) {
    m[i >> 6] &= !(1 << (i & 63));
}

/// Whether any cell is set.
#[inline]
pub fn any(m: &Mask) -> bool {
    m.iter().any(|&w| w != 0)
}

/// Number of set cells.
#[inline]
pub fn count(m: &Mask) -> u32 {
    m.iter().map(|w| w.count_ones()).sum()
}

/// `a | b`.
#[inline]
pub fn or(a: &Mask, b: &Mask) -> Mask {
    std::array::from_fn(|z| a[z] | b[z])
}

/// `a & b`.
#[inline]
pub fn and(a: &Mask, b: &Mask) -> Mask {
    std::array::from_fn(|z| a[z] & b[z])
}

/// The set cells in index order.
pub fn iter(m: &Mask) -> impl Iterator<Item = usize> + '_ {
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

/// Cell coordinate of index `i`.
#[inline]
pub fn coord(i: usize) -> UVec3 {
    lithium_core::consts::brick_coord(i)
}

#[inline]
fn dilate_x(w: u64) -> u64 {
    w | ((w << 1) & !COL0) | ((w >> 1) & !COL7)
}

#[inline]
fn dilate_y(w: u64) -> u64 {
    w | (w << 8) | (w >> 8)
}

#[inline]
fn dilate_z(m: &Mask) -> Mask {
    std::array::from_fn(|z| {
        m[z] | if z > 0 { m[z - 1] } else { 0 } | if z < 7 { m[z + 1] } else { 0 }
    })
}

/// The cells within Chebyshev distance 1 of a set cell (26-neighbour
/// dilation), inside the grid.
pub fn dilate(m: &Mask) -> Mask {
    let xy: Mask = std::array::from_fn(|z| dilate_y(dilate_x(m[z])));
    dilate_z(&xy)
}

/// The part of [`dilate`]`(m)` that falls into the neighbouring grid at
/// offset `d` (each component in `-1..=1`, not all 0): cells of that grid
/// within Chebyshev distance 1 of a set cell of `m`.
pub fn dilate_spill(m: &Mask, d: IVec3) -> Mask {
    // Per axis: across a face only the boundary plane moves to the
    // opposite plane; along a shared axis the mask dilates.
    let mut out: Mask = *m;
    match d.x {
        1 => out.iter_mut().for_each(|w| *w = (*w & COL7) >> 7),
        -1 => out.iter_mut().for_each(|w| *w = (*w & COL0) << 7),
        _ => out.iter_mut().for_each(|w| *w = dilate_x(*w)),
    }
    match d.y {
        1 => out.iter_mut().for_each(|w| *w = (*w & ROW7) >> 56),
        -1 => out.iter_mut().for_each(|w| *w = (*w & ROW0) << 56),
        _ => out.iter_mut().for_each(|w| *w = dilate_y(*w)),
    }
    match d.z {
        1 => {
            let top = out[7];
            out = EMPTY;
            out[0] = top;
        }
        -1 => {
            let bottom = out[0];
            out = EMPTY;
            out[7] = bottom;
        }
        _ => out = dilate_z(&out),
    }
    out
}

/// The cells within one face step of a set cell (6-neighbour dilation),
/// inside the grid.
pub fn dilate6(m: &Mask) -> Mask {
    std::array::from_fn(|z| {
        let w = m[z];
        w | ((w << 1) & !COL0)
            | ((w >> 1) & !COL7)
            | (w << 8)
            | (w >> 8)
            | if z > 0 { m[z - 1] } else { 0 }
            | if z < 7 { m[z + 1] } else { 0 }
    })
}

/// The part of [`dilate6`]`(m)` that falls into the face neighbour grid at
/// offset `d` (one of the six unit axis vectors; anything else gives the
/// empty mask): the cells of that grid touching a set cell across the
/// shared face.
pub fn dilate6_spill(m: &Mask, d: IVec3) -> Mask {
    let mut out = EMPTY;
    match (d.x, d.y, d.z) {
        (1, 0, 0) => out = std::array::from_fn(|z| (m[z] & COL7) >> 7),
        (-1, 0, 0) => out = std::array::from_fn(|z| (m[z] & COL0) << 7),
        (0, 1, 0) => out = std::array::from_fn(|z| (m[z] & ROW7) >> 56),
        (0, -1, 0) => out = std::array::from_fn(|z| (m[z] & ROW0) << 56),
        (0, 0, 1) => out[0] = m[7],
        (0, 0, -1) => out[7] = m[0],
        _ => {}
    }
    out
}

/// Bounding box (min, max cell coordinates) of the set cells, or `None`.
pub fn bounds(m: &Mask) -> Option<(UVec3, UVec3)> {
    let mut lo = UVec3::splat(8);
    let mut hi = UVec3::ZERO;
    let mut found = false;
    for i in iter(m) {
        let c = coord(i);
        lo = lo.min(c);
        hi = hi.max(c);
        found = true;
    }
    found.then_some((lo, hi))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute(m: &Mask, d: IVec3) -> Mask {
        let mut out = EMPTY;
        for i in iter(m) {
            let c = coord(i).as_ivec3();
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let g = c + IVec3::new(dx, dy, dz) - d * 8;
                        if g.cmpge(IVec3::ZERO).all() && g.cmplt(IVec3::splat(8)).all() {
                            set(&mut out, lithium_core::consts::brick_index_v(g.as_uvec3()));
                        }
                    }
                }
            }
        }
        out
    }

    fn brute6(m: &Mask, d: IVec3) -> Mask {
        let mut out = EMPTY;
        for i in iter(m) {
            let c = coord(i).as_ivec3();
            for n in [
                IVec3::ZERO,
                IVec3::X,
                IVec3::NEG_X,
                IVec3::Y,
                IVec3::NEG_Y,
                IVec3::Z,
                IVec3::NEG_Z,
            ] {
                let g = c + n - d * 8;
                if g.cmpge(IVec3::ZERO).all() && g.cmplt(IVec3::splat(8)).all() {
                    set(&mut out, lithium_core::consts::brick_index_v(g.as_uvec3()));
                }
            }
        }
        out
    }

    #[test]
    fn face_dilation_matches_brute_force() {
        let mut seed = 0x9E37_79B9u32;
        for _ in 0..40 {
            let mut m = EMPTY;
            for _ in 0..12 {
                seed = lithium_core::hash::hash_u32(seed);
                set(&mut m, (seed % 512) as usize);
            }
            assert_eq!(dilate6(&m), brute6(&m, IVec3::ZERO));
            for d in [
                IVec3::X,
                IVec3::NEG_X,
                IVec3::Y,
                IVec3::NEG_Y,
                IVec3::Z,
                IVec3::NEG_Z,
            ] {
                assert_eq!(dilate6_spill(&m, d), brute6(&m, d), "{d}");
            }
            assert_eq!(dilate6_spill(&m, IVec3::ONE), EMPTY);
        }
    }

    #[test]
    fn dilation_matches_brute_force() {
        let mut seed = 0x1234_5678u32;
        for _ in 0..40 {
            let mut m = EMPTY;
            for _ in 0..12 {
                seed = lithium_core::hash::hash_u32(seed);
                set(&mut m, (seed % 512) as usize);
            }
            assert_eq!(dilate(&m), brute(&m, IVec3::ZERO));
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let d = IVec3::new(dx, dy, dz);
                        if d != IVec3::ZERO {
                            assert_eq!(dilate_spill(&m, d), brute(&m, d), "{d}");
                        }
                    }
                }
            }
        }
        let mut m = EMPTY;
        set(&mut m, 9);
        set(&mut m, 511);
        assert_eq!(iter(&m).collect::<Vec<_>>(), vec![9, 511]);
        assert_eq!(count(&m), 2);
        assert_eq!(bounds(&m), Some((UVec3::new(1, 1, 0), UVec3::splat(7))));
    }
}
