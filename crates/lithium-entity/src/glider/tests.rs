//! The wing's numbers, the flight in free air for each steering, and
//! the glider in a world: opening, closing, landing, sliding and
//! crashing.

use glam::{DVec3, IVec3, Quat, UVec3, Vec3};
use lithium_core::PackedChunk;
use lithium_core::World;
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::sweep::Sweep;
use lithium_core::testutil::mat::STONE;

use super::*;
use crate::config::PlayerConfig;
use crate::player::{Control, Controller, MoveMode};
use crate::store::Transform;
use crate::walker::Walker;

const G: f32 = 20.0;
const STEPS: u32 = STEPS_PER_SECOND;

fn level(heading: f32, speed: f32) -> GliderState {
    let attitude = Quat::from_rotation_y(heading);
    GliderState {
        open: true,
        attitude,
        previous_attitude: attitude,
        velocity: attitude * Vec3::NEG_Z * speed,
        ..Default::default()
    }
}

fn input(steering: Steering) -> PlayerInput {
    PlayerInput {
        steering,
        ..Default::default()
    }
}

/// `seconds` of free flight; returns the distance flown and the height
/// lost.
fn fly_for(s: &mut GliderState, i: &PlayerInput, wind: Vec3, seconds: f32) -> (f32, f32) {
    let p = GliderParams::default();
    let mut at = Vec3::ZERO;
    for _ in 0..(seconds * STEPS as f32) as u32 {
        fly(s, &p, G, i, wind, false);
        at += s.velocity * DT;
    }
    (at.x.hypot(at.z), -at.y)
}

fn heading(s: &GliderState) -> f32 {
    let n = s.attitude * Vec3::NEG_Z;
    (-n.x).atan2(-n.z)
}

#[test]
fn the_wing_has_the_glide_ratio_and_stalls() {
    let p = GliderParams::default();
    let w = Wing::new(&p, G);
    let (cl, cd) = w.coefficients(w.trim);
    assert!((cl / cd - p.glide_ratio).abs() < 0.05, "L/D {}", cl / cd);
    let (top, _) = w.coefficients(w.stall);
    assert!((top - CL_MAX).abs() < 1e-3);
    let (past, drag) = w.coefficients(w.stall + STALL_FALL);
    assert!(
        past < 0.5 * CL_MAX && drag > 0.15,
        "lift {past} drag {drag}"
    );
    let (neg, _) = w.coefficients(-w.trim);
    assert!((neg + cl).abs() < 1e-6, "lift is odd in alpha");
}

/// Hands off, every steering settles to the best glide: about 10:1 at
/// about 18 m/s, from a launch too slow and pointing level.
#[test]
fn hands_off_settles_to_the_best_glide() {
    for steering in Steering::ALL {
        let mut s = level(0.0, 12.0);
        let mut i = input(steering);
        i.pitch = -0.04;
        fly_for(&mut s, &i, Vec3::ZERO, 20.0);
        let (run, drop) = fly_for(&mut s, &i, Vec3::ZERO, 10.0);
        let speed = s.velocity.length();
        assert!(
            (8.5..11.5).contains(&(run / drop)),
            "{steering:?}: {run}/{drop}"
        );
        assert!((15.0..21.0).contains(&speed), "{steering:?}: {speed} m/s");
    }
}

/// Nose down the glider runs to its dive speed; pulled up hard it
/// climbs, slows past the stall and drops its nose.
#[test]
fn dives_and_stalls() {
    let mut s = level(0.0, 18.0);
    s.attitude = Quat::from_rotation_x(-1.5);
    let mut i = input(Steering::Bank);
    i.stick = [0, -39];
    fly_for(&mut s, &i, Vec3::ZERO, 15.0);
    let dive = s.velocity.length();
    assert!((65.0..90.0).contains(&dive), "dive {dive} m/s");

    let mut s = level(0.0, 18.0);
    let mut i = input(Steering::Bank);
    i.stick = [0, 127];
    let mut slowest = f32::MAX;
    let mut sank = false;
    for _ in 0..4 * STEPS {
        fly(&mut s, &GliderParams::default(), G, &i, Vec3::ZERO, false);
        slowest = slowest.min(s.velocity.length());
        sank |= s.velocity.y < -6.0;
    }
    assert!(slowest < 9.0, "slowest {slowest}");
    assert!(sank, "a stall drops");
}

