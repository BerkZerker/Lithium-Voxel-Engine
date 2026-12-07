//! The `biomes` stage's parameters (`[[stage.biome]]` in
//! `generator.toml`): the climate, each biome's ground, grass, trees,
//! own landform and region landform weights, and the region layer
//! ([`super::biomes`] resolves them).

use serde::{Deserialize, Serialize};

use super::landforms::LandformConfig;
use super::regions::{LandformWeights, RegionsConfig};
use super::surface_rules::SurfaceRuleConfig;
use super::tepuis::TepuiConfig;

/// The grass, flowers and understorey of a biome (`[stage.biome.grass]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BiomeGrass {
    /// Share of columns with a blade, per mille (before the local noise).
    pub density_permille: u32,
    /// Shortest blade, level 0 voxels.
    pub height_min: u32,
    /// Tallest blade, level 0 voxels (at most 24).
    pub height_max: u32,
    /// The blade's colour ramp from the base to the tip (1-3 materials).
    pub materials: Vec<String>,
    /// Share of dry straw blades, per mille.
    pub dry_permille: u32,
    /// The dry blades' material.
    pub dry: String,
    /// Share of columns with a flower, per mille.
    pub flowers_permille: u32,
    /// Flower head materials (one per flower, hashed).
    pub flowers: Vec<String>,
    /// Share of the columns without a blade that hold the understorey
    /// (clover, low herbs), per mille.
    pub understorey_permille: u32,
    /// The understorey's material (empty: none).
    pub understorey: String,
    /// Share of the floor left bare under a full canopy, per mille: moss
    /// and litter in patches (the patch noise below it) with no blades or
    /// understorey, scaled by the local forest density. Bare floor packs
    /// into uniform bricks, which keeps a dense forest inside the brick
    /// pool.
    pub bare_floor_permille: u32,
    /// Share of the shore's columns with a reed, per mille.
    pub reeds_permille: u32,
    /// How high over the sea reeds grow, centimetres.
    pub reed_shore_cm: u32,
    /// Shortest and tallest reed, level 0 voxels (at most 24).
    pub reed_height: [u32; 2],
    /// The reed's stalk (empty, the default: no reeds).
    pub reed: String,
    /// The reed's head (empty: none).
    pub reed_head: String,
    /// Share of the reeds that carry a head, per mille: a bed of heads
    /// reads as a brown carpet from above.
    pub reed_head_permille: u32,
}

impl Default for BiomeGrass {
    fn default() -> Self {
        Self {
            density_permille: 900,
            height_min: 6,
            height_max: 12,
            materials: ["grass_blade_dark", "grass_blade", "grass_blade_light"]
                .map(String::from)
                .to_vec(),
            dry_permille: 0,
            dry: "dry_grass".into(),
            flowers_permille: 40,
            flowers: ["flower_red", "flower_yellow"].map(String::from).to_vec(),
            understorey_permille: 0,
            understorey: String::new(),
            bare_floor_permille: 0,
            reeds_permille: 0,
            reed_shore_cm: 150,
            reed_height: [14, 22],
            reed: String::new(),
            reed_head: String::new(),
            reed_head_permille: 300,
        }
    }
}

/// The closed stands of a biome's woods (`[stage.biome.stand]`): a stand
/// noise (300 m) splits the biome into closed stands, whose crowns touch
/// over a bare litter floor, and the open woodland of `trees_permille`
/// between them.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BiomeStand {
    /// Share of the biome's ground under closed stands, per mille (0: no
    /// stands, the biome is as before). The share is approximate: the
    /// stand noise is not uniform.
    pub closed_permille: u32,
    /// Chance a tree cell holds a tree inside a closed stand, per mille
    /// (before the grove noise, which thins it by up to a quarter).
    pub trees_permille: u32,
    /// The biome grass's `bare_floor_permille` inside closed stands.
    pub bare_floor_permille: u32,
}

impl Default for BiomeStand {
    fn default() -> Self {
        Self {
            closed_permille: 0,
            trees_permille: 900,
            bare_floor_permille: 950,
        }
    }
}

