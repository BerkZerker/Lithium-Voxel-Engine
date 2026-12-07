//! Test support (the `testutil` feature, and this crate's own tests): the
//! engine test world, every built-in stage kind on the engine test
//! palette plus a few generic materials (`testdata/`), for the
//! generator's tests and golden hashes across the workspace. Test data
//! owned by the engine: no content pack reads it.
//!
//! The ignored tuning aids (biome cameras, landmark and grotto reports)
//! run on [`tuning_pipeline`]: the test world, or the pack directory in
//! `$LITHIUM_TEST_PACK`, so a game can point them at its own world.

use std::sync::OnceLock;

use lithium_core::MaterialRegistry;

use crate::GeneratorPipeline;
use crate::terrain::TerrainConfig;

/// The test world's materials beyond the engine test palette (appended,
/// ids 71 on).
const WORLD_MATERIALS: &str = include_str!("../testdata/world_materials.toml");
/// The test world's generator stages.
const WORLD_GENERATOR: &str = include_str!("../testdata/world_generator.toml");

/// The test world's material table: the engine test palette
/// ([`lithium_core::testutil::palette`], same ids) plus lava, dripstone,
/// two ores, the grotto's glowing materials and obsidian.
pub fn world_materials() -> MaterialRegistry {
    static TABLE: OnceLock<MaterialRegistry> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            MaterialRegistry::from_toml(&world_materials_toml())
                .expect("the test world's materials parse")
        })
        .clone()
}

/// The test world's `materials.toml` text.
pub fn world_materials_toml() -> String {
    format!(
        "{}\n{WORLD_MATERIALS}",
        lithium_core::testutil::PALETTE_TOML
    )
}

/// The test world's generator stages for `seed`.
pub fn world_config(seed: u64) -> TerrainConfig {
    TerrainConfig::from_toml(WORLD_GENERATOR, seed).expect("the test world's generator parses")
}

/// The test world's `generator.toml` text.
pub fn world_generator_toml() -> &'static str {
    WORLD_GENERATOR
}

/// The test world for `seed`.
pub fn world_pipeline(seed: u64) -> GeneratorPipeline {
    world_config(seed)
        .build(&world_materials())
        .expect("the test world's stages resolve against its materials")
}

/// [`lithium_core::World::new`] with the test world's table installed (a
/// world the test world's chunks stream into).
pub fn test_world(config: lithium_core::WorldConfig) -> lithium_core::World {
    let mut w = lithium_core::World::new(config);
    w.materials = world_materials();
    w
}

/// The test world's `biomes` stage parameters.
pub fn world_biomes() -> crate::terrain::biomes::BiomesConfig {
    world_config(0)
        .stages
        .into_iter()
        .find_map(|s| match s {
            crate::terrain::StageConfig::Biomes(b) => Some(b),
            _ => None,
        })
        .expect("the test world has a biomes stage")
}

/// Environment variable naming a pack directory for the tuning aids.
pub const TEST_PACK_ENV: &str = "LITHIUM_TEST_PACK";

/// The world the ignored tuning aids report on: the pack in
/// `$LITHIUM_TEST_PACK` (its `materials.toml` and `generator.toml`; a
/// game's world), else the test world.
pub fn tuning_pipeline(seed: u64) -> GeneratorPipeline {
    match std::env::var_os(TEST_PACK_ENV) {
        Some(dir) => {
            let dir = std::path::PathBuf::from(dir);
            let read = |name: &str| {
                let path = dir.join(name);
                std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
            };
            let materials = MaterialRegistry::from_toml(&read("materials.toml"))
                .expect("the pack's materials.toml parses");
            TerrainConfig::from_toml(&read("generator.toml"), seed)
                .expect("the pack's generator.toml parses")
                .build(&materials)
                .expect("the pack's stages resolve against its materials")
        }
        None => world_pipeline(seed),
    }
}

/// The table [`tuning_pipeline`] uses.
pub fn tuning_materials() -> MaterialRegistry {
    match std::env::var_os(TEST_PACK_ENV) {
        Some(dir) => {
            let path = std::path::PathBuf::from(dir).join("materials.toml");
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
            MaterialRegistry::from_toml(&text).expect("the pack's materials.toml parses")
        }
        None => world_materials(),
    }
}
