//! Biomes (generation.md §5, generation-math.md §5): a temperature and a
//! moisture field pick a biome per column from the content pack's table,
//! and the biome sets the ground, the grass, the flowers, the understorey
//! and how many trees and shrubs grow.
//!
//! - **Climate.** Temperature is a slow fBm cooled with altitude (a lapse
//!   per 100 m), so mountain tops turn to tundra and snow; moisture is a
//!   second fBm, wetter on lowland just above the sea (swamps by the
//!   water). Near the origin the climate is pulled to the spawn biome.
//! - **Choice.** Each biome has a centre in the climate plane; a column
//!   takes the nearest, blended with the second nearest across a band
//!   ([`BiomesConfig::blend_permille`]; with the default fields about
//!   32-64 m of ground): continuous parameters (densities, heights) are
//!   mixed, categorical ones (materials) dithered per column by a hash.
//! - **Data.** Every biome and every material it names is content
//!   (`[[stage.biome]]` in `generator.toml`), resolved against the pack's
//!   material table when the stage is built.

use glam::IVec2;
use lithium_core::MaterialRegistry;

pub use super::biome_config::{BiomeConfig, BiomeGrass, BiomeStand, BiomesConfig};
use super::field::{Fields, feature_seed, smoothstep};
pub use super::landforms::{Landform, LandformConfig, LandformKind};
pub use super::regions::{LandformWeights, Regions, RegionsConfig};
use super::relief::ErosionField;
pub use super::surface_rules::{SurfaceRule, SurfaceRuleConfig};
use super::tepuis::TepuiParams;
use crate::hash::{hash2, unit};
use crate::math::noise::{Octaves, fbm2};
use crate::registry::GenError;

mod coast_columns;
mod mix;

pub use coast_columns::{CoastColumns, CoastColumnsConfig};

/// Salt of the per-column biome dither.
pub(crate) const BIOME_SALT: u32 = 0x3F84_D5B5;

/// Most flower materials a biome holds.
pub const MAX_FLOWERS: usize = 8;

/// One biome resolved: material ids and parameters as fractions.
#[derive(Debug, Clone, PartialEq)]
pub struct Biome {
    /// Its name.
    pub name: String,
    /// Centre in the climate space (temperature, moisture,
    /// weirdness), `[-1, 1]`.
    pub centre: (f32, f32, f32),
    /// Its landform.
    pub landform: Landform,
    /// Its cliffs' rock bands (empty: the strata's).
    pub bands: Vec<u8>,
    /// The patch ground (0: none), its share and its fringe's width.
    pub patch: (u8, f32, f32),
    /// The steep slopes' ground (0: the strata's dirt).
    pub slope_ground: u8,
    /// Ground material (replaces the strata's generic soil).
    pub ground: u8,
    /// Soil material.
    pub soil: u8,
    /// Blade probability per column.
    pub grass: f32,
    /// Shortest and tallest blade, level 0 voxels.
    pub height: (f32, f32),
    /// The blade colour ramp, base to tip.
    pub ramp: [u8; 3],
    /// Share of dry blades.
    pub dry: f32,
    /// The dry blades' material.
    pub dry_material: u8,
    /// Flower probability per column.
    pub flowers: f32,
    /// Flower head materials (`flower_count` used).
    pub flower_materials: [u8; MAX_FLOWERS],
    /// Flower materials in use.
    pub flower_count: usize,
    /// Understorey probability on columns without a blade.
    pub understorey: f32,
    /// The understorey material (0: none).
    pub understorey_material: u8,
    /// Share of the floor left bare under a full canopy.
    pub bare_floor: f32,
    /// Share of the ground under closed stands (0: none).
    pub stand_share: f32,
    /// Tree probability per tree cell inside a closed stand.
    pub stand_trees: f32,
    /// Share of the floor left bare inside a closed stand.
    pub stand_bare: f32,
    /// Tree probability per tree cell.
    pub trees: f32,
    /// Shrub probability per shrub cell.
    pub shrubs: f32,
    /// Mushroom density (fraction of the forest floor's).
    pub mushrooms: f32,
    /// Reed probability on the shore.
    pub reeds: f32,
    /// How high over the sea reeds grow, metres.
    pub reed_shore: f32,
    /// Reed height range, voxels.
    pub reed_height: (f32, f32),
    /// Reed stalk and head materials.
    pub reed: (u8, u8),
    /// Share of the reeds with a head.
    pub reed_heads: f32,
    /// The erosion range it belongs to.
    pub erosion: (f32, f32),
    /// Lake chance of a lake cell whose middle lies in it, per mille of
    /// the water stage's ([`BiomeConfig::lakes_permille`]).
    pub lakes_permille: u32,
    /// Lake radius scale of such a cell.
    pub lake_radius: f32,
    /// Share of such a cell's lake sites that are cenotes.
    pub cenotes: f32,
    /// The terrain detail's amplitude factor
    /// ([`BiomeConfig::roughness_permille`]).
    pub roughness: f32,
    /// The ice its lakes freeze under and its thickness, metres
    /// ([`BiomeConfig::lake_ice`]; material 0: open lakes).
    pub lake_ice: (u8, f32),
    /// Its ordered surface rules.
    pub rules: Vec<SurfaceRule>,
}

