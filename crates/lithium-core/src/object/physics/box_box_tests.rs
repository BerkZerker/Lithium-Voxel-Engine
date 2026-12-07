//! The exact box-box contacts.

use glam::{Mat3, Vec3};

use super::box_box::{BoxShape, collide};

fn cuboid(centre: Vec3, axes: Mat3, half: Vec3) -> BoxShape {
    BoxShape { centre, axes, half }
}

/// A box resting on another face to face: four points at the corners of
/// the overlap, the normal out of the lower box (`b`) up into `a`.
#[test]
fn stacked_boxes_touch_at_four_corners() {
    let half = Vec3::new(0.25, 0.125, 0.125);
    let a = cuboid(Vec3::ZERO, Mat3::IDENTITY, half);
    let b = cuboid(Vec3::new(0.1, -0.24, 0.0), Mat3::IDENTITY, half);
    let m = collide(&a, &b).expect("overlapping");
    assert!((m.normal - Vec3::Y).length() < 1e-6, "{:?}", m.normal);
    let points: Vec<_> = m.iter().collect();
    assert_eq!(points.len(), 4);
    for p in &points {
        assert!((p.depth - 0.01).abs() < 1e-5, "{p:?}");
        assert!((p.at.y - -0.12).abs() < 1e-5, "midway between faces: {p:?}");
        assert!(p.at.x >= -0.15 - 1e-5 && p.at.x <= 0.25 + 1e-5);
    }
}

/// Boxes apart along any axis, including an edge axis, do not touch.
#[test]
fn separated_boxes_do_not_touch() {
    let half = Vec3::splat(0.25);
    let a = cuboid(Vec3::ZERO, Mat3::IDENTITY, half);
    let b = cuboid(Vec3::new(0.51, 0.0, 0.0), Mat3::IDENTITY, half);
    assert!(collide(&a, &b).is_none());
    // Two boxes turned 45 degrees about crossing axes: their face boxes
    // overlap but their edges pass 1 cm apart.
    let ra = Mat3::from_rotation_z(std::f32::consts::FRAC_PI_4);
    let rb = Mat3::from_rotation_x(std::f32::consts::FRAC_PI_4);
    let reach = 0.25 * std::f32::consts::SQRT_2;
    let a = cuboid(Vec3::ZERO, ra, half);
    let b = cuboid(Vec3::new(0.0, 2.0 * reach + 0.01, 0.0), rb, half);
    assert!(collide(&a, &b).is_none());
}

/// Two boxes turned to cross edge on edge touch at one point between the
/// edges, along the edges' common normal.
#[test]
fn crossed_edges_touch_at_one_point() {
    let half = Vec3::splat(0.25);
    let ra = Mat3::from_rotation_z(std::f32::consts::FRAC_PI_4);
    let rb = Mat3::from_rotation_x(std::f32::consts::FRAC_PI_4);
    let reach = 0.25 * std::f32::consts::SQRT_2;
    let a = cuboid(Vec3::ZERO, ra, half);
    let b = cuboid(Vec3::new(0.0, 2.0 * reach - 0.01, 0.0), rb, half);
    let m = collide(&a, &b).expect("touching");
    assert!((m.normal - Vec3::NEG_Y).length() < 1e-4, "{:?}", m.normal);
    let points: Vec<_> = m.iter().collect();
    assert_eq!(points.len(), 1);
    assert!((points[0].depth - 0.01).abs() < 1e-4, "{:?}", points[0]);
    assert!((points[0].at - Vec3::new(0.0, reach - 0.005, 0.0)).length() < 1e-4);
}

/// A small box tilted on a large one: at most four points, every one
/// inside both boxes' face extents, with positive depth.
#[test]
fn a_tilted_box_keeps_at_most_four_points() {
    let a = cuboid(Vec3::ZERO, Mat3::IDENTITY, Vec3::new(1.0, 0.1, 1.0));
    let tilt = Mat3::from_rotation_y(0.3) * Mat3::from_rotation_x(0.02);
    let b = cuboid(Vec3::new(0.2, 0.19, -0.1), tilt, Vec3::new(0.3, 0.1, 0.2));
    let m = collide(&a, &b).expect("touching");
    assert!(m.normal.y < -0.99, "{:?}", m.normal);
    let points: Vec<_> = m.iter().collect();
    assert!((1..=4).contains(&points.len()), "{points:?}");
    for p in points {
        assert!(p.depth > 0.0 && p.at.x.abs() <= 1.0 && p.at.z.abs() <= 1.0);
    }
}
