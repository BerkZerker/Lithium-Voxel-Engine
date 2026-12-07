//! Tepui highlands: table mountains with sheer walls and a flat top a
//! separate world above the land around. One candidate site per cell of a
//! grid (`[stage.tepuis]` of the `biomes` stage), present by a chance and
//! only where the climate at the site picks one of the host biomes (the
//! jungle). Its footprint is a disc of radius `R` whose outline is warped
//! by a slow noise (a blob, not a circle) and fluted by a short one
//! (grooves down the wall); the height over the site's level follows a
//! content profile of the signed distance `e` outside that outline: a
//! flat top, a wall a few metres across, a talus apron at its foot.
//!
//! The tepui is part of [`super::field::Fields::height`] (under the
//! craters, which never overlap one). Its top's mask, the **top
//! influence** (1 on the top and the wall, 0 off the apron), switches
//! the biomes to the top biome (`cloudtop`), as the scar influence does
//! for craters.
//!
//! A site's level and whether it stands are a pure function of the seed
//! and its cell, memoised per thread.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use super::biomes::BiomeTable;
use super::field::{feature_seed, smoothstep};
use super::scars::ring_mean;
use crate::hash::{hash2, next, unit};
use crate::math::noise::{Octaves, fbm2, gradient2};
use crate::math::profile::{Profile, ProfilePoints};

/// Generator feature number of the tepuis' hashes and noises.
const FEATURE: u32 = 80;
/// The octaves of the outline's warp.
const OUTLINE: Octaves = Octaves::new(3);
/// The octaves of the top's micro relief.
const TOP: Octaves = Octaves::new(3);

/// Parameters of the tepuis (`[stage.tepuis]` of the `biomes` stage).
/// Lengths in metres or centimetres, shares in per mille.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TepuiConfig {
    /// Size of a site's cell, metres (0: no tepuis). A tepui and its
    /// apron lie inside their cell.
    pub cell_m: u32,
    /// Chance a cell's site holds a tepui (where its biome is a host),
    /// per mille.
    pub chance_permille: u32,
    /// Smallest and largest radius `R`, metres.
    pub radius_m: [u32; 2],
    /// Lowest and highest top over the site's level, metres.
    pub height_m: [u32; 2],
    /// The biomes a site must lie in.
    pub hosts: Vec<String>,
    /// The top's biome (empty: the climate's).
    pub biome: String,
    /// Top influence where that biome starts to blend in, and where it
    /// holds alone, per mille.
    pub blend_permille: [u32; 2],
    /// How far the slow noise moves the outline, centimetres (about one
    /// spread of the noise; the outline strays up to about three).
    pub outline_cm: u32,
    /// Wavelength of that noise, metres.
    pub outline_wavelength_m: u32,
    /// How deep the grooves down the wall are, centimetres.
    pub flute_cm: u32,
    /// Their wavelength along the wall, centimetres.
    pub flute_wavelength_cm: u32,
    /// The height over the level by the distance outside the outline:
    /// `[[e centimetres, height per mille of the tepui's], ...]` (the top
    /// inside, the wall, the apron; 0 at the last point, where the land
    /// around takes over).
    pub wall: ProfilePoints,
    /// Height of the top's micro relief, centimetres.
    pub top_noise_cm: u32,
    /// Its wavelength, metres.
    pub top_noise_wavelength_m: u32,
}

impl Default for TepuiConfig {
    /// No tepuis (a pack sets `cell_m` and `hosts`), the default shape
    /// ready.
    fn default() -> Self {
        Self {
            cell_m: 0,
            chance_permille: 300,
            radius_m: [50, 110],
            height_m: [60, 130],
            hosts: Vec::new(),
            biome: String::new(),
            blend_permille: [300, 700],
            outline_cm: 1800,
            outline_wavelength_m: 90,
            flute_cm: 120,
            flute_wavelength_cm: 700,
            wall: ProfilePoints::new(&[
                [-600, 1000],
                [-150, 990],
                [150, 330],
                [500, 170],
                [1300, 60],
                [2800, 0],
            ]),
            top_noise_cm: 250,
            top_noise_wavelength_m: 30,
        }
    }
}