/// The fields that choose a biome at a point.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Climate {
    /// Temperature, about `[-1, 1]`.
    pub t: f32,
    /// Moisture.
    pub m: f32,
    /// Weirdness.
    pub w: f32,
    /// Erosion, `[-1, 1]` (the relief's field).
    pub e: f32,
    /// Scar influence, `[0, 1]` (0 where the caller does not ask: the
    /// landforms and the region sites, which the craters are measured
    /// on).
    pub s: f32,
    /// Tepui top influence, `[0, 1]` (0 where the caller does not ask).
    pub p: f32,
    /// Coastal column fields' influence, `[0, 1]` (0 where the caller
    /// does not ask).
    pub k: f32,
}

impl Biome {
    /// The materials the biome writes.
    pub fn materials(&self) -> impl Iterator<Item = u8> + '_ {
        [
            self.ground,
            self.soil,
            self.dry_material,
            self.understorey_material,
            self.patch.0,
        ]
        .into_iter()
        .chain(self.bands.iter().copied())
        .chain([self.reed.0, self.reed.1])
        .chain(self.ramp)
        .chain(self.flower_materials[..self.flower_count].iter().copied())
        .chain(self.rules.iter().flat_map(|r| r.materials()))
        .filter(|&m| m != 0)
    }

    /// The biome's squared distance from climate `c` (the erosion counts
    /// only outside the biome's range).
    #[inline]
    fn distance2(&self, c: &Climate) -> f32 {
        let k = self.centre;
        let e = (self.erosion.0 - c.e).max(c.e - self.erosion.1).max(0.0);
        (k.0 - c.t) * (k.0 - c.t) + (k.1 - c.m) * (k.1 - c.m) + (k.2 - c.w) * (k.2 - c.w) + e * e
    }
}

/// Most biomes [`BiomeTable::shares`] blends at one point (the climate
/// band is narrow: two or three in practice).
pub const MAX_SHARES: usize = 8;

/// Two biomes and the second one's weight (`w` in `[0, 0.5]`): what the
/// climate at a point blends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiomeMix {
    /// The nearest biome (index into [`BiomeTable::biomes`]).
    pub a: u8,
    /// The second nearest.
    pub b: u8,
    /// Weight of `b`.
    pub w: f32,
}

impl BiomeMix {
    /// A value blended between the two biomes.
    #[inline]
    pub fn blend(&self, table: &BiomeTable, f: impl Fn(&Biome) -> f32) -> f32 {
        let (a, b) = (
            &table.biomes[self.a as usize],
            &table.biomes[self.b as usize],
        );
        f(a) + (f(b) - f(a)) * self.w
    }

    /// One of the two, dithered by `h` (a hash of the column or feature):
    /// `b` with probability `w`.
    #[inline]
    pub fn pick(&self, h: u32) -> u8 {
        if unit(h) < self.w { self.b } else { self.a }
    }
}

