//! Where a species grows within its biomes: an altitude band over the sea
//! (a tree line), slope and moisture bands, groves (a slow noise of the
//! species' own that multiplies its weight, so patches of one species
//! stand out), a waterside strip along lakes and rivers where riparian
//! species gain weight (and the tree chance a floor), and clearings (a
//! slow noise that empties the tree grids and fills with flowers). A set
//! whose species keep the defaults and has no clearings or strip picks
//! and places exactly as without them.

use super::species::SpeciesConfig;
use super::{Terrain, TreeSet, TreesConfig};
use crate::math::noise::gradient2;
use crate::terrain::field::smoothstep;

/// Salt of the clearings' noise.
const CLEARING_SALT: u32 = 0x2F1C_A3B5;
/// Salt of the groves' noises (times the species' index plus one).
const GROVE_SALT: u32 = 0x7A3D_91E3;
/// Depth over which an altitude band fades in and out, metres.
const BAND_FADE: f32 = 10.0;
/// Width over which a slope or a moisture band fades in and out.
const SOFT: f32 = 0.05;
/// A grove multiplies its species' weight by up to `1 + GROVE_GAIN x
/// grove`.
const GROVE_GAIN: f32 = 6.0;

/// One species' fit, resolved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Fit {
    /// Lowest and highest ground over the sea, metres (`None`: anywhere).
    band: Option<(f32, f32)>,
    /// The grove gain (0: no groves).
    grove: f32,
    /// Slope band, rise over run (`None`: any).
    slope: Option<(f32, f32)>,
    /// Moisture band (`None`: any).
    moisture: Option<(f32, f32)>,
    /// Weight in the waterside strip.
    pub(super) waterside: f32,
}

/// Where a plant would stand: what the species' fits read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Site {
    pub x: f32,
    pub z: f32,
    /// Ground, metres.
    pub y: f32,
    /// Slope, rise over run.
    pub slope: f32,
    /// In the set's waterside strip.
    pub waterside: bool,
}

/// `v` inside `[lo, hi]`, faded over [`SOFT`] at both ends.
fn inside(v: f32, (lo, hi): (f32, f32)) -> f32 {
    smoothstep(lo - SOFT, lo, v) * (1.0 - smoothstep(hi, hi + SOFT, v))
}

impl Fit {
    pub(super) fn of(c: &SpeciesConfig) -> Self {
        let [lo, hi] = c.altitude_cm;
        let any = lo <= -100_000 && hi >= 100_000;
        let [s0, s1] = c.slope_permille;
        let [m0, m1] = c.moisture_permille;
        Self {
            band: (!any).then(|| (lo as f32 / 100.0, hi as f32 / 100.0)),
            grove: c.grove_permille.min(1000) as f32 / 1000.0,
            slope: (s0 > 0 || s1 < 100_000).then(|| (s0 as f32 / 1000.0, s1 as f32 / 1000.0)),
            moisture: (m0 > -1000 || m1 < 1000).then(|| (m0 as f32 / 1000.0, m1 as f32 / 1000.0)),
            waterside: c.waterside_weight as f32,
        }
    }
}

/// The set's clearings and groves, resolved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Clearings {
    /// The clearings' noise level (none: no clearings) and inverse
    /// wavelength.
    clearing: Option<(f32, f32)>,
    /// Inverse wavelength of the groves' noises.
    grove_k: f32,
    /// The waterside strip's width, metres (0: none), and its least tree
    /// chance.
    pub(super) waterside: (f32, f32),
    /// Flowers added in a clearing's middle, a share of the blades.
    flowers: f32,
}

/// The gradient noise's upper quantiles (measured over 160,000 samples):
/// the level it exceeds over each share of the ground.
const QUANTILES: [(f32, f32); 7] = [
    (0.02, 0.61),
    (0.04, 0.536),
    (0.06, 0.485),
    (0.08, 0.44),
    (0.10, 0.40),
    (0.15, 0.32),
    (0.20, 0.26),
];

/// The noise level over which `share` (at most 0.2) of the ground lies.
fn level_for(share: f32) -> f32 {
    let share = share.clamp(QUANTILES[0].0, QUANTILES[6].0);
    let k = QUANTILES
        .windows(2)
        .position(|w| share <= w[1].0)
        .unwrap_or(5);
    let ((s0, l0), (s1, l1)) = (QUANTILES[k], QUANTILES[k + 1]);
    l0 + (l1 - l0) * (share - s0) / (s1 - s0)
}

impl Clearings {
    pub(super) fn of(c: &TreesConfig) -> Self {
        let share = c.clearing_permille.min(200) as f32 / 1000.0;
        Self {
            clearing: (share > 0.0).then(|| {
                (
                    level_for(share) - 0.025,
                    1.0 / c.clearing_wavelength_m.max(1) as f32,
                )
            }),
            grove_k: 1.0 / c.grove_wavelength_m.max(1) as f32,
            waterside: (
                c.waterside_m as f32,
                c.waterside_chance_permille.min(1000) as f32 / 1000.0,
            ),
            flowers: c.clearing_flowers_permille.min(1000) as f32 / 1000.0,
        }
    }
}

impl TreeSet {
    /// Whether any species reads the climate's moisture.
    pub(super) fn reads_moisture(&self) -> bool {
        self.fits.iter().any(|f| f.moisture.is_some())
    }

