//! The Scar: cataclysm craters. One candidate site per cell of a grid
//! (`[stage.scars]` of the `relief` stage), present by a chance, with a
//! radius `R`. Inside it the ground is pressed towards one level (the
//! mean of a ring of samples around the site) and shaped by a content
//! profile of the distance `q = d / R`: a **glassed bowl** at the centre,
//! a raised **ejecta ring**, an **ash blast field** and a
//! **fringe** that fades into the land around.
//!
//! The crater is part of [`super::field::Fields::height`], so every
//! stage sees it. Its mask, the **scar influence** `1 - q` (`0..1`, 1 at
//! the centre), is a public field ([`super::field::Fields::scar_at`],
//! `GeneratorPipeline::scar_influence`): the biomes switch to the scar
//! biome on it, surface rules read it, trees thin out and fallen logs lie
//! radially away from the centre, and later stages (ruins) decay harder
//! near a crater.
//!
//! A site's level is a pure function of the seed and its cell, memoised
//! per thread (the cache never changes a result).

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use super::field::{feature_seed, smoothstep};
use crate::hash::{hash2, next, unit, value2};
use crate::math::noise::{Octaves, ridged2};
use crate::math::profile::{Profile, ProfilePoints};

/// Generator feature number of the scars' hashes and noises.
const FEATURE: u32 = 77;
/// The lowest a crater's pressed ground lies over the sea, metres.
const BOWL_OVER_SEA: f32 = 2.0;

/// Parameters of the craters (`[stage.scars]` of the `relief` stage).
/// Lengths in metres or centimetres, shares in per mille.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScarConfig {
    /// Size of a site's cell, metres (0: no craters). A crater lies
    /// inside its cell, so a cell holds at most one.
    pub cell_m: u32,
    /// Chance a cell holds a crater, per mille.
    pub chance_permille: u32,
    /// Smallest and largest radius `R` (the fringe's outer edge), metres.
    pub radius_m: [u32; 2],
    /// How far the outline strays from a circle, per mille of `R`.
    pub wobble_permille: u32,
    /// The crater's height over its level by `q` (per mille of `R`):
    /// `[[q permille, height per mille of R], ...]` (the bowl below 0,
    /// the ejecta ring above).
    pub profile: ProfilePoints,
    /// How much of the land's own relief is pressed to the crater's level
    /// by `q`: `[[q permille, per mille], ...]` (1000: flat at the level).
    pub flatten: ProfilePoints,
    /// Wavelength of the ridged noise that roughens the ejecta ring,
    /// metres.
    pub rim_noise_wavelength_m: u32,
    /// Height of that noise, centimetres.
    pub rim_noise_cm: u32,
    /// Scar influence where trees and shrubs start to thin, and where
    /// none grow, per mille.
    pub clear_permille: [u32; 2],
    /// Scar influence over which no lake or river source sits, per mille
    /// (the bowl and the blast field stay dry).
    pub dry_permille: u32,
}

impl ScarConfig {
    /// No craters (the engine's default; a pack sets `cell_m`), with the
    /// default shape ready.
    pub const OFF: Self = Self {
        cell_m: 0,
        chance_permille: 600,
        radius_m: [250, 550],
        wobble_permille: 80,
        profile: ProfilePoints::new(&[
            [0, -60],
            [220, -56],
            [290, -30],
            [340, 26],
            [400, 16],
            [480, 5],
            [620, 0],
        ]),
        flatten: ProfilePoints::new(&[[0, 1000], [340, 1000], [520, 750], [800, 350], [1000, 0]]),
        rim_noise_wavelength_m: 40,
        rim_noise_cm: 300,
        clear_permille: [120, 400],
        dry_permille: 200,
    };

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        for v in [
            self.cell_m,
            self.chance_permille,
            self.radius_m[0],
            self.radius_m[1],
            self.wobble_permille,
        ] {
            h.write_u32(v);
        }
        for p in [&self.profile, &self.flatten] {
            hash_profile(h, p);
        }
        for v in [
            self.rim_noise_wavelength_m,
            self.rim_noise_cm,
            self.clear_permille[0],
            self.clear_permille[1],
            self.dry_permille,
        ] {
            h.write_u32(v);
        }
    }

    /// Why the parameters cannot make craters, if they cannot.
    pub fn check(&self) -> Result<(), String> {
        self.profile.check()?;
        self.flatten.check()?;
        if self.cell_m > 0 && 2 * self.radius_m[1] >= self.cell_m {
            return Err(format!(
                "scars: the largest crater ({} m across) must fit in its cell ({} m)",
                2 * self.radius_m[1],
                self.cell_m
            ));
        }
        Ok(())
    }
}