/// A held bank turns: A rolls left and the heading swings left (and the
/// stick and the aim turn too).
#[test]
fn banking_turns() {
    let mut s = level(0.0, 18.0);
    let mut i = input(Steering::Bank);
    i.right = -1;
    fly_for(&mut s, &i, Vec3::ZERO, 0.4);
    let bank = (s.attitude * Vec3::X).y;
    assert!(bank > 0.3, "rolled left: right wing up {bank}");
    i.right = 0;
    fly_for(&mut s, &i, Vec3::ZERO, 2.0);
    assert!(heading(&s) > 0.5, "turned left: {}", heading(&s));

    let mut s = level(0.0, 18.0);
    let mut i = input(Steering::Stick);
    i.stick = [127, 0];
    fly_for(&mut s, &i, Vec3::ZERO, 0.4);
    i.stick = [0, 0];
    fly_for(&mut s, &i, Vec3::ZERO, 2.0);
    assert!(
        heading(&s) < -0.5,
        "the stick turned right: {}",
        heading(&s)
    );

    let mut s = level(0.0, 18.0);
    let mut i = input(Steering::Aim);
    i.yaw = 1.5;
    fly_for(&mut s, &i, Vec3::ZERO, 6.0);
    assert!((heading(&s) - 1.5).abs() < 0.15, "aimed: {}", heading(&s));
    assert!((s.attitude * Vec3::X).y.abs() < 0.2, "levelled out");
}

/// Shift held thrusts: level, the glider runs up to near the boost's
/// top speed within a few seconds and no further; released, it slows.
#[test]
fn holding_the_boost_thrusts_to_its_top_speed() {
    let p = GliderParams::default();
    let i = input(Steering::Bank);
    let mut s = level(0.0, 18.0);
    for _ in 0..3 * STEPS {
        fly(&mut s, &p, G, &i, Vec3::ZERO, true);
    }
    let boosted = s.velocity.length();
    assert!(boosted > 32.0, "boosted to {boosted}");
    for _ in 0..10 * STEPS {
        fly(&mut s, &p, G, &i, Vec3::ZERO, true);
    }
    let top = s.velocity.length();
    assert!(top < p.boost_top_mps + 8.0, "held at {top}");
    for _ in 0..3 * STEPS {
        fly(&mut s, &p, G, &i, Vec3::ZERO, false);
    }
    assert!(s.velocity.length() < top - 3.0, "slows when released");
}

/// A tailwind carries the glider over the ground; its airspeed stays.
#[test]
fn flies_in_the_wind() {
    let wind = Vec3::new(0.0, 0.0, -6.0);
    let mut calm = level(0.0, 18.0);
    let mut windy = level(0.0, 24.0);
    let i = input(Steering::Bank);
    fly_for(&mut calm, &i, Vec3::ZERO, 10.0);
    let (run, _) = fly_for(&mut calm, &i, Vec3::ZERO, 5.0);
    fly_for(&mut windy, &i, wind, 10.0);
    let (run_windy, _) = fly_for(&mut windy, &i, wind, 5.0);
    assert!(run_windy > run + 20.0, "{run} -> {run_windy}");
}

// The glider in a world.

