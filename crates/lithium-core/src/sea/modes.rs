//! The sea's modes: which bins of a cascade's grid carry a wave, and
//! each one's fixed complex amplitude (water-math "The sea").

use super::spectrum::{self, Part};
use super::{SEA_BANDS_M, SEA_GRAVITY, SEA_PERIOD_S, SEA_SEED, tile_m};

const TAU: f32 = std::f32::consts::TAU;

/// The integer hash of the modes (PCG's output function; WGSL
/// `ocean_hash`).
pub(super) fn hash(v: u32) -> u32 {
    let state = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

/// Two standard normal numbers for mode `(n, m)` of cascade `c`
/// (Box-Muller on a hash of the integers).
fn gauss(c: u32, n: i32, m: i32) -> [f32; 2] {
    let h1 = hash(SEA_SEED ^ hash(c ^ hash(n as u32 ^ hash(m as u32))));
    let h2 = hash(h1 ^ 0x9E37_79B9);
    let u1 = ((h1 >> 8) as f32 + 1.0) / 16_777_217.0;
    let u2 = (h2 >> 8) as f32 / 16_777_216.0;
    let r = (-2.0 * libm::logf(u1)).sqrt();
    let a = TAU * u2;
    [r * libm::cosf(a), r * libm::sinf(a)]
}

/// One mode of a cascade: a wave vector with any amplitude.
#[derive(Debug, Clone, Copy)]
pub(super) struct Mode {
    /// Its bin in the cascade's grid, `(column, row)`.
    pub(super) bin: (u16, u16),
    /// Its unit direction `(x, z)`.
    pub(super) dir: [f32; 2],
    /// Its frequency in whole cycles per [`SEA_PERIOD_S`].
    pub(super) cycles: u32,
    /// Its angular frequency, radians per second (of `cycles`).
    pub(super) omega: f32,
    /// `h0(k)`: the wave travelling along `dir`.
    pub(super) along: [f32; 2],
    /// `conj(h0(-k))`: the wave travelling against it.
    pub(super) against: [f32; 2],
}

/// Mode `(n, m)`'s `h0` in cascade `c` of tile `side` metres: a complex
/// Gaussian (`E|g|^2 = 2`) times the square root of a quarter of the
/// variance its cell of the k plane holds (`h(k)` and `conj h(-k)` both
/// carry it).
fn h0(parts: &[Part; 2], wind: [f32; 2], c: usize, side: f32, n: i32, m: i32) -> [f32; 2] {
    let dk = TAU / side;
    let k = [n as f32 * dk, m as f32 * dk];
    let kl = (k[0] * k[0] + k[1] * k[1]).sqrt();
    let g = gauss(c as u32, n, m);
    let a = (0.25 * spectrum::at(parts, wind, k, kl) * dk * dk).sqrt();
    [g[0] * a, g[1] * a]
}

/// Every mode of cascade `c` with a wavelength in its band, on a grid of
/// `size` bins a side, row by row (`out` is cleared).
pub(super) fn fill(out: &mut Vec<Mode>, parts: &[Part; 2], wind: [f32; 2], c: usize, size: usize) {
    out.clear();
    if parts.iter().all(|p| p.alpha <= 0.0) {
        return;
    }
    let side = tile_m(c);
    let dk = TAU / side;
    let (long, short) = SEA_BANDS_M[c];
    let (k_lo, k_hi) = (TAU / short.min(long.max(short)), TAU / long.min(short));
    let (k_lo, k_hi) = (k_lo.min(k_hi), k_lo.max(k_hi));
    let half = (size / 2) as i32;
    let w0 = TAU / SEA_PERIOD_S as f32;
    for m in -half..half {
        for n in -half..half {
            let k = [n as f32 * dk, m as f32 * dk];
            let kl = (k[0] * k[0] + k[1] * k[1]).sqrt();
            if kl < 1e-6 || kl < k_lo || kl >= k_hi {
                continue;
            }
            let p = h0(parts, wind, c, side, n, m);
            let r = h0(parts, wind, c, side, -n, -m);
            if p == [0.0, 0.0] && r == [0.0, 0.0] {
                continue;
            }
            let cycles = ((SEA_GRAVITY * kl).sqrt() / w0) as u32;
            out.push(Mode {
                bin: (
                    n.rem_euclid(size as i32) as u16,
                    m.rem_euclid(size as i32) as u16,
                ),
                dir: [k[0] / kl, k[1] / kl],
                cycles,
                omega: cycles as f32 * w0,
                along: p,
                against: [r[0], -r[1]],
            });
        }
    }
}
