//! Synchronous parallel generation of whole level windows, for
//! `gen-stats` (the renderer streams with `lithium-stream` instead).

use std::time::{Duration, Instant};

use glam::IVec3;
use lithium_core::{PackedChunk, World, WorldError};
use lithium_gen::{ChunkBuilder, ChunkGenerator, generate_packed};
use rayon::prelude::*;

/// Chunks generated per parallel batch before inserting; bounds the memory
/// held in packed-but-not-inserted chunks.
const BATCH: usize = 2048;

/// Outcome of generating one level's window.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LevelGenReport {
    /// Chunks that could not be inserted (pool exhaustion).
    pub failed: u32,
    /// The first insertion error, if any.
    pub first_error: Option<WorldError>,
    /// Wall time for generation and insertion.
    pub elapsed: Duration,
}

/// Generate and insert every chunk of level `li`'s current window, in
/// parallel batches. Pool exhaustion is counted, never fatal.
pub(crate) fn generate_level(
    world: &mut World,
    generator: &dyn ChunkGenerator,
    li: usize,
) -> LevelGenReport {
    let lod = world.levels[li].lod;
    let coords: Vec<IVec3> = world.levels[li].window_coords().collect();
    let mut failed = 0u32;
    let mut first_error = None;
    let t = Instant::now();
    for batch in coords.chunks(BATCH) {
        let packed: Vec<(IVec3, PackedChunk)> = batch
            .par_iter()
            .map_init(ChunkBuilder::new, |b, &c| {
                (c, generate_packed(generator, lod, c, b))
            })
            .collect();
        for (c, p) in &packed {
            if let Err(e) = world.insert_packed(li, *c, p) {
                failed += 1;
                first_error.get_or_insert(e);
            }
        }
    }
    LevelGenReport {
        failed,
        first_error,
        elapsed: t.elapsed(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::UVec3;
    use lithium_core::{LevelConfig, WorldConfig};

    /// The parallel batch generator gives the same chunks with 1 and 8
    /// rayon threads (results merge in key order, `par_iter.collect`).
    #[test]
    fn generation_with_1_and_8_rayon_threads_is_identical() {
        let run = |threads: usize| {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .expect("thread pool");
            let mut cfg = WorldConfig::from_levels(vec![
                LevelConfig {
                    dims: UVec3::new(6, 4, 6),
                    max_trace_distance: 12.0,
                },
                LevelConfig {
                    dims: UVec3::new(4, 3, 4),
                    max_trace_distance: f32::INFINITY,
                },
            ]);
            cfg.brick_pool_capacity = 100_000;
            let mut world = lithium_gen::testutil::test_world(cfg);
            let generator = lithium_gen::testutil::world_pipeline(3);
            pool.install(|| {
                for li in 0..world.levels.len() {
                    let r = generate_level(&mut world, &generator, li);
                    assert_eq!(r.failed, 0);
                }
            });
            let mut hashes = Vec::new();
            for li in 0..world.levels.len() {
                for c in world.levels[li].window_coords() {
                    hashes.push(world.chunk_hash(li, c));
                }
            }
            hashes
        };
        let one = run(1);
        assert!(one.iter().all(Option::is_some));
        assert_eq!(one, run(8));
    }
}