/// [`BiomesConfig`] resolved for a world seed and a material table.
#[derive(Debug, Clone, PartialEq)]
pub struct BiomeTable {
    /// The biomes, in the config's order.
    pub biomes: Vec<Biome>,
    temperature_seed: u32,
    moisture_seed: u32,
    weirdness_seed: u32,
    inv_temperature: f32,
    inv_moisture: f32,
    inv_weirdness: f32,
    temperature_bias: f32,
    spread: [f32; 3],
    lapse: f32,
    lapse_base: f32,
    shore_wetness: f32,
    shore_height: f32,
    band: f32,
    spawn: Option<(usize, f32)>,
    /// The lava pools' material (0: none).
    pub lava: u8,
    /// The region layer (`None` without region landforms).
    pub regions: Option<Regions>,
    /// The relief's erosion field (none until the pipeline sets it).
    pub erosion: ErosionField,
    /// The craters' biome and the influence where it starts to blend in
    /// and where it holds alone.
    pub scar: Option<(u8, f32, f32)>,
    /// The tepuis' top biome and the top influence where it starts to
    /// blend in and where it holds alone.
    pub top: Option<(u8, f32, f32)>,
    /// The tepuis (none without host biomes).
    pub tepuis: Option<TepuiParams>,
    /// The coastal column fields' biome and the influence where it
    /// starts to blend in and where it holds alone.
    pub coast: Option<(u8, f32, f32)>,
    /// The coastal column fields' mask (none without their biome).
    pub coast_columns: Option<CoastColumns>,
    /// Whether some surface rule tests the ridge fold.
    pub uses_fold: bool,
    /// The surface rules' noise seed.
    pub rule_seed: u32,
}

/// Generator feature numbers of the climate's noise seeds.
const TEMPERATURE_FEATURE: u32 = 21;
const MOISTURE_FEATURE: u32 = 22;
const WEIRDNESS_FEATURE: u32 = 25;
const RULE_FEATURE: u32 = 79;
const COAST_COLUMNS_FEATURE: u32 = 201;

