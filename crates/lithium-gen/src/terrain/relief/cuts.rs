//! The relief's vertical forms (generation-math §3): crags (tall terraces
//! with sheer faces on mountain flanks), canyons and gorges (deep cuts
//! with stepped walls along the zero lines of a slow field) and chasms
//! (narrow cracks a few metres wide with vertical walls). Each is off
//! when its height or depth is 0.

use super::ReliefConfig;
use crate::math::noise::{Octaves, fbm2, gradient2};
use crate::terrain::field::smoothstep;

/// Generator feature numbers of the forms' noise seeds
/// ([`crate::terrain::field::feature_seed`]).
pub(super) mod feature {
    pub(in super::super) const CRAG: u32 = 25;
    pub(in super::super) const CANYON: u32 = 26;
    pub(in super::super) const CANYON_REGION: u32 = 27;
    pub(in super::super) const CHASM: u32 = 28;
    pub(in super::super) const CHASM_REGION: u32 = 29;
}

/// The forms of a [`ReliefConfig`] resolved for one seed.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cuts {
    crag_seed: u32,
    canyon_seed: u32,
    canyon_region_seed: u32,
    chasm_seed: u32,
    chasm_region_seed: u32,
    inv_crag: f32,
    crag_lo: f32,
    crag_step: f32,
    inv_canyon: f32,
    inv_canyon_region: f32,
    canyon_lo: f32,
    canyon_width: f32,
    canyon_depth: f32,
    canyon_floor: f32,
    inv_chasm: f32,
    inv_chasm_region: f32,
    chasm_lo: f32,
    chasm_half: f32,
    chasm_depth: f32,
    chasm_floor: f32,
}

/// The threshold of a two-octave fBm mask that leaves `permille` of the
/// ground above it (the fBm spreads about 0.3 either side of 0).
fn mask_lo(permille: u32) -> f32 {
    0.3 - 0.6 * (permille.min(1000) as f32 / 1000.0)
}

#[inline]
fn inv(m: u32) -> f32 {
    1.0 / (m.max(1) as f32)
}

impl Cuts {
    pub(super) fn new(c: &ReliefConfig, seeds: [u32; 5]) -> Self {
        Self {
            crag_seed: seeds[0],
            canyon_seed: seeds[1],
            canyon_region_seed: seeds[2],
            chasm_seed: seeds[3],
            chasm_region_seed: seeds[4],
            inv_crag: inv(c.crag_wavelength_m),
            crag_lo: mask_lo(c.crag_permille),
            crag_step: c.crag_step_cm as f32 / 100.0,
            inv_canyon: inv(c.canyon_wavelength_m),
            inv_canyon_region: inv(c.canyon_region_wavelength_m),
            canyon_lo: mask_lo(c.canyon_region_permille),
            canyon_width: (c.canyon_width_permille as f32 / 1000.0).max(1e-3),
            canyon_depth: c.canyon_depth_cm as f32 / 100.0,
            canyon_floor: c.canyon_floor_cm as f32 / 100.0,
            inv_chasm: inv(c.chasm_wavelength_m),
            inv_chasm_region: inv(c.chasm_region_wavelength_m),
            chasm_lo: mask_lo(c.chasm_region_permille),
            chasm_half: (c.chasm_width_cm as f32 / 200.0).max(0.25),
            chasm_depth: c.chasm_depth_cm as f32 / 100.0,
            chasm_floor: c.chasm_floor_cm as f32 / 100.0,
        }
    }