/// One biome (`[[stage.biome]]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BiomeConfig {
    /// Its name (tree species name biomes in their weights).
    pub name: String,
    /// Its centre in the climate plane: temperature, -1000 (cold) to
    /// 1000 (hot), per mille.
    pub temperature_permille: i32,
    /// Moisture, -1000 (dry) to 1000 (wet), per mille.
    pub moisture_permille: i32,
    /// The third climate axis, about -1000 to 1000 per mille: the common
    /// biomes sit at 0, the rare ones (mushroom, fairyland, volcanic) far
    /// out, so they show only where the weirdness field strays far from
    /// 0.
    pub weirdness_permille: i32,
    /// The ground's top voxel where the strata leave soil.
    pub ground: String,
    /// The soil under it.
    pub soil: String,
    /// Grass, flowers and understorey.
    pub grass: BiomeGrass,
    /// Chance a tree cell holds a tree, per mille.
    pub trees_permille: u32,
    /// Chance a shrub cell holds a shrub, per mille.
    pub shrubs_permille: u32,
    /// Mushroom patches' density, per mille of the forest floor's.
    pub mushrooms_permille: u32,
    /// Closed forest stands.
    pub stand: BiomeStand,
    /// The biome's own shape of the ground.
    pub landform: LandformConfig,
    /// How often each region landform (`[[stage.regions.landform]]`, by
    /// name) is drawn for a region whose site lies in this biome. Empty:
    /// the first landform.
    pub landforms: LandformWeights,
    /// Rock bands of its cliffs, bottom to top of a repeat (empty: the
    /// strata's).
    pub bands: Vec<String>,
    /// A second ground in patches (empty: none).
    pub patch_ground: String,
    /// Share of the ground under the patches, per mille.
    pub patch_permille: u32,
    /// Width of the fringe around a patch where the blades thin out, per
    /// mille of the patch noise (0: a cut edge).
    pub patch_fringe_permille: u32,
    /// The ground of its steep slopes, which the strata leave as bare
    /// dirt (empty: dirt): a desert's slopes are sandstone, not soil.
    pub slope_ground: String,
    /// The erosion range the biome belongs to, per mille: inside it the
    /// erosion adds nothing to the biome's distance in the climate space,
    /// outside it the distance to the range. The default covers the whole
    /// field (the biome ignores erosion).
    pub erosion_permille: [i32; 2],
    /// The water stage's lake chance for a lake cell whose middle lies in
    /// this biome, per mille of `lakes_per_km2` (a moor's many tarns); at
    /// most one lake a lake cell still.
    pub lakes_permille: u32,
    /// The radius of such a cell's lake, per mille of the water stage's
    /// range.
    pub lake_radius_permille: u32,
    /// Share of such a cell's lake sites that are cenotes (a shaft with
    /// sheer walls and water far under its rim, the water stage's
    /// `[stage.cenotes]`), per mille.
    pub cenotes_permille: u32,
    /// The terrain detail's amplitude here, per mille of the relief's
    /// `[stage.detail]` (rugged badlands, smooth salt flats and dunes; at
    /// most 2000).
    pub roughness_permille: u32,
    /// The ice a lake of such a cell freezes under (frozen tarns), a
    /// material (empty: its lakes stay open).
    pub lake_ice: String,
    /// How thick that ice is, centimetres (at least a voxel at every
    /// level).
    pub lake_ice_cm: u32,
    /// Ordered surface rules: the first that holds at a column sets its
    /// top voxel, the layer under it and its blades
    /// ([`super::surface_rules`]).
    #[serde(rename = "surface_rule")]
    pub surface_rules: Vec<SurfaceRuleConfig>,
}