impl Default for ScarConfig {
    fn default() -> Self {
        Self::OFF
    }
}

/// Feed a profile's points to `h` (count, then the pairs).
pub fn hash_profile(h: &mut lithium_core::hash::StableHasher, p: &ProfilePoints) {
    h.write_u32(p.points().len() as u32);
    for &[x, y] in p.points() {
        h.write_u32(x as u32);
        h.write_u32(y as u32);
    }
}

/// The mean ground of `c` and eight points around it at `r` metres (a
/// site's level).
pub(super) fn ring_mean(ground: &dyn Fn(f32, f32) -> f32, c: (f32, f32), r: f32) -> f32 {
    let mut sum = ground(c.0, c.1);
    // Eight directions without trigonometry.
    const D: f32 = std::f32::consts::FRAC_1_SQRT_2;
    for (dx, dz) in [
        (1.0, 0.0),
        (D, D),
        (0.0, 1.0),
        (-D, D),
        (-1.0, 0.0),
        (-D, -D),
        (0.0, -1.0),
        (D, -D),
    ] {
        sum += ground(c.0 + r * dx, c.1 + r * dz);
    }
    sum / 9.0
}

/// Where a point lies in a crater.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScarSample {
    /// The scar influence, `1 - q` clamped to `[0, 1]`: 1 at the centre,
    /// 0 at the fringe's outer edge and beyond.
    pub influence: f32,
    /// The crater's centre, metres (x, z).
    pub centre: (f32, f32),
    /// Its radius `R`, metres.
    pub radius: f32,
    /// The distance from the centre over the (wobbled) radius.
    pub q: f32,
    /// The crater's level (the bowl's floor lies under it), metres.
    pub level: f32,
}

impl ScarSample {
    /// The unit direction from the centre to `(x, z)` (the blast's
    /// direction there; +x at the centre itself).
    pub fn outward(&self, x: f32, z: f32) -> (f32, f32) {
        let (dx, dz) = (x - self.centre.0, z - self.centre.1);
        let d = (dx * dx + dz * dz).sqrt();
        if d > 1e-4 {
            (dx / d, dz / d)
        } else {
            (1.0, 0.0)
        }
    }
}

/// [`ScarConfig`] resolved for one world seed.
#[derive(Debug, Clone, Copy)]
pub struct Scars {
    id: u32,
    seed: u32,
    cell: f32,
    chance: f32,
    radius: (f32, f32),
    wobble: f32,
    profile: Profile,
    flatten: Profile,
    inv_rim: f32,
    rim: f32,
    /// Influence where trees start to thin, and where none grow.
    pub clear: (f32, f32),
    /// Influence over which no lake or river source sits.
    pub dry: f32,
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// A memoised site: `(key, level)`, the level NaN where the site is
/// refused.
type SiteEntry = (u64, f32);

thread_local! {
    /// Site levels, direct-mapped.
    static SITES: RefCell<Vec<SiteEntry>> = RefCell::new(vec![(0, 0.0); 256]);
}

impl Scars {
    /// The craters of `c` for world seed `seed`.
    pub fn new(c: &ScarConfig, seed: u64) -> Self {
        let pm = |v: u32| v as f32 / 1000.0;
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            seed: feature_seed(seed, FEATURE).wrapping_add(FEATURE),
            cell: c.cell_m as f32,
            chance: pm(c.chance_permille.min(1000)),
            radius: (
                c.radius_m[0].max(10) as f32,
                c.radius_m[1].max(c.radius_m[0]).max(10) as f32,
            ),
            wobble: pm(c.wobble_permille.min(400)),
            profile: Profile::of(&c.profile, 0.001, 0.001, 0.0),
            flatten: Profile::of(&c.flatten, 0.001, 0.001, 0.0),
            inv_rim: 1.0 / c.rim_noise_wavelength_m.max(1) as f32,
            rim: c.rim_noise_cm as f32 / 100.0,
            clear: (
                pm(c.clear_permille[0]),
                pm(c.clear_permille[1].max(c.clear_permille[0] + 1)),
            ),
            dry: pm(c.dry_permille),
        }
    }

