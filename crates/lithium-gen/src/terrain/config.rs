//! The serde form of a pipeline of built-in stages: [`TerrainConfig`] is
//! a seed and a list of [`StageConfig`]s, one parameter struct per stage
//! kind. `generator.toml` in a content pack is the same list without the
//! seed (the seed is a session setting).

use std::sync::Arc;

use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;
use serde::{Deserialize, Serialize};

use super::biomes::BiomesConfig;
use super::collapse::CollapseConfig;
pub use super::deep_caves::CaveLayerConfig;
use super::field::DEFAULT_CAVE_MAX_LOD;
pub use super::formations::{FormationConfig, FormationShape, FormationsConfig};
pub use super::grotto::{GrottoConfig, GrottoFeature, GrottoShape};
pub use super::islands::IslandsConfig;
pub use super::ores::{OreConfig, OresConfig};
pub use super::props::PropsConfig;
use super::relief::ReliefConfig;
use super::stages;
use super::strata::StrataConfig;
pub use super::structures::StructuresConfig;
pub use super::trees::TreesConfig;
use super::water::WaterConfig;
use crate::GENERATOR_VERSION;
use crate::pipeline::GeneratorStage;
use crate::registry::{GenError, MaterialName};

/// Parameters of the `caves` stage: the near-surface cave field
/// (generation-math §8) and the deep floors under it
/// ([`super::deep_caves`]). Lengths in centimetres or metres, shares in
/// per mille, thresholds in parts per million; integers so the config
/// hashes exactly.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaveConfig {
    /// Carve caves at levels up to and including this one (coarser
    /// levels, seen beyond 64 m, never show them and would spend half of
    /// the brick budget there).
    pub max_lod: u8,
    /// Deepest a cave reaches below the surface, centimetres: the field
    /// fades out over the last `fade_cm` above it. Tunnels and caverns
    /// near the surface are what a player finds; the rock under a 100 m
    /// mountain would otherwise fill the level 0 window with cave walls
    /// (every one a mixed brick) that no one sees.
    pub max_depth_cm: u32,
    /// The field's carve threshold, parts per million: wider tunnels and
    /// more caverns with more.
    pub threshold_ppm: u32,
    /// Wavelength of the two tunnel fields, centimetres.
    pub tunnel_wavelength_cm: u32,
    /// Vertical squash of the tunnel fields, per mille (over 1000:
    /// tunnels wind more than they climb).
    pub tunnel_squash_permille: u32,
    /// Wavelength of the cavern field, centimetres.
    pub cavern_wavelength_cm: u32,
    /// Vertical squash of the cavern field, per mille.
    pub cavern_squash_permille: u32,
    /// The cavern field's level above which a cavern opens, per mille.
    pub cavern_level_permille: u32,
    /// How sharply a cavern's field falls past its level (the factor on
    /// the field above the level).
    pub cavern_gain: u32,
    /// Wavelength of the cave regions, metres (caves come in clusters).
    pub region_wavelength_m: u32,
    /// The region noise where caves start, per mille.
    pub region_start_permille: u32,
    /// The region noise where caves are at full strength, per mille.
    pub region_full_permille: u32,
    /// Rock left over a cave under gentle ground, centimetres (none under
    /// cliffs: entrances and overhangs).
    pub roof_cm: u32,
    /// Depth over which the field fades in below the roof and out above
    /// `max_depth_cm`, centimetres.
    pub fade_cm: u32,
    /// Caves are carved only above this height, centimetres.
    pub floor_cm: i32,
    /// Height over which the field fades in above the floor, centimetres.
    pub floor_fade_cm: u32,
    /// Lava fills deep caves below this height, centimetres.
    pub lava_level_cm: i32,
    /// The lava's material (empty: deep caves stay open to their floor).
    pub lava: String,
    /// Wavelength of the tunnels' width field, centimetres (0: every
    /// tunnel one width): thin spaghetti and wide noodle tunnels.
    pub width_wavelength_cm: u32,
    /// Narrowest and widest tunnel, per mille of the plain carve
    /// threshold (the tunnel field is divided by the width).
    pub width_permille: [u32; 2],
    /// Wavelength of the cheese caverns, centimetres (0: none): big
    /// chambers with pillars where a slow field rises past its level.
    pub cheese_wavelength_cm: u32,
    /// Vertical squash of the cheese field, per mille.
    pub cheese_squash_permille: u32,
    /// The cheese field's level above which a chamber opens, per mille.
    pub cheese_level_permille: u32,
    /// How sharply a chamber's field falls past its level.
    pub cheese_gain: u32,
    /// Wavelength of the entrance regions, metres (0: none): where caves
    /// open on hillsides, not only under cliffs.
    pub entrance_wavelength_m: u32,
    /// Share of the land in entrance regions, per mille.
    pub entrance_permille: u32,
    /// Slope from which a hillside in an entrance region opens to the
    /// caves under it, rise over run per mille (outside the regions
    /// only cliffs open, from 700).
    pub entrance_slope_permille: u32,
    /// Levels past `max_lod` up to this one carve the caves' first
    /// metres under their entrances, so an opening shows from afar (not
    /// past `max_lod`: none).
    pub surface_max_lod: u8,
    /// The deep cave floors and shafts (`[[stage.layer]]`; none: caves
    /// near the surface only).
    #[serde(rename = "layer")]
    pub layers: Vec<CaveLayerConfig>,
}