impl BiomeTable {
    /// Resolve `config` for world seed `seed` against `materials`.
    pub fn resolve(
        config: &BiomesConfig,
        seed: u64,
        materials: &MaterialRegistry,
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
        let invalid = |reason: String| GenError::Invalid {
            stage: "biomes".into(),
            reason,
        };
        if config.biomes.is_empty() || config.biomes.len() > 64 {
            return Err(invalid("1 to 64 biomes".into()));
        }
        let grass_scale = config.grass_scale_permille as f32 / 1000.0;
        let mut biomes = Vec::with_capacity(config.biomes.len());
        for b in &config.biomes {
            let g = &b.grass;
            if g.materials.is_empty() || g.materials.len() > 3 {
                return Err(invalid(format!(
                    "{}: the grass ramp has 1 to 3 materials",
                    b.name
                )));
            }
            if g.flowers.len() > MAX_FLOWERS {
                return Err(invalid(format!(
                    "{}: at most {MAX_FLOWERS} flowers",
                    b.name
                )));
            }
            if g.reed_height[0] > g.reed_height[1] || g.reed_height[1] > 24 {
                return Err(invalid(format!(
                    "{}: reed heights must be first <= second <= 24",
                    b.name
                )));
            }
            if g.height_min > g.height_max || g.height_max > 24 {
                return Err(invalid(format!(
                    "{}: grass heights must be height_min <= height_max <= 24",
                    b.name
                )));
            }
            // A ramp of fewer than three repeats its last material.
            let mut ramp = [0u8; 3];
            for (k, slot) in ramp.iter_mut().enumerate() {
                *slot = id(&g.materials[k.min(g.materials.len() - 1)])?;
            }
            let mut flower_materials = [0u8; MAX_FLOWERS];
            for (slot, name) in flower_materials.iter_mut().zip(&g.flowers) {
                *slot = id(name)?;
            }
            let pm = |v: u32| v.min(1000) as f32 / 1000.0;
            let index = biomes.len();
            let rules = b
                .surface_rules
                .iter()
                .enumerate()
                .map(|(k, r)| SurfaceRule::resolve(r, materials, index, k))
                .collect::<Result<Vec<_>, _>>()?;
            biomes.push(Biome {
                name: b.name.clone(),
                centre: (
                    b.temperature_permille as f32 / 1000.0,
                    b.moisture_permille as f32 / 1000.0,
                    b.weirdness_permille as f32 / 1000.0,
                ),
                landform: Landform::of(&b.landform),
                bands: b.bands.iter().map(|m| id(m)).collect::<Result<_, _>>()?,
                patch: (
                    id(&b.patch_ground)?,
                    pm(b.patch_permille),
                    pm(b.patch_fringe_permille),
                ),
                slope_ground: id(&b.slope_ground)?,
                ground: id(&b.ground)?,
                soil: id(&b.soil)?,
                grass: (pm(g.density_permille) * grass_scale).min(1.0),
                height: (g.height_min as f32, g.height_max as f32),
                ramp,
                dry: pm(g.dry_permille),
                dry_material: id(&g.dry)?,
                flowers: if g.flowers.is_empty() {
                    0.0
                } else {
                    pm(g.flowers_permille)
                },
                flower_materials,
                flower_count: g.flowers.len(),
                understorey: pm(g.understorey_permille),
                understorey_material: id(&g.understorey)?,
                bare_floor: pm(g.bare_floor_permille),
                stand_share: pm(b.stand.closed_permille),
                stand_trees: pm(b.stand.trees_permille),
                stand_bare: pm(b.stand.bare_floor_permille),
                trees: pm(b.trees_permille),
                shrubs: pm(b.shrubs_permille),
                mushrooms: b.mushrooms_permille as f32 / 1000.0,
                reeds: if g.reed.is_empty() {
                    0.0
                } else {
                    pm(g.reeds_permille)
                },
                reed_shore: g.reed_shore_cm as f32 / 100.0,
                reed_height: (g.reed_height[0] as f32, g.reed_height[1] as f32),
                reed: (id(&g.reed)?, id(&g.reed_head)?),
                reed_heads: pm(g.reed_head_permille),
                erosion: (
                    b.erosion_permille[0] as f32 / 1000.0,
                    b.erosion_permille[1] as f32 / 1000.0,
                ),
                lakes_permille: b.lakes_permille,
                lake_radius: b.lake_radius_permille as f32 / 1000.0,
                cenotes: pm(b.cenotes_permille),
                roughness: b.roughness_permille.min(2000) as f32 / 1000.0,
                lake_ice: (id(&b.lake_ice)?, b.lake_ice_cm as f32 / 100.0),
                rules,
            });
        }
        let spawn = if config.spawn.is_empty() {
            None
        } else {
            let i = biomes
                .iter()
                .position(|b| b.name == config.spawn)
                .ok_or_else(|| invalid(format!("unknown spawn biome {:?}", config.spawn)))?;
            Some((i, config.spawn_radius_m as f32))
        };
        let weights: Vec<(String, LandformWeights)> = config
            .biomes
            .iter()
            .map(|b| (b.name.clone(), b.landforms.clone()))
            .collect();
        let regions = Regions::new(&config.regions, &weights, seed).map_err(invalid)?;
        let s = |f: u32| feature_seed(seed, f).wrapping_add(f);
        let index = |name: &str, what: &str| {
            biomes
                .iter()
                .position(|b| b.name == name)
                .ok_or_else(|| invalid(format!("unknown {what} biome {name:?}")))
        };
        // A biome chosen by a mask, not by the climate.
        let masked = |name: &str, what: &str, [lo, hi]: [u32; 2]| {
            if name.is_empty() {
                return Ok(None);
            }
            Ok(Some((
                index(name, what)? as u8,
                lo.min(1000) as f32 / 1000.0,
                hi.clamp(lo + 1, 1001) as f32 / 1000.0,
            )))
        };
        let scar = masked(&config.scar_biome, "scar", config.scar_blend_permille)?;
        let tc = &config.tepuis;
        let top = masked(&tc.biome, "tepui top", tc.blend_permille)?;
        tc.check().map_err(invalid)?;
        let mut hosts = 0u64;
        for h in &tc.hosts {
            hosts |= 1 << index(h, "tepui host")?;
        }
        let tepuis = TepuiParams::of(tc, hosts);
        let cc = &config.coast_columns;
        let coast = masked(&cc.biome, "coast columns", cc.blend_permille)?;
        let coast_columns = coast.map(|_| CoastColumns::of(cc, s(COAST_COLUMNS_FEATURE)));
        let uses_fold = biomes.iter().any(|b| b.rules.iter().any(|r| r.uses_fold));
        Ok(Self {
            biomes,
            temperature_seed: s(TEMPERATURE_FEATURE),
            moisture_seed: s(MOISTURE_FEATURE),
            weirdness_seed: s(WEIRDNESS_FEATURE),
            inv_temperature: 1.0 / config.temperature_wavelength_m.max(1) as f32,
            inv_moisture: 1.0 / config.moisture_wavelength_m.max(1) as f32,
            inv_weirdness: 1.0 / config.weirdness_wavelength_m.max(1) as f32,
            temperature_bias: config.temperature_bias_permille as f32 / 1000.0,
            spread: config.spread_permille.map(|v| v as f32 / 1000.0),
            lapse: config.lapse_permille as f32 / 1000.0 / 100.0,
            lapse_base: config.lapse_base_cm as f32 / 100.0,
            shore_wetness: config.shore_wetness_permille as f32 / 1000.0,
            shore_height: (config.shore_height_cm as f32 / 100.0).max(0.01),
            band: (config.blend_permille as f32 / 1000.0).max(1e-3),
            spawn,
            lava: id(&config.lava)?,
            regions,
            erosion: ErosionField::NONE,
            scar,
            top,
            tepuis,
            coast,
            coast_columns,
            uses_fold,
            rule_seed: s(RULE_FEATURE),
        })
    }

