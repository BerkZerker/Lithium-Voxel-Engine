//! Integer value noise for the sway field (wind-math §3): the wind's
//! lattice ([`crate::wind::lattice_hash`], top 12 bits) with fixed-point
//! smoothstep interpolation, so the CPU and every GPU compute the same
//! bits. WGSL twins: `sway_lattice`, `sway_noise`, `sway_octave` in
//! `foliage.wgsl`.

use crate::wind::lattice_hash;

/// Fixed-point bits of fractions and noise values (Q12).
pub const Q: i32 = 12;
/// One in Q12.
pub const ONE: i32 = 1 << Q;

/// The wind lattice value of point `(x, z)` under `seed`, top 12 bits:
/// `[0, 4096)`.
#[inline]
pub fn lattice12(seed: u32, x: i32, z: i32) -> i32 {
    (lattice_hash(seed, x, z) >> 20) as i32
}

/// Smoothstep `f^2 (3 - 2 f)` of a Q12 fraction `f` in `[0, 4096]`.
#[inline]
pub fn smooth12(f: i32) -> i32 {
    let f2 = (f * f) >> Q;
    (f2 * (3 * ONE - 2 * f)) >> Q
}

/// Value noise in `[-4096, 4096)` (Q12 of `[-1, 1)`) at lattice cell
/// `(cx, cz)` plus Q12 fraction `(fx, fz)`.
pub fn noise12(seed: u32, cx: i32, cz: i32, fx: i32, fz: i32) -> i32 {
    let (sx, sz) = (smooth12(fx), smooth12(fz));
    let (x1, z1) = (cx.wrapping_add(1), cz.wrapping_add(1));
    let v00 = lattice12(seed, cx, cz);
    let v10 = lattice12(seed, x1, cz);
    let v01 = lattice12(seed, cx, z1);
    let v11 = lattice12(seed, x1, z1);
    let a = v00 + (((v10 - v00) * sx) >> Q);
    let b = v01 + (((v11 - v01) * sx) >> Q);
    let n = a + (((b - a) * sz) >> Q);
    2 * n - ONE
}

/// One octave at level 0 voxel column `(x, z)` on a lattice of `scale`
/// voxels (`1..=65535`) scrolled by `cell` whole cells plus `frac` (Q12):
/// the lattice point is `(x - offset) / scale`, split into its cell and a
/// Q12 fraction with integer arithmetic only (cells wrap like `i32`s).
pub fn octave12(seed: u32, x: i32, z: i32, scale: i32, cell: [i32; 2], frac: [i32; 2]) -> i32 {
    let axis = |v: i32, c: i32, f0: i32| -> (i32, i32) {
        let q = v.div_euclid(scale);
        let r = v - q * scale;
        let mut f = ((r << Q) / scale) - f0;
        let mut n = q.wrapping_sub(c);
        if f < 0 {
            f += ONE;
            n = n.wrapping_sub(1);
        }
        (n, f)
    };
    let (nx, fx) = axis(x, cell[0], frac[0]);
    let (nz, fz) = axis(z, cell[1], frac[1]);
    noise12(seed, nx, nz, fx, fz)
}
