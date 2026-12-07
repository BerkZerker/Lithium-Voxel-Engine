//! The session's steps: limits, replays and the players.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glam::{DVec3, IVec3};

use super::*;
use crate::command::{FixedState, SpawnShape};
use crate::object::ObjectState;
use crate::testutil::mat::{DIRT, STONE};
use crate::{Edit, SpawnCommand};

/// A tick system that reads the world and writes a box each tick, every
/// `every` steps, sleeping `slow` in each and `per_step` at every step.
struct Painter {
    every: u64,
    slow: Duration,
    per_step: Duration,
}

impl TickSystem for Painter {
    fn due(&self, step: u64) -> bool {
        step.is_multiple_of(self.every)
    }

    fn tick(&mut self, world: &mut World) -> f32 {
        std::thread::sleep(self.slow);
        let t = world.clock.step / self.every;
        let x = (t % 8) as f64 - 4.0;
        let y = 2.0 + (t / 8 % 4) as f64 * 0.25;
        let v = (DVec3::new(x, y, 0.0) * 16.0).floor().as_ivec3();
        let material = if world.get_voxel(0, v) == STONE {
            DIRT
        } else {
            STONE
        };
        world
            .apply_edit(&Edit::Box {
                min: DVec3::new(x, y, -0.5),
                max: DVec3::new(x + 0.5, y + 0.25, 0.5),
                material,
            })
            .unwrap();
        0.0
    }

    fn step(&mut self, _world: &mut World) -> f32 {
        std::thread::sleep(self.per_step);
        0.0
    }
}

/// A world with stone balls above the ground and a session ticking it.
fn start() -> (World, Session) {
    let mut w = crate::place::tests::world();
    w.wind = crate::wind::WindField::new(crate::wind::WindSettings::default().calm());
    for i in 0..4 {
        let serial = w.allocate_object_serial();
        let at = DVec3::new(0.3 + i as f64 * 1.3 - 2.0, 6.0 + i as f64, 0.2 * i as f64);
        w.issue(CommandKind::Spawn(SpawnCommand {
            serial,
            shape: SpawnShape::Ball {
                radius: 1024,
                material: STONE,
            },
            state: FixedState::from_state(&ObjectState::at(at, IVec3::ZERO)),
        }))
        .unwrap();
    }
    let mut s = Session::new(PhysicsSettings::default());
    s.hash_steps = true;
    s.ticks = Some(Box::new(Painter {
        every: 6,
        slow: Duration::ZERO,
        per_step: Duration::ZERO,
    }));
    (w, s)
}

/// Networking (networking.md §6): a step limit stops time-driven steps
/// before it and keeps their time in the pacer.
#[test]
fn a_step_limit_holds_steps_and_keeps_their_time() {
    let (mut w, mut s) = start();
    s.step_limit = Some(3);
    s.update(&mut w, Duration::from_millis(100));
    assert_eq!(w.clock.step, 3, "up to the limit");
    assert!(s.pacer.backlog_steps() >= 8.0, "the held steps stay banked");
    s.step_limit = Some(6);
    s.update(&mut w, Duration::ZERO);
    assert_eq!(w.clock.step, 6);
    s.step_limit = None;
    s.update(&mut w, Duration::ZERO);
    assert!(w.clock.step > 6, "the banked steps run once the limit goes");
}

/// A replay fed a little at a time behind a moving limit (a client of a
/// server) steps exactly as the authority did.
#[test]
fn a_replay_fed_behind_a_frontier_matches_the_authority() {
    let (mut a, mut sa) = start();
    a.log.start();
    let mut frontiers = Vec::new();
    for frame in 0..1200u64 {
        if frame % 37 == 5 {
            let x = (frame % 5) as f64 - 2.0;
            a.issue(CommandKind::Edit(crate::FixedEdit::from_edit(
                &Edit::Sphere {
                    center: DVec3::new(x, 1.0, 1.0),
                    radius: 0.4,
                    material: DIRT,
                },
            )))
            .unwrap();
        }
        sa.update(&mut a, Duration::from_millis(7));
        frontiers.push((a.clock.step, a.log.entries.len()));
    }
    let log = a.log.take();
    assert!(log.len() >= 30, "{} commands", log.len());
    let (mut b, s0) = start();
    let mut sb = Session::replay(PhysicsSettings::default(), Vec::new());
    sb.hash_steps = true;
    sb.ticks = s0.ticks;
    let mut sent = 0;
    for &(frontier, logged) in &frontiers {
        sb.push_replay(log[sent..logged].iter().cloned());
        sent = logged;
        sb.step_limit = Some(frontier);
        // The client's frames are slower: it falls behind and catches up.
        sb.update(&mut b, Duration::from_millis(5));
        assert!(b.clock.step <= frontier);
    }
    sb.step_limit = Some(a.clock.step);
    let left = (a.clock.step - b.clock.step) as u32;
    sb.advance(&mut b, left);
    assert_eq!(b.clock.step, a.clock.step);
    assert_eq!(sb.replay_errors, 0);
    assert_eq!(sb.replay_pending(), 0);
    assert_eq!(sb.step_hashes, sa.step_hashes);
    assert_eq!(b.state_hash(), a.state_hash());
}

/// A player that notes the world's step it read at each of its steps.
struct Walker(Vec<u64>);

impl EntityStep for Walker {
    fn step(&mut self, world: &World, _pushes: &mut Vec<Push>) -> u64 {
        self.0.push(world.clock.step);
        self.0.len() as u64
    }
}