    /// The same table for world seed `seed` (the climate's noise seeds).
    pub fn with_seed(&self, seed: u64) -> Self {
        let s = |f: u32| feature_seed(seed, f).wrapping_add(f);
        Self {
            temperature_seed: s(TEMPERATURE_FEATURE),
            moisture_seed: s(MOISTURE_FEATURE),
            weirdness_seed: s(WEIRDNESS_FEATURE),
            rule_seed: s(RULE_FEATURE),
            ..self.clone()
        }
    }

    /// The climate (temperature, moisture, weirdness, about `[-1, 1]`
    /// each, and the erosion) at `(x, z)` metres with ground `h` and the
    /// sea at `sea`; the scar influence is left 0 (the caller sets it,
    /// [`BiomeTable::at`]).
    pub fn climate(&self, x: f32, z: f32, h: f32, sea: f32) -> Climate {
        let o = Octaves::new(3);
        let mut t = self.temperature_bias
            + self.spread[0]
                * fbm2(
                    self.temperature_seed,
                    x * self.inv_temperature,
                    z * self.inv_temperature,
                    o,
                );
        t -= self.lapse * (h - self.lapse_base).max(0.0);
        let mut m = self.spread[1]
            * fbm2(
                self.moisture_seed,
                x * self.inv_moisture,
                z * self.inv_moisture,
                o,
            );
        // Wet lowland just above the sea (and on the sea floor).
        m += self.shore_wetness * (1.0 - smoothstep(sea, sea + self.shore_height, h));
        let mut w = self.spread[2]
            * fbm2(
                self.weirdness_seed,
                x * self.inv_weirdness,
                z * self.inv_weirdness,
                o,
            );
        if let Some((i, r)) = self.spawn {
            let d2 = x * x + z * z;
            if d2 < r * r {
                let k = 1.0 - smoothstep(0.5 * r, r, d2.sqrt());
                let c = self.biomes[i].centre;
                t += (c.0 - t) * k;
                m += (c.1 - m) * k;
                w += (c.2 - w) * k;
            }
        }
        Climate {
            t,
            m,
            w,
            e: self.erosion.at(x, z),
            s: 0.0,
            p: 0.0,
            k: 0.0,
        }
    }

    /// The biomes at `(x, z)` with ground `h` ([`BiomeTable::climate`],
    /// [`BiomeTable::mix`]).
    pub fn at(&self, fields: &Fields, x: f32, z: f32, h: f32) -> BiomeMix {
        let mut c = self.climate(x, z, h, fields.sea_level);
        if self.scar.is_some() {
            c.s = fields.scar_influence(x, z);
        }
        if self.top.is_some() {
            c.p = fields.tepui_influence(x, z);
        }
        if let Some(cc) = &self.coast_columns {
            c.k = cc.influence(x, z, h - fields.sea_level, || {
                let r = fields.relief_sample(x, z);
                (r.height - fields.sea_level, r.land)
            });
        }
        self.mix(&c)
    }

    /// Index of the biome called `name`.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.biomes.iter().position(|b| b.name == name)
    }
}

/// The biome of the column at global level voxel `(gx, gz)` of mix `mix`
/// (dithered across the blend).
#[inline]
pub fn column_biome(seed: u32, mix: &BiomeMix, g: IVec2) -> u8 {
    mix.pick(hash2(seed ^ BIOME_SALT, g.x, g.y))
}
