//! Per-biome surface rules: an ordered list of condition -> material
//! rules (`[[stage.biome.surface_rule]]`); the first rule whose every
//! condition holds sets the column's top voxel, the layer under it and
//! the share of blades it keeps. Conditions: slope, height over the sea,
//! the scar influence, the erosion, the ridge fold, a band of a noise of
//! the rule's own wavelength, the edges of a Worley cell pattern (cracks
//! between polygons) and nearness to water. Pure per column, from fields
//! the biome stage already samples, so a rule adds no voxels and no
//! state.

use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use crate::hash::hash2;
use crate::math::noise::{gradient2, worley_point};
use crate::registry::GenError;

/// Salt of the rules' noises.
const RULE_SALT: u32 = 0x6C1E_93A7;

/// One rule (`[[stage.biome.surface_rule]]`). Every range is inclusive,
/// lowest first; the defaults hold everywhere.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SurfaceRuleConfig {
    /// Slope range, rise over run per mille (over the strata's
    /// `cliff_slope_permille` the column is a banded rock face; a rule
    /// with a top material turns it to that material instead).
    pub slope_permille: [u32; 2],
    /// Height of the ground over the sea level, centimetres.
    pub altitude_cm: [i32; 2],
    /// Scar influence (`relief` `[stage.scars]`), per mille: 1000 at a
    /// crater's centre, 0 outside.
    pub scar_permille: [u32; 2],
    /// Erosion (`relief` `erosion_wavelength_m`), per mille.
    pub erosion_permille: [i32; 2],
    /// Ridge fold, per mille: -1000 on a valley's line, 1000 on the
    /// ridges between.
    pub fold_permille: [i32; 2],
    /// Wavelength of the rule's own noise, centimetres (0: no noise
    /// test).
    pub noise_wavelength_cm: u32,
    /// The band of that noise (gradient noise, about -700..700 per mille)
    /// where the rule holds: patches and streaks.
    pub noise_permille: [i32; 2],
    /// Size of the polygons of a crack pattern (Worley cells),
    /// centimetres (0: no crack test).
    pub crack_cell_cm: u32,
    /// The rule holds only within half this of a polygon's edge: the
    /// cracks' width, centimetres.
    pub crack_width_cm: u32,
    /// The rule holds only within this distance of water (a lake's or a
    /// river's bank, the sea's shore), centimetres (0: anywhere).
    pub near_water_cm: u32,
    /// The top voxel (empty: unchanged).
    pub surface: String,
    /// The layer under it (empty: unchanged).
    pub under: String,
    /// How deep that layer reaches, centimetres (0: unchanged).
    pub depth_cm: u32,
    /// The share of the column's blades it keeps, per mille (0: bare).
    pub grass_permille: u32,
}

impl Default for SurfaceRuleConfig {
    fn default() -> Self {
        Self {
            slope_permille: [0, 100_000],
            altitude_cm: [-1_000_000, 1_000_000],
            scar_permille: [0, 1000],
            erosion_permille: [-1000, 1000],
            fold_permille: [-1000, 1000],
            noise_wavelength_cm: 0,
            noise_permille: [-1000, 1000],
            crack_cell_cm: 0,
            crack_width_cm: 30,
            near_water_cm: 0,
            surface: String::new(),
            under: String::new(),
            depth_cm: 0,
            grass_permille: 1000,
        }
    }
}

/// A rule resolved: ranges in metres and fractions, material ids.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceRule {
    slope: (f32, f32),
    altitude: (f32, f32),
    scar: (f32, f32),
    erosion: (f32, f32),
    fold: (f32, f32),
    /// Whether the rule tests the fold (the biome stage samples it only
    /// then).
    pub uses_fold: bool,
    noise_seed: u32,
    inv_noise: f32,
    noise: (f32, f32),
    /// One over the crack polygons' size, per metre (0: no test).
    inv_crack: f32,
    /// Half the cracks' width in polygon sizes.
    crack: f32,
    near_water: f32,
    /// The top voxel (0: unchanged).
    pub surface: u8,
    /// The layer under it (0: unchanged).
    pub under: u8,
    /// Its depth, metres (0: unchanged).
    pub depth: f32,
    /// The share of blades kept.
    pub grass: f32,
}

