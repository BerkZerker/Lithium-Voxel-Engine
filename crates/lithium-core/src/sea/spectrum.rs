//! The sea's spectrum: JONSWAP in angular frequency, spread around the
//! wind, a wind sea plus a swell (water-math "The sea").

use super::SEA_GRAVITY as G;

const TAU: f32 = std::f32::consts::TAU;
/// JONSWAP's peak enhancement (Hasselmann et al. 1973): the wind sea's.
const GAMMA: f32 = 3.3;
/// The swell's: a narrower band, so its waves come as long, regular
/// trains.
const SWELL_GAMMA: f32 = 7.0;
/// Shortest peak wavelength, metres.
const PEAK_MIN_M: f32 = 0.5;
/// Samples of the normalising integrals.
const SAMPLES: u32 = 512;

/// What makes a sea: its height and shape, and the wind's direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeaParams {
    /// Significant wave height, metres (0: flat).
    pub height_m: f32,
    /// The wind sea's steepness: its height over its peak wavelength.
    pub steepness: f32,
    /// Its spread exponent `s` of `cos^2s(θ / 2)` around the wind.
    pub spread: f32,
    /// The swell's share of the variance, 0 to 1.
    pub swell: f32,
    /// The swell's steepness.
    pub swell_steepness: f32,
    /// The swell's spread exponent.
    pub swell_spread: f32,
    /// The horizontal displacement's scale (crests lean in over the
    /// troughs).
    pub choppiness: f32,
    /// The highest a crest stands per metre of water under it.
    pub shoal_ratio: f32,
    /// The depth from which the waves have their full height, metres.
    pub shoal_depth_m: f32,
    /// The share of the waves' orbital velocity that drags what floats
    /// and swims.
    pub push: f32,
    /// Where the wind blows to, `(x, z)`, unit length: the waves travel
    /// that way.
    pub wind: [f32; 2],
}

impl Default for SeaParams {
    fn default() -> Self {
        Self {
            height_m: 0.0,
            steepness: 0.04,
            spread: 6.0,
            swell: 0.0,
            swell_steepness: 0.05,
            swell_spread: 32.0,
            choppiness: 1.0,
            shoal_ratio: 0.45,
            shoal_depth_m: 3.0,
            push: 1.0,
            wind: [1.0, 0.0],
        }
    }
}

/// One part of the sea (the wind sea or the swell) ready to evaluate:
/// what the renderer's transform of the same sea takes too.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeaPart {
    /// JONSWAP's alpha with the spread's normalisation folded in, so the
    /// part's variance is `(height / 4)^2` (0: none).
    pub alpha: f32,
    /// Peak angular frequency, radians per second.
    pub peak: f32,
    /// The spread exponent `s` of `cos^2s(θ / 2)`.
    pub spread: f32,
    /// JONSWAP's peak enhancement.
    pub gamma: f32,
    /// Its significant height, metres.
    pub height_m: f32,
}

pub(super) type Part = SeaPart;

impl Part {
    fn new(height_m: f32, steepness: f32, spread: f32, gamma: f32) -> Self {
        let peak_m = (height_m / steepness.max(1e-3)).max(PEAK_MIN_M);
        let peak = (G * TAU / peak_m).sqrt();
        let alpha = if height_m > 0.0 {
            (height_m / 4.0) * (height_m / 4.0)
                / (jonswap_integral(peak, gamma) * spread_integral(spread))
        } else {
            0.0
        };
        Self {
            alpha,
            peak,
            spread,
            gamma,
            height_m,
        }
    }
}

impl SeaParams {
    /// The wind sea and the swell.
    pub fn parts(&self) -> [SeaPart; 2] {
        parts(self)
    }

    /// The significant height (metres) of the waves between `short_m`
    /// and `long_m` long: the share of each part's variance its
    /// spectrum holds in that band.
    pub fn band_height_m(&self, short_m: f32, long_m: f32) -> f32 {
        let w = |l: f32| (G * TAU / l).sqrt();
        let mut var = 0.0f32;
        for p in parts(self) {
            if p.height_m > 0.0 {
                let all = jonswap_band(p.peak, p.gamma, 0.0, f32::INFINITY);
                let band = jonswap_band(p.peak, p.gamma, w(long_m), w(short_m));
                var += p.height_m * p.height_m * band / all;
            }
        }
        var.sqrt()
    }
}

/// The wind sea and the swell of `p`.
pub(super) fn parts(p: &SeaParams) -> [Part; 2] {
    let h = p.height_m.max(0.0);
    let share = p.swell.clamp(0.0, 1.0);
    [
        Part::new(h * (1.0 - share).sqrt(), p.steepness, p.spread, GAMMA),
        Part::new(
            h * share.sqrt(),
            p.swell_steepness,
            p.swell_spread,
            SWELL_GAMMA,
        ),
    ]
}

/// JONSWAP's frequency spectrum (alpha 1) at angular frequency `w` for
/// peak `wp` and peak enhancement `gamma`.
fn jonswap(w: f32, wp: f32, gamma: f32) -> f32 {
    let sigma = if w <= wp { 0.07 } else { 0.09 };
    let r = libm::expf(-(w - wp) * (w - wp) / (2.0 * sigma * sigma * wp * wp));
    let x = wp / w;
    let x4 = (x * x) * (x * x);
    let w5 = (w * w) * (w * w) * w;
    G * G / w5 * libm::expf(-1.25 * x4) * libm::powf(gamma, r)
}

/// The integral of [`jonswap`] over all frequencies.
fn jonswap_integral(wp: f32, gamma: f32) -> f32 {
    jonswap_band(wp, gamma, 0.0, f32::INFINITY)
}

/// The integral of [`jonswap`] from angular frequency `lo` to `hi`:
/// log-spaced within a fifth of the peak to 20 times it (nothing lies
/// outside).
fn jonswap_band(wp: f32, gamma: f32, lo: f32, hi: f32) -> f32 {
    let lo = libm::logf(lo.max(0.2 * wp));
    let hi = libm::logf(hi.min(20.0 * wp));
    if hi <= lo {
        return 0.0;
    }
    let step = (hi - lo) / SAMPLES as f32;
    let mut sum = 0.0f32;
    for i in 0..SAMPLES {
        let w = libm::expf(lo + (i as f32 + 0.5) * step);
        sum += jonswap(w, wp, gamma) * w * step;
    }
    sum
}

/// The integral of `((1 + cos θ) / 2)^s` over the circle.
fn spread_integral(s: f32) -> f32 {
    let step = TAU / SAMPLES as f32;
    let mut sum = 0.0f32;
    for i in 0..SAMPLES {
        let th = -std::f32::consts::PI + (i as f32 + 0.5) * step;
        sum += libm::powf(0.5 + 0.5 * libm::cosf(th), s) * step;
    }
    sum
}

/// The directional wavenumber spectrum (m^4) at wave vector `k` (rad/m,
/// length `kl` > 0) of the two `parts` under wind `wind`: `S(k) = S(w)
/// D(θ) (dw/dk) / k` with deep-water dispersion.
pub(super) fn at(parts: &[Part; 2], wind: [f32; 2], k: [f32; 2], kl: f32) -> f32 {
    let w = (G * kl).sqrt();
    let c = (0.5 + 0.5 * ((k[0] * wind[0] + k[1] * wind[1]) / kl)).max(0.0);
    let mut s = 0.0f32;
    for p in parts {
        if p.alpha > 0.0 {
            s += p.alpha * jonswap(w, p.peak, p.gamma) * libm::powf(c, p.spread);
        }
    }
    s * G / (2.0 * w * kl)
}
