//! The default world's stages: the relief (continents, mountains,
//! valleys, plateaus, terraces), rock strata, biomes, caves, grass,
//! flowers, rocks, mushrooms, boulders, fallen logs, trees and shrubs,
//! seas, lakes and rivers (ARCHITECTURE §8, docs/systems/generation.md),
//! plus the optional `flat` and `scatter` stages a content pack can use.
//! [`TerrainConfig`] is the serde form of a pipeline of built-in stages;
//! [`Terrain`] is what the built-in stages share (noise fields, the
//! biome table and feature parameters).

mod biome_config;
pub mod biomes;
mod box_cache;
pub mod caves;
pub mod collapse;
pub mod columns;
pub mod config;
mod deadwood;
pub mod deep_caves;
pub mod field;
mod field_masks;
pub mod flora;
pub mod formations;
pub mod grotto;
mod height_cache;
pub mod islands;
pub mod lake_biomes;
pub mod landforms;
pub mod ores;
pub mod props;
mod queries;
pub mod raster;
pub mod regions;
pub mod relief;
pub mod rivers;
mod rock;
pub mod scar_props;
pub mod scars;
mod spawn;
pub mod stages;
pub mod strata;
pub mod structures;
pub mod surface_rules;
pub mod tepuis;
pub mod trees;
pub mod water;
mod waterside;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_caves;
#[cfg(test)]
mod tests_deep;
#[cfg(test)]
mod tests_forms;
#[cfg(test)]
mod tests_landmarks;
#[cfg(test)]
mod tests_scar;
#[cfg(test)]
mod tests_stands;
#[cfg(test)]
mod tests_tepui;

pub use biomes::{BiomeConfig, BiomesConfig};
pub use config::{
    CaveConfig, FloraConfig, PropsConfig, ScatterConfig, StageConfig, TerrainConfig, TreesConfig,
};
pub use relief::ReliefConfig;
pub use stages::BuiltinKind;
pub use strata::StrataConfig;

use std::sync::Arc;

use biomes::BiomeTable;
use collapse::CollapseConfig;
use field::{Fields, smoothstep};
use strata::StrataParams;
use water::WaterConfig;

use crate::pipeline::GeneratorStage;
use crate::registry::GenError;
use stages::KindSet;

/// Every placement salt. Two equal salts correlate their features (trees
/// and mushrooms once shared one); the assertion below keeps them
/// distinct. Changing a salt changes generated worlds.
const SALTS: [u32; 25] = [
    trees::TREE_SALT,
    trees::SHRUB_SALT,
    props::PROP_SALT,
    props::SPECKLE_SALT,
    raster::LEAF_SALT,
    raster::CLUMP_SALT,
    flora::BLADE_SALT,
    flora::ROCK_SALT,
    flora::MUSHROOM_SALT,
    flora::TUFT_SALT,
    collapse::COLLAPSE_SALT,
    collapse::RUBBLE_SALT,
    collapse::SHAFT_SALT,
    grotto::GROTTO_SALT,
    flora::REED_SALT,
    flora::COARSE_REED_SALT,
    formations::FORMATION_SALT,
    islands::ISLAND_SALT,
    islands::ISLAND_TREE_SALT,
    water::LAKE_SALT,
    rivers::RIVER_SALT,
    stages::SCATTER_SALT,
    biomes::BIOME_SALT,
    strata::BAND_SALT,
    structures::STRUCTURE_SALT,
];
const _: () = {
    let mut i = 0;
    while i < SALTS.len() {
        let mut j = i + 1;
        while j < SALTS.len() {
            assert!(SALTS[i] != SALTS[j], "placement salts must be distinct");
            j += 1;
        }
        i += 1;
    }
};

/// Footprint radius of a tree trunk and its roots, metres: a tree whose
/// base is this close to a sinkhole's reach is not placed.
const TREE_FOOT: f32 = 1.5;

/// Deepest non-stone layer under the surface (sand), plus slack.
const MAX_SUBSURFACE_M: f32 = 2.0;