/// Stone below y = 0, a wall at x = 6 m (4 m tall, z within 12 m), air
/// elsewhere, 32 m each way.
fn world() -> World {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(16, 16, 16),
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
    for z in -192..192 {
        for x in 96..100 {
            for y in 0..64 {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
    }
    w
}

struct Rig {
    config: PlayerConfig,
    transform: Transform,
    player: PlayerState,
    sweep: Sweep,
}

impl Rig {
    fn at(feet: DVec3) -> Self {
        Self {
            config: PlayerConfig::default(),
            transform: Transform {
                position: feet,
                yaw: 0.0,
            },
            player: PlayerState::new(feet),
            sweep: Sweep::default(),
        }
    }

    fn step(&mut self, w: &mut World, n: u32) {
        let mut pushes = Vec::new();
        for _ in 0..n {
            pushes.clear();
            Walker.step(&mut Control {
                world: w,
                pushes: &mut pushes,
                transform: &mut self.transform,
                player: &mut self.player,
                config: &self.config,
                serial: 0,
                sweep: &mut self.sweep,
            });
        }
    }

    fn tap_space(&mut self, w: &mut World) {
        self.player.input.up = true;
        self.step(w, 1);
        self.player.input.up = false;
        self.step(w, 1);
    }
}

/// Space opens the wings only while falling; Space again closes them,
/// as does Ctrl; landing closes them and the walk goes on.
#[test]
fn opens_while_falling_and_closes() {
    let mut w = world();
    let mut r = Rig::at(DVec3::new(0.0, 0.0, 0.0));
    r.step(&mut w, 10);
    assert!(r.player.on_ground);
    r.tap_space(&mut w);
    assert!(!r.player.glider.open, "a jump, not wings");
    assert!(r.player.vertical_speed > 0.0, "rising");
    r.tap_space(&mut w);
    assert!(!r.player.glider.open, "rising: no wings");
    while r.player.vertical_speed >= 0.0 {
        r.step(&mut w, 1);
    }
    r.tap_space(&mut w);
    assert!(r.player.glider.open, "falling: wings");
    r.tap_space(&mut w);
    assert!(!r.player.glider.open, "Space again closes");

    let mut r = Rig::at(DVec3::new(0.0, 20.0, 0.0));
    r.step(&mut w, 10);
    r.tap_space(&mut w);
    assert!(r.player.glider.open);
    r.player.input.down = true;
    r.step(&mut w, 1);
    assert!(!r.player.glider.open, "Ctrl closes");
    r.player.input.down = false;

    let mut r = Rig::at(DVec3::new(0.0, 20.0, 0.0));
    r.player.input.pitch = -1.2;
    r.step(&mut w, 10);
    r.tap_space(&mut w);
    for _ in 0..20 * STEPS {
        if !r.player.glider.open {
            break;
        }
        r.step(&mut w, 1);
    }
    assert!(!r.player.glider.open && r.player.on_ground, "landed");
    assert!(r.transform.position.y.abs() < 0.01, "on the floor");
}

/// A glancing hit slides along the wall with the wings open; a fast hit
/// into it closes them and stops the body.
#[test]
fn slides_along_walls_and_crashes_into_them() {
    let mut w = world();
    let glide_at = |velocity: Vec3| {
        let mut r = Rig::at(DVec3::new(5.0, 2.0, -10.0));
        let mut s = level(0.0, 0.0);
        s.attitude = Quat::from_rotation_arc(Vec3::NEG_Z, velocity.normalize());
        s.velocity = velocity;
        r.player.glider = s;
        r.player.body = Some(crate::walker::player_box(&r.config, r.transform.position));
        r
    };
    let mut slide = glide_at(Vec3::new(4.0, 0.0, 14.0));
    slide.step(&mut w, STEPS / 4);
    assert!(slide.player.glider.open, "a glancing hit slides");
    assert!(slide.transform.position.x < 5.75, "held by the wall");
    assert!(slide.transform.position.z > -7.5, "slid along it");

    let mut crash = glide_at(Vec3::new(20.0, 0.0, 0.0));
    crash.step(&mut w, STEPS / 4);
    assert!(!crash.player.glider.open, "a hard hit closes the wings");
    assert_eq!(crash.player.glider.carry, Vec3::ZERO, "and stops");
    assert_eq!(crash.player.mode, MoveMode::Walk);
}

/// Wings closed in the air keep their speed for a while (no stop in
/// mid-air), fading with the air's drag.
#[test]
fn closing_in_the_air_keeps_the_speed() {
    let mut w = world();
    let mut r = Rig::at(DVec3::new(-10.0, 20.0, 0.0));
    r.step(&mut w, 10);
    r.tap_space(&mut w);
    r.step(&mut w, STEPS);
    let speed = r.player.glider.velocity.x.hypot(r.player.glider.velocity.z);
    r.tap_space(&mut w);
    assert!(!r.player.glider.open);
    let carry = r.player.glider.carry.length();
    assert!((carry - speed).abs() < 1.0, "{speed} kept as {carry}");
    let before = r.transform.position;
    r.step(&mut w, STEPS / 4);
    let moved = (r.transform.position - before).as_vec3();
    assert!(moved.x.hypot(moved.z) > 0.15 * speed, "flew on {moved}");
}
