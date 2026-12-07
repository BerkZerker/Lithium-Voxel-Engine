//! The generator's noise library (generation-math.md §2): gradient noise
//! in 2D and 3D and what is built from it (fBm, ridged multifractal,
//! curl), and Worley cell points.
//!
//! Every function is a pure function of an integer seed and `f32`
//! coordinates, computed with IEEE `+ - * /`, `floor`, `abs` and `sqrt`
//! only, on integer lattice hashes: the same bits on every platform and
//! thread count (the tests pin values). Coordinates are in noise units (a
//! caller divides metres by a wavelength); the lattice cell is one unit.
//!
//! Gradient noise is zero on its lattice points, so every octave of a
//! fractal sum is shifted by a hashed offset (otherwise every octave
//! would vanish at the origin together).

use crate::hash::hash_u32;

/// The lattice hash of 2D cell `(x, z)` under `seed`: one integer mix
/// per corner (cheaper than `hash2`'s three; quality is plenty for
/// picking one of eight gradients).
#[inline(always)]
fn lattice2(seed: u32, x: i32, z: i32) -> u32 {
    hash_u32(seed ^ (x as u32).wrapping_mul(0x8DA6_B343) ^ (z as u32).wrapping_mul(0xD816_3841))
}

/// The lattice hash of 3D cell `(x, y, z)` under `seed`.
#[inline(always)]
fn lattice3(seed: u32, x: i32, y: i32, z: i32) -> u32 {
    hash_u32(
        seed ^ (x as u32).wrapping_mul(0x8DA6_B343)
            ^ (y as u32).wrapping_mul(0xCB1A_B31F)
            ^ (z as u32).wrapping_mul(0xD816_3841),
    )
}

/// `sqrt(1/2)`, rounded to `f32`.
const R: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The eight 2D gradients (axes and diagonals, unit length).
const GRAD2: [(f32, f32); 8] = [
    (1.0, 0.0),
    (-1.0, 0.0),
    (0.0, 1.0),
    (0.0, -1.0),
    (R, R),
    (-R, R),
    (R, -R),
    (-R, -R),
];

/// The twelve cube-edge 3D gradients (Perlin 2002), four repeated so a
/// hash picks one with four bits.
const GRAD3: [(f32, f32, f32); 16] = [
    (1.0, 1.0, 0.0),
    (-1.0, 1.0, 0.0),
    (1.0, -1.0, 0.0),
    (-1.0, -1.0, 0.0),
    (1.0, 0.0, 1.0),
    (-1.0, 0.0, 1.0),
    (1.0, 0.0, -1.0),
    (-1.0, 0.0, -1.0),
    (0.0, 1.0, 1.0),
    (0.0, -1.0, 1.0),
    (0.0, 1.0, -1.0),
    (0.0, -1.0, -1.0),
    (1.0, 1.0, 0.0),
    (-1.0, 1.0, 0.0),
    (0.0, -1.0, 1.0),
    (0.0, -1.0, -1.0),
];

/// Scale that brings 2D gradient noise to about `[-1, 1]` (the largest
/// value of unit-gradient noise is `sqrt(1/2)`).
const SCALE2: f32 = std::f32::consts::SQRT_2;
/// Scale that brings 3D gradient noise to about `[-1, 1]`.
const SCALE3: f32 = 0.97;

/// The quintic fade `6t^5 - 15t^4 + 10t^3` (C2 at the lattice).
#[inline(always)]
fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline(always)]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 2D gradient noise in about `[-1, 1]`, zero on the integer lattice,
/// smooth.
#[inline]
pub fn gradient2(seed: u32, x: f32, z: f32) -> f32 {
    let (x0, z0) = (x.floor(), z.floor());
    let (ix, iz) = (x0 as i32, z0 as i32);
    let (fx, fz) = (x - x0, z - z0);
    let g = |i: i32, k: i32, dx: f32, dz: f32| {
        let (gx, gz) = GRAD2[(lattice2(seed, ix + i, iz + k) & 7) as usize];
        gx * dx + gz * dz
    };
    let n00 = g(0, 0, fx, fz);
    let n10 = g(1, 0, fx - 1.0, fz);
    let n01 = g(0, 1, fx, fz - 1.0);
    let n11 = g(1, 1, fx - 1.0, fz - 1.0);
    let u = fade(fx);
    lerp(lerp(n00, n10, u), lerp(n01, n11, u), fade(fz)) * SCALE2
}

