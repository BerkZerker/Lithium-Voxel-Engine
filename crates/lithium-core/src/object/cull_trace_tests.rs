//! The CPU tracer's object broad phase against the loop over every
//! object.

use glam::{DVec3, IVec3, Quat, UVec3, Vec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::testutil::Rng;
use crate::testutil::mat::STONE;
use crate::{Ray, World};

/// An empty one-level world with `n` small objects (balls and 8x4x4
/// bricks) at random poses over 24 x 6 x 24 m, and one far away.
fn many_objects(n: usize, rng: &mut Rng) -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(4, 1, 4),
        max_trace_distance: f32::INFINITY,
    }]));
    let ball = solid_sphere(0.2, STONE);
    let brick = pack_dense(|v| {
        let ok = (28..36).contains(&v.x) && (30..34).contains(&v.y) && (30..34).contains(&v.z);
        if ok { STONE } else { 0 }
    });
    for i in 0..n {
        let p = DVec3::new(
            rng.range(-12.0, 12.0) as f64,
            rng.range(0.0, 6.0) as f64,
            rng.range(-12.0, 12.0) as f64,
        );
        let mut s = ObjectState::at(p, IVec3::ZERO);
        s.rotation = Quat::from_euler(
            glam::EulerRot::YXZ,
            rng.range(-3.0, 3.0),
            rng.range(-1.5, 1.5),
            rng.range(-3.0, 3.0),
        );
        let shape = if i % 2 == 0 { &ball } else { &brick };
        w.add_object(shape, s).expect("pool room");
    }
    let far = ObjectState::at(DVec3::new(180.0, 2.0, -40.0), IVec3::ZERO);
    w.add_object(&ball, far).expect("pool room");
    w
}

fn rays(rng: &mut Rng, n: usize) -> Vec<Ray> {
    (0..n)
        .map(|_| {
            let o = Vec3::new(
                rng.range(-16.0, 16.0),
                rng.range(-2.0, 8.0),
                rng.range(-16.0, 16.0),
            );
            let d = Vec3::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            );
            Ray::from_world(o.as_dvec3(), d)
        })
        .collect()
}

/// Every ray's hit through the broad phase is the loop's (step counts
/// aside: the objects walked depend on the order).
fn assert_same(w: &World, rays: &[Ray]) -> usize {
    let mut hits = 0;
    for (i, &r) in rays.iter().enumerate() {
        let a = w.trace_objects(r, 0.0, 200.0).hit;
        let b = w.trace_objects_brute(r, 0.0, 200.0).hit;
        let strip =
            |h: Option<crate::raycast::Hit>| h.map(|h| crate::raycast::Hit { iterations: 0, ..h });
        assert_eq!(strip(a), strip(b), "ray {i}");
        hits += a.is_some() as usize;
    }
    hits
}

#[test]
fn the_broad_phase_finds_the_hits_of_the_loop_over_every_object() {
    let mut rng = Rng(0xB2B3);
    let mut w = many_objects(400, &mut rng);
    let rays = rays(&mut rng, 3000);
    let hits = assert_same(&w, &rays);
    assert!(hits > 100, "{hits} hits");

    // Moving objects (through `get_mut`) rebuilds the grid.
    let ids = w.objects.ids();
    for &id in ids.iter().step_by(3) {
        let o = w.objects.get_mut(id).expect("live");
        o.state.position.y += 1.5;
        o.state.position.x -= 0.7;
    }
    assert_same(&w, &rays);

    // Removing objects too.
    for &id in ids.iter().skip(1).step_by(2) {
        w.remove_object(id);
    }
    assert_same(&w, &rays);
}

/// A clone traces like its original, and the original's grid does not
/// follow the clone's changes.
#[test]
fn a_clone_builds_its_own_grid() {
    let mut rng = Rng(7);
    let w = many_objects(100, &mut rng);
    let rays = rays(&mut rng, 800);
    assert_same(&w, &rays);
    let mut c = w.clone();
    assert_same(&c, &rays);
    for id in c.objects.ids() {
        c.objects.get_mut(id).expect("live").state.position.z += 2.0;
    }
    assert_same(&c, &rays);
    assert_same(&w, &rays);
}
