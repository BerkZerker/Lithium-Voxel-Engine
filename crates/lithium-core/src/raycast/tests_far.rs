//! The anchored trace and brushes give the same results at 100 km and
//! 10,000 km as at the origin (translation by whole anchor lattices:
//! bit-identical).

use std::collections::BTreeSet;

use glam::{DVec3, IVec3, UVec3, Vec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::coords::ANCHOR_LATTICE_VOXELS;
use crate::edit::{Edit, voxels_in_edit};
use crate::packed::PackedChunk;
use crate::testutil::Rng;
use crate::testutil::mat::STONE;

/// Offsets in level 0 voxels: the origin, about 100 km and 10,000 km
/// (whole lattices), plus one off the lattice (whole level 1 chunks, so
/// the windows sit alike).
fn offsets() -> [IVec3; 4] {
    let l = ANCHOR_LATTICE_VOXELS;
    [
        IVec3::ZERO,
        IVec3::new(100 * l, 0, -100 * l),
        IVec3::new(-9766 * l, l, 9766 * l),
        IVec3::new(9766 * l + 128 * 7, 0, -128 * 3),
    ]
}

/// A two-level world around level 0 voxel `off`: random stone voxels
/// within 6 m of it above a stone floor at level 0, a stone floor at
/// level 1. The same relative world for every `off` (whole chunks).
fn world_at(off: IVec3, seed: u64) -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![
        LevelConfig {
            dims: UVec3::new(6, 4, 6),
            max_trace_distance: 12.0,
        },
        LevelConfig {
            dims: UVec3::new(6, 4, 6),
            max_trace_distance: f32::INFINITY,
        },
    ]));
    w.recenter_all(off.as_dvec3() / 16.0, &mut Vec::new());
    for li in 0..2 {
        let floor = (off.y >> (6 + li)) - 1;
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            let p = if c.y <= floor {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(li, c, &p).unwrap();
        }
    }
    let mut rng = Rng(seed);
    for _ in 0..400 {
        let r = IVec3::new(
            rng.below(192) as i32 - 96,
            rng.below(64) as i32,
            rng.below(192) as i32 - 96,
        );
        w.set_voxel(0, off + r, STONE).unwrap();
    }
    w
}

#[test]
fn far_rays_hit_what_rays_at_the_origin_hit() {
    let home = world_at(IVec3::ZERO, 7);
    for off in offsets() {
        let far = world_at(off, 7);
        let off_m = off.as_dvec3() / 16.0;
        let mut rng = Rng(11);
        let mut hits = 0;
        for _ in 0..500 {
            let o = rng.vec3(Vec3::new(-5.0, 0.5, -5.0), Vec3::new(5.0, 6.0, 5.0));
            let d = rng.unit();
            let a = home.trace(Ray::from_world(o.as_dvec3(), d), 0.0, 200.0);
            let b = far.trace(Ray::from_world(off_m + o.as_dvec3(), d), 0.0, 200.0);
            match (a.hit, b.hit) {
                (Some(x), Some(y)) => {
                    hits += 1;
                    let same = (x.t, x.normal, x.level, x.voxel)
                        == (y.t, y.normal, y.level, y.voxel - (off >> y.level as i32));
                    if off.x % ANCHOR_LATTICE_VOXELS == 0 {
                        assert!(same, "{off}: {x:?} vs {y:?}");
                    } else {
                        // Off the lattice: the same voxel, `t` within float noise.
                        assert_eq!(x.voxel, y.voxel - (off >> y.level as i32), "{off}");
                        assert!((x.t - y.t).abs() < 1e-3, "{off}: {} vs {}", x.t, y.t);
                    }
                }
                (x, y) => assert_eq!(x.is_some(), y.is_some(), "{off}: {x:?} vs {y:?}"),
            }
        }
        assert!(hits > 150, "{off}: only {hits} hits");
    }
}

#[test]
fn far_brushes_cover_what_brushes_at_the_origin_cover() {
    for off in offsets() {
        let off_m = off.as_dvec3() / 16.0;
        let mut rng = Rng(3);
        for _ in 0..40 {
            let c = rng.vec3(Vec3::splat(-3.0), Vec3::splat(3.0)).as_dvec3();
            let r = rng.range(0.2, 2.0);
            let shapes = |at: DVec3| {
                [
                    Edit::Sphere {
                        center: at + c,
                        radius: r,
                        material: STONE,
                    },
                    Edit::Box {
                        min: at + c,
                        max: at + c + r as f64,
                        material: STONE,
                    },
                    Edit::Cylinder {
                        center: at + c,
                        axis: Vec3::new(0.3, 1.0, -0.2).normalize(),
                        radius: r,
                        half_height: r * 0.7,
                        material: STONE,
                    },
                ]
            };
            for (a, b) in shapes(DVec3::ZERO).iter().zip(shapes(off_m).iter()) {
                let home: BTreeSet<[i32; 3]> = voxels_in_edit(a).map(|v| v.to_array()).collect();
                let far: BTreeSet<[i32; 3]> =
                    voxels_in_edit(b).map(|v| (v - off).to_array()).collect();
                assert!(!home.is_empty());
                if off.x % ANCHOR_LATTICE_VOXELS == 0 {
                    assert!(home == far, "{off}: {a:?}");
                } else {
                    // Off the lattice the anchor differs: voxel centres
                    // within float noise of the surface may flip.
                    let diff = home.symmetric_difference(&far).count();
                    assert!(
                        diff * 100 <= home.len(),
                        "{off}: {a:?}: {diff} of {}",
                        home.len()
                    );
                }
            }
        }
    }
}
