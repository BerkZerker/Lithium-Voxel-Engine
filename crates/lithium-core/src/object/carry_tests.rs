//! Carrying: the drive holds an object at its target without letting it
//! sleep or stamp, contacts still stop it, and a release throws or drops
//! it (`object::carry`).

use glam::{DVec3, IVec3, UVec3, Vec3};

use super::carry::{CarryRefusal, CarrySettings, drive_velocity};
use super::physics::{ObjectPhysics, PhysicsSettings};
use super::{ObjectState, pack_dense};
use crate::config::{LevelConfig, WorldConfig};
use crate::session::Push;
use crate::testutil::mat::STONE;
use crate::{PackedChunk, World};

/// One level of 4^3 chunks (-8..8 m), stone below y = 0, calm air.
fn flat_world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    w.wind = crate::wind::WindField::new(crate::wind::WindSettings::default().calm());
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

/// A 0.5 m stone cube resting on the ground near the origin; its serial.
fn cube_on_ground(w: &mut World) -> u64 {
    let cube = pack_dense(|v| {
        if v.cmplt(IVec3::splat(8)).all() {
            STONE
        } else {
            0
        }
    });
    let id = w
        .add_object(
            &cube,
            ObjectState::at(DVec3::new(0.5, 0.26, 0.5), IVec3::ZERO),
        )
        .unwrap();
    w.objects.get(id).unwrap().serial
}

/// `steps` steps with `push` applied before each (as the session does).
fn run(w: &mut World, p: &mut ObjectPhysics, steps: u32, push: Option<Push>) {
    let g = p.settings.gravity;
    for _ in 0..steps {
        w.carried.clear();
        if let Some(push) = push {
            w.apply_push(&push, g);
        }
        p.step(w);
        w.clock.advance();
    }
}

fn state(w: &World, serial: u64) -> ObjectState {
    w.object(serial).unwrap().state
}

#[test]
fn a_held_object_reaches_its_target_and_never_sleeps() {
    let mut w = flat_world();
    let serial = cube_on_ground(&mut w);
    let mut p = ObjectPhysics::new(PhysicsSettings::default());
    let target = DVec3::new(1.0, 1.5, -0.5);
    let hold = Push::Hold { serial, target };
    // Ten seconds held still: far past the sleep and stamp timers.
    run(&mut w, &mut p, 1200, Some(hold));
    let s = state(&w, serial);
    assert!(s.position.distance(target) < 0.01, "{}", s.position);
    assert!(s.velocity.length() < 0.05);
    let o = w.object(serial).unwrap();
    assert!(!o.sleeping);
    let mut proposals = Vec::new();
    p.proposals(&w, &mut proposals);
    assert!(proposals.is_empty(), "a held object is never stamped");
    assert_eq!(w.carry_target(serial), Some(target));
}

#[test]
fn the_ground_stops_a_held_object() {
    // Held at a point inside the ground: it presses on the ground and
    // stays on it.
    let mut w = flat_world();
    let serial = cube_on_ground(&mut w);
    let mut p = ObjectPhysics::new(PhysicsSettings::default());
    let hold = Push::Hold {
        serial,
        target: DVec3::new(0.5, -1.0, 0.5),
    };
    run(&mut w, &mut p, 240, Some(hold));
    let y = state(&w, serial).position.y;
    assert!((0.2..0.3).contains(&y), "on the ground, not in it: {y}");
}

#[test]
fn a_release_throws_or_drops() {
    let lifted = || {
        let mut w = flat_world();
        let serial = cube_on_ground(&mut w);
        let mut p = ObjectPhysics::new(PhysicsSettings::default());
        let up = Push::Hold {
            serial,
            target: DVec3::new(0.5, 2.0, 0.5),
        };
        run(&mut w, &mut p, 240, Some(up));
        (w, p, serial)
    };
    let (mut w, mut p, serial) = lifted();
    let (mut thrown, mut q, _) = lifted();
    // Dropped: at rest, then it falls back to the ground.
    run(
        &mut w,
        &mut p,
        1,
        Some(Push::Release {
            serial,
            velocity: Vec3::ZERO,
        }),
    );
    assert!(state(&w, serial).velocity.length() < 0.1);
    run(&mut w, &mut p, 240, None);
    let s = state(&w, serial);
    assert!(s.position.y < 0.3, "it fell: {}", s.position);
    assert!((s.position.x - 0.5).abs() < 0.05, "straight down");
    // Thrown along +x at 8 m/s: it flies off that way.
    let throw = Push::Release {
        serial,
        velocity: Vec3::new(8.0, 0.0, 0.0),
    };
    run(&mut thrown, &mut q, 1, Some(throw));
    run(&mut thrown, &mut q, 30, None);
    assert!(state(&thrown, serial).position.x > 2.0);
}

#[test]
fn holds_on_missing_objects_do_nothing() {
    let mut w = flat_world();
    let serial = cube_on_ground(&mut w);
    let before = w.state_hash();
    for push in [
        Push::Hold {
            serial: serial + 99,
            target: DVec3::ONE,
        },
        Push::Release {
            serial: serial + 99,
            velocity: Vec3::X,
        },
    ] {
        w.apply_push(&push, Vec3::NEG_Y * 9.81);
    }
    assert_eq!(w.state_hash(), before);
    assert!(w.carried.is_empty());
}

#[test]
fn the_drive_is_bounded() {
    let g = Vec3::new(0.0, -9.81, 0.0);
    let far = drive_velocity(DVec3::ZERO, Vec3::ZERO, DVec3::new(100.0, 0.0, 0.0), g);
    let dt = crate::clock::STEP_SECONDS;
    // One step changes the speed by at most the acceleration cap, plus
    // what cancels gravity.
    assert!((far + g * dt).length() <= super::carry::CARRY_MAX_ACCEL_M_S2 * dt + 1e-4);
    // Near the target the gravity term holds it up exactly.
    let here = drive_velocity(DVec3::ONE, Vec3::ZERO, DVec3::ONE, g);
    assert!((here + g * dt).length() < 1e-6);
}

#[test]
fn the_settings_refuse_heavy_and_large_objects() {
    let mut w = flat_world();
    let serial = cube_on_ground(&mut w);
    let o = w.object(serial).unwrap();
    let s = CarrySettings::default();
    assert_eq!(s.allows(o), Ok(()));
    let light = CarrySettings {
        max_mass_kg: o.mass * 0.5,
        ..s
    };
    assert!(matches!(light.allows(o), Err(CarryRefusal::TooHeavy(_))));
    let small = CarrySettings {
        max_size_m: 0.25,
        ..s
    };
    assert!(matches!(small.allows(o), Err(CarryRefusal::TooLarge(_))));
    // A throw gives its energy: lighter flies faster, within the limits.
    assert!(s.throw_speed(10.0) > s.throw_speed(100.0));
    assert_eq!(s.throw_speed(1e6), s.min_throw_m_s);
    assert_eq!(s.throw_speed(1e-6), s.max_throw_m_s);
    assert!((s.distance_m(o) - (s.gap_m + 0.25)).abs() < 1e-4);
    assert!(s.check().is_ok());
    assert!(
        CarrySettings {
            min_throw_m_s: 30.0,
            ..s
        }
        .check()
        .is_err()
    );
}
