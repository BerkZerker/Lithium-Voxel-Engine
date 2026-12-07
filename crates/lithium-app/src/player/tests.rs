//! The app's player view: the camera follows the player entity.

use clap::Parser;
use glam::{DVec3, IVec3};
use lithium_core::PackedChunk;
use lithium_core::testutil::mat::STONE;
use lithium_render::Camera;

use super::*;
use crate::cli::RenderArgs;
use crate::fly::FlyController;

#[derive(Parser)]
struct TestCli {
    #[command(flatten)]
    render: RenderArgs,
}

/// A one-level scene whose window is stone below y = 0, with a 0.25 m
/// step at x >= 2 m, the camera standing at the origin facing +x.
fn scene() -> Scene {
    let args = TestCli::parse_from([
        "lithium",
        "--levels",
        "1",
        "--brick-capacity",
        "4000",
        "--stream-threads",
        "1",
        "--seed",
        "1",
    ])
    .render;
    let mut s = Scene::build_fixed(&args).expect("scene");
    s.camera = Camera::new(DVec3::new(0.0, 1.63, 0.0), -90f32.to_radians(), 0.0);
    let w = &mut s.world;
    w.recenter_all(DVec3::ZERO, &mut Vec::new());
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
    }
    s
}

fn keys(forward: bool) -> FlyController {
    let mut k = FlyController::default();
    k.set(crate::actions::Action::MoveForward, forward);
    k
}

/// One 60 fps frame: send the input, two steps, place the camera.
fn frame(v: &mut PlayerView, s: &mut Scene, k: &FlyController) {
    v.send(s, k, true);
    s.session.advance(&mut s.world, 2);
    v.place_camera(s, 1.0 / 60.0, 1.0);
}

/// The player is spawned by the command at the camera's feet; walking
/// onto the step the eye trails it by at most one step and settles; with
/// smoothing off it snaps.
#[test]
fn the_eye_eases_over_a_step_and_settles() {
    for smoothing in [DEFAULT_EYE_SMOOTHING, 0.0] {
        let mut s = scene();
        let mut v = PlayerView::with_smoothing(smoothing);
        v.attach(&mut s).unwrap();
        assert!(v.id.is_some(), "the default pack has a player");
        for _ in 0..30 {
            frame(&mut v, &mut s, &keys(false));
        }
        let (p, t) = v.state(&s).unwrap();
        assert!(p.on_ground && t.position.y.abs() < 1e-3, "{}", t.position);
        let mut stepped = false;
        for i in 0..90 {
            frame(&mut v, &mut s, &keys(true));
            let (_, t) = v.state(&s).unwrap();
            let lag = t.position.y + 1.62 - s.camera.position.y;
            if smoothing == 0.0 {
                assert!(lag.abs() < 1e-5, "frame {i}: {lag}");
                stepped |= t.position.y > 0.2;
                continue;
            }
            assert!(lag.abs() <= 0.5 + 1e-4, "frame {i}: lag {lag}");
            if t.position.y > 0.2 && !stepped {
                stepped = true;
                assert!(lag > 0.1, "the eye trails the step: {lag}");
            }
        }
        assert!(stepped, "reached the step");
        for _ in 0..60 {
            frame(&mut v, &mut s, &keys(false));
        }
        let (_, t) = v.state(&s).unwrap();
        assert!((s.camera.position.y - t.position.y - 1.62).abs() < 1e-3);
    }
}

/// Flying (F) moves the player entity, not the camera alone.
#[test]
fn flying_moves_the_entity() {
    let mut s = scene();
    let mut v = PlayerView::default();
    v.attach(&mut s).unwrap();
    for _ in 0..60 {
        v.send(&mut s, &keys(true), false);
        s.session.advance(&mut s.world, 2);
        v.place_camera(&mut s, 1.0 / 60.0, 1.0);
    }
    let (p, t) = v.state(&s).unwrap();
    assert_eq!(p.mode, MoveMode::Fly);
    assert!(t.position.x > 5.5, "{}", t.position);
    assert!((s.camera.position.x - t.position.x).abs() < 1e-9);
}

/// The player walks, pushes a ball and is teleported while the world
/// ticks, and a replay of the log meets the same state at every step.
#[test]
fn a_players_walk_replays_exactly() {
    let walked = walk_and_replay(0.0);
    assert!(walked.x > 2.0, "the player walked: {walked}");
}