impl TepuiConfig {
    /// Why the parameters cannot make tepuis, if they cannot.
    pub fn check(&self) -> Result<(), String> {
        self.wall.check()?;
        if self.cell_m > 0 && 2.0 * self.reach() >= self.cell_m as f32 {
            return Err(format!(
                "tepuis: the largest tepui with its outline and apron ({:.0} m across) must fit in its cell ({} m)",
                2.0 * self.reach(),
                self.cell_m
            ));
        }
        Ok(())
    }

    /// The farthest a tepui's ground reaches from its centre, metres.
    fn reach(&self) -> f32 {
        let apron = self.wall.points().last().map_or(0, |p| p[0]).max(0) as f32 / 100.0;
        self.radius_m[1].max(self.radius_m[0]) as f32
            + 3.0 * self.outline_cm as f32 / 100.0
            + self.flute_cm as f32 / 100.0
            + apron
    }
}

/// Where a point lies on a tepui.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TepuiSample {
    /// The top influence: 1 on the top and the wall, falling to 0 over
    /// the apron.
    pub influence: f32,
    /// The tepui's centre, metres (x, z).
    pub centre: (f32, f32),
    /// Its radius `R`, metres.
    pub radius: f32,
    /// Its top's height over its level, metres.
    pub height: f32,
    /// The level its foot is pressed to, metres.
    pub level: f32,
    /// The signed distance outside the (warped) outline, metres.
    pub e: f32,
}

/// [`TepuiConfig`] resolved against a biome table, without a seed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TepuiParams {
    cell: f32,
    chance: f32,
    radius: (f32, f32),
    height: (f32, f32),
    /// The host biomes, a bit per biome index.
    pub hosts: u64,
    outline: f32,
    inv_outline: f32,
    flute: f32,
    inv_flute: f32,
    wall: Profile,
    /// The apron's outer edge, metres outside the outline.
    apron: f32,
    top_noise: f32,
    inv_top: f32,
}

impl TepuiParams {
    /// `c` with its host biomes `hosts` (a bit per index); `None` when it
    /// makes no tepuis.
    pub fn of(c: &TepuiConfig, hosts: u64) -> Option<Self> {
        if c.cell_m == 0 || c.chance_permille == 0 || hosts == 0 {
            return None;
        }
        let r0 = c.radius_m[0].max(10) as f32;
        let h0 = c.height_m[0].max(1) as f32;
        Some(Self {
            cell: c.cell_m as f32,
            chance: c.chance_permille.min(1000) as f32 / 1000.0,
            radius: (r0, (c.radius_m[1] as f32).max(r0)),
            height: (h0, (c.height_m[1] as f32).max(h0)),
            hosts,
            outline: c.outline_cm as f32 / 100.0 / OUTLINE.spread(),
            inv_outline: 1.0 / c.outline_wavelength_m.max(1) as f32,
            flute: c.flute_cm as f32 / 100.0,
            inv_flute: 100.0 / c.flute_wavelength_cm.max(1) as f32,
            wall: Profile::of(&c.wall, 0.01, 0.001, 0.0),
            apron: c.wall.points().last().map_or(0, |p| p[0]).max(1) as f32 / 100.0,
            top_noise: c.top_noise_cm as f32 / 100.0 / TOP.spread(),
            inv_top: 1.0 / c.top_noise_wavelength_m.max(1) as f32,
        })
    }

    /// The farthest a tepui's ground reaches from its centre, metres.
    pub fn reach(&self) -> f32 {
        // The outline's fBm stays within about three spreads.
        self.radius.1 + 3.0 * self.outline * OUTLINE.spread() + self.flute + self.apron
    }