    /// Crags: in the masked share of the mountains, the ground steps in
    /// `crag_step` terraces whose risers are sheer (the middle 8 % of a
    /// step), weighted by the mountain mask `mountain` so the foothills
    /// stay smooth.
    pub(super) fn crags(&self, x: f32, z: f32, h: f32, mountain: f32) -> f32 {
        if self.crag_step <= 0.0 || mountain <= 0.0 {
            return h;
        }
        let n = fbm2(
            self.crag_seed,
            x * self.inv_crag,
            z * self.inv_crag,
            Octaves::new(2),
        );
        let w = smoothstep(self.crag_lo, self.crag_lo + 0.12, n) * smoothstep(0.2, 0.6, mountain);
        if w <= 0.0 {
            return h;
        }
        let k = (h / self.crag_step).floor();
        let f = h / self.crag_step - k;
        let stepped = (k + smoothstep(0.46, 0.54, f)) * self.crag_step;
        h + (stepped - h) * w
    }

    /// Canyons and gorges: in canyon regions of the uplands and mountains
    /// (`band`), the ground along the canyon field's zero lines is cut
    /// `canyon_depth` deep (never below the floor) with walls in four
    /// steps: flat floor, sheer risers, ledges.
    pub(super) fn canyon(&self, x: f32, z: f32, h: f32, band: f32) -> f32 {
        if self.canyon_depth <= 0.0 || band <= 0.0 || h <= self.canyon_floor {
            return h;
        }
        let o2 = Octaves::new(2);
        let r = fbm2(
            self.canyon_region_seed,
            x * self.inv_canyon_region,
            z * self.inv_canyon_region,
            o2,
        );
        let region = smoothstep(self.canyon_lo, self.canyon_lo + 0.15, r) * band;
        if region <= 0.0 {
            return h;
        }
        let n = fbm2(
            self.canyon_seed,
            x * self.inv_canyon,
            z * self.inv_canyon,
            o2,
        );
        let v = n.abs() / self.canyon_width;
        if v >= 1.0 {
            return h;
        }
        // 1 on the floor (the inner 45 %), 0 at the rim, in four steps.
        let cut = 1.0 - smoothstep(0.45, 1.0, v);
        let k = (cut * 4.0).floor();
        let stepped = (k + smoothstep(0.35, 0.65, cut * 4.0 - k)) / 4.0;
        let depth = self.canyon_depth * stepped * region;
        (h - depth).max(self.canyon_floor.min(h))
    }

    /// Chasms: in chasm regions of the uplands and mountains (`band`), a
    /// crack about `chasm_half` either side of the chasm field's zero
    /// lines (measured in metres by the field's gradient), with vertical
    /// walls and a floor `chasm_depth` down.
    pub(super) fn chasm(&self, x: f32, z: f32, h: f32, band: f32) -> f32 {
        if self.chasm_depth <= 0.0 || band <= 0.0 || h <= self.chasm_floor {
            return h;
        }
        let o2 = Octaves::new(2);
        let r = fbm2(
            self.chasm_region_seed,
            x * self.inv_chasm_region,
            z * self.inv_chasm_region,
            o2,
        );
        let region = smoothstep(self.chasm_lo, self.chasm_lo + 0.1, r) * band;
        if region <= 0.0 {
            return h;
        }
        let f = |x: f32, z: f32| fbm2(self.chasm_seed, x * self.inv_chasm, z * self.inv_chasm, o2);
        let n = f(x, z);
        // The field changes by at most about 4 per wavelength: farther
        // from a zero line than the widest crack, skip the gradient.
        let half = self.chasm_half
            * region
            * (0.6
                + 0.8 * (0.5 + 0.5 * gradient2(self.chasm_seed ^ 0x1B87_3593, x / 90.0, z / 90.0)));
        if n.abs() > 4.0 * self.inv_chasm * (half + 1.0) {
            return h;
        }
        let e = 0.5;
        let gx = (f(x + e, z) - n) / e;
        let gz = (f(x, z + e) - n) / e;
        let g = (gx * gx + gz * gz).sqrt().max(1e-6);
        let d = n.abs() / g + 0.25 * gradient2(self.chasm_seed ^ 0x2C1B_3C6D, x / 2.5, z / 2.5);
        if d >= half {
            return h;
        }
        let depth = self.chasm_depth * smoothstep(0.0, 0.4, region);
        (h - depth).max(self.chasm_floor.min(h))
    }
}
