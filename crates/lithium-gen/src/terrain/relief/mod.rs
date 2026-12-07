//! The relief (generation.md §3, generation-math.md §3): the ground
//! height in metres at every `(x, z)`, from the noise library.
//!
//! - A **continental mask** (low-frequency fBm on warped coordinates)
//!   sets the base: sea floor, coast, lowland, upland.
//! - **Mountains** are a ridged multifractal on domain-warped coordinates
//!   inside a mountain-region mask (on land only): sharp ridges with
//!   detail on them and smooth valleys between.
//! - **Valleys** run along the zero lines of a low-frequency field and cut
//!   through lowland and mountains alike (rivers follow them downhill).
//! - **Plateaus** lift a region to a flat top behind a steep rim, and
//!   **terraces** step the ground in a masked band (flat ledges, steep
//!   risers: the cliffs where the strata show).
//! - **Hills** come from a biome table's region layer, its landforms
//!   ([`super::regions`]); without one the relief has none (the frame
//!   alone).
//! - An optional **spawn meadow** around the origin blends the ground to
//!   a gentle lowland at a set height (off by default: the spawn is a
//!   seeded random point, [`crate::GeneratorPipeline::spawn_point`]).
//!
//! Every parameter is a `serde` integer in [`ReliefConfig`] (hashed with
//! the stage); [`Relief`] is its resolved form in metres and noise seeds.

mod coast;
mod config;
mod cuts;
mod detail;

pub use coast::FjordConfig;
pub use config::ReliefConfig;
pub use detail::{Detail, DetailConfig, DetailInput};

use super::field::{feature_seed, smoothstep};
use super::regions::{LayerSample, RegionInput};
use crate::math::noise::{Octaves, fbm2, gradient2, ridged2};
use crate::math::profile::Profile;

/// What raises the hills of a [`Relief::sample_with`].
#[derive(Clone, Copy)]
pub enum Hills<'a> {
    /// No hills: the frame (what a relief without a region layer is, and
    /// what the biomes' climate of a region site reads).
    Frame,
    /// The region layer: its height, levelling and level for the land
    /// share and the widened mountain mask at the point.
    Layer(&'a dyn Fn(RegionInput) -> LayerSample),
}

/// Generator feature numbers of the relief's noise seeds
/// ([`feature_seed`]); distinct from the other fields' (`field.rs`).
mod feature {
    pub(super) const WARP: u32 = 1;
    pub(super) const CONTINENT: u32 = 2;
    pub(super) const MOUNTAIN: u32 = 4;
    pub(super) const MOUNTAIN_REGION: u32 = 5;
    pub(super) const VALLEY: u32 = 17;
    pub(super) const PLATEAU: u32 = 18;
    pub(super) const TERRACE: u32 = 19;
    pub(super) const SPAWN: u32 = 20;
    pub(super) const EROSION: u32 = 78;
}

/// The erosion field: a slow fBm in `[-1, 1]` that the relief (mountain
/// and hill heights by profile) and the biomes (an axis of their climate)
/// both read, so the biome on a piece of land belongs to its shape. 0
/// everywhere when the relief has none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ErosionField {
    seed: u32,
    inv: f32,
    origin: (f32, f32),
}

impl ErosionField {
    /// No erosion: 0 everywhere.
    pub const NONE: Self = Self {
        seed: 0,
        inv: 0.0,
        origin: (0.0, 0.0),
    };

    /// The erosion at `(x, z)` metres.
    #[inline]
    pub fn at(&self, x: f32, z: f32) -> f32 {
        if self.inv == 0.0 {
            return 0.0;
        }
        let (x, z) = (
            (x + self.origin.0) * self.inv,
            (z + self.origin.1) * self.inv,
        );
        // Three octaves spread about 0.2: scaled so most land lies in
        // [-1, 1].
        (2.5 * fbm2(self.seed, x, z, Octaves::new(3))).clamp(-1.0, 1.0)
    }
}