impl CaveConfig {
    /// The near-surface caves, without deep floors.
    pub const SURFACE: Self = Self {
        max_lod: DEFAULT_CAVE_MAX_LOD,
        max_depth_cm: 1300,
        threshold_ppm: 12_000,
        tunnel_wavelength_cm: 4200,
        tunnel_squash_permille: 1700,
        cavern_wavelength_cm: 7000,
        cavern_squash_permille: 2400,
        cavern_level_permille: 420,
        cavern_gain: 12,
        region_wavelength_m: 260,
        region_start_permille: 400,
        region_full_permille: 750,
        roof_cm: 300,
        fade_cm: 500,
        floor_cm: -12_000,
        floor_fade_cm: 1000,
        lava_level_cm: -9000,
        lava: String::new(),
        width_wavelength_cm: 0,
        width_permille: [1000, 1000],
        cheese_wavelength_cm: 0,
        cheese_squash_permille: 1500,
        cheese_level_permille: 400,
        cheese_gain: 10,
        entrance_wavelength_m: 0,
        entrance_permille: 0,
        entrance_slope_permille: 300,
        surface_max_lod: 0,
        layers: Vec::new(),
    };

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut StableHasher) {
        h.write_u32(self.max_lod as u32);
        for v in [
            self.max_depth_cm,
            self.threshold_ppm,
            self.tunnel_wavelength_cm,
            self.tunnel_squash_permille,
            self.cavern_wavelength_cm,
            self.cavern_squash_permille,
            self.cavern_level_permille,
            self.cavern_gain,
            self.region_wavelength_m,
            self.region_start_permille,
            self.region_full_permille,
            self.roof_cm,
            self.fade_cm,
            self.floor_cm as u32,
            self.floor_fade_cm,
            self.lava_level_cm as u32,
        ] {
            h.write_u32(v);
        }
        h.write_bytes(self.lava.as_bytes());
        for v in [
            self.width_wavelength_cm,
            self.width_permille[0],
            self.width_permille[1],
            self.cheese_wavelength_cm,
            self.cheese_squash_permille,
            self.cheese_level_permille,
            self.cheese_gain,
            self.entrance_wavelength_m,
            self.entrance_permille,
            self.entrance_slope_permille,
            self.surface_max_lod as u32,
        ] {
            h.write_u32(v);
        }
        h.write_u32(self.layers.len() as u32);
        for l in &self.layers {
            l.hash_into(h);
        }
    }
}

/// A `caves` table that lists no floors and no lava carves the
/// near-surface caves only; the default pack lists its floors.
impl Default for CaveConfig {
    fn default() -> Self {
        Self::SURFACE
    }
}