    /// The factor on species `i`'s weight for a plant at `s` (`moisture`
    /// the climate's there, when a species reads it): its altitude,
    /// slope and moisture bands times its grove (exactly 1 for a species
    /// with none of them).
    pub(super) fn fit(&self, t: &Terrain, i: usize, s: &Site, moisture: f32) -> f32 {
        let f = self.fits[i];
        let (x, z) = (s.x, s.z);
        let mut w = 1.0;
        if let Some((lo, hi)) = f.band {
            let a = s.y - t.fields.sea_level;
            w = smoothstep(lo - BAND_FADE, lo, a) * (1.0 - smoothstep(hi, hi + BAND_FADE, a));
        }
        if let Some(b) = f.slope {
            w *= inside(s.slope, b);
        }
        if let Some(b) = f.moisture {
            w *= inside(moisture, b);
        }
        if f.grove > 0.0 && w > 0.0 {
            let k = self.clearings.grove_k;
            let seed = t.seed ^ GROVE_SALT.wrapping_mul(i as u32 + 1);
            let n = gradient2(seed, x * k, z * k);
            w *= 1.0 + GROVE_GAIN * f.grove * smoothstep(0.1, 0.3, n);
        }
        w
    }

    /// The flowers a clearing's middle adds to the blades, a share of
    /// them (0: none; then nothing asks where the clearings lie).
    pub fn clearing_flowers(&self) -> f32 {
        self.clearings.flowers
    }

    /// The share of the tree grids' chance left at `(x, z)`: 0 in a
    /// clearing, 1 outside (and everywhere without clearings).
    pub fn open_ground(&self, t: &Terrain, x: f32, z: f32) -> f32 {
        match self.clearings.clearing {
            Some((level, k)) => {
                let n = gradient2(t.seed ^ CLEARING_SALT, x * k, z * k);
                1.0 - smoothstep(level, level + 0.05, n)
            }
            None => 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Site;

    /// The test world's clearings (60 per mille) cover 4-9 % of the
    /// ground sampled; its oak (band to 70 m, groves 400) weighs nothing
    /// over 80 m and 1 to 3.4 times its weight below 70 m, over 2 in its
    /// groves somewhere.
    #[test]
    fn clearings_tree_line_and_groves() {
        let g = crate::testutil::world_pipeline(1);
        let t = g.terrain();
        let set = t.trees.as_deref().expect("the test world has trees");
        let n = 200;
        let mut cleared = 0;
        let mut most = 0.0f32;
        let oak = set
            .species
            .iter()
            .position(|s| s.name == "oak")
            .expect("an oak");
        let sea = t.fields.sea_level;
        for k in 0..n {
            for i in 0..n {
                let (x, z) = (i as f32 * 16.0 - 1600.0, k as f32 * 16.0 - 1600.0);
                cleared += (set.open_ground(t, x, z) < 0.5) as u32;
                let site = |y: f32| Site {
                    x,
                    z,
                    y,
                    slope: 0.1,
                    waterside: false,
                };
                let w = set.fit(t, oak, &site(sea + 20.0), 0.0);
                assert!((1.0..=3.4 + 1e-4).contains(&w), "{w} at {x},{z}");
                most = most.max(w);
                assert_eq!(set.fit(t, oak, &site(sea + 80.0), 0.0), 0.0);
            }
        }
        let share = cleared as f32 / (n * n) as f32;
        assert!((0.04..=0.09).contains(&share), "{share} cleared");
        assert!(most > 2.0, "groves reach {most}");
    }

    /// The test world's waterside strip (10 m, a 50 % chance floor, the
    /// pine 6 there): more trees in it than elsewhere, and pines a larger
    /// share of them; the oak (slope to 0.45) none over 0.5, the pine
    /// (moisture to 0.3) none over 0.35.
    #[test]
    fn waterside_strip_slope_and_moisture_bands() {
        let g = crate::testutil::world_pipeline(1);
        let t = g.terrain();
        let set = t.trees.as_deref().expect("the test world has trees");
        let name = |i: u8| set.species[i as usize].name.as_str();
        let [mut strip, mut strip_trees, mut strip_pines] = [0u32; 3];
        let [mut cells, mut trees, mut pines] = [0u32; 3];
        for cz in -110..110 {
            for cx in -110..110 {
                let c = set.tree_cell;
                let (x, z) = ((cx as f32 + 0.5) * c, (cz as f32 + 0.5) * c);
                let near = t.near_water(x, z, 10.0);
                let tree = super::super::Tree::for_cell(t, set, cx, cz);
                let pine = tree.as_ref().is_some_and(|tr| name(tr.species) == "pine");
                if near {
                    strip += 1;
                    strip_trees += tree.is_some() as u32;
                    strip_pines += pine as u32;
                } else {
                    cells += 1;
                    trees += tree.is_some() as u32;
                    pines += pine as u32;
                }
            }
        }
        assert!(strip > 100, "{strip} strip cells");
        let share = |a: u32, b: u32| a as f32 / b.max(1) as f32;
        assert!(share(strip_trees, strip) > 1.5 * share(trees, cells));
        assert!(share(strip_pines, strip_trees) > 1.5 * share(pines, trees));
        let find = |n: &str| set.species.iter().position(|s| s.name == n).expect(n);
        let (oak, pine) = (find("oak"), find("pine"));
        let site = |slope: f32| Site {
            x: 0.0,
            z: 0.0,
            y: t.fields.sea_level + 10.0,
            slope,
            waterside: false,
        };
        assert!(set.fit(t, oak, &site(0.3), 0.0) > 0.0);
        assert_eq!(set.fit(t, oak, &site(0.5), 0.0), 0.0);
        assert!(set.fit(t, pine, &site(0.3), -0.2) > 0.0);
        assert_eq!(set.fit(t, pine, &site(0.3), 0.36), 0.0);
    }
}