impl Default for BiomeConfig {
    fn default() -> Self {
        Self {
            name: "meadow".into(),
            temperature_permille: 0,
            moisture_permille: 0,
            ground: "grass".into(),
            soil: "dirt".into(),
            grass: BiomeGrass::default(),
            trees_permille: 100,
            shrubs_permille: 60,
            mushrooms_permille: 0,
            stand: BiomeStand::default(),
            weirdness_permille: 0,
            landform: LandformConfig::default(),
            landforms: LandformWeights::new(),
            bands: Vec::new(),
            patch_ground: String::new(),
            patch_permille: 0,
            patch_fringe_permille: 300,
            slope_ground: String::new(),
            erosion_permille: [-1000, 1000],
            lakes_permille: 1000,
            lake_radius_permille: 1000,
            cenotes_permille: 0,
            roughness_permille: 1000,
            lake_ice: String::new(),
            lake_ice_cm: 50,
            surface_rules: Vec::new(),
        }
    }
}

/// Neutral engine defaults: the climate field's scales, no biomes (a
/// game lists its own, `[[stage.biome]]`), no region layer's landforms
/// and no lava material.
impl Default for BiomesConfig {
    fn default() -> Self {
        Self {
            temperature_wavelength_m: 600,
            moisture_wavelength_m: 500,
            weirdness_wavelength_m: 450,
            temperature_bias_permille: 350,
            spread_permille: [1700, 2000, 1800],
            lapse_permille: 1100,
            lapse_base_cm: 3000,
            shore_wetness_permille: 400,
            shore_height_cm: 250,
            blend_permille: 120,
            grass_scale_permille: 1000,
            spawn: String::new(),
            spawn_radius_m: 0,
            regions: RegionsConfig::default(),
            lava: String::new(),
            scar_biome: String::new(),
            scar_blend_permille: [120, 250],
            tepuis: TepuiConfig::default(),
            coast_columns: Default::default(),
            biomes: Vec::new(),
        }
    }
}

/// Parameters of the `biomes` stage.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BiomesConfig {
    /// Wavelength of the temperature field, metres.
    pub temperature_wavelength_m: u32,
    /// Wavelength of the moisture field, metres.
    pub moisture_wavelength_m: u32,
    /// Wavelength of the weirdness field (the third climate axis),
    /// metres.
    pub weirdness_wavelength_m: u32,
    /// The temperature's mean, per mille.
    pub temperature_bias_permille: i32,
    /// How far the temperature, the moisture and the weirdness swing
    /// (the factor on their noise), per mille.
    pub spread_permille: [u32; 3],
    /// Cooling per 100 m of height over `lapse_base_cm`, per mille of
    /// the climate range.
    pub lapse_permille: u32,
    /// Height where the cooling starts, centimetres.
    pub lapse_base_cm: i32,
    /// Moisture added on lowland just above the sea, per mille.
    pub shore_wetness_permille: u32,
    /// How high above the sea level the shore's wetness reaches,
    /// centimetres.
    pub shore_height_cm: u32,
    /// Width of the blend between two biomes in the climate plane, per
    /// mille.
    pub blend_permille: u32,
    /// Every biome's grass density (`density_permille`) times this, per
    /// mille: one knob for how sparse the blades stand across the world,
    /// keeping the biomes' ratios. A column's share is capped at 1.
    pub grass_scale_permille: u32,
    /// The biome the climate is pulled to around the origin (empty: none,
    /// the default: the spawn is a seeded random point; a game that wants
    /// a fixed start biome sets it).
    pub spawn: String,
    /// Radius of that pull, metres.
    pub spawn_radius_m: u32,
    /// The region layer: the relief's hills as landforms chosen per
    /// region by these biomes' weights.
    pub regions: RegionsConfig,
    /// The landforms' lava pools' material.
    pub lava: String,
    /// The biome of the craters (empty: none): it takes over from the
    /// climate's biomes where the scar influence is high.
    pub scar_biome: String,
    /// Scar influence where the scar biome starts to blend in, and where
    /// it holds alone, per mille.
    pub scar_blend_permille: [u32; 2],
    /// The tepuis (off by default): table mountains standing in host
    /// biomes, their tops in a biome of their own.
    pub tepuis: TepuiConfig,
    /// Coastal basalt column fields (off by default): a biome of their
    /// own on the low ground along stretches of coast.
    pub coast_columns: super::biomes::CoastColumnsConfig,
    /// The biomes.
    #[serde(rename = "biome")]
    pub biomes: Vec<BiomeConfig>,
}