/// What a rule tests at one column.
#[derive(Debug, Clone, Copy)]
pub struct RuleInput {
    /// Ground, metres.
    pub h: f32,
    /// Slope, rise over run.
    pub slope: f32,
    /// Height over the sea, metres.
    pub altitude: f32,
    /// Scar influence `[0, 1]`.
    pub scar: f32,
    /// Erosion `[-1, 1]`.
    pub erosion: f32,
    /// Ridge fold `[-1, 1]` (0 when no rule of the table tests it).
    pub fold: f32,
    /// Column centre, metres.
    pub x: f32,
    /// See `x`.
    pub z: f32,
}

impl SurfaceRule {
    /// `c` resolved against `materials`; the biome's and the rule's
    /// indices salt the rule's noise (the world seed is added when it is
    /// tested).
    pub fn resolve(
        c: &SurfaceRuleConfig,
        materials: &MaterialRegistry,
        biome: usize,
        rule: usize,
    ) -> Result<Self, GenError> {
        let id = |name: &str| -> Result<u8, GenError> {
            if name.is_empty() {
                return Ok(0);
            }
            materials
                .id_of(name)
                .ok_or_else(|| GenError::UnknownMaterial {
                    stage: "biomes".into(),
                    material: name.into(),
                })
        };
        let pm = |v: [i32; 2]| (v[0] as f32 / 1000.0, v[1] as f32 / 1000.0);
        let um = |v: [u32; 2]| (v[0] as f32 / 1000.0, v[1] as f32 / 1000.0);
        Ok(Self {
            slope: um(c.slope_permille),
            altitude: (
                c.altitude_cm[0] as f32 / 100.0,
                c.altitude_cm[1] as f32 / 100.0,
            ),
            scar: um(c.scar_permille),
            erosion: pm(c.erosion_permille),
            fold: pm(c.fold_permille),
            uses_fold: c.fold_permille[0] > -1000 || c.fold_permille[1] < 1000,
            noise_seed: hash2(RULE_SALT, biome as i32, rule as i32),
            inv_noise: if c.noise_wavelength_cm == 0 {
                0.0
            } else {
                100.0 / c.noise_wavelength_cm as f32
            },
            noise: pm(c.noise_permille),
            inv_crack: if c.crack_cell_cm == 0 {
                0.0
            } else {
                100.0 / c.crack_cell_cm as f32
            },
            crack: 0.5 * c.crack_width_cm as f32 / c.crack_cell_cm.max(1) as f32,
            near_water: c.near_water_cm as f32 / 100.0,
            surface: id(&c.surface)?,
            under: id(&c.under)?,
            depth: c.depth_cm as f32 / 100.0,
            grass: c.grass_permille as f32 / 1000.0,
        })
    }

    /// Whether every condition holds at `i` in the world of noise seed
    /// `seed`; `near_water(r)` answers whether water lies within `r`
    /// metres (asked only when the other conditions hold, it is the
    /// dearest).
    pub fn holds(&self, i: &RuleInput, seed: u32, near_water: &mut dyn FnMut(f32) -> bool) -> bool {
        let inside = |v: f32, (lo, hi): (f32, f32)| v >= lo && v <= hi;
        if !(inside(i.slope, self.slope)
            && inside(i.altitude, self.altitude)
            && inside(i.scar, self.scar)
            && inside(i.erosion, self.erosion)
            && inside(i.fold, self.fold))
        {
            return false;
        }
        if self.inv_noise > 0.0 {
            let n = gradient2(
                self.noise_seed ^ seed,
                i.x * self.inv_noise,
                i.z * self.inv_noise,
            );
            if !inside(n, self.noise) {
                return false;
            }
        }
        if self.inv_crack > 0.0
            && crack_distance(
                self.noise_seed ^ seed ^ 0x5A17,
                i.x * self.inv_crack,
                i.z * self.inv_crack,
            ) > self.crack
        {
            return false;
        }
        self.near_water <= 0.0 || near_water(self.near_water)
    }

    /// The materials it writes.
    pub fn materials(&self) -> impl Iterator<Item = u8> {
        [self.surface, self.under].into_iter().filter(|&m| m != 0)
    }
}