/// 3D gradient noise in about `[-1, 1]`, zero on the integer lattice.
#[inline]
pub fn gradient3(seed: u32, x: f32, y: f32, z: f32) -> f32 {
    let (x0, y0, z0) = (x.floor(), y.floor(), z.floor());
    let (ix, iy, iz) = (x0 as i32, y0 as i32, z0 as i32);
    let (fx, fy, fz) = (x - x0, y - y0, z - z0);
    let g = |i: i32, j: i32, k: i32| {
        let (gx, gy, gz) = GRAD3[(lattice3(seed, ix + i, iy + j, iz + k) & 15) as usize];
        gx * (fx - i as f32) + gy * (fy - j as f32) + gz * (fz - k as f32)
    };
    let (u, v, w) = (fade(fx), fade(fy), fade(fz));
    let x00 = lerp(g(0, 0, 0), g(1, 0, 0), u);
    let x10 = lerp(g(0, 1, 0), g(1, 1, 0), u);
    let x01 = lerp(g(0, 0, 1), g(1, 0, 1), u);
    let x11 = lerp(g(0, 1, 1), g(1, 1, 1), u);
    lerp(lerp(x00, x10, v), lerp(x01, x11, v), w) * SCALE3
}

/// A fractal sum's octaves: how many, the frequency ratio between
/// octaves (lacunarity) and the amplitude ratio (gain, persistence).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Octaves {
    /// Number of octaves (at least 1).
    pub count: u32,
    /// Frequency ratio between octaves (about 2).
    pub lacunarity: f32,
    /// Amplitude ratio between octaves (about 0.5).
    pub gain: f32,
}

impl Octaves {
    /// `count` octaves at lacunarity 2 and gain 1/2.
    pub const fn new(count: u32) -> Self {
        Self {
            count,
            lacunarity: 2.0,
            gain: 0.5,
        }
    }

    /// From the integer form of content files (per mille).
    pub fn from_permille(count: u32, lacunarity_permille: u32, gain_permille: u32) -> Self {
        Self {
            count: count.clamp(1, 12),
            lacunarity: (lacunarity_permille as f32 / 1000.0).clamp(1.1, 4.0),
            gain: (gain_permille as f32 / 1000.0).clamp(0.05, 0.95),
        }
    }

    /// About the standard deviation of [`fbm2`] with these octaves, so a
    /// shape can scale its noise to a known spread: gradient noise's
    /// (0.30, measured over 10^6 samples) times the root of the summed
    /// squared amplitudes over their sum (0.20 for three octaves at gain
    /// 1/2, 0.18 for five).
    pub fn spread(&self) -> f32 {
        let (mut sum, mut squares, mut amp) = (0.0f32, 0.0f32, 1.0f32);
        for _ in 0..self.count.max(1) {
            sum += amp;
            squares += amp * amp;
            amp *= self.gain;
        }
        0.30 * squares.sqrt() / sum
    }
}

/// The seed and lattice offset of octave `i` of a fractal under `seed`:
/// a different lattice per octave, shifted off the origin.
#[inline(always)]
fn octave(seed: u32, i: u32) -> (u32, f32, f32) {
    let s = hash_u32(seed ^ i.wrapping_mul(0x9E37_79B9));
    let ox = (s & 0xFFFF) as f32 * (1.0 / 4096.0);
    let oz = (s >> 16) as f32 * (1.0 / 4096.0);
    (s, ox, oz)
}

/// Fractal Brownian motion: a sum of gradient noise octaves, divided by
/// the sum of amplitudes so the result stays in about `[-1, 1]`.
#[inline]
pub fn fbm2(seed: u32, x: f32, z: f32, o: Octaves) -> f32 {
    let (mut sum, mut norm, mut amp, mut f) = (0.0, 0.0, 1.0, 1.0);
    for i in 0..o.count {
        let (s, ox, oz) = octave(seed, i);
        sum += amp * gradient2(s, x * f + ox, z * f + oz);
        norm += amp;
        amp *= o.gain;
        f *= o.lacunarity;
    }
    sum / norm
}

/// Ridged multifractal (Musgrave 1994): each octave is `(1 - |n|)^2`,
/// sharp ridges where the noise crosses zero, weighted by the octave
/// before it so detail gathers on the ridges and the valleys stay smooth.
/// In `[0, 1]` (1 on a ridge line of every octave).
#[inline]
pub fn ridged2(seed: u32, x: f32, z: f32, o: Octaves) -> f32 {
    let (mut sum, mut norm, mut amp, mut f, mut weight) = (0.0, 0.0, 1.0, 1.0, 1.0f32);
    for i in 0..o.count {
        let (s, ox, oz) = octave(seed, i);
        let r = 1.0 - gradient2(s, x * f + ox, z * f + oz).abs();
        let v = r * r * weight;
        weight = (v * 2.0).clamp(0.0, 1.0);
        sum += amp * v;
        norm += amp;
        amp *= o.gain;
        f *= o.lacunarity;
    }
    sum / norm
}

/// Step of the curl's finite differences, noise units.
const CURL_EPS: f32 = 1.0 / 64.0;