    /// The highest a tepui raises ground over its level, metres.
    pub fn max_rise(&self) -> f32 {
        self.height.1 * self.wall.max().max(0.0) + self.top_noise * 3.0 * TOP.spread()
    }
}

/// What decides whether a candidate stands: the ground without tepuis,
/// and whether a site at a centre with that ground and reach is accepted
/// (its biome a host, no crater near, not in the sea).
pub struct TepuiEnv<'a> {
    /// Ground without tepuis.
    pub ground: &'a dyn Fn(f32, f32) -> f32,
    /// Whether a site at `(x, z)` with level `level` reaching `reach`
    /// metres may stand.
    pub accept: &'a dyn Fn(f32, f32, f32, f32) -> bool,
}

/// The tepuis of a biome table for one world seed.
#[derive(Debug, Clone)]
pub struct Tepuis {
    id: u32,
    seed: u32,
    /// The resolved parameters.
    pub p: TepuiParams,
    table: Arc<BiomeTable>,
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// A memoised site: `(key, level)`, the level NaN where the site is
/// refused.
type SiteEntry = (u64, f32);

thread_local! {
    /// Site levels, direct-mapped.
    static SITES: RefCell<Vec<SiteEntry>> = RefCell::new(vec![(0, 0.0); 256]);
}

impl Tepuis {
    /// The tepuis of `table` for world seed `seed` (`None` when it has
    /// none).
    pub fn new(table: Arc<BiomeTable>, seed: u64) -> Option<Self> {
        Some(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            seed: feature_seed(seed, FEATURE).wrapping_add(FEATURE),
            p: table.tepuis?,
            table,
        })
    }

    /// Whether the climate at `(x, z)` with ground `h` (the sea at `sea`)
    /// picks a host biome.
    pub fn hosts(&self, x: f32, z: f32, h: f32, sea: f32) -> bool {
        let a = self.table.mix(&self.table.climate(x, z, h, sea)).a;
        self.p.hosts & (1 << a) != 0
    }

    /// The candidate of cell `(i, k)`: centre, radius and height, if the
    /// cell holds one (before its site is accepted).
    pub fn candidate(&self, i: i32, k: i32) -> Option<((f32, f32), f32, f32)> {
        let p = &self.p;
        let h = hash2(self.seed, i, k);
        if unit(h) >= p.chance {
            return None;
        }
        let h1 = next(h);
        let h2 = next(h1);
        let h3 = next(h2);
        let h4 = next(h3);
        let r = p.radius.0 + (p.radius.1 - p.radius.0) * unit(h1);
        let margin = p.reach() - (p.radius.1 - r);
        let span = (p.cell - 2.0 * margin).max(0.0);
        Some((
            (
                i as f32 * p.cell + margin + span * unit(h2),
                k as f32 * p.cell + margin + span * unit(h3),
            ),
            r,
            p.height.0 + (p.height.1 - p.height.0) * unit(h4),
        ))
    }

    /// The level of the candidate of cell `(i, k)` (the mean ground of
    /// its centre and a ring at 0.8 `R`), or `None` where it is refused.
    fn level(&self, env: &TepuiEnv<'_>, i: i32, k: i32, c: (f32, f32), r: f32) -> Option<f32> {
        let key = ((self.id as u64) << 42)
            | (((i as u32 & 0x1F_FFFF) as u64) << 21)
            | (k as u32 & 0x1F_FFFF) as u64
            | 1 << 63;
        let slot = (hash2(0x7E9A, i, k) as usize ^ self.id as usize) & 255;
        let hit = SITES.with(|s| {
            let e = s.borrow()[slot];
            (e.0 == key).then_some(e.1)
        });
        let level = match hit {
            Some(l) => l,
            None => {
                let mean = ring_mean(env.ground, c, 0.8 * r);
                let reach = self.p.reach() - (self.p.radius.1 - r);
                let l = if (env.accept)(c.0, c.1, mean, reach) {
                    mean
                } else {
                    f32::NAN
                };
                SITES.with(|s| s.borrow_mut()[slot] = (key, l));
                l
            }
        };
        (!level.is_nan()).then_some(level)
    }

