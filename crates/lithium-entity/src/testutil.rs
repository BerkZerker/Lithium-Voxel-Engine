//! Shared test fixtures: small worlds.

use glam::{IVec3, UVec3};
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::testutil::mat::STONE;
use lithium_core::{PackedChunk, World};

/// One level of 4^3 chunks (-8..8 m), stone below y = 0.
pub(crate) fn flat_world() -> World {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    w
}

/// [`flat_world`] with stone steps: every voxel column at x >= 1 m is
/// `step` voxels higher, and a bump of `bump` voxels covers
/// -2 <= z < -1.5 m.
pub(crate) fn bumpy_world(step: i32, bump: i32) -> World {
    let mut w = flat_world();
    for x in -128..128 {
        for z in -128..128 {
            let mut h = 0;
            if x >= 16 {
                h += step;
            }
            if (-32..-24).contains(&z) {
                h += bump;
            }
            for y in 0..h {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
    }
    w
}