/// Parameters of the `flora` stage: grass blades, flowers, pebbles and
/// mushrooms (the blade shapes come from the biomes). Integers so the
/// config hashes exactly.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FloraConfig {
    /// Levels 2+ (no blades) colour a turf column's top voxel by a blade
    /// tip when one of four hashed level 0 columns under it grows a
    /// blade; when none does, still with a chance of this many
    /// thousandths times the column's grass density (the blades around it
    /// hide its bare ground at a distance; `flora::place_coarse`). 3000
    /// is value, tuned on grazing views (level 2 was 1-5 % darker than
    /// level 1 at the hand-over); 6000 matches level 1 within 1 % on the
    /// straight-down scan.
    pub coarse_hide_permille: u32,
    /// The coarsest level with grass blades, 1 or 2 (trading distant grass
    /// detail against memory): at 2, level 2 draws one of the 2x2 level 1
    /// blades under each of its columns, hashed, at half height, so the
    /// grass past 120 m keeps level 1's cover at grazing angles; levels
    /// past it colour their turf (`flora::place_coarse`).
    pub blade_lods: u32,
    /// Levels without blades: a turf column with no grass of its own
    /// beside a sward takes a blade tip's colour with a chance of this
    /// many thousandths times its eight neighbours' mean grass density
    /// (other option: the sward's blades hide the bare ground beside them
    /// at a distance). 0: off, as before.
    pub coarse_bare_permille: u32,
    /// The blade ramp (base, middle, tip) where no `biomes` stage gives a
    /// column its biome's.
    pub meadow_ramp: [MaterialName; 3],
    /// The flower heads there (at most eight; none: no flowers).
    pub meadow_flowers: Vec<MaterialName>,
    /// The dry blades and straw tufts there.
    pub meadow_dry: MaterialName,
    /// The two materials of the pebbles on the ground, picked per pebble.
    pub pebbles: [MaterialName; 2],
    /// A mushroom's cap.
    pub mushroom_cap: MaterialName,
    /// A mushroom's stem.
    pub mushroom_stem: MaterialName,
}

impl Default for FloraConfig {
    fn default() -> Self {
        Self {
            coarse_hide_permille: 6000,
            blade_lods: 1,
            coarse_bare_permille: 0,
            meadow_ramp: ["grass_blade_dark", "grass_blade", "grass_blade_light"].map(Into::into),
            meadow_flowers: vec!["flower_red".into(), "flower_yellow".into()],
            meadow_dry: "dry_grass".into(),
            pebbles: ["gravel", "stone"].map(Into::into),
            mushroom_cap: "mushroom".into(),
            mushroom_stem: "mushroom_stem".into(),
        }
    }
}

impl FloraConfig {
    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut StableHasher) {
        h.write_u32(self.coarse_hide_permille);
        // Written only when set, so the hashes of packs without them stay.
        if self.blade_lods != 1 || self.coarse_bare_permille != 0 {
            h.write_u32(0xB480);
            h.write_u32(self.blade_lods);
            h.write_u32(self.coarse_bare_permille);
        }
        for m in &self.meadow_ramp {
            h.write_bytes(m.as_bytes());
        }
        h.write_u32(self.meadow_flowers.len() as u32);
        for m in self
            .meadow_flowers
            .iter()
            .chain([&self.meadow_dry])
            .chain(&self.pebbles)
            .chain([&self.mushroom_cap, &self.mushroom_stem])
        {
            h.write_bytes(m.as_bytes());
        }
    }
}

/// Parameters of the `scatter` stage: upright columns of one material
/// standing on the ground, one per grid cell with some chance (crystal
/// spires, standing stones, pillars). Integers so the config hashes
/// exactly.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScatterConfig {
    /// Material name (resolved in the pack's material table).
    pub material: String,
    /// Grid cell edge, centimetres (one candidate per cell).
    pub cell_cm: u32,
    /// Chance a cell holds a column, per mille.
    pub chance_permille: u32,
    /// Smallest column radius, centimetres.
    pub radius_min_cm: u32,
    /// Largest column radius, centimetres.
    pub radius_max_cm: u32,
    /// Lowest column height above the ground, centimetres.
    pub height_min_cm: u32,
    /// Highest column height above the ground, centimetres.
    pub height_max_cm: u32,
    /// Extra placement salt, so two scatter stages place differently.
    pub salt: u32,
}