/// What the built-in stages share: the seeded noise fields, the rock
/// strata, the biome table and the parameters of the features other
/// stages avoid (sinkholes and water: trees are not placed in them, lakes
/// not in sinkholes). Built once per pipeline from its stage list; an
/// absent stage counts as switched off (`CollapseConfig::OFF`,
/// `WaterConfig::OFF`, no biomes: a plain meadow) or as its defaults
/// (the relief and the strata).
pub struct Terrain {
    /// The world seed as given.
    pub world_seed: u64,
    /// Placement hashing seed ([`field::feature_seed`] feature 0).
    pub seed: u32,
    /// The noise fields (relief, flora fields, cave field, ...).
    pub fields: Fields,
    /// The `strata` stage's resolved parameters
    /// ([`StrataParams::bare`] without one).
    pub strata: StrataParams,
    /// The `biomes` stage's table for the world's seed, if the stage is
    /// listed.
    pub biomes: Option<Arc<BiomeTable>>,
    /// The flora materials rocks and mushrooms may replace.
    pub(crate) flora_soft: Vec<u8>,
    /// The `flora` stage's materials, if the stage is listed.
    pub flora: Option<flora::FloraMaterials>,
    /// The coarsest level with grass blades (`FloraConfig::blade_lods`;
    /// [`flora::MAX_FLORA_LOD`] without a flora stage).
    pub(crate) flora_lods: u8,
    /// Chunk-column height grids, shared by the workers.
    pub(crate) heights: height_cache::HeightCache,
    /// The `trees` stage's species with the biome table's weights, if
    /// the stage is listed.
    pub trees: Option<Arc<trees::TreeSet>>,
    /// Grown trees, shared by the workers.
    pub(crate) tree_cache: trees::TreeCache,
    /// The biomes' largest plant densities, to turn empty plant cells
    /// away cheaply.
    pub(crate) plant_caps: trees::PlantCaps,
    /// The plant cells of chunk columns' x-z boxes, for their other rows.
    pub(crate) plant_cells: box_cache::BoxCache<Vec<trees::ColumnPlant>>,
    /// The water near chunk columns, for their other rows.
    pub(crate) water_found: box_cache::BoxCache<water::WaterFound>,
    /// The structures near chunk columns, for their other rows.
    pub(crate) structures_found: box_cache::BoxCache<Vec<Arc<structures::place::Structure>>>,
    /// The props near chunk columns, for their other rows.
    pub(crate) props_found: box_cache::BoxCache<Vec<props::Prop>>,
    /// The deep cave floors (the `caves` stage's, or none).
    pub deep: deep_caves::DeepCaves,
    /// Sinkholes (the `collapse` stage's parameters, or off).
    pub collapse: CollapseConfig,
    /// Seas, lakes and rivers (the `water` stage's, or off).
    pub water: WaterConfig,
    pub(crate) rivers: rivers::RiverCache,
    /// Lakes by cell, for the trees' waterside strip.
    pub(crate) lakes: waterside::LakeCache,
    /// The `structures` stage's sets, if the stage is listed.
    pub structures: Option<Arc<structures::StructureSet>>,
    /// Built structures, shared by the workers.
    pub(crate) structure_cache: structures::place::StructureCache,
    pub(crate) kinds: KindSet,
}

impl std::fmt::Debug for Terrain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Terrain")
            .field("seed", &self.world_seed)
            .finish_non_exhaustive()
    }
}

impl Terrain {
    /// Chance a tree cell at `(x, z)` (ground `h`) holds a tree: the
    /// biome's tree density times the local groves and clearings.
    pub fn forest_at(&self, x: f32, z: f32, h: f32) -> f32 {
        let (open, closed, stand) = self.tree_chance_at(x, z, h);
        open + (closed - open) * stand
    }

    /// The chance of a tree in an open cell at `(x, z)` (ground `h`),
    /// the chance in a closed stand's, and how much of a closed stand the
    /// place is (`[0, 1]`, 0 outside the biomes' stands). A closed
    /// chance is the biome's stand density with the groves thinning it
    /// by up to a quarter.
    pub fn tree_chance_at(&self, x: f32, z: f32, h: f32) -> (f32, f32, f32) {
        let patch = self.fields.forest_patch(x, z);
        let Some(t) = self.biomes.as_deref() else {
            let open = 0.45 * (0.3 + 0.7 * patch) * self.scar_clearing(x, z);
            return (open, open, 0.0);
        };
        let mix = t.at(&self.fields, x, z, h);
        let clear = self.scar_clearing(x, z);
        let open = mix.blend(t, |b| b.trees) * (0.3 + 0.7 * patch) * clear;
        let share = mix.blend(t, |b| b.stand_share);
        if share <= 0.0 {
            return (open, open, 0.0);
        }
        let stand = self.fields.stand(x, z, share);
        let closed = mix.blend(t, |b| b.stand_trees) * (0.75 + 0.25 * patch) * clear;
        (open, closed, stand)
    }