/// The players step with the world, once a step, and read the world at
/// that step (not a copy from the last tick); their digest is in the
/// world.
#[test]
fn the_players_step_with_the_world_and_read_it() {
    let (mut w, mut s) = start();
    s.entities = Some(Box::new(Walker(Vec::new())));
    for _ in 0..40 {
        s.update(&mut w, Duration::from_millis(7));
    }
    let n = w.clock.step;
    assert!(n > 30, "{n} steps ran");
    let seen = &s.entities_as::<Walker>().unwrap().0;
    assert_eq!(*seen, (0..n).collect::<Vec<_>>());
    assert_eq!(w.entity_hash, n);
}

/// A world and session in slots, with ticks that take `slow`.
fn hosted(slow: Duration) -> (WorldSlot, SessionSlot) {
    let (w, mut s) = start();
    s.ticks = Some(Box::new(Painter {
        every: 6,
        slow,
        per_step: Duration::ZERO,
    }));
    (Slot::new(w), Slot::new(s))
}

/// The simulation thread steps a lent world by its own clock, at the step
/// rate, exactly as steps run in place.
#[test]
fn the_simulation_thread_steps_a_lent_world_in_real_time() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let theirs = Arc::clone(&seen);
    let host = Host::start(move |w, _| theirs.lock().unwrap().push(w.clock.step)).unwrap();
    let (mut w, mut s) = hosted(Duration::ZERO);
    assert!(host.beat().is_none());
    host.lend(&mut w, &mut s);
    assert!(!w.is_home() && !s.is_home());
    std::thread::sleep(Duration::from_millis(250));
    assert!(host.take(&mut w, &mut s, None));
    let n = w.clock.step;
    // 30 steps in 250 ms; a busy machine runs fewer, never more.
    assert!((10..=31).contains(&n), "{n} steps in 250 ms");
    let beat = host.beat().expect("steps ran");
    assert_eq!(beat.step, n);
    assert!(beat.ahead(Instant::now()) < 30.0);
    let stats = host.take_stats();
    assert_eq!(stats.steps as u64, n);
    assert!(stats.ticks.0 >= 1 && stats.physics.is_some());
    assert_eq!(host.take_stats().steps, 0, "taken once");
    // The hook saw every run of steps, the last at the world's step.
    let seen = seen.lock().unwrap();
    assert!(seen.windows(2).all(|p| p[0] < p[1]), "{seen:?}");
    assert_eq!(seen.last(), Some(&n));
    let (mut reference, mut r) = start();
    r.advance(&mut reference, n as u32);
    assert_eq!(s.step_hashes, r.step_hashes);
    assert_eq!(w.state_hash(), reference.state_hash());
}

/// A frame that finds a long step running goes on without the world, and
/// the world comes back when the step is done.
#[test]
fn a_frame_does_not_wait_for_a_long_step() {
    let host = Host::start(|_, _| {}).unwrap();
    let (mut w, mut s) = hosted(Duration::from_millis(150));
    host.lend(&mut w, &mut s);
    // The first step's tick is running by now.
    std::thread::sleep(Duration::from_millis(40));
    let asked = Instant::now();
    assert!(!host.take(&mut w, &mut s, Some(Duration::from_millis(2))));
    assert!(
        asked.elapsed() < Duration::from_millis(60),
        "the frame waited {:?}",
        asked.elapsed()
    );
    assert!(!w.is_home());
    assert!(host.take(&mut w, &mut s, None));
    assert!(w.clock.step >= 1);
}

/// A pause or a load (`Session::reset_pacing`) is not stepped
/// afterwards: the thread's clock starts anew.
#[test]
fn time_the_frames_held_the_world_for_a_pause_is_not_stepped() {
    let host = Host::start(|_, _| {}).unwrap();
    let (mut w, mut s) = hosted(Duration::ZERO);
    host.lend(&mut w, &mut s);
    std::thread::sleep(Duration::from_millis(50));
    assert!(host.take(&mut w, &mut s, None));
    let before = w.clock.step;
    // A menu holds the world for a while.
    std::thread::sleep(Duration::from_millis(400));
    s.reset_pacing();
    host.lend(&mut w, &mut s);
    std::thread::sleep(Duration::from_millis(50));
    assert!(host.take(&mut w, &mut s, None));
    let ran = w.clock.step - before;
    assert!(ran <= 12, "{ran} steps for 50 ms after a pause");
}

/// Dropping the host stops its thread, with or without the world.
#[test]
fn a_host_stops_with_the_world_on_its_shelf() {
    let host = Host::start(|_, _| {}).unwrap();
    let (mut w, mut s) = hosted(Duration::ZERO);
    host.lend(&mut w, &mut s);
    drop(host);
    drop(Host::start(|_, _| {}).unwrap());
}

/// A world behind real time runs its steps in runs of up to the pacer's
/// cap; a frame that asks for the world gets it after the step that is
/// running, not after the run.
#[test]
fn a_frame_gets_the_world_between_the_steps_of_a_run() {
    let host = Host::start(|_, _| {}).unwrap();
    let (mut w, mut s) = hosted(Duration::ZERO);
    // 25 ms a step: the world falls behind and runs 12 steps (300 ms)
    // at a time.
    s.ticks_as_mut::<Painter>().unwrap().per_step = Duration::from_millis(25);
    host.lend(&mut w, &mut s);
    std::thread::sleep(Duration::from_millis(400));
    let asked = Instant::now();
    assert!(host.take(&mut w, &mut s, None));
    let waited = asked.elapsed();
    assert!(waited < Duration::from_millis(150), "waited {waited:?}");
    // The thread goes on once the frame has had the world.
    let before = w.clock.step;
    host.lend(&mut w, &mut s);
    std::thread::sleep(Duration::from_millis(100));
    assert!(host.take(&mut w, &mut s, None));
    assert!(w.clock.step > before);
}