    /// Whether there are craters at all.
    pub fn any(&self) -> bool {
        self.cell > 0.0 && self.chance > 0.0
    }

    /// The candidate of cell `(i, k)`: centre and radius, if the cell
    /// holds one (before the site's level is known).
    pub fn candidate(&self, i: i32, k: i32) -> Option<((f32, f32), f32)> {
        let h = hash2(self.seed, i, k);
        if unit(h) >= self.chance {
            return None;
        }
        let h1 = next(h);
        let h2 = next(h1);
        let h3 = next(h2);
        let r = self.radius.0 + (self.radius.1 - self.radius.0) * unit(h1);
        // The whole disc (and its wobble) inside the cell.
        let margin = r * (1.0 + self.wobble);
        let span = (self.cell - 2.0 * margin).max(0.0);
        Some((
            (
                i as f32 * self.cell + margin + span * unit(h2),
                k as f32 * self.cell + margin + span * unit(h3),
            ),
            r,
        ))
    }

    /// The level of the crater of cell `(i, k)` at `centre` with radius
    /// `r`, or `None` where it is refused (its land is in the sea):
    /// the mean ground of a ring at half the radius and the centre.
    /// `ground` is the height without craters.
    fn level(
        &self,
        ground: &dyn Fn(f32, f32) -> f32,
        sea: f32,
        i: i32,
        k: i32,
        centre: (f32, f32),
        r: f32,
    ) -> Option<f32> {
        let key = ((self.id as u64) << 42)
            | (((i as u32 & 0x1F_FFFF) as u64) << 21)
            | (k as u32 & 0x1F_FFFF) as u64
            | 1 << 63;
        let slot = (hash2(0x5CA7, i, k) as usize ^ self.id as usize) & 255;
        let hit = SITES.with(|c| {
            let e = c.borrow()[slot];
            (e.0 == key).then_some(e.1)
        });
        let level = match hit {
            Some(l) => l,
            None => {
                let mean = ring_mean(ground, centre, 0.5 * r);
                let l = if mean < sea + 1.0 { f32::NAN } else { mean };
                SITES.with(|c| c.borrow_mut()[slot] = (key, l));
                l
            }
        };
        (!level.is_nan()).then_some(level)
    }

    /// The crater at `(x, z)`, if the point lies inside one; `ground` is
    /// the height without craters, `sea` the sea level.
    pub fn at(
        &self,
        ground: &dyn Fn(f32, f32) -> f32,
        sea: f32,
        x: f32,
        z: f32,
    ) -> Option<ScarSample> {
        if !self.any() {
            return None;
        }
        let (i, k) = (
            (x / self.cell).floor() as i32,
            (z / self.cell).floor() as i32,
        );
        let (c, r) = self.candidate(i, k)?;
        let (dx, dz) = (x - c.0, z - c.1);
        let d2 = dx * dx + dz * dz;
        let reach = r * (1.0 + self.wobble);
        if d2 >= reach * reach {
            return None;
        }
        let d = d2.sqrt();
        // A wobbled outline: value noise of the direction.
        let (ux, uz) = if d > 1e-4 {
            (dx / d, dz / d)
        } else {
            (1.0, 0.0)
        };
        let w = 2.0 * value2(self.seed ^ 0x3A, 1.7 * ux + 9.0, 1.7 * uz + 9.0) - 1.0;
        let q = d / (r * (1.0 + self.wobble * w));
        if q >= 1.0 {
            return None;
        }
        let level = self.level(ground, sea, i, k, c, r)?;
        Some(ScarSample {
            influence: (1.0 - q).clamp(0.0, 1.0),
            centre: c,
            radius: r,
            q,
            level,
        })
    }