    /// The tepui at `(x, z)`, if the point lies on one or its apron.
    pub fn at(&self, env: &TepuiEnv<'_>, x: f32, z: f32) -> Option<TepuiSample> {
        let p = &self.p;
        let (i, k) = ((x / p.cell).floor() as i32, (z / p.cell).floor() as i32);
        let (c, r, height) = self.candidate(i, k)?;
        let (dx, dz) = (x - c.0, z - c.1);
        let d2 = dx * dx + dz * dz;
        let reach = p.reach() - (p.radius.1 - r);
        if d2 >= reach * reach {
            return None;
        }
        let warp = p.outline
            * fbm2(
                self.seed ^ 0x11,
                x * p.inv_outline,
                z * p.inv_outline,
                OUTLINE,
            );
        let flute = p.flute * gradient2(self.seed ^ 0x12, x * p.inv_flute, z * p.inv_flute);
        let e = d2.sqrt() - r + warp + flute;
        if e >= p.apron {
            return None;
        }
        let level = self.level(env, i, k, c, r)?;
        Some(TepuiSample {
            influence: 1.0 - smoothstep(2.0, 6.0, e),
            centre: c,
            radius: r,
            height,
            level,
            e,
        })
    }

    /// The ground `h` (without tepuis) at `(x, z)` with the tepui of `s`
    /// standing on it: the land pressed towards the level over the apron,
    /// the wall's profile and the top's micro relief on that, never below
    /// the land.
    pub fn shape(&self, s: &TepuiSample, x: f32, z: f32, h: f32) -> f32 {
        let p = &self.p;
        let w = p.wall.at(s.e);
        let flat = 1.0 - smoothstep(0.0, p.apron, s.e);
        // The micro relief fades out down the wall's upper lip.
        let lip = smoothstep(0.6, 0.95, w);
        let micro = if lip > 0.0 && p.top_noise > 0.0 {
            lip * p.top_noise * fbm2(self.seed ^ 0x13, x * p.inv_top, z * p.inv_top, TOP)
        } else {
            0.0
        };
        let base = h + (s.level - h) * flat;
        (base + w * (s.height + micro)).max(h)
    }

    /// Every tepui whose centre lies within `reach` metres of `(x, z)`,
    /// nearest first (the locator, `lithium gen-stats --find tepui`);
    /// `e` in each holds the distance from `(x, z)` to its centre.
    pub fn near(&self, env: &TepuiEnv<'_>, x: f32, z: f32, reach: f32) -> Vec<TepuiSample> {
        let cell = self.p.cell;
        let (i0, i1) = (
            ((x - reach) / cell).floor() as i32,
            ((x + reach) / cell).floor() as i32,
        );
        let (k0, k1) = (
            ((z - reach) / cell).floor() as i32,
            ((z + reach) / cell).floor() as i32,
        );
        let mut out = Vec::new();
        for k in k0..=k1 {
            for i in i0..=i1 {
                let Some((c, r, height)) = self.candidate(i, k) else {
                    continue;
                };
                let d = ((c.0 - x) * (c.0 - x) + (c.1 - z) * (c.1 - z)).sqrt();
                if d > reach {
                    continue;
                }
                if let Some(level) = self.level(env, i, k, c, r) {
                    out.push(TepuiSample {
                        influence: 1.0,
                        centre: c,
                        radius: r,
                        height,
                        level,
                        e: d,
                    });
                }
            }
        }
        out.sort_by(|a, b| a.e.total_cmp(&b.e).then(a.centre.0.total_cmp(&b.centre.0)));
        out
    }
}
