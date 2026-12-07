//! Level 0's simulation margin is loaded but never traced. A world with a
//! margin traces exactly like one whose level 0 window is the traced box,
//! whatever the margin holds: the same hits, at the same cost, with and
//! without the chunk distance jumps (whose field counts the margin as
//! empty).

use glam::{IVec3, UVec3};

use super::distance::ChunkDistances;
use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::packed::PackedChunk;
use crate::testutil::Rng;
use crate::testutil::mat::STONE;

/// Two levels of 5 x 4 x 5 chunks with `margin` chunks of simulation
/// margin: a stone floor at both levels, random stone voxels over level
/// 0's traced box (the same for every margin, from `seed`) and, with
/// `junk`, over its margin too.
fn world(margin: u32, seed: u64, junk: bool) -> World {
    let dims = UVec3::new(5, 4, 5);
    let config = WorldConfig::from_levels(vec![
        LevelConfig {
            dims,
            max_trace_distance: 8.0,
        },
        LevelConfig {
            dims,
            max_trace_distance: f32::INFINITY,
        },
    ])
    .with_sim_margin(margin);
    let mut w = crate::testutil::world(config);
    w.recenter_all(glam::DVec3::ZERO, &mut Vec::new());
    for li in 0..2 {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(li, c, &p).unwrap();
        }
    }
    // The traced box spans chunks -2..=2 (voxels -128..192) horizontally.
    let mut rng = Rng(seed);
    for _ in 0..600 {
        let v = IVec3::new(
            rng.below(320) as i32 - 128,
            rng.below(64) as i32,
            rng.below(320) as i32 - 128,
        );
        w.set_voxel(0, v, STONE).unwrap();
    }
    if junk {
        let lo = w.levels[0].origin * 64;
        let size = w.levels[0].dims.as_ivec3() * 64;
        for _ in 0..3000 {
            let v = lo
                + IVec3::new(
                    rng.below(size.x as u32) as i32,
                    rng.below(128) as i32,
                    rng.below(size.z as u32) as i32,
                );
            if !w.levels[0].in_trace_box(v >> 6) {
                w.set_voxel(0, v, STONE).unwrap();
            }
        }
    }
    w
}

#[test]
fn the_margin_is_loaded_but_never_traced() {
    for seed in 1..4 {
        let plain = world(0, seed, false);
        let wide = world(2, seed, true);
        assert_eq!(wide.levels[0].dims, UVec3::new(9, 4, 9));
        assert_eq!(wide.levels[0].trace_dims(), plain.levels[0].dims);
        assert_eq!(wide.levels[0].trace_origin(), plain.levels[0].origin);
        assert!(
            wide.level0_resident(IVec3::new(4, 0, -4)),
            "the margin is loaded"
        );
        let (fp, fw) = (ChunkDistances::build(&plain), ChunkDistances::build(&wide));
        let mut rng = Rng(seed * 7);
        for i in 0..400 {
            let origin = glam::Vec3::new(
                rng.f32() * 12.0 - 6.0,
                rng.f32() * 3.0 + 0.5,
                rng.f32() * 12.0 - 6.0,
            );
            let ray = Ray::new(origin, rng.unit());
            for (p, w) in [
                (TraceSkips::NONE, TraceSkips::NONE),
                (
                    TraceSkips {
                        jumps: Some(&fp),
                        ..TraceSkips::NONE
                    },
                    TraceSkips {
                        jumps: Some(&fw),
                        ..TraceSkips::NONE
                    },
                ),
            ] {
                let a = plain.trace_skipping(ray, 0.0, 200.0, 0, p);
                let b = wide.trace_skipping(ray, 0.0, 200.0, 0, w);
                assert_eq!(a.hit, b.hit, "seed {seed} ray {i}");
                assert_eq!(a.iterations, b.iterations, "seed {seed} ray {i}");
            }
        }
    }
}