/// [`ReliefConfig`] resolved for one world seed: reciprocal wavelengths,
/// heights in metres, noise seeds.
#[derive(Debug, Clone, Copy)]
pub struct Relief {
    /// The parameters it was built from.
    pub config: ReliefConfig,
    seeds: [u32; 8],
    inv_continent: f32,
    sea_floor: f32,
    lowland: f32,
    upland: f32,
    inv_warp: f32,
    warp: f32,
    inv_region: f32,
    region_lo: f32,
    inv_mountain: f32,
    mountain: f32,
    mountain_octaves: Octaves,
    inv_valley: f32,
    valley_width: f32,
    valley_depth: f32,
    valley_floor: f32,
    inv_plateau: f32,
    plateau: f32,
    inv_terrace: f32,
    terrace_step: f32,
    spawn_r: f32,
    spawn_h: f32,
    origin: (f32, f32),
    cuts: cuts::Cuts,
    erosion: ErosionField,
    erosion_mountains: Profile,
    erosion_hills: Profile,
    coast: coast::Coast,
}

/// What the relief is made of at one point, for the preview and the
/// biomes (metres; masks in `[0, 1]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReliefSample {
    /// Ground height.
    pub height: f32,
    /// Land share (0 deep sea, 1 inland).
    pub land: f32,
    /// Mountain-region weight.
    pub mountain: f32,
    /// Valley weight (1 on a valley floor).
    pub valley: f32,
    /// Spawn-meadow weight (1 near the origin).
    pub spawn: f32,
    /// The continent's ground alone (sea floor, coast, lowland, upland):
    /// a landform region's level.
    pub base: f32,
    /// The erosion field ([`ErosionField`]), `[-1, 1]`.
    pub erosion: f32,
    /// The ridge fold, `[-1, 1]`: -1 on a valley's line, rising to 1 on
    /// the ridges between valleys (peaks-and-valleys, folded from the
    /// valley field so valleys sit on its low line).
    pub fold: f32,
    /// Fjord weight (1 on a drowned trough's floor).
    pub fjord: f32,
}

#[inline]
fn inv(m: u32) -> f32 {
    1.0 / (m.max(1) as f32)
}

impl Relief {
    /// The relief of `config` for world seed `seed`.
    pub fn new(config: ReliefConfig, seed: u64) -> Self {
        use feature::*;
        let s = |f: u32| feature_seed(seed, f).wrapping_add(f);
        let c = &config;
        Self {
            config,
            seeds: [
                s(WARP),
                s(CONTINENT),
                s(MOUNTAIN),
                s(MOUNTAIN_REGION),
                s(VALLEY),
                s(PLATEAU),
                s(TERRACE),
                s(SPAWN),
            ],
            inv_continent: inv(c.continent_wavelength_m),
            sea_floor: c.sea_floor_cm as f32 / 100.0,
            lowland: c.lowland_cm as f32 / 100.0,
            upland: c.upland_cm as f32 / 100.0,
            inv_warp: inv(c.warp_wavelength_m),
            warp: c.warp_cm as f32 / 100.0,
            inv_region: inv(c.mountain_region_wavelength_m),
            // A share of the land above the mask's threshold: fBm of three
            // octaves has a spread of about 0.3, so the threshold runs
            // from +0.3 (few mountains) to -0.3 (most of the land).
            region_lo: 0.3 - 0.6 * (c.mountain_region_permille.min(1000) as f32 / 1000.0),
            inv_mountain: inv(c.mountain_wavelength_m),
            mountain: c.mountain_cm as f32 / 100.0,
            mountain_octaves: Octaves::new(c.mountain_octaves.clamp(1, 10)),
            inv_valley: inv(c.valley_wavelength_m),
            valley_width: (c.valley_width_permille as f32 / 1000.0).max(1e-3),
            valley_depth: c.valley_depth_cm as f32 / 100.0,
            valley_floor: c.valley_floor_cm as f32 / 100.0,
            inv_plateau: inv(c.plateau_wavelength_m),
            plateau: c.plateau_cm as f32 / 100.0,
            inv_terrace: inv(c.terrace_wavelength_m),
            terrace_step: (c.terrace_step_cm as f32 / 100.0).max(0.25),
            spawn_r: c.spawn_radius_m as f32,
            spawn_h: c.spawn_height_cm as f32 / 100.0,
            origin: (c.origin_x_m as f32, c.origin_z_m as f32),
            cuts: cuts::Cuts::new(
                c,
                [
                    s(cuts::feature::CRAG),
                    s(cuts::feature::CANYON),
                    s(cuts::feature::CANYON_REGION),
                    s(cuts::feature::CHASM),
                    s(cuts::feature::CHASM_REGION),
                ],
            ),
            erosion: if c.erosion_wavelength_m == 0 {
                ErosionField::NONE
            } else {
                ErosionField {
                    seed: s(EROSION),
                    inv: inv(c.erosion_wavelength_m),
                    origin: (c.origin_x_m as f32, c.origin_z_m as f32),
                }
            },
            erosion_mountains: Profile::of(&c.erosion_mountains, 0.001, 0.001, 1.0),
            erosion_hills: Profile::of(&c.erosion_hills, 0.001, 0.001, 1.0),
            coast: coast::Coast::new(c),
        }
    }

