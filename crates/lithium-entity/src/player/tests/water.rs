//! The swimmer and the water's own motion: a flow carries a swimmer, and
//! under the sea's waves the swimmer is in the water by the drawn surface
//! and rides it.

use glam::IVec2;
use lithium_core::flow::FlowSampler;
use lithium_core::sea::{SeaParams, SeaPlace};

use super::*;

/// [`world`] with a pool 12 m across and 4 m deep, its surface at y 0.
fn pool() -> World {
    let mut w = world();
    for z in -96..96 {
        for x in -96..96 {
            for y in -64..0 {
                w.set_voxel(0, IVec3::new(x, y, z), WATER).unwrap();
            }
        }
    }
    w
}

#[derive(Debug)]
struct Current;

impl FlowSampler for Current {
    fn name(&self) -> &str {
        "current"
    }
    fn velocity(&self, _: &World, _: DVec3) -> Option<Vec3> {
        Some(Vec3::new(0.5, 0.0, 0.0))
    }
}

#[test]
fn a_current_carries_a_swimmer() {
    let mut w = pool();
    w.flow = std::sync::Arc::new(Current);
    let mut r = Rig::at(DVec3::new(0.0, -1.2, 0.0), 0.0);
    r.step(&mut w, 2 * STEPS);
    assert!(r.player.in_liquid);
    // Two seconds at 0.5 m/s, less the quarter second it takes to be
    // taken along.
    let x = r.feet().x;
    assert!((0.75..1.0).contains(&x), "carried {x}");
    assert!((r.player.water.x - 0.5).abs() < 0.01, "{}", r.player.water);
    assert!(r.feet().z.abs() < 1e-3);
    // A walker the pack tells the water not to carry stays.
    let mut still = Rig::at(DVec3::new(0.0, -1.2, 0.0), 0.0);
    still.config.walker.water_carry = 0.0;
    still.step(&mut w, 2 * STEPS);
    assert!(still.feet().x.abs() < 1e-3, "{}", still.feet());
}

#[test]
fn a_swimmer_rides_the_swell() {
    let params = SeaParams {
        height_m: 1.0,
        swell: 1.0,
        swell_steepness: 0.03,
        ..SeaParams::default()
    };
    let mut w = pool();
    let mut r = Rig::at(DVec3::new(0.0, -0.7, 0.0), 0.0);
    r.set(|i| i.up = true);
    // The chest's height over the feet, and over the surface each step.
    let chest = 0.35 * 1.8;
    let (mut lo, mut hi, mut worst) = (f32::MAX, f32::MIN, 0.0f32);
    for step in 0..(12 * STEPS) as u64 {
        w.waves.prepare_for(&params, step);
        r.step(&mut w, 1);
        let p = r.transform.position;
        let v = (p * 16.0).floor().as_ivec3();
        let place = SeaPlace::at(&w, IVec2::new(v.x, v.z), v.y, 200).expect("in the pool");
        let surface = w.waves.surface(&place, p.x, p.z).y / 16.0;
        if step > 2 * STEPS as u64 {
            lo = lo.min(surface);
            hi = hi.max(surface);
            worst = worst.max((p.y as f32 + chest - surface).abs());
        }
    }
    // The swell stands over half a metre crest to trough; the swimmer,
    // holding up, keeps its chest at the surface.
    assert!(hi - lo > 0.5, "the swell: {lo} to {hi}");
    assert!(worst < 0.2, "chest off the surface by {worst}");
}
