//! Brush edit tests.
use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::testutil::mat::{DIRT, STONE};

fn world() -> World {
    crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: glam::UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]))
}

#[test]
fn sphere_affects_exactly_the_voxels_inside() {
    let mut w = world();
    let e = Edit::Sphere {
        center: DVec3::new(0.3, -0.2, 0.1),
        radius: 1.3,
        material: STONE,
    };
    let range = w.apply_edit(&e).unwrap().unwrap();
    assert_eq!(range.min, IVec3::splat(-1));
    assert_eq!(range.max, IVec3::new(0, 0, 0));
    let inside: std::collections::HashSet<IVec3> = voxels_in_edit(&e).collect();
    let c = e_center_vox(&e);
    let r = 1.3 * 16.0;
    assert!(!inside.is_empty());
    for z in -30..30 {
        for y in -30..30 {
            for x in -30..30 {
                let v = IVec3::new(x, y, z);
                let expect = (v.as_vec3() + 0.5).distance(c) <= r;
                assert_eq!(inside.contains(&v), expect);
                assert_eq!(w.get_voxel(0, v) == STONE, expect, "voxel {v}");
            }
        }
    }
    // Interior bricks are stored as uniform refs, not pool entries.
    assert_eq!(
        w.brick_ref(0, IVec3::ZERO, 0).kind(),
        crate::refs::BrickRefKind::Uniform(STONE)
    );
    // Carve a smaller sphere out and check the count.
    let carve = Edit::Sphere {
        center: DVec3::new(0.3, -0.2, 0.1),
        radius: 0.5,
        material: 0,
    };
    w.apply_edit(&carve).unwrap();
    let carved = voxels_in_edit(&carve).count();
    let solid = (-30..30)
        .flat_map(|z| (-30..30).flat_map(move |y| (-30..30).map(move |x| IVec3::new(x, y, z))))
        .filter(|&v| w.get_voxel(0, v) != 0)
        .count();
    assert_eq!(solid, inside.len() - carved);
    // Removing everything returns the pools to empty.
    w.apply_edit(&Edit::Sphere {
        center: DVec3::new(0.3, -0.2, 0.1),
        radius: 2.0,
        material: 0,
    })
    .unwrap();
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
}

fn e_center_vox(e: &Edit) -> Vec3 {
    match *e {
        Edit::Sphere { center, .. } => (center * 16.0).as_vec3(),
        _ => unreachable!(),
    }
}

#[test]
fn box_edit_and_clipping() {
    let mut w = world();
    let e = Edit::Box {
        min: DVec3::new(0.0, 0.0, 0.0),
        max: DVec3::new(1.0, 0.5, 100.0),
        material: DIRT,
    };
    let r = w.apply_edit(&e).unwrap().unwrap();
    // Window is chunks -2..2 => voxels up to 127 in z.
    assert_eq!(r.max.z, 1);
    assert_eq!(w.get_voxel(0, IVec3::new(15, 7, 127)), DIRT);
    assert_eq!(w.get_voxel(0, IVec3::new(16, 7, 0)), 0);
    assert_eq!(w.get_voxel(0, IVec3::new(15, 8, 0)), 0);
    // Brick-aligned box: every brick is uniform.
    assert_eq!(w.bricks.used(), 0);
    let outside = Edit::Box {
        min: (Vec3::splat(100.0)).as_dvec3(),
        max: (Vec3::splat(101.0)).as_dvec3(),
        material: DIRT,
    };
    assert_eq!(w.apply_edit(&outside).unwrap(), None);
}

#[test]
fn cylinder_matches_brute_force_and_coverage_is_sound() {
    let mut w = world();
    let axis = Vec3::new(0.3, 1.0, -0.2).normalize();
    let e = Edit::Cylinder {
        center: DVec3::new(0.4, 0.1, -0.3),
        axis,
        radius: 0.9,
        half_height: 1.2,
        material: STONE,
    };
    w.apply_edit(&e).unwrap().unwrap();
    let (lo, hi) = e.bounds_m();
    let c = Vec3::new(0.4, 0.1, -0.3) * 16.0;
    let mut count = 0;
    for z in -40..40 {
        for y in -40..40 {
            for x in -40..40 {
                let v = IVec3::new(x, y, z);
                let d = v.as_vec3() + 0.5 - c;
                let h = d.dot(axis);
                let expect = h.abs() <= 1.2 * 16.0 && (d - axis * h).length() <= 0.9 * 16.0;
                assert_eq!(e.contains_voxel(v), expect, "voxel {v}");
                assert_eq!(w.get_voxel(0, v) == STONE, expect, "voxel {v}");
                if expect {
                    count += 1;
                    let p = (v.as_vec3() + 0.5) / 16.0;
                    assert!(
                        p.cmpge(lo.as_vec3()).all() && p.cmple(hi.as_vec3()).all(),
                        "bounds miss {v}"
                    );
                }
            }
        }
    }
    assert!(count > 1000);
    // Coverage never claims Outside/Inside wrongly.
    for bz in -6..6 {
        for by in -6..6 {
            for bx in -6..6 {
                let bmin = IVec3::new(bx, by, bz) * 8;
                let inside = (0..512)
                    .filter(|&i| e.contains_voxel(bmin + brick_coord(i).as_ivec3()))
                    .count();
                match e.local().coverage(bmin) {
                    Coverage::Outside => assert_eq!(inside, 0),
                    Coverage::Inside => assert_eq!(inside, 512),
                    Coverage::Partial => {}
                }
            }
        }
    }
}

#[test]
fn region_loaded_check() {
    let w = world();
    let e = Edit::Sphere {
        center: (Vec3::ZERO).as_dvec3(),
        radius: 0.5,
        material: STONE,
    };
    assert!(!w.edit_region_loaded(&e), "a fresh world is unloaded");
    let mut w = w;
    let range = ChunkRange {
        min: IVec3::splat(-1),
        max: IVec3::ZERO,
    };
    for c in range.iter() {
        w.insert_packed(0, c, &crate::PackedChunk::empty()).unwrap();
    }
    assert!(w.edit_region_loaded(&e));
}

#[test]
fn box_axis_masks_match_the_centre_test() {
    let mut x = 0x0BAD_5EEDu32;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    for round in 0..200 {
        let mut r = |s: f64| (next() % 100_000) as f64 / 100_000.0 * s - s / 2.0;
        let min = DVec3::new(r(400.0), r(40.0), r(400.0));
        let max = min + DVec3::new(r(8.0).abs(), r(8.0).abs(), r(8.0).abs());
        let e = Edit::Box {
            min,
            max,
            material: DIRT,
        }
        .local();
        let (lo, hi) = e.voxel_bounds();
        let bmin = ((lo + hi) >> 1) & !7;
        // The middle, the corners (partial bricks) and beside them.
        for b in [
            bmin,
            lo & !7,
            hi & !7,
            (lo & !7) - 8,
            bmin + IVec3::new(8, 0, -8),
        ] {
            let [mx, my, mz] = e.axis_masks(b).expect("a box");
            for i in 0..512usize {
                let c = crate::consts::brick_coord(i).as_ivec3();
                let fast = mx >> c.x & 1 != 0 && my >> c.y & 1 != 0 && mz >> c.z & 1 != 0;
                assert_eq!(fast, e.contains_voxel(b + c), "round {round} voxel {i}");
            }
        }
    }
}