    /// The erosion field this relief reads.
    pub fn erosion_field(&self) -> ErosionField {
        self.erosion
    }

    /// The ridge fold at `(x, z)` ([`ReliefSample::fold`]).
    pub fn fold(&self, x: f32, z: f32) -> f32 {
        let (x, z) = (x + self.origin.0, z + self.origin.1);
        let o2 = Octaves::new(2);
        let [s_warp, _, _, _, s_valley, ..] = self.seeds;
        let (ux, uz) = (x * self.inv_warp, z * self.inv_warp);
        let wx = x + self.warp * fbm2(s_warp, ux, uz, o2);
        let wz = z + self.warp * fbm2(s_warp ^ 0x51ED_270B, ux, uz, o2);
        let vn = fbm2(s_valley, wx * self.inv_valley, wz * self.inv_valley, o2);
        self.fold_of(vn)
    }

    #[inline]
    fn fold_of(&self, vn: f32) -> f32 {
        2.0 * smoothstep(0.0, 4.0 * self.valley_width, vn.abs()) - 1.0
    }

    /// Ground height in metres at `(x, z)` (the frame: no hills).
    #[inline]
    pub fn height(&self, x: f32, z: f32) -> f32 {
        self.sample(x, z).height
    }

    /// Ground height without hills: the frame (continents, mountains,
    /// valleys, plateaus, terraces, cuts) that the region layer's sites
    /// read their climate from.
    #[inline]
    pub fn frame_height(&self, x: f32, z: f32) -> f32 {
        self.sample_with(x, z, Hills::Frame).height
    }

    /// Weight of the spawn meadow at `(x, z)`: 1 within half its radius,
    /// 0 beyond it.
    #[inline]
    pub fn spawn_weight(&self, x: f32, z: f32) -> f32 {
        if self.spawn_r <= 0.0 {
            return 0.0;
        }
        let d2 = x * x + z * z;
        if d2 >= self.spawn_r * self.spawn_r {
            return 0.0;
        }
        1.0 - smoothstep(0.5 * self.spawn_r, self.spawn_r, d2.sqrt())
    }

    /// The relief at `(x, z)` with its masks (no hills: the frame).
    pub fn sample(&self, x: f32, z: f32) -> ReliefSample {
        self.sample_with(x, z, Hills::Frame)
    }

