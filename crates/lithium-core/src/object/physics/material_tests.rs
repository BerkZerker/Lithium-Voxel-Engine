//! Per-material friction and restitution.

use glam::{DVec3, IVec3, UVec3, Vec3};

use super::contacts::Surfaces;
use super::tests::run;
use super::{ObjectPhysics, PhysicsSettings};
use crate::config::{LevelConfig, WorldConfig};
use crate::destruct::MaterialPhysics;
use crate::object::{ObjectState, pack_dense};
use crate::testutil::mat::STONE;
use crate::{GpuMaterial, PackedChunk, World};

/// One level of 4^3 chunks (-8..8 m) in calm air, `ground` below y = 0,
/// with two extra materials: `slick` (friction 0.05) and `bouncy`
/// (restitution 0.8). Returns the world and their ids.
fn world_on(ground: impl Fn(u8, u8) -> u8) -> (World, u8, u8) {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    w.wind = crate::wind::WindField::new(crate::wind::WindSettings::default().calm());
    let look = GpuMaterial::diffuse_srgb([0.5; 3]);
    let slick = w
        .register_material(
            "slick",
            look,
            MaterialPhysics::default().with_contact(0.05, 0.2),
        )
        .unwrap();
    let bouncy = w
        .register_material(
            "bouncy",
            look,
            MaterialPhysics::default().with_contact(0.6, 0.8),
        )
        .unwrap();
    let floor = ground(slick, bouncy);
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(floor)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    (w, slick, bouncy)
}

/// A solid cube of 8 voxels (0.5 m) of material `m`.
fn cube_of(m: u8) -> PackedChunk {
    pack_dense(|v| if v.cmplt(IVec3::splat(8)).all() { m } else { 0 })
}

/// Settings that never sleep or stamp, with gravity `gravity`.
fn awake(gravity: Vec3) -> PhysicsSettings {
    PhysicsSettings {
        gravity,
        sleep_after: None,
        stamp_after: None,
        ..Default::default()
    }
}

/// How far (metres along x) a 0.5 m cube of `cube` slides on flat
/// `ground` under gravity tilted 20 degrees towards +x (the same as a 20
/// degree slope, which holds while the friction is above tan 20 = 0.36)
/// from 0.25 s, once it has landed, to 2 s.
fn slide(cube: impl Fn(u8, u8) -> u8, ground: impl Fn(u8, u8) -> u8) -> f64 {
    let (mut w, slick, bouncy) = world_on(ground);
    let state = ObjectState::at(DVec3::new(0.5, 0.26, 0.5), IVec3::ZERO);
    let id = w.add_object(&cube_of(cube(slick, bouncy)), state).unwrap();
    let tilt = 20f32.to_radians();
    let gravity = Vec3::new(libm::sinf(tilt), -libm::cosf(tilt), 0.0) * 9.81;
    let mut p = ObjectPhysics::new(awake(gravity));
    run(&mut w, &mut p, 30);
    let landed = w.objects.get(id).unwrap().state.position.x;
    run(&mut w, &mut p, 210);
    w.objects.get(id).unwrap().state.position.x - landed
}

/// A stone box on a 20 degree slope of stone holds (friction 0.6); on a
/// slick slope (0.05, so a stone contact gets sqrt(0.6 * 0.05) = 0.17) it
/// slides, and a slick box slides on stone the same way.
#[test]
fn a_box_slides_on_a_slick_slope_and_holds_on_stone() {
    let on_stone = slide(|_, _| STONE, |_, _| STONE);
    let on_slick = slide(|_, _| STONE, |slick, _| slick);
    let slick_box = slide(|slick, _| slick, |_, _| STONE);
    assert!(on_stone.abs() < 0.002, "stone held: {on_stone} m");
    // a = g (sin 20 - 0.17 cos 20) = 1.8 m/s^2: about 3.4 m.
    assert!(on_slick > 2.0, "slid on the slick slope: {on_slick} m");
    assert!(
        slick_box > 2.0,
        "the slick box slid on stone: {slick_box} m"
    );
    assert!((on_slick - slick_box).abs() < 0.2, "{on_slick} {slick_box}");
}

/// The highest the bottom of a 0.5 m cube of `cube` dropped from 1 m
/// onto `ground` gets after it first touches (metres above the ground).
fn rebound(cube: impl Fn(u8, u8) -> u8, ground: impl Fn(u8, u8) -> u8) -> f64 {
    let (mut w, slick, bouncy) = world_on(ground);
    let state = ObjectState::at(DVec3::new(0.5, 1.25, 0.5), IVec3::ZERO);
    let id = w.add_object(&cube_of(cube(slick, bouncy)), state).unwrap();
    let mut p = ObjectPhysics::new(awake(Vec3::new(0.0, -9.81, 0.0)));
    let mut bounced = false;
    let mut peak = 0.0f64;
    for _ in 0..240 {
        run(&mut w, &mut p, 1);
        let s = w.objects.get(id).unwrap().state;
        bounced |= s.velocity.y > 0.0;
        if bounced {
            peak = peak.max(s.position.y - 0.25);
        }
    }
    peak
}

/// A bouncy box rebounds higher off stone than a stone box (restitution
/// 0.8 against the default 0.2: the larger of the two wins), and a stone
/// box rebounds as high off a bouncy floor.
#[test]
fn a_bouncy_pair_rebounds_higher_than_the_default() {
    let stone = rebound(|_, _| STONE, |_, _| STONE);
    let bouncy_box = rebound(|_, bouncy| bouncy, |_, _| STONE);
    let bouncy_floor = rebound(|_, _| STONE, |_, bouncy| bouncy);
    // From 1 m: e = 0.2 gives about 4 cm, e = 0.8 about 64 cm.
    assert!(stone < 0.1, "stone barely bounced: {stone} m");
    assert!(bouncy_box > 0.4, "the bouncy box rebounded: {bouncy_box} m");
    assert!(
        (bouncy_box - bouncy_floor).abs() < 0.05,
        "{bouncy_box} {bouncy_floor}"
    );
}

/// The combination rules: friction by geometric mean (the shared value
/// exactly when equal), restitution by maximum; materials without values
/// take the settings'.
#[test]
fn contact_coefficients_combine_two_materials() {
    let (w, slick, bouncy) = world_on(|_, _| STONE);
    let s = Surfaces::of(&w, 0.6, 0.2);
    assert_eq!(s.pair(STONE, STONE), (0.6, 0.2));
    assert_eq!(s.pair(slick, slick), (0.05, 0.2));
    let (f, r) = s.pair(STONE, slick);
    assert!((f - (0.6f32 * 0.05).sqrt()).abs() < 1e-6, "{f}");
    assert_eq!(r, 0.2);
    assert_eq!(s.pair(STONE, bouncy).1, 0.8);
    assert_eq!(s.pair(bouncy, STONE).1, 0.8);
    // Settings fill in for materials that set nothing.
    let g = Surfaces::of(&w, 0.3, 0.1);
    assert_eq!(g.pair(STONE, STONE), (0.3, 0.1));
    assert_eq!(g.pair(slick, slick), (0.05, 0.2));
}
