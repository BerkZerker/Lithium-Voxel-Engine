//! Lithium procedural generation (ARCHITECTURE §8).
//!
//! A [`ChunkGenerator`] fills a [`ChunkBuilder`] (a 64^3 byte scratch) for
//! one chunk of one level and says whether it is empty, uniform or mixed.
//! Output is a pure function of `(seed, lod, voxel coord)`, so chunks can
//! be generated in any order on any thread; [`generate_packed_into`] packs
//! the result into a [`lithium_core::PackedChunk`] on the worker, and only
//! the brick allocation ([`lithium_core::World::insert_packed`]) needs the
//! world.
//!
//! [`GeneratorPipeline`] is the generator every world uses: an ordered
//! list of [`GeneratorStage`]s (`pipeline`) configured by data
//! ([`TerrainConfig`], `generator.toml`) or code. Its default list is the
//! default world: continents, mountains, valleys and plateaus, rock
//! strata, biomes, caves, sinkholes, grass, flowers, pebbles, props,
//! trees, seas, lakes and rivers (`terrain`), all sampled per level so
//! distant LODs keep the same features. [`GeneratorRegistry`] holds the
//! stage kinds a game adds. [`math::noise`] is the bit-exact noise
//! library; [`hash`] holds the integer hashes used for deterministic
//! placement.

#![warn(missing_docs)]
#![warn(unreachable_pub)]

pub mod base;
pub mod builder;
pub mod catalog;
pub mod hash;
pub mod math;
pub mod pipeline;
pub mod preview;
pub mod registry;
pub mod terrain;

#[cfg(any(test, feature = "testutil"))]
pub mod testutil;

use glam::IVec3;

pub use base::GeneratedBase;
pub use builder::ChunkBuilder;
pub use catalog::{ParamInfo, ParamType, StageInfo};
pub use lithium_core::ChunkKind;
pub use pipeline::{
    ColumnScratch, GeneratorPipeline, GeneratorStage, StageCx, StageTimes, SurfaceAt,
};
pub use preview::{PreviewLayers, PreviewTile};
pub use registry::{GenError, GeneratorRegistry, MaterialName, StageFactory, resolve_material};
pub use terrain::{StageConfig, Terrain, TerrainConfig};

use lithium_core::PackedChunk;

/// Version of the generator's output: bumped whenever any generated voxel
/// can change for the same seed and config. Recordings and saves (from
/// format version 3) store it so a mismatch is refused instead of
/// silently diverging, and network peers compare it on connect. The golden
/// hashes in `tests/golden.rs` pin the output of the current version.
pub const GENERATOR_VERSION: u32 = 35;

/// The reference world seed (docs/WORLD_SEED.md): what offscreen runs,
/// benchmarks, replays, `--gen-preview`, the tests and the golden hashes
/// generate unless `--seed` says otherwise, and the seed the default
/// relief's spawn (`ReliefConfig::origin_x_m`) and the bench cameras were
/// chosen for. An interactive session without `--seed` takes a random
/// seed instead.
pub const REFERENCE_SEED: u64 = 1;

/// A source of chunk contents.
pub trait ChunkGenerator: Send + Sync {
    /// Fill the chunk at level `lod`, level-local chunk coord `coord`.
    ///
    /// Returns `Empty` or `Uniform(m)` when the whole chunk is that; the
    /// builder's contents are then unspecified (the generator may skip
    /// writing them). `Mixed` means `out` holds the voxels.
    fn generate(&self, lod: u8, coord: IVec3, out: &mut ChunkBuilder) -> ChunkKind;
}

/// Generate a chunk and pack it, honouring the `Empty`/`Uniform` fast paths.
/// Runs entirely off the world, so call it from worker threads.
pub fn generate_packed(
    generator: &dyn ChunkGenerator,
    lod: u8,
    coord: IVec3,
    builder: &mut ChunkBuilder,
) -> PackedChunk {
    let mut out = PackedChunk::empty();
    generate_packed_into(generator, lod, coord, builder, &mut out);
    out
}

/// [`generate_packed`] into a reused `out` (its `mixed` allocation is
/// kept), for streaming workers that recycle packed chunks. Returns what
/// the packed chunk *is* (`out.kind()`), not what the generator claimed:
/// a generator may return `Mixed` for a box that packs empty or uniform
/// (its fast paths are optional), and callers budget inserts by kind.
pub fn generate_packed_into(
    generator: &dyn ChunkGenerator,
    lod: u8,
    coord: IVec3,
    builder: &mut ChunkBuilder,
    out: &mut PackedChunk,
) -> ChunkKind {
    let kind = generator.generate(lod, coord, builder);
    match kind {
        ChunkKind::Empty => out.clear(),
        ChunkKind::Uniform(m) => {
            out.clear();
            out.data = lithium_core::ChunkData::uniform_of(m);
        }
        ChunkKind::Mixed => {
            builder.pack_into(out);
            return out.kind();
        }
    }
    kind
}

/// Everything most users of the crate need.
pub mod prelude {
    pub use crate::terrain::columns::{Column, ColumnGrid, MARGIN};
    pub use crate::terrain::field::Strata;
    pub use crate::terrain::flora::top_voxel;
    pub use crate::{
        ChunkBuilder, ChunkGenerator, ChunkKind, GENERATOR_VERSION, GenError, GeneratorPipeline,
        GeneratorRegistry, GeneratorStage, REFERENCE_SEED, StageConfig, StageCx, SurfaceAt,
        TerrainConfig, generate_packed, generate_packed_into,
    };
}