/// About the distance from `(x, z)` to the nearest edge of its Worley
/// cell (in cells): half the gap between the nearest and second nearest
/// feature points' distances.
fn crack_distance(seed: u32, x: f32, z: f32) -> f32 {
    let (cx, cz) = (x.floor() as i32, z.floor() as i32);
    let (mut d1, mut d2) = (f32::INFINITY, f32::INFINITY);
    for dz in -1..=1 {
        for dx in -1..=1 {
            let (px, pz, _) = worley_point(seed, cx + dx, cz + dz, 0.9);
            let d = ((px - x) * (px - x) + (pz - z) * (pz - z)).sqrt();
            if d < d1 {
                (d2, d1) = (d1, d);
            } else if d < d2 {
                d2 = d;
            }
        }
    }
    0.5 * (d2 - d1)
}

/// The first rule of `rules` that holds at `i` (world noise seed
/// `seed`).
pub fn first<'a>(
    rules: &'a [SurfaceRule],
    i: &RuleInput,
    seed: u32,
    near_water: &mut dyn FnMut(f32) -> bool,
) -> Option<&'a SurfaceRule> {
    rules.iter().find(|r| r.holds(i, seed, near_water))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(c: SurfaceRuleConfig) -> SurfaceRule {
        let mats = crate::testutil::world_materials();
        SurfaceRule::resolve(&c, &mats, 0, 0).expect("resolves")
    }

    fn at(slope: f32, altitude: f32, scar: f32) -> RuleInput {
        RuleInput {
            h: altitude,
            slope,
            altitude,
            scar,
            erosion: 0.0,
            fold: 0.0,
            x: 3.0,
            z: 5.0,
        }
    }

    #[test]
    fn conditions_are_inclusive_ranges_and_water_is_asked_last() {
        let r = rule(SurfaceRuleConfig {
            slope_permille: [500, 2000],
            altitude_cm: [0, 1000],
            scar_permille: [300, 1000],
            near_water_cm: 400,
            surface: "gravel".into(),
            ..Default::default()
        });
        let mut asked = 0;
        let mut wet = |d: f32| {
            asked += 1;
            assert_eq!(d, 4.0);
            true
        };
        assert!(r.holds(&at(0.5, 5.0, 0.3), 1, &mut wet));
        assert!(!r.holds(&at(0.4, 5.0, 0.3), 1, &mut wet));
        assert!(!r.holds(&at(1.0, 11.0, 0.3), 1, &mut wet));
        assert!(!r.holds(&at(1.0, 5.0, 0.2), 1, &mut wet));
        assert_eq!(asked, 1, "near water is tested only when the rest hold");
        assert!(!r.holds(&at(1.0, 5.0, 0.5), 1, &mut |_| false));
        let any = rule(SurfaceRuleConfig::default());
        assert!(any.holds(&at(30.0, -500.0, 0.0), 1, &mut |_| false));
        assert!(!any.uses_fold);
    }

    #[test]
    fn a_noise_band_covers_its_share_and_the_first_rule_wins() {
        let patches = rule(SurfaceRuleConfig {
            noise_wavelength_cm: 500,
            noise_permille: [200, 1000],
            surface: "gravel".into(),
            ..Default::default()
        });
        let all = rule(SurfaceRuleConfig {
            surface: "sand".into(),
            ..Default::default()
        });
        let rules = [patches, all];
        let mut hits = 0;
        for i in 0..10_000 {
            let mut p = at(0.0, 1.0, 0.0);
            (p.x, p.z) = ((i % 100) as f32 * 0.7, (i / 100) as f32 * 0.7);
            let r = first(&rules, &p, 7, &mut |_| false).expect("the last rule holds");
            hits += (r.surface == rules[0].surface) as u32;
        }
        assert!((1000..5000).contains(&hits), "{hits} of 10000 in the band");
    }

    #[test]
    fn cracks_are_thin_lines_between_polygons() {
        let crack = rule(SurfaceRuleConfig {
            crack_cell_cm: 400,
            crack_width_cm: 30,
            surface: "gravel".into(),
            ..Default::default()
        });
        // On a 5 cm grid over 40 x 40 m: the cracks cover about their
        // width times the edge length per area (about 0.5 m a square
        // metre for 4 m cells), 15 % of the ground.
        let (mut hits, n) = (0, 800);
        for i in 0..n * n {
            let mut p = at(0.0, 1.0, 0.0);
            (p.x, p.z) = ((i % n) as f32 * 0.05, (i / n) as f32 * 0.05);
            hits += crack.holds(&p, 3, &mut |_| false) as u32;
        }
        let share = hits as f32 / (n * n) as f32;
        assert!((0.08..0.30).contains(&share), "cracks cover {share}");
    }
}