impl Default for ScatterConfig {
    fn default() -> Self {
        Self {
            material: "stone".into(),
            cell_cm: 1200,
            chance_permille: 300,
            radius_min_cm: 30,
            radius_max_cm: 80,
            height_min_cm: 150,
            height_max_cm: 400,
            salt: 0,
        }
    }
}

/// One built-in stage and its parameters: a `[[stage]]` table of
/// `generator.toml`, named by its `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StageConfig {
    /// The relief: continents, mountains, valleys, plateaus, terraces
    /// (boxed: its profiles make it the largest config by far).
    Relief(Box<ReliefConfig>),
    /// Surface materials and rock bands over stone.
    Strata(StrataConfig),
    /// Biomes: the ground, grass, flowers and tree density by climate.
    Biomes(BiomesConfig),
    /// The cave field.
    Caves(CaveConfig),
    /// Ore veins in the cave walls.
    Ores(OresConfig),
    /// Dripstone, crystals, glowing mushrooms and moss in the deep caves.
    Grotto(GrottoConfig),
    /// Spires, hoodoos and arches.
    Formations(FormationsConfig),
    /// Floating islands with their own flora.
    Islands(IslandsConfig),
    /// Collapsed caverns: sinkholes with rubble cones.
    Collapse(CollapseConfig),
    /// Grass, flowers, pebbles, mushrooms.
    Flora(FloraConfig),
    /// Boulders and fallen logs.
    Props(PropsConfig),
    /// Trees and shrubs of the species table.
    Trees(TreesConfig),
    /// Seas, lakes and rivers. Rivers are part of this stage
    /// (`[stage.rivers]`): one grid resolves a river with the lake or sea
    /// it flows into.
    Water(WaterConfig),
    /// Upright columns of one material.
    Scatter(ScatterConfig),
    /// Ruined structures on placement sets.
    Structures(StructuresConfig),
}

impl StageConfig {
    /// The stage kind's name (the `kind` key).
    pub fn name(&self) -> &'static str {
        match self {
            StageConfig::Relief(_) => "relief",
            StageConfig::Strata(_) => "strata",
            StageConfig::Biomes(_) => "biomes",
            StageConfig::Caves(_) => "caves",
            StageConfig::Ores(_) => "ores",
            StageConfig::Grotto(_) => "grotto",
            StageConfig::Formations(_) => "formations",
            StageConfig::Islands(_) => "islands",
            StageConfig::Collapse(_) => "collapse",
            StageConfig::Flora(_) => "flora",
            StageConfig::Props(_) => "props",
            StageConfig::Trees(_) => "trees",
            StageConfig::Water(_) => "water",
            StageConfig::Scatter(_) => "scatter",
            StageConfig::Structures(_) => "structures",
        }
    }

    /// Whether `kind` names a built-in stage.
    pub fn is_builtin(kind: &str) -> bool {
        [
            "relief",
            "strata",
            "biomes",
            "caves",
            "ores",
            "grotto",
            "collapse",
            "flora",
            "props",
            "trees",
            "formations",
            "islands",
            "water",
            "scatter",
            "structures",
        ]
        .contains(&kind)
    }

    /// Feed the parameters to `h` (what the built stage's
    /// [`GeneratorStage::hash_params`] feeds).
    pub fn hash_params(&self, h: &mut StableHasher) {
        match self {
            StageConfig::Props(c) => c.hash_into(h),
            StageConfig::Trees(c) => hash_trees(h, c),
            StageConfig::Relief(c) => c.hash_into(h),
            StageConfig::Strata(c) => c.hash_into(h),
            StageConfig::Biomes(c) => hash_serialized(h, c),
            StageConfig::Flora(c) => c.hash_into(h),
            StageConfig::Caves(c) => c.hash_into(h),
            StageConfig::Ores(c) => hash_serialized(h, c),
            StageConfig::Grotto(c) => hash_serialized(h, c),
            StageConfig::Formations(c) => hash_serialized(h, c),
            StageConfig::Islands(c) => hash_serialized(h, c),
            StageConfig::Structures(c) => hash_serialized(h, c),
            StageConfig::Collapse(c) => c.hash_into(h),
            StageConfig::Water(c) => c.hash_into(h),
            StageConfig::Scatter(c) => {
                h.write_bytes(c.material.as_bytes());
                for v in [
                    c.cell_cm,
                    c.chance_permille,
                    c.radius_min_cm,
                    c.radius_max_cm,
                    c.height_min_cm,
                    c.height_max_cm,
                    c.salt,
                ] {
                    h.write_u32(v);
                }
            }
        }
    }

    /// The stage, its parameters checked ([`StageConfig::validate`]) and
    /// its material names resolved in `materials`.
    pub fn build(&self, materials: &MaterialRegistry) -> Result<Arc<dyn GeneratorStage>, GenError> {
        self.validate()?;
        stages::build(self, materials)
    }
}

