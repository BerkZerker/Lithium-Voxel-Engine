use glam::{DVec3, IVec3, UVec3, Vec3};

use super::*;
use crate::PackedChunk;
use crate::config::{LevelConfig, WorldConfig};
use crate::object::{ObjectState, pack_dense};
use crate::testutil::mat::{GRASS_BLADE, STONE};

/// 32 x 16 x 32 m, flat stone floor at y = 0 with a 0.25 m step at
/// x >= 2 and a wall at x >= 6.
fn world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(8, 4, 8),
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
    for z in -32..32 {
        for x in 32..96 {
            for y in 0..4 {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
        for x in 96..100 {
            for y in 0..64 {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
    }
    w
}

/// A 1 m stone cube object resting with its min corner at `min` (metres).
fn crate_at(w: &mut World, min: Vec3) -> ObjectId {
    let cube = pack_dense(|v| {
        if v.cmplt(IVec3::splat(16)).all() {
            STONE
        } else {
            0
        }
    });
    let state = ObjectState::at((min + Vec3::splat(0.5)).as_dvec3(), IVec3::ZERO);
    w.add_object(&cube, state).unwrap()
}

const W: f32 = 0.6;
const H: f32 = 1.8;
const STEP: f32 = 0.5;

#[test]
fn a_box_slides_steps_up_and_stops_at_walls() {
    let w = world();
    let mut s = Sweep::default();
    // Falls 3 m onto the floor.
    let b = Aabb::standing(Vec3::new(0.0, 3.0, 0.0), W, H);
    sweep_aabb(
        &w,
        b,
        Vec3::new(0.0, -4.0, 0.0),
        SweepOptions::default(),
        &mut s,
    )
    .unwrap();
    assert!(s.landed(Vec3::NEG_Y));
    assert!(s.aabb.min.y.abs() < 1e-3, "on the floor: {:?}", s.aabb);
    // Forward without a step height: stopped by the 0.25 m step.
    let b = s.aabb;
    sweep_aabb(&w, b, Vec3::X * 5.0, SweepOptions::default(), &mut s).unwrap();
    assert!(s.blocked[0] && !s.stepped);
    assert!((s.aabb.max.x - 2.0).abs() < 1e-3, "{:?}", s.aabb);
    // With a step height: up the step, then stopped by the wall.
    let opts = SweepOptions {
        step_height: STEP,
        ..Default::default()
    };
    let mut b = s.aabb;
    for _ in 0..10 {
        sweep_aabb(&w, b, Vec3::new(0.5, -0.01, 0.0), opts, &mut s).unwrap();
        b = s.aabb;
    }
    assert!((b.min.y - 0.25).abs() < 1e-3, "stepped up: {b:?}");
    assert!((b.max.x - 6.0).abs() < 1e-3, "at the wall: {b:?}");
    assert!(s.blocked[0] && s.contacts.is_empty());
}

#[test]
fn objects_block_the_box_and_are_reported() {
    let mut w = world();
    let id = crate_at(&mut w, Vec3::new(-3.0, 0.0, -0.5));
    let serial = w.objects.get(id).unwrap().serial;
    let mut s = Sweep::default();
    let b = Aabb::standing(Vec3::new(-0.5, 0.0, 0.0), W, H);
    sweep_aabb(&w, b, Vec3::X * -3.0, SweepOptions::default(), &mut s).unwrap();
    assert!(s.blocked[0]);
    assert!(
        (s.aabb.min.x - -2.0).abs() < 1e-3,
        "at the crate's face: {:?}",
        s.aabb
    );
    assert_eq!(s.contacts.len(), 1);
    let c = s.contacts[0];
    assert_eq!((c.serial, c.normal), (serial, Vec3::X));
    assert_eq!(w.objects.find(serial), Some(id));
    assert!((c.point.x - (-2.0 - 1.0 / 32.0)).abs() < 1e-6 && c.point.y > 0.0 && c.point.y < 1.0);
    // Ignoring objects, the box passes through.
    let opts = SweepOptions {
        objects: false,
        ..Default::default()
    };
    sweep_aabb(&w, b, Vec3::X * -3.0, opts, &mut s).unwrap();
    assert!(!s.blocked[0] && s.contacts.is_empty());
    let inside = Aabb::standing(Vec3::new(-2.5, 0.0, 0.0), 0.2, 0.5);
    assert!(!aabb_free(&w, &inside, true, &mut s));
    assert!(aabb_free(&w, &inside, false, &mut s));
}

#[test]
fn a_box_lands_on_an_object_and_steps_onto_a_low_one() {
    let mut w = world();
    let id = crate_at(&mut w, Vec3::new(-3.0, 0.0, -0.5));
    let mut s = Sweep::default();
    let b = Aabb::standing(Vec3::new(-2.5, 3.0, 0.0), W, H);
    sweep_aabb(&w, b, Vec3::NEG_Y * 4.0, SweepOptions::default(), &mut s).unwrap();
    assert!(s.landed(Vec3::NEG_Y));
    assert!(
        (s.aabb.min.y - 1.0).abs() < 1e-3,
        "on the crate: {:?}",
        s.aabb
    );
    assert_eq!(
        Some(s.contacts[0].serial),
        w.objects.get(id).map(|o| o.serial)
    );
    assert_eq!(s.contacts[0].normal, Vec3::Y);
    // A 0.25 m slab object is climbed like a terrain step.
    let slab = pack_dense(|v| {
        if v.x < 16 && v.y < 4 && v.z < 16 {
            STONE
        } else {
            0
        }
    });
    w.add_object(
        &slab,
        ObjectState::at(DVec3::new(-5.5, 0.125, 3.5), IVec3::ZERO),
    )
    .unwrap();
    let opts = SweepOptions {
        step_height: STEP,
        ..Default::default()
    };
    let mut b = Aabb::standing(Vec3::new(-3.0, 0.0, 3.5), W, H);
    for _ in 0..6 {
        sweep_aabb(&w, b, Vec3::new(-0.4, -0.01, 0.0), opts, &mut s).unwrap();
        b = s.aabb;
    }
    assert!((b.min.y - 0.25).abs() < 1e-3, "on the slab: {b:?}");
}

#[test]
fn unloaded_terrain_refuses_the_sweep() {
    let mut w = world();
    w.evict_chunk(0, IVec3::new(0, -1, 0));
    let mut s = Sweep::default();
    let b = Aabb::standing(Vec3::new(0.5, 3.0, 0.5), W, H);
    let r = sweep_aabb(&w, b, Vec3::NEG_Y * 4.0, SweepOptions::default(), &mut s);
    assert_eq!(r, Err(SweepError::Unloaded));
    assert_eq!(s.aabb, b);
    assert!(aabb_free(&w, &b, true, &mut s));
}

/// A replay's walker stops where the recorded run had not loaded, though
/// the replay has: the sweep asks the load track too.
#[test]
fn a_replayed_load_track_refuses_the_sweep() {
    let mut w = world();
    let mut s = Sweep::default();
    let b = Aabb::standing(Vec3::new(0.5, 3.0, 0.5), W, H);
    let down = Vec3::NEG_Y * 4.0;
    let loaded: Vec<IVec3> = w.levels[0].window_coords().collect();
    let track = |skip: Option<IVec3>| {
        loaded
            .iter()
            .filter(|&&c| Some(c) != skip)
            .map(|&coord| crate::residency::ResidencyEvent {
                step: 0,
                coord,
                loaded: true,
            })
            .collect()
    };
    w.residency.replay(track(Some(IVec3::new(0, -1, 0))));
    w.residency_step();
    let r = sweep_aabb(&w, b, down, SweepOptions::default(), &mut s);
    assert_eq!(r, Err(SweepError::Unloaded));
    w.residency.replay(track(None));
    w.residency_step();
    assert!(sweep_aabb(&w, b, down, SweepOptions::default(), &mut s).is_ok());
}

#[test]
fn impulses_move_and_wake_objects() {
    let mut w = world();
    let id = crate_at(&mut w, Vec3::new(-3.0, 0.0, -0.5));
    w.objects.get_mut(id).unwrap().sleeping = true;
    let o = w.objects.get(id).unwrap();
    let (m, p) = (o.mass, o.state.position);
    // Pushed along -x at its centre's height but 0.3 m off to the side.
    let at = p + DVec3::new(0.5, 0.0, 0.3);
    let serial = o.serial;
    assert!(w.apply_impulse(serial, Vec3::NEG_X * m, at));
    let o = w.objects.get(id).unwrap();
    assert!(!o.sleeping);
    assert!((o.state.velocity - Vec3::NEG_X).length() < 1e-5);
    assert!(
        o.state.angular_velocity.y < 0.0,
        "turned: {}",
        o.state.angular_velocity
    );
}

#[test]
fn foliage_never_blocks_or_lifts_the_box() {
    // A 1 m deep field of grass blades over the floor: the box walks
    // through it at floor level and never steps onto a blade.
    let mut w = world();
    for z in -32..32 {
        for x in -32..32 {
            for y in 0..16 {
                w.set_voxel(0, IVec3::new(x, y, z), GRASS_BLADE).unwrap();
            }
        }
    }
    let b = Aabb::standing(Vec3::new(-1.0, 0.0, 0.0), 0.6, 1.8);
    let mut out = Sweep::default();
    assert!(aabb_free(&w, &b, true, &mut out));
    let options = SweepOptions {
        step_height: 0.5,
        ..Default::default()
    };
    sweep_aabb(&w, b, Vec3::new(0.5, -0.1, 0.0), options, &mut out).unwrap();
    assert_eq!(out.blocked, [false, true, false], "{out:?}");
    assert!(!out.stepped);
    let feet = out.aabb.feet();
    assert!((feet.x + 0.5).abs() < 1e-4 && feet.y.abs() < 1e-3, "{feet}");
}

/// Water does not stop a swept box (the player wades in and sinks to the
/// bed); glass does.
#[test]
fn boxes_sink_through_water_and_stop_on_glass() {
    use crate::testutil::mat::{GLASS, WATER};
    let mut w = world();
    for z in -40..-20 {
        for x in -40..-20 {
            for y in 0..16 {
                w.set_voxel(0, IVec3::new(x, y, z), WATER).unwrap();
            }
            w.set_voxel(0, IVec3::new(x + 30, 0, z), GLASS).unwrap();
        }
    }
    let mut s = Sweep::default();
    let wet = Aabb::standing(Vec3::new(-1.9, 2.0, -1.9), 0.4, 1.7);
    sweep_aabb(
        &w,
        wet,
        Vec3::new(0.0, -3.0, 0.0),
        SweepOptions::default(),
        &mut s,
    )
    .unwrap();
    assert!(s.landed(Vec3::NEG_Y));
    assert!(
        s.aabb.feet().y.abs() < 0.01,
        "on the stone bed: {:?}",
        s.aabb.feet()
    );
    let dry = Aabb::standing(Vec3::new(-0.1, 2.0, -1.9), 0.1, 1.7);
    sweep_aabb(
        &w,
        dry,
        Vec3::new(0.0, -3.0, 0.0),
        SweepOptions::default(),
        &mut s,
    )
    .unwrap();
    assert!(
        (s.aabb.feet().y - 1.0 / 16.0).abs() < 0.01,
        "on the glass: {:?}",
        s.aabb.feet()
    );
}