/// Turning every frame, as the mouse does, sends an input every frame:
/// the replay meets them in the order they were sent.
#[test]
fn a_player_turning_every_frame_replays_exactly() {
    let walked = walk_and_replay(0.01);
    assert!(walked.length() > 0.5, "the player walked: {walked}");
}

/// [`a_players_walk_replays_exactly`]'s walk, the camera turning `turn`
/// radians a frame; returns where the player ended.
fn walk_and_replay(turn: f32) -> DVec3 {
    use lithium_core::command::{FixedState, SpawnShape};
    use lithium_core::{CommandKind, ObjectState, Session, SpawnCommand};
    use std::time::Duration;
    let mut s = scene();
    s.session.hash_steps = true;
    s.world.log.start();
    let mut v = PlayerView::default();
    v.attach(&mut s).unwrap();
    // A ball in the walk: the player pushes it and climbs over it.
    let serial = s.world.allocate_object_serial();
    s.world
        .issue(CommandKind::Spawn(SpawnCommand {
            serial,
            shape: SpawnShape::Ball {
                radius: lithium_core::command::fixed::fixed_m(0.45),
                material: lithium_core::testutil::mat::WOOD,
            },
            state: FixedState::from_state(&ObjectState::at(
                DVec3::new(1.5, 0.45, 0.0),
                IVec3::ZERO,
            )),
        }))
        .unwrap();
    let start = s.world.clock.step;
    let dt = Duration::from_millis(7);
    let id = v.id.unwrap();
    for f in 0..400u32 {
        let k = keys((f / 25) % 3 != 2);
        s.camera.yaw += turn;
        v.send(&mut s, &k, true);
        if f == 150 || f == 263 {
            let to = DVec3::new(0.5, 0.0, if f == 150 { 0.0 } else { 0.5 });
            let payload = lithium_entity::command::teleport_payload(id, to);
            issue_entity(&mut s, lithium_entity::command::TELEPORT_ENTITY, payload).unwrap();
        }
        s.session.update(&mut s.world, dt);
        v.place_camera(&mut s, 0.007, 1.0);
    }
    let (_, t) = v.state(&s).unwrap();
    let walked = t.position;
    let end = s.world.clock.step;
    let log = s.world.log.take();
    let hashes = std::mem::take(&mut s.session.step_hashes);

    let mut r = scene();
    let mut session = Session::replay(r.session.physics.settings, log);
    session.hash_steps = true;
    session.ticks = r.session.ticks.take();
    session.entities = r.session.entities.take();
    r.world.clock.step = start;
    let mut report = Default::default();
    while r.world.clock.step < end {
        session.step(&mut r.world, &mut report);
    }
    assert_eq!(session.replay_errors, 0);
    let first = session
        .step_hashes
        .iter()
        .zip(&hashes)
        .find(|(a, b)| a != b);
    assert!(first.is_none(), "first difference: {first:?}");
    assert_eq!(session.step_hashes.len(), hashes.len());
    walked
}

/// The camera's trail gives the two-step interpolation between the last two
/// steps bit for bit, older steps behind them, a straight line over steps
/// no frame saw, and starts over when a load goes back.
#[test]
fn the_camera_trail_runs_straight_between_the_steps_noted() {
    let p = |x: f64| DVec3::new(x, 0.5 * x, -x);
    let mut t = Trail::default();
    assert!(t.feet(0.5).is_none());
    t.note(9, p(9.0));
    t.note(10, p(10.0));
    assert_eq!(t.feet(0.25), Some(p(9.0).lerp(p(10.0), 0.25)));
    assert_eq!(t.feet(2.0), Some(p(10.0)));
    assert_eq!(t.feet(-0.5), Some(p(9.0)), "nothing older is known");
    // The next step: its previous replaces what was noted for it.
    t.note(10, p(10.0));
    t.note(11, p(11.0));
    assert_eq!(t.feet(-0.5), Some(p(9.5)));
    // Frames slower than steps leave gaps.
    t.note(14, p(14.0));
    t.note(15, p(15.0));
    assert_eq!(t.newest(), Some(15));
    assert_eq!(t.feet(-1.0), Some(p(13.0)));
    t.note(3, p(3.0));
    assert_eq!(t.newest(), Some(3));
    assert_eq!(t.feet(0.0), Some(p(3.0)));
}
