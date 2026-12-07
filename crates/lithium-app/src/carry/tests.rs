//! The objects item in the app: right click cuts terrain into an object
//! and carries it, left click throws, right click drops, an existing
//! object is picked up, and the pack's limits refuse a heavy cut.

use clap::Parser;
use glam::{DVec3, IVec3, Vec3};
use lithium_core::command::fixed::fixed_m;
use lithium_core::testutil::mat::STONE;
use lithium_core::{CommandKind, FixedState, ObjectState, PackedChunk, SpawnCommand, SpawnShape};
use lithium_render::Camera;

use super::*;
use crate::cli::RenderArgs;
use crate::player::PlayerView;

#[derive(Parser)]
struct TestCli {
    #[command(flatten)]
    render: RenderArgs,
}

/// A one-level scene of stone below y = 0, the player standing at the
/// origin looking along +x and down at the ground 1.5 m ahead.
fn scene() -> (Scene, PlayerView, EditTool) {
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
    s.camera = Camera::new(DVec3::new(0.0, 1.62, 0.0), -90f32.to_radians(), -0.82);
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
    let mut v = PlayerView::default();
    v.attach(&mut s).unwrap();
    s.session.advance(&mut s.world, 10);
    let mut edit = EditTool::with_tools(&s.pack.tools, &s.pack.gusts, &s.world.materials);
    edit.brush.radius = 0.3;
    (s, v, edit)
}

/// Send the look and run `steps` steps, then the frame's carry update.
fn steps(s: &mut Scene, v: &mut PlayerView, edit: &mut EditTool, steps: u32) {
    v.send(s, &crate::fly::FlyController::default(), true);
    s.session.advance(&mut s.world, steps);
    update(s, edit, v.id);
}

#[test]
fn cut_carry_and_throw() {
    let (mut s, mut v, mut edit) = scene();
    edit.pick = crate::brush::pick(&s.world, &s.camera);
    assert!(edit.pick.is_some_and(|p| p.hit.object.is_none()));
    let objects = s.world.objects.len();
    assert!(press(Action::Secondary, &mut s, &mut edit, v.id));
    let held = edit.carry.held.expect("carrying the cut");
    assert_eq!(s.world.objects.len(), objects + 1);
    assert!(edit.status.starts_with("carrying"), "{}", edit.status);
    // Held up in front of the eye, looking ahead now.
    s.camera.pitch = 0.0;
    steps(&mut s, &mut v, &mut edit, 90);
    let at = s.world.object(held.serial).unwrap().state.position;
    let want = DVec3::new(held.distance_m as f64, 1.62, 0.0);
    assert!(at.distance(want) < 0.2, "held at {at}, want {want}");
    // The renderer's shift is small with the world caught up.
    let (serial, shift) = edit.carry.shift(&s.camera).expect("a shift");
    assert_eq!(serial, held.serial);
    assert!(shift.length() < 0.2, "{shift}");
    // Left click throws it along the view.
    assert!(press(Action::Primary, &mut s, &mut edit, v.id));
    assert!(edit.carry.held.is_none());
    assert!(edit.status.starts_with("threw"), "{}", edit.status);
    steps(&mut s, &mut v, &mut edit, 30);
    let flown = s.world.object(held.serial).unwrap().state.position;
    assert!(flown.x > at.x + 0.5, "thrown along +x: {at} -> {flown}");
    // A left click carrying nothing digs as usual.
    assert!(!press(Action::Primary, &mut s, &mut edit, v.id));
}

