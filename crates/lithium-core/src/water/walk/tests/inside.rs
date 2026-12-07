//! The walk out of moving water from inside it (`walk::inside`), against
//! a marched ray.

use super::*;

/// Whether global point `p` (voxels) is in the columns' water (not the
/// falls'), or within `slack` of being so: under a surface of its brick
/// or of the one over it, over that span's floor.
fn in_column(m: &MovingWater, p: Vec3, slack: f32) -> bool {
    let gb = p.floor().as_ivec3() >> 3i32;
    (0..2).any(|up| {
        let b = gb + IVec3::Y * up;
        let l = p - (b * 8).as_vec3();
        let c = (Vec2::new(l.x, l.z) / SURFACE_CELL)
            .floor()
            .clamp(Vec2::ZERO, Vec2::ONE);
        let q = c.x as usize + 2 * c.y as usize;
        let f = (Vec2::new(l.x, l.z) - c * SURFACE_CELL) / SURFACE_CELL;
        m.surfaces(b).take(MOVING_CHAIN).any(|pg| {
            pg.cell(q).is_some_and(|floor| {
                l.y >= floor as f32 - slack && l.y < patch(pg.cell_corners(q, 1.0), f) + slack
            })
        })
    })
}

/// Whether global point `p` (voxels) is in the voxel layer under the
/// floor of a span of its brick or of the two over it: the ground the
/// water rests on, where the world's hit ends the walk.
fn bed(m: &MovingWater, p: Vec3) -> bool {
    let gb = p.floor().as_ivec3() >> 3i32;
    (0..3).any(|up| {
        let b = gb + IVec3::Y * up;
        let l = p - (b * 8).as_vec3();
        let c = (Vec2::new(l.x, l.z) / SURFACE_CELL)
            .floor()
            .clamp(Vec2::ZERO, Vec2::ONE);
        m.surfaces(b).take(MOVING_CHAIN).any(|pg| {
            pg.cell(c.x as usize + 2 * c.y as usize)
                .is_some_and(|floor| l.y < floor as f32 && l.y >= floor as f32 - 1.0)
        })
    })
}