    /// The ground `h` (without craters) at `(x, z)` with the crater of
    /// `s` pressed into it, never below `sea` + 2 m where it is pressed
    /// flat (a bowl on low land is shallower, not flooded).
    pub fn shape(&self, s: &ScarSample, sea: f32, x: f32, z: f32, h: f32) -> f32 {
        let q = s.q;
        let flat = self.flatten.at(q);
        let mut out = h + (s.level - h) * flat + s.radius * self.profile.at(q);
        // The ejecta ring is rough: ridged noise on its crest.
        let rim = smoothstep(0.24, 0.32, q) * (1.0 - smoothstep(0.36, 0.6, q));
        if rim > 0.0 && self.rim > 0.0 {
            let n = ridged2(
                self.seed ^ 0x3B,
                x * self.inv_rim,
                z * self.inv_rim,
                Octaves::new(3),
            );
            out += self.rim * rim * n;
        }
        out + (sea + BOWL_OVER_SEA - out).max(0.0) * smoothstep(0.5, 0.9, flat)
    }

    /// The highest a crater raises ground over its level, metres (for
    /// height bounds).
    pub fn max_rise(&self) -> f32 {
        if !self.any() {
            return 0.0;
        }
        self.radius.1 * self.profile.max().max(0.0) + self.rim
    }

    /// Whether some crater's candidate (present or refused) reaches
    /// within `reach` metres of `(x, z)`: what a tepui keeps clear of.
    pub fn touches(&self, x: f32, z: f32, reach: f32) -> bool {
        if !self.any() {
            return false;
        }
        let far = reach + self.radius.1 * (1.0 + self.wobble);
        let (i0, i1) = (
            ((x - far) / self.cell).floor() as i32,
            ((x + far) / self.cell).floor() as i32,
        );
        let (k0, k1) = (
            ((z - far) / self.cell).floor() as i32,
            ((z + far) / self.cell).floor() as i32,
        );
        (k0..=k1).any(|k| {
            (i0..=i1).any(|i| {
                self.candidate(i, k).is_some_and(|(c, r)| {
                    let d = reach + r * (1.0 + self.wobble);
                    (c.0 - x) * (c.0 - x) + (c.1 - z) * (c.1 - z) < d * d
                })
            })
        })
    }

    /// Every crater whose centre lies within `reach` metres of `(x, z)`,
    /// nearest first (the locator, `lithium gen-stats --find scar`).
    pub fn near(
        &self,
        ground: &dyn Fn(f32, f32) -> f32,
        sea: f32,
        x: f32,
        z: f32,
        reach: f32,
    ) -> Vec<ScarSample> {
        let mut out = Vec::new();
        if !self.any() {
            return out;
        }
        let (i0, i1) = (
            ((x - reach) / self.cell).floor() as i32,
            ((x + reach) / self.cell).floor() as i32,
        );
        let (k0, k1) = (
            ((z - reach) / self.cell).floor() as i32,
            ((z + reach) / self.cell).floor() as i32,
        );
        for k in k0..=k1 {
            for i in i0..=i1 {
                let Some((c, r)) = self.candidate(i, k) else {
                    continue;
                };
                let d = ((c.0 - x) * (c.0 - x) + (c.1 - z) * (c.1 - z)).sqrt();
                if d > reach {
                    continue;
                }
                if let Some(level) = self.level(ground, sea, i, k, c, r) {
                    out.push(ScarSample {
                        influence: 1.0,
                        centre: c,
                        radius: r,
                        q: d / r,
                        level,
                    });
                }
            }
        }
        // Nearest first; `q` holds the distance in radii.
        let dist = |s: &ScarSample| s.q * s.radius;
        out.sort_by(|a, b| {
            dist(a)
                .total_cmp(&dist(b))
                .then(a.centre.0.total_cmp(&b.centre.0))
        });
        out
    }
}