    /// The relief at `(x, z)` with its masks, the hills from `hills`.
    pub fn sample_with(&self, x: f32, z: f32, hills: Hills<'_>) -> ReliefSample {
        let [
            s_warp,
            s_cont,
            s_mnt,
            s_region,
            s_valley,
            s_plat,
            s_terr,
            s_spawn,
        ] = self.seeds;
        let spawn = self.spawn_weight(x, z);
        let erosion = self.erosion.at(x, z);
        // Gentle ground of the spawn meadow (a metre of swell).
        let meadow = self.spawn_h + 0.8 * gradient2(s_spawn, x * (1.0 / 60.0), z * (1.0 / 60.0));
        if spawn >= 1.0 {
            return ReliefSample {
                height: meadow,
                land: 1.0,
                mountain: 0.0,
                valley: 0.0,
                spawn,
                base: meadow,
                erosion,
                fold: 1.0,
                fjord: 0.0,
            };
        }
        // The noise is sampled around the configured origin.
        let (x, z) = (x + self.origin.0, z + self.origin.1);
        // Domain warp: every large form bends.
        let (o2, o3) = (Octaves::new(2), Octaves::new(3));
        let (ux, uz) = (x * self.inv_warp, z * self.inv_warp);
        let wx = x + self.warp * fbm2(s_warp, ux, uz, o2);
        let wz = z + self.warp * fbm2(s_warp ^ 0x51ED_270B, ux, uz, o2);
        // The continent: sea floor, coast, lowland, upland.
        let c = fbm2(s_cont, wx * self.inv_continent, wz * self.inv_continent, o3);
        let land = smoothstep(-0.32, 0.02, c);
        let inland = smoothstep(0.05, 0.45, c);
        let base = self.sea_floor
            + (self.lowland - self.sea_floor) * land
            + (self.upland - self.lowland) * inland;
        let mut h = base;
        // Sea cliffs: a step at the coastline.
        let coast = coast::CoastInput {
            s_cont,
            inv_continent: self.inv_continent,
            p: (x, z),
            w: (wx, wz),
            c,
            land,
            erosion,
        };
        h += self.coast.cliff(&coast);
        // Valleys along the zero lines of a slow field.
        let vn = fbm2(s_valley, wx * self.inv_valley, wz * self.inv_valley, o2);
        let valley = (1.0 - smoothstep(0.0, self.valley_width, vn.abs())) * land;
        // Mountains: ridges inside the regions, lower in the valleys.
        let rm = fbm2(s_region, x * self.inv_region, z * self.inv_region, o2);
        let on_land = smoothstep(-0.1, 0.25, c);
        let mut mountain =
            smoothstep(self.region_lo, self.region_lo + 0.25, rm) * on_land * (1.0 - 0.75 * valley);
        // Hills: the region layer, which grows its foothills on the
        // mountain mask widened outwards and levels the continent under
        // its plains (to the regions' level, never below the lowland).
        let mut flatten = 0.0;
        h += match hills {
            Hills::Frame => 0.0,
            // The layer starts at the coastline (the frame crosses the sea
            // level at a land share of about 0.84), so it never raises the
            // sea floor into new land.
            Hills::Layer(layer) => {
                let s = layer(RegionInput {
                    land: smoothstep(0.84, 1.0, land),
                    foothill: smoothstep(self.region_lo - 0.3, self.region_lo + 0.1, rm) * on_land,
                });
                flatten = s.flatten;
                h += flatten * (s.level.max(self.lowland) - h);
                // Levelled ground meets the mountains at their foot: the
                // mask's outer tail fades, the ranges themselves stay.
                mountain *= 1.0 - flatten * (1.0 - smoothstep(0.0, 0.4, mountain));
                s.height * self.erosion_hills.at(erosion)
            }
        };
        if mountain > 0.0 {
            let r = ridged2(
                s_mnt,
                wx * self.inv_mountain,
                wz * self.inv_mountain,
                self.mountain_octaves,
            );
            // The ridged sum's typical crest is about 0.6: square it so
            // the flanks steepen towards the crest.
            h += self.mountain * mountain * r * r * 1.6 * self.erosion_mountains.at(erosion);
            // Sheer faces: tall terraces on the masked flanks.
            h = self.cuts.crags(x, z, h, mountain);
        }
        // A valley lowers the land by its depth (none on levelled
        // ground), never below its floor.
        let depth = self.valley_depth * valley * (1.0 - flatten);
        h -= depth.min((h - self.valley_floor).max(0.0));
        // Plateaus: a flat top over a steep rim, away from mountains and
        // levelled ground.
        if self.plateau > 0.0 && inland > 0.0 && mountain < 1.0 && flatten < 1.0 {
            let pn = fbm2(s_plat, x * self.inv_plateau, z * self.inv_plateau, o2);
            let rim = smoothstep(0.22, 0.27, pn)
                * inland
                * (1.0 - mountain)
                * (1.0 - valley)
                * (1.0 - flatten);
            if rim > 0.0 {
                let top = self.upland.max(self.lowland) + self.plateau;
                h += (top.max(h) - h) * rim;
            }
        }
        // Terraces: flat ledges and steep risers in a masked band of the
        // uplands and mountain flanks (on a plain a riser would be a
        // contour line, not a cliff).
        let band = inland.max(mountain);
        let tm = if band > 0.0 && flatten < 1.0 {
            let tn = fbm2(s_terr, x * self.inv_terrace, z * self.inv_terrace, o2);
            smoothstep(0.05, 0.3, tn) * band * (1.0 - flatten)
        } else {
            0.0
        };
        if tm > 0.0 {
            let k = (h / self.terrace_step).floor();
            let f = h / self.terrace_step - k;
            let terraced = (k + smoothstep(0.42, 0.58, f)) * self.terrace_step;
            h += (terraced - h) * tm;
        }
        // Canyons and gorges, then chasms, in the uplands and mountains.
        h = self.cuts.canyon(x, z, h, band);
        h = self.cuts.chasm(x, z, h, band);
        // Fjords cut through everything above.
        let (fjord, cut) = self.coast.fjord(&coast, vn, h);
        h = cut;
        if spawn > 0.0 {
            h += (meadow - h) * spawn;
        }
        ReliefSample {
            height: h,
            land,
            mountain: mountain * (1.0 - spawn),
            valley: valley * (1.0 - spawn),
            spawn,
            base,
            erosion,
            fold: self.fold_of(vn),
            fjord: fjord * (1.0 - spawn),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The relief's statistics over 8 km around the origin (tuning aid:
    /// `cargo test -p lithium-gen relief_report -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn relief_report() {
        let r = Relief::new(ReliefConfig::DEFAULT, 1);
        let flat = Relief::new(
            ReliefConfig {
                canyon_depth_cm: 0,
                chasm_depth_cm: 0,
                ..ReliefConfig::DEFAULT
            },
            1,
        );
        let (mut cut10, mut cut30) = (0usize, 0usize);
        let mut hs = Vec::new();
        let (mut cliffs, mut sheer, mut land) = (0usize, 0usize, 0usize);
        let step = 16.0;
        for i in 0..500 {
            for k in 0..500 {
                let (x, z) = (i as f32 * step - 4000.0, k as f32 * step - 4000.0);
                let h = r.height(x, z);
                hs.push(h);
                let dh = flat.height(x, z) - h;
                cut10 += (dh > 10.0) as usize;
                cut30 += (dh > 30.0) as usize;
                if h > 0.0 {
                    land += 1;
                    let d = (r.height(x + 1.0, z) - h)
                        .abs()
                        .max((r.height(x, z + 1.0) - h).abs());
                    if d > 1.3 {
                        cliffs += 1;
                    }
                    if d > 4.0 {
                        sheer += 1;
                    }
                }
            }
        }
        hs.sort_by(f32::total_cmp);
        let q = |p: f32| hs[((hs.len() - 1) as f32 * p) as usize];
        println!(
            "relief: min {:.1} p10 {:.1} p50 {:.1} p90 {:.1} p99 {:.1} p999 {:.1} max {:.1} (bound {:.1})",
            q(0.0),
            q(0.1),
            q(0.5),
            q(0.9),
            q(0.99),
            q(0.999),
            q(1.0),
            ReliefConfig::DEFAULT.max_height_m()
        );
        let share = |t: f32| hs.iter().filter(|&&h| h > t).count() as f32 / hs.len() as f32;
        println!(
            "land {:.1} %, over 100 m {:.2} %, over 200 m {:.2} %, over 250 m {:.3} %; cliffs {:.2} % of land, sheer {:.2} %",
            100.0 * share(0.0),
            100.0 * share(100.0),
            100.0 * share(200.0),
            100.0 * share(250.0),
            100.0 * cliffs as f32 / land as f32,
            100.0 * sheer as f32 / land as f32
        );
        println!(
            "canyons and chasms: cut over 10 m {:.2} %, over 30 m {:.3} % of the area",
            100.0 * cut10 as f32 / hs.len() as f32,
            100.0 * cut30 as f32 / hs.len() as f32
        );
    }

    #[test]
    fn the_optional_spawn_meadow_is_at_its_height_and_the_relief_varies() {
        let meadow = ReliefConfig {
            spawn_radius_m: 170,
            ..ReliefConfig::DEFAULT
        };
        let h0 = Relief::new(meadow, 1).height(0.0, 0.0);
        assert!((h0 - 4.5).abs() < 1.0, "spawn ground {h0}");
        let r = Relief::new(ReliefConfig::DEFAULT, 1);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for i in 0..400 {
            for k in 0..400 {
                let h = r.height(i as f32 * 10.0 - 2000.0, k as f32 * 10.0 - 2000.0);
                lo = lo.min(h);
                hi = hi.max(h);
            }
        }
        assert!(lo < -5.0, "some sea floor: {lo}");
        assert!(hi > 40.0, "some mountains: {hi}");
        assert!(hi <= ReliefConfig::DEFAULT.max_height_m(), "{hi}");
    }

    /// T4: with sea cliffs most coasts crossed along a row of seed 1's
    /// relief rise by a step (over 8 m within 3 m, within 40 m of the
    /// waterline: the step stands in the water or behind a beach where
    /// the warped coastline moves it); without them hardly any does.
    #[test]
    fn sea_cliffs_rise_from_the_water() {
        let cliffs = ReliefConfig {
            sea_cliffs: crate::math::profile::ProfilePoints::new(&[[-1000, 2000], [1000, 2000]]),
            ..ReliefConfig::DEFAULT
        };
        let count = |c: ReliefConfig| {
            let r = Relief::new(c, 1);
            let (mut coasts, mut steps) = (0, 0);
            for row in 0..60 {
                let z = row as f32 * 67.0 - 2000.0;
                let mut last = r.height(-3000.0, z);
                for i in 1..6000 {
                    let x = -3000.0 + i as f32;
                    let h = r.height(x, z);
                    if (last < 0.0) != (h < 0.0) {
                        coasts += 1;
                        let step = (-40..40).any(|d| {
                            let x = x + d as f32;
                            (r.height(x, z) - r.height(x + 3.0, z)).abs() > 8.0
                        });
                        steps += step as u32;
                    }
                    last = h;
                }
            }
            (coasts, steps)
        };
        let (coasts, steps) = count(cliffs);
        assert!(coasts > 20, "{coasts} coasts");
        assert!(
            steps * 10 > coasts * 7,
            "{steps} of {coasts} coasts are cliffs"
        );
        let (coasts, steps) = count(ReliefConfig::DEFAULT);
        assert!(
            steps * 10 < coasts,
            "{steps} of {coasts} plain coasts are steps"
        );
        assert!(cliffs.max_height_m() > ReliefConfig::DEFAULT.max_height_m() + 24.0);
    }
}