/// From inside a river, the walk leaves the water where a marched ray
/// does: through a surface, by a side, or not before its end.
#[test]
fn the_walk_from_inside_leaves_where_a_marched_ray_leaves() {
    let mut rng = Rng(0x5EED_1234_ABCD_0077);
    let (mut surfaces, mut sides, mut within) = (0, 0, 0);
    for round in 0..4 {
        let (mut b, _) = river(&mut rng, round % 2 == 1);
        // A span that reaches under its brick has the page of the brick
        // below too where its side can be seen (the layout's rule): in
        // this river of ragged bricks, everywhere. The bricks without a
        // page are the next test's.
        for x in 4..12 {
            for z in -2..3 {
                let gb = IVec3::new(x, 0, z);
                let deep: Vec<HeightPage> =
                    b.0.surfaces(gb)
                        .filter(|p| (0..4).any(|q| p.cell(q).is_some_and(|f| f < 0)))
                        .collect();
                for p in deep {
                    let mut under = HeightPage::default();
                    for k in 0..9 {
                        let (now, before) = p.corner(k);
                        under.set_corner(k, now + 8 * HEIGHT_FIX, before + 8 * HEIGHT_FIX);
                        let (sx, sz) = p.slope(k);
                        under.set_slope(k, sx, sz);
                    }
                    for q in 0..4 {
                        if let Some(f) = p.cell(q).filter(|&f| f < 0) {
                            under.set_cell(q, f + 8);
                        }
                    }
                    b.surface(gb - IVec3::Y, under);
                }
            }
        }
        let m = b.0;
        let corner = (m.origin * 64).as_vec3();
        let mut tried = 0;
        while tried < 400 {
            let a = rng.point(Vec3::new(32.0, -8.0, -16.0), Vec3::new(96.0, 8.0, 24.0));
            if !in_column(&m, a, 0.0) {
                continue;
            }
            assert!(
                m.held(a - corner, 64).is_some(),
                "a point in the water is held: {a}"
            );
            tried += 1;
            let d =
                (rng.point(Vec3::splat(-1.0), Vec3::splat(1.0)) + Vec3::splat(1e-3)).normalize();
            // The marched ray: out of the water, or into the ground
            // under a floor (where the world's hit ends the walk). The
            // walk counts a point a hair over a patch as on it (the step
            // past a cell's side lands there), and the random pages do
            // not meet at their bricks' sides as the simulation's do: the
            // walk may leave anywhere from the strict march's end
            // (`first`) to the slack one's (`end`).
            let dt = 0.004;
            let (mut t, mut first, mut end, mut floor) = (0.0f32, None, None, false);
            while t < 40.0 {
                let p = a + d * t;
                if bed(&m, p) {
                    (end, floor) = (Some(t), true);
                    break;
                }
                if first.is_none() && !in_column(&m, p, 0.0) {
                    first = Some(t);
                }
                if !in_column(&m, p, 0.05) {
                    end = Some(t);
                    break;
                }
                t += dt;
            }
            let first = first.or(end);
            let t_max = if floor { end.unwrap_or(40.0) } else { 40.0 };
            // The walk's ray is in metres.
            let left = m.leave(ray(a, d), 0.0, t_max / VPM, tried % 2 == 0);
            let at = match left {
                Left::Surface { t, normal } => {
                    assert!(normal.y > 0.0, "an upward normal: {normal}");
                    surfaces += 1;
                    Some(t * VPM)
                }
                Left::Side { t } => {
                    sides += 1;
                    Some(t * VPM)
                }
                Left::Within => {
                    within += 1;
                    None
                }
                Left::NotIn => panic!("a point in the water is in it: {a} {d}"),
            };
            match (at, first, end) {
                (None, None, _) => {}
                (None, Some(_), _) if floor => {}
                // A side is found where the ray comes into the next
                // brick: up to a brick's width late where the water ends
                // inside a brick without a page.
                (Some(w), Some(lo), Some(hi)) => assert!(
                    w > lo - 0.3
                        && (floor
                            || w < hi
                                + 0.3
                                + 12.0 * f32::from(u8::from(matches!(left, Left::Side { .. })))),
                    "{a} {d}: the walk left at {w}, the march from {lo} to {hi} ({left:?})"
                ),
                (w, lo, hi) => {
                    panic!(
                        "{a} {d}: the walk {w:?} ({left:?}), the march {lo:?} to {hi:?} (ground {floor})"
                    )
                }
            }
        }
    }
    assert!(
        surfaces > 100 && sides > 100,
        "{surfaces} surfaces, {sides} sides, {within} within"
    );
}

/// A lake two bricks deep, 4 bricks square at bricks (4..8, -1..1, 0..4):
/// pages in the surface's row everywhere, and in the row under it only
/// along the lake's edge (where its side can be seen), as the layout
/// places them. Its surface stands 6 voxels up the top row.
fn deep_lake() -> MovingWater {
    let mut b = Build::new(IVec3::new(-1, -1, -1), UVec3::new(3, 2, 3));
    let page = |level: i32, floor: i32| {
        let mut p = HeightPage::default();
        for k in 0..9 {
            p.set_corner(k, level * HEIGHT_FIX, level * HEIGHT_FIX);
        }
        for q in 0..4 {
            p.set_cell(q, floor);
        }
        p
    };
    for x in 4..8 {
        for z in 0..4 {
            b.surface(IVec3::new(x, 0, z), page(6, -8));
            if x == 4 || x == 7 || z == 0 || z == 3 {
                b.surface(IVec3::new(x, -1, z), page(14, 0));
            }
        }
    }
    b.0.bounds = Some((IVec3::new(32, -8, 0), IVec3::new(64, 8, 32)));
    b.0
}