/// Curl of a 2D potential `psi = fbm2(seed, x, z)`: the divergence-free
/// field `(d psi / dz, -d psi / dx)` (swirls without sources or sinks,
/// for warps that do not pinch features together), by central
/// differences of `CURL_EPS`.
#[inline]
pub fn curl2(seed: u32, x: f32, z: f32, o: Octaves) -> (f32, f32) {
    let inv = 1.0 / (2.0 * CURL_EPS);
    let dz = (fbm2(seed, x, z + CURL_EPS, o) - fbm2(seed, x, z - CURL_EPS, o)) * inv;
    let dx = (fbm2(seed, x + CURL_EPS, z, o) - fbm2(seed, x - CURL_EPS, z, o)) * inv;
    (dz, -dx)
}

/// The feature point of Worley cell `(cx, cz)` (jitter in `[0, 1]`: 0
/// puts every point in its cell's centre) and the cell's hash.
#[inline(always)]
pub fn worley_point(seed: u32, cx: i32, cz: i32, jitter: f32) -> (f32, f32, u32) {
    let h = lattice2(seed, cx, cz);
    let u = (h & 0xFFFF) as f32 * (1.0 / 65536.0) - 0.5;
    let v = (h >> 16) as f32 * (1.0 / 65536.0) - 0.5;
    (
        cx as f32 + 0.5 + jitter * u,
        cz as f32 + 0.5 + jitter * v,
        h,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pinned bits: a change to the lattice hash, a gradient table or the
    /// arithmetic order changes every generated world, and shows up here
    /// first (the golden chunk hashes would follow).
    #[test]
    fn values_are_pinned() {
        let o = Octaves::new(5);
        let got = [
            gradient2(7, 0.3, 0.7).to_bits(),
            gradient2(7, -12.25, 103.5).to_bits(),
            gradient3(7, 0.3, 0.7, -1.9).to_bits(),
            fbm2(11, 3.1, -4.2, o).to_bits(),
            ridged2(11, 3.1, -4.2, o).to_bits(),
            curl2(5, 2.4, -7.9, o).0.to_bits(),
            worley_point(5, 2, -8, 0.9).0.to_bits(),
        ];
        let want: [u32; 7] = PINNED;
        assert_eq!(got, want, "noise bits moved: {got:#010x?}");
    }

    const PINNED: [u32; 7] = [
        0x3eaf_03fb,
        0xbe51_cfe1,
        0xbe84_1318,
        0x3e53_2c4c,
        0x3f04_c7f6,
        0xbd33_edd8,
        0x4030_49b3,
    ];

    #[test]
    fn gradient_noise_is_bounded_continuous_and_zero_on_the_lattice() {
        let mut prev = gradient2(3, -5.0, 2.37);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for i in 1..20_000 {
            let x = -5.0 + i as f32 * 0.003;
            let v = gradient2(3, x, 2.37);
            assert!((v - prev).abs() < 0.02, "jump at {x}");
            prev = v;
            lo = lo.min(v);
            hi = hi.max(v);
        }
        assert!(lo > -1.05 && hi < 1.05 && hi - lo > 1.0, "{lo} {hi}");
        assert_eq!(gradient2(3, 4.0, -7.0), 0.0);
        assert_eq!(gradient3(3, 4.0, -7.0, 2.0), 0.0);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for i in 0..20_000 {
            let t = i as f32 * 0.0137;
            let v = gradient3(9, t, t * 0.71 + 3.0, -t * 0.37);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        assert!(lo > -1.05 && hi < 1.05 && hi - lo > 1.0, "{lo} {hi}");
    }

    #[test]
    fn fractals_stay_in_range() {
        let o = Octaves::new(6);
        for i in 0..5000 {
            let (x, z) = (i as f32 * 0.071 - 100.0, i as f32 * 0.033 + 7.0);
            let f = fbm2(1, x, z, o);
            let r = ridged2(1, x, z, o);
            assert!((-1.05..=1.05).contains(&f), "{f}");
            assert!((0.0..=1.0).contains(&r), "{r}");
        }
    }

    /// The curl field has no divergence (up to the differences' error).
    #[test]
    fn curl_is_divergence_free() {
        let o = Octaves::new(3);
        // The same step as the curl's: both mixed differences then use
        // the same four points and cancel up to rounding.
        let e = CURL_EPS;
        for i in 0..200 {
            let (x, z) = (i as f32 * 0.37 - 20.0, i as f32 * 0.21 + 1.0);
            let div = (curl2(2, x + e, z, o).0 - curl2(2, x - e, z, o).0)
                + (curl2(2, x, z + e, o).1 - curl2(2, x, z - e, o).1);
            let mag = curl2(2, x, z, o).0.abs() + curl2(2, x, z, o).1.abs();
            assert!(div.abs() < 1e-3 * (mag + 1.0), "{div} at {x}, {z}");
        }
    }
}
