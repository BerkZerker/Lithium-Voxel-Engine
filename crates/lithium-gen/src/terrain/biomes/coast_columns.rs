//! Coastal basalt column fields (the giant's causeway): a biome of their
//! own takes over by a mask, as a crater's or a tepui top's does, on the
//! low ground along stretches of the coast, so its column landform steps
//! down into the sea there whatever the climate.

use serde::{Deserialize, Serialize};

use crate::math::noise::{Octaves, fbm2};
use crate::terrain::field::smoothstep;

/// The biomes stage's `[stage.coast_columns]`. Lengths in metres or
/// centimetres, shares in per mille.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CoastColumnsConfig {
    /// The column fields' biome (empty: none).
    pub biome: String,
    /// Wavelength of the noise that picks the stretches of coast,
    /// metres.
    pub wavelength_m: u32,
    /// Share of the coast in stretches, per mille.
    pub share_permille: u32,
    /// The ground over the sea level where the fields lie in full,
    /// centimetres (`[lo, hi]`).
    pub band_cm: [i32; 2],
    /// How far over and under that band they fade out, centimetres.
    pub fade_cm: u32,
    /// Influence where the biome starts to blend in, and where it holds
    /// alone, per mille.
    pub blend_permille: [u32; 2],
}

impl Default for CoastColumnsConfig {
    fn default() -> Self {
        Self {
            biome: String::new(),
            wavelength_m: 900,
            share_permille: 200,
            band_cm: [-300, 900],
            fade_cm: 500,
            blend_permille: [300, 700],
        }
    }
}

/// How far the ground a caller has may stand from the relief's under
/// the landforms (a column, the terrain detail), metres.
const SLACK: f32 = 12.0;

/// [`CoastColumnsConfig`] resolved for one seed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoastColumns {
    seed: u32,
    inv: f32,
    /// The noise level over which the share lies.
    level: f32,
    band: (f32, f32),
    fade: f32,
}

impl CoastColumns {
    /// The mask of `c` with noise seed `seed`.
    pub fn of(c: &CoastColumnsConfig, seed: u32) -> Self {
        Self {
            seed,
            inv: 1.0 / c.wavelength_m.max(1) as f32,
            // A two-octave fBm spreads about 0.3 either side of 0.
            level: 0.3 - 0.6 * (c.share_permille.min(1000) as f32 / 1000.0),
            band: (c.band_cm[0] as f32 / 100.0, c.band_cm[1] as f32 / 100.0),
            fade: (c.fade_cm as f32 / 100.0).max(0.01),
        }
    }

    /// The influence at `(x, z)`, `[0, 1]`: the stretches' noise times
    /// the band of low ground and the coastal strip of the land share
    /// (0.6-0.999: the shallows to a few hundred metres inland), both of
    /// the relief before the landforms, which `relief` gives as (height
    /// over the sea, land share). `near` is any ground there over the
    /// sea within [`SLACK`] of that height (the columns' own tops): far
    /// from the band, `relief` is never asked.
    pub fn influence(&self, x: f32, z: f32, near: f32, relief: impl FnOnce() -> (f32, f32)) -> f32 {
        let (lo, hi) = self.band;
        if near <= lo - self.fade - SLACK || near >= hi + self.fade + SLACK {
            return 0.0;
        }
        let n = fbm2(self.seed, x * self.inv, z * self.inv, Octaves::new(2));
        let k = smoothstep(self.level, self.level + 0.1, n);
        if k <= 0.0 {
            return 0.0;
        }
        let (h, l) = relief();
        let band = smoothstep(lo - self.fade, lo, h) * (1.0 - smoothstep(hi, hi + self.fade, h));
        k * band * smoothstep(0.6, 0.7, l) * (1.0 - smoothstep(0.99, 0.999, l))
    }
}