/// Deep in a lake, in a brick without a page: the point is in the water
/// by its column, and the walk leaves by the surface, by the lake's side,
/// or not at all.
#[test]
fn the_walk_from_deep_in_a_lake_crosses_bricks_without_pages() {
    let m = deep_lake();
    let a = Vec3::new(46.0, -5.0, 14.0);
    let at = |v: Vec3| m.depth((v / VPM).as_dvec3());
    assert!((at(a).expect("deep in the lake") - 11.0 / VPM).abs() < 1e-4);
    assert_eq!(at(Vec3::new(46.0, 7.0, 14.0)), None, "over the surface");
    assert_eq!(at(Vec3::new(70.0, -5.0, 14.0)), None, "beside the lake");
    // Up: the surface, 11 voxels over the point.
    match m.leave(ray(a, Vec3::new(0.3, 1.0, 0.1)), 0.0, 10.0, true) {
        Left::Surface { t, normal } => {
            let p = a + Vec3::new(0.3, 1.0, 0.1).normalize() * t * VPM;
            assert!((p.y - 6.0).abs() < 1e-2, "at the surface: {p}");
            assert!(normal.y > 0.99, "{normal}");
        }
        l => panic!("{l:?}"),
    }
    // Sideways: the lake's side at x 64, through the edge's pages.
    match m.leave(ray(a, Vec3::X), 0.0, 10.0, true) {
        Left::Side { t } => assert!((a.x + t * VPM - 64.0).abs() < 0.05, "{t}"),
        l => panic!("{l:?}"),
    }
    // Down to the bed: in the water all the way.
    assert_eq!(
        m.leave(ray(a, Vec3::NEG_Y), 0.0, 2.9 / VPM, true),
        Left::Within
    );
    // A ray that does not start in the water, when the caller does not
    // know.
    assert_eq!(
        m.leave(ray(Vec3::new(46.0, 7.5, 14.0), Vec3::X), 0.0, 1.0, false),
        Left::NotIn
    );
}

/// The depth of a point under a level river's surface, and none outside.
#[test]
fn a_point_under_a_river_has_its_depth() {
    let m = level_river();
    let at = |v: Vec3| m.depth((v / VPM).as_dvec3());
    assert!((at(Vec3::new(40.0, 2.0, 4.0)).expect("under the surface") - 4.0 / VPM).abs() < 1e-4);
    assert_eq!(at(Vec3::new(40.0, 6.5, 4.0)), None);
    assert_eq!(at(Vec3::new(20.0, 2.0, 4.0)), None);
    assert_eq!(MovingWater::default().depth(DVec3::ZERO), None);
}

/// A lake five bricks deep: pages in its top row, and down its edge
/// columns to the bed.
fn deeper_lake() -> MovingWater {
    let mut b = Build::new(IVec3::new(-1, -1, -1), UVec3::new(3, 2, 3));
    let page = |level: i32, floor: i32| {
        let mut p = HeightPage::default();
        for k in 0..9 {
            p.set_corner(k, level * HEIGHT_FIX, level * HEIGHT_FIX);
        }
        for q in 0..4 {
            p.set_cell(q, floor);
        }
        p
    };
    for x in 4..8 {
        for z in 0..4 {
            b.surface(IVec3::new(x, 0, z), page(6, -40));
            if x == 4 || x == 7 || z == 0 || z == 3 {
                for n in 1..=5 {
                    b.surface(IVec3::new(x, -n, z), page(6 + 8 * n, -40 + 8 * n));
                }
            }
        }
    }
    b.0.bounds = Some((IVec3::new(32, -40, 0), IVec3::new(64, 8, 32)));
    b.0
}

/// From a brick's corner, along its faces: the walk still finds the
/// surface (a camera on a brick boundary).
#[test]
fn the_walk_from_a_bricks_corner_finds_the_surface() {
    let m = deeper_lake();
    let a = Vec3::new(48.0, -24.0, 16.0);
    for dx in [
        -0.04f32, -0.02, -0.01, -0.003, -0.001, -0.0003, 0.0, 0.0003, 0.01,
    ] {
        for dy in [2.5f32, 3.0, 5.0, 20.0] {
            let d = Vec3::new(dx, dy, 1.0);
            match m.leave(ray(a, d), 0.0, 10.0, true) {
                Left::Surface { t, .. } => {
                    let p = a + d.normalize() * t * VPM;
                    assert!((p.y - 6.0).abs() < 1e-2, "{d}: at the surface: {p}");
                }
                l => panic!("{d}: {l:?}"),
            }
        }
    }
}