    /// The share of trees and shrubs a crater leaves at `(x, z)`: 1
    /// outside, thinning to none towards its blast field
    /// ([`scars::ScarConfig::clear_permille`]).
    pub fn scar_clearing(&self, x: f32, z: f32) -> f32 {
        if !self.fields.scars.any() {
            return 1.0;
        }
        let (lo, hi) = self.fields.scars.clear;
        1.0 - smoothstep(lo, hi, self.fields.scar_influence(x, z))
    }

    /// Tallest a tree of the `trees` stage grows (metres over its
    /// ground) and how far its parts reach from the trunk: the stage's
    /// species table with the size classes' factors.
    pub fn tree_extent(&self) -> (f32, f32) {
        self.tree_extent_at(0)
    }

    /// [`Terrain::tree_extent`] at the level of `lod`
    /// ([`trees::TreeSet::extent_at`]).
    pub fn tree_extent_at(&self, lod: u8) -> (f32, f32) {
        self.trees
            .as_deref()
            .map_or((trees::TREE_MAX_HEIGHT, trees::TREE_REACH), |s| {
                s.extent_at(lod)
            })
    }

    /// Chance a shrub cell at `(x, z)` (ground `h`) holds a shrub.
    pub fn shrubs_at(&self, x: f32, z: f32, h: f32) -> f32 {
        let shrubs = self
            .biomes
            .as_deref()
            .map_or(0.1, |t| t.at(&self.fields, x, z, h).blend(t, |b| b.shrubs));
        shrubs * (0.4 + 0.6 * self.fields.forest_patch(x, z)) * self.scar_clearing(x, z)
    }