#[test]
fn pick_up_an_object_and_drop_it() {
    let (mut s, mut v, mut edit) = scene();
    s.camera.pitch = 0.0;
    let serial = s.world.allocate_object_serial();
    let spawn = SpawnCommand {
        serial,
        shape: SpawnShape::Ball {
            radius: fixed_m(0.25),
            material: STONE,
        },
        state: FixedState::from_state(&ObjectState::at(DVec3::new(2.0, 1.62, 0.0), IVec3::ZERO)),
    };
    s.world.issue(CommandKind::Spawn(spawn)).unwrap();
    edit.pick = crate::brush::pick(&s.world, &s.camera);
    assert_eq!(edit.pick.and_then(|p| p.hit.object), Some(serial));
    assert!(press(Action::Secondary, &mut s, &mut edit, v.id));
    assert_eq!(edit.carry.held.map(|h| h.serial), Some(serial));
    steps(&mut s, &mut v, &mut edit, 60);
    assert!(
        s.world.object(serial).unwrap().state.position.y > 1.4,
        "held up"
    );
    // Right click again drops it; it falls to the ground.
    assert!(press(Action::Secondary, &mut s, &mut edit, v.id));
    assert!(edit.carry.held.is_none());
    assert_eq!(edit.status, "dropped it");
    steps(&mut s, &mut v, &mut edit, 120);
    let y = s.world.object(serial).map_or(0.0, |o| o.state.position.y);
    assert!(y < 0.35, "on the ground: {y}");
}

#[test]
fn a_cut_too_heavy_to_carry_falls() {
    let (mut s, v, mut edit) = scene();
    s.pack.carry.max_mass_kg = 1.0;
    edit.pick = crate::brush::pick(&s.world, &s.camera);
    let objects = s.world.objects.len();
    assert!(press(Action::Secondary, &mut s, &mut edit, v.id));
    assert!(edit.carry.held.is_none());
    assert!(edit.status.contains("too heavy"), "{}", edit.status);
    assert_eq!(
        s.world.objects.len(),
        objects + 1,
        "the cut stays an object"
    );
    // Undo takes the cut back: one click, one step.
    edit.history.undo(&mut s.world).unwrap();
    assert_eq!(s.world.objects.len(), objects);
    let _ = Vec3::ZERO;
}

/// A client's pick-up of terrain is one `CutAndHold` request (networking.md
/// §7 item 2): the item waits for the server's serial and the cut's step,
/// then carries what the server had the player hold; a refused cut ends the
/// wait.
#[test]
fn a_client_carries_what_the_server_cut_and_held() {
    use lithium_net::Request;
    let (mut s, mut v, mut edit) = scene();
    let outbox = crate::net::Outbox::default();
    edit.history.set_remote(Some(outbox.clone()));
    edit.pick = crate::brush::pick(&s.world, &s.camera);
    let cut = |s: &mut Scene, edit: &mut EditTool| {
        assert!(press(Action::Secondary, s, edit, v.id));
        assert!(edit.carry.held.is_none());
        match outbox.borrow_mut().pop_front() {
            Some(Request::CutAndHold(c)) => c,
            other => panic!("the cut and hold goes to the server: {other:?}"),
        }
    };
    let refused = cut(&mut s, &mut edit);
    answer(&mut edit, refused.serial, None);
    let sent = cut(&mut s, &mut edit);
    assert!(press(Action::Secondary, &mut s, &mut edit, v.id));
    assert!(edit.status.contains("waiting"), "{}", edit.status);
    assert!(outbox.borrow().is_empty());
    // The server's commands: the cut under its own serial and the hold.
    s.world.allocate_object_serial();
    let serial = s.world.allocate_object_serial();
    let step = s.world.clock.step;
    s.world
        .issue(CommandKind::Cut(lithium_core::CutCommand {
            serial,
            ..sent
        }))
        .expect("the server's cut");
    let player = v.id.expect("a player");
    let hold = CarryOrder::Hold {
        object: serial,
        distance_m: 1.25,
    };
    let kind = s
        .world
        .commands
        .command(CARRY_OBJECT, carry_payload(player, hold))
        .expect("registered");
    s.world.issue(kind).expect("the server's hold");
    answer(&mut edit, refused.serial, Some((serial, step)));
    answer(&mut edit, sent.serial, Some((serial, step)));
    steps(&mut s, &mut v, &mut edit, 1);
    assert_eq!(
        edit.carry.held,
        Some(Held {
            serial,
            distance_m: 1.25
        })
    );
    assert!(edit.status.starts_with("carrying"), "{}", edit.status);
    assert!(outbox.borrow().is_empty(), "the server sent the hold");
}