/// Feed a stage's parameters to `h` as their TOML text (stages: integer
/// and string fields only, written in declaration order, so the text is a
/// stable function of the parameters). The trees' parameters as
/// [`hash_serialized`] with the settings left out while 0, so a pack
/// without them keeps its pipeline hash.
fn hash_trees(h: &mut StableHasher, c: &super::trees::TreesConfig) {
    let text = toml::to_string(c).expect("a stage config serialises (integers, strings, lists)");
    let text = text
        .replace("coarse_stands_from_lod = 0\n", "")
        .replace("no_shrubs_from_lod = 0\n", "");
    h.write_bytes(text.as_bytes());
}

fn hash_serialized<T: Serialize>(h: &mut StableHasher, c: &T) {
    let text = toml::to_string(c).expect("a stage config serialises (integers, strings, lists)");
    h.write_bytes(text.as_bytes());
}

/// A pipeline of built-in stages: the seed and the stage list
/// ([`crate::GeneratorPipeline::from_config`]). `serde`, with unknown
/// fields refused and a missing list meaning no stages (an empty world:
/// a game lists its stages in its pack's `generator.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerrainConfig {
    /// World seed (all 64 bits matter).
    pub seed: u64,
    /// The stages in order (`[[stage]]` tables).
    #[serde(rename = "stage")]
    pub stages: Vec<StageConfig>,
}

impl Default for TerrainConfig {
    fn default() -> Self {
        Self::new(0)
    }
}

impl TerrainConfig {
    /// No stages (an empty world) for `seed`; add stages with
    /// [`TerrainConfig::set`] or read a pack's file with
    /// [`TerrainConfig::from_toml`].
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            stages: Vec::new(),
        }
    }

    /// The built-in stages of `generator.toml` text (a list of
    /// `[[stage]]` tables) for `seed`; a stage kind a game registers in
    /// code is an error here ([`crate::GeneratorPipeline::from_toml`]
    /// takes those).
    pub fn from_toml(text: &str, seed: u64) -> Result<Self, GenError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct File {
            #[serde(default)]
            stage: Vec<StageConfig>,
        }
        let file: File = toml::from_str(text).map_err(|e| GenError::Parse(e.to_string()))?;
        Ok(Self {
            seed,
            stages: file.stage,
        })
    }

    /// Replace the listed stage of `stage`'s kind with it (or append it).
    pub fn set(&mut self, stage: StageConfig) {
        match self.stages.iter_mut().find(|s| s.name() == stage.name()) {
            Some(s) => *s = stage,
            None => self.stages.push(stage),
        }
    }

    /// The pipeline this config describes, its material names resolved
    /// in `materials` (the content pack's table).
    pub fn build(
        &self,
        materials: &MaterialRegistry,
    ) -> Result<crate::GeneratorPipeline, GenError> {
        crate::GeneratorPipeline::from_config(self, materials)
    }

    /// The stage of kind `name`, if listed.
    pub fn stage_mut(&mut self, name: &str) -> Option<&mut StageConfig> {
        self.stages.iter_mut().find(|s| s.name() == name)
    }

    /// The same hash as [`crate::GeneratorPipeline::stable_hash`] of the
    /// pipeline this config builds.
    pub fn stable_hash(&self) -> u64 {
        let mut h = StableHasher::new();
        h.write_u64(self.seed);
        h.write_u32(GENERATOR_VERSION);
        h.write_u32(self.stages.len() as u32);
        for s in &self.stages {
            h.write_bytes(s.name().as_bytes());
            s.hash_params(&mut h);
        }
        h.finish()
    }
}