    /// The flora materials rocks and mushrooms may replace: every blade,
    /// flower and understorey material the flora writes (`meadow`: the
    /// flora stage's plain meadow).
    fn flora_materials(
        biomes: Option<&BiomeTable>,
        meadow: Option<&flora::FloraMaterials>,
    ) -> Vec<u8> {
        let mut v: Vec<u8> = meadow.map_or_else(Vec::new, |m| {
            m.ramp
                .into_iter()
                .chain([m.dry])
                .chain(m.flowers[..m.flower_count].iter().copied())
                .collect()
        });
        if let Some(t) = biomes {
            for b in &t.biomes {
                v.extend(
                    b.ramp
                        .iter()
                        .copied()
                        .chain([b.dry_material, b.understorey_material])
                        .chain(b.flower_materials[..b.flower_count].iter().copied()),
                );
            }
        }
        v.retain(|&m| m != 0);
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The shared state of `stages` for `seed`; refuses a built-in stage
    /// whose prerequisite is missing (trees, props, sinkholes and water
    /// stand on the `relief` stage's surface).
    pub(crate) fn for_stages(
        seed: u64,
        stages: &[Arc<dyn GeneratorStage>],
    ) -> Result<Self, GenError> {
        let mut kinds = KindSet::default();
        let mut collapse = CollapseConfig::OFF;
        let mut water = WaterConfig::OFF;
        let mut relief = relief::ReliefConfig::DEFAULT;
        let mut strata = None;
        let mut biomes = None;
        let mut tree_set = None;
        let mut meadow = None;
        let mut flora_lods = flora::MAX_FLORA_LOD;
        let mut caves = CaveConfig::SURFACE;
        let mut lava = 0;
        let mut structure_set = None;
        for s in stages {
            let any = s.as_any();
            if let Some(b) = any.downcast_ref::<stages::Collapse>() {
                collapse = b.config.clone();
            }
            if let Some(b) = any.downcast_ref::<stages::Water>() {
                water = b.config.clone();
            }
            if let Some(b) = any.downcast_ref::<stages::Flora>() {
                meadow = Some(b.mats);
                flora_lods = b.config.blade_lods.clamp(1, 2) as u8;
            }
            if let Some(b) = any.downcast_ref::<stages::Relief>() {
                relief = b.config;
            }
            if let Some(b) = any.downcast_ref::<stages::Strata>() {
                strata = Some(b.params);
            }
            if let Some(b) = any.downcast_ref::<stages::Biomes>() {
                biomes = Some(b.table.with_seed(seed));
            }
            if let Some(b) = any.downcast_ref::<stages::Trees>() {
                tree_set = Some(b.set.clone());
            }
            if let Some(b) = any.downcast_ref::<stages::Structures>() {
                structure_set = Some(b.set.clone());
            }
            if let Some(b) = any.downcast_ref::<stages::Caves>() {
                caves = b.config.clone();
                lava = b.lava;
            }
            if let Some(k) = stages::kind_of(any) {
                if kinds.contains(k) {
                    return Err(GenError::Duplicate(k.name().to_owned()));
                }
                kinds.insert(k);
            }
        }
        for k in [
            BuiltinKind::Trees,
            BuiltinKind::Props,
            BuiltinKind::Collapse,
            BuiltinKind::Water,
            BuiltinKind::Grotto,
            BuiltinKind::Formations,
            BuiltinKind::Islands,
            BuiltinKind::Structures,
        ] {
            if kinds.contains(k) && !kinds.contains(BuiltinKind::Relief) {
                return Err(GenError::Requires {
                    stage: k.name().to_owned(),
                    needs: BuiltinKind::Relief.name().to_owned(),
                });
            }
        }
        // Trees, shrubs, logs and boulders stand on the strata's soil and
        // beach (`StrataParams::is_soil`, ...).
        for k in [BuiltinKind::Trees, BuiltinKind::Props] {
            if kinds.contains(k) && !kinds.contains(BuiltinKind::Strata) {
                return Err(GenError::Requires {
                    stage: k.name().to_owned(),
                    needs: BuiltinKind::Strata.name().to_owned(),
                });
            }
        }
        let mut fields = Fields::with_relief(seed, relief);
        // The biomes read the relief's erosion as an axis of their
        // climate.
        let biomes = biomes.map(|mut b: BiomeTable| {
            b.erosion = fields.relief.erosion_field();
            Arc::new(b)
        });
        fields.sea_level = water.sea_level_m();
        fields.cave = field::CaveParams::of(&caves);
        fields.landforms = biomes
            .as_ref()
            .and_then(|b| {
                landforms::Landforms::new(b.clone(), fields.relief, seed, fields.sea_level)
            })
            .map(Arc::new);
        fields.tepuis = biomes
            .as_ref()
            .and_then(|b| tepuis::Tepuis::new(b.clone(), seed));
        fields.lake_biomes = biomes
            .as_ref()
            .and_then(|b| lake_biomes::LakeBiomes::new(b.clone()));
        let deep = deep_caves::DeepCaves {
            layers: caves
                .layers
                .iter()
                .enumerate()
                .map(|(i, l)| deep_caves::CaveLayer::new(l, i, seed))
                .collect(),
            lava_level: (lava != 0).then(|| caves.lava_level_cm as f32 / 100.0),
            lava,
        };
        Ok(Self {
            world_seed: seed,
            seed: field::feature_seed(seed, 0),
            fields,
            strata: strata.unwrap_or_else(StrataParams::bare),
            flora_soft: Self::flora_materials(biomes.as_deref(), meadow.as_ref()),
            flora: meadow,
            flora_lods,
            heights: Default::default(),
            trees: tree_set.map(|s| {
                let names: Vec<String> = biomes.as_deref().map_or_else(Vec::new, |b| {
                    b.biomes.iter().map(|b| b.name.clone()).collect()
                });
                Arc::new(s.with_biomes(&names))
            }),
            tree_cache: Default::default(),
            plant_caps: trees::PlantCaps::new(biomes.as_deref()),
            plant_cells: Default::default(),
            water_found: Default::default(),
            structures_found: Default::default(),
            props_found: Default::default(),
            biomes,
            deep,
            collapse,
            water,
            rivers: rivers::RiverCache::default(),
            lakes: Default::default(),
            structures: structure_set,
            structure_cache: Default::default(),
            kinds,
        })
    }
}
