//! The player as an entity (unit c): spawned by the command, moved by its
//! recorded input, replayed and saved bit for bit.

use std::sync::Arc;

use glam::DVec3;
use lithium_core::object::physics::PhysicsSettings;
use lithium_core::{Command, SaveIdentity, SaveMeta, Session, World};

use super::EntitySystem;
use crate::config::PlayerConfig;
use crate::glider::Steering;
use crate::player::{MoveMode, PlayerInput};
use crate::save::ENTITY_SECTION;
use crate::store::{EntityId, Transform};
use crate::testutil::{bumpy_world, flat_world};

fn system(w: &mut World) -> EntitySystem {
    let sys = EntitySystem::new(Arc::new(PlayerConfig::default())).unwrap();
    sys.register_commands(w).unwrap();
    sys
}

/// The scripted inputs: `(step, input)`.
fn script() -> Vec<(u64, PlayerInput)> {
    let walk = |forward: i8, yaw: f32| PlayerInput {
        forward,
        yaw,
        ..Default::default()
    };
    vec![
        (10, walk(1, 0.3)),
        (120, walk(1, 1.4)),
        (
            200,
            PlayerInput {
                up: true,
                sprint: true,
                ..walk(1, 2.0)
            },
        ),
        (230, walk(1, 2.5)),
        (
            330,
            PlayerInput {
                mode: MoveMode::Fly,
                pitch: 0.4,
                ..walk(1, 3.0)
            },
        ),
        (420, walk(0, 3.2)),
        (480, walk(-1, 4.0)),
    ]
}

fn session(sys: EntitySystem, log: Option<Vec<(u64, Command)>>) -> Session {
    let mut s = match log {
        Some(l) => Session::replay(PhysicsSettings::default(), l),
        None => Session::new(PhysicsSettings::default()),
    };
    s.entities = Some(Box::new(sys));
    s.hash_steps = true;
    s
}

/// Run steps `from..to` of the script, sending its inputs as the
/// authority (`send`).
fn run(s: &mut Session, w: &mut World, id: EntityId, from: u64, to: u64, send: bool) {
    run_script(s, w, id, from, to, send, &script());
}

/// [`run`] with `script`.
fn run_script(
    s: &mut Session,
    w: &mut World,
    id: EntityId,
    from: u64,
    to: u64,
    send: bool,
    script: &[(u64, PlayerInput)],
) {
    for step in from..to {
        if send {
            for (_, i) in script.iter().filter(|(at, _)| *at == step) {
                let sys = s.entities_as_mut::<EntitySystem>().unwrap();
                sys.send_input(w, id, i).unwrap();
            }
        }
        s.advance(w, 1);
    }
}

/// A player walks, turns, jumps, glides, flies and backs off by its inputs; a
/// second run agrees, and a replay of the log (the spawn and the inputs)
/// agrees at every step, with the player's state in the state hash.
#[test]
fn a_recorded_player_replays_bit_identically() {
    let go = |log: Option<Vec<(u64, Command)>>| {
        let mut w = bumpy_world(3, 2);
        let mut sys = system(&mut w);
        let replay = log.is_some();
        if !replay {
            w.log.start();
        }
        let id = if replay {
            EntityId(0)
        } else {
            let at = Transform {
                position: DVec3::new(-2.0, 0.5, 1.0),
                yaw: 0.0,
            };
            sys.spawn_player(&mut w, at).unwrap()
        };
        let mut s = session(sys, log);
        run(&mut s, &mut w, id, 0, 600, !replay);
        s.apply_due(&mut w);
        assert_eq!(s.replay_errors, 0);
        let sys = s.entities_as::<EntitySystem>().unwrap();
        let t = *sys.entities.transform(id).unwrap();
        let p = *sys.entities.player(id).unwrap();
        (
            s.step_hashes.clone(),
            t.position,
            p,
            w.log.take(),
            w.state_hash(),
        )
    };
    let (hashes, end, player, log, state) = go(None);
    assert_eq!(log.len(), 1 + script().len(), "the spawn and the inputs");
    // It went somewhere: walked about 4.5 m/s for 3 s, flew 1 s.
    assert!(end.distance(DVec3::new(-2.0, 0.5, 1.0)) > 5.0, "{end}");
    let again = go(None);
    assert_eq!(again.0, hashes);
    let (replayed, rend, rplayer, _, rstate) = go(Some(log));
    assert_eq!(replayed, hashes, "the replay agrees step by step");
    assert_eq!((rend, rplayer, rstate), (end, player, state));
    assert!(hashes.windows(2).any(|p| p[0].1 != p[1].1));
}

/// A glide from 20 m: the wings open while falling, the boost, the stick
/// and the aim steer, the wind blows, and it lands; a replay of the log
/// agrees at every step.
#[test]
fn a_recorded_glide_replays_bit_identically() {
    let glide = |k: u64, i: PlayerInput| (k, i);
    let script = [
        glide(
            30,
            PlayerInput {
                up: true,
                steering: Steering::Stick,
                stick: [40, -20],
                pitch: -0.3,
                ..Default::default()
            },
        ),
        glide(
            40,
            PlayerInput {
                sprint: true,
                steering: Steering::Stick,
                stick: [-30, 10],
                ..Default::default()
            },
        ),
        glide(
            90,
            PlayerInput {
                steering: Steering::Aim,
                yaw: 1.0,
                pitch: -0.5,
                ..Default::default()
            },
        ),
    ];
    let go = |log: Option<Vec<(u64, Command)>>| {
        let mut w = wide_world();
        w.wind.settings.speed = 6.0;
        let mut sys = system(&mut w);
        let replay = log.is_some();
        if !replay {
            w.log.start();
        }
        let id = if replay {
            EntityId(0)
        } else {
            let at = Transform {
                position: DVec3::new(0.0, 20.0, 0.0),
                yaw: 0.0,
            };
            sys.spawn_player(&mut w, at).unwrap()
        };
        let mut s = session(sys, log);
        let mut opened = false;
        for k in 0..600 {
            run_script(&mut s, &mut w, id, k, k + 1, !replay, &script);
            let p = s
                .entities_as::<EntitySystem>()
                .unwrap()
                .entities
                .player(id)
                .copied();
            opened |= p.is_some_and(|p| p.glider.open);
        }
        s.apply_due(&mut w);
        assert_eq!(s.replay_errors, 0);
        let sys = s.entities_as::<EntitySystem>().unwrap();
        let p = *sys.entities.player(id).unwrap();
        (s.step_hashes.clone(), p, w.log.take(), opened)
    };
    let (hashes, player, log, opened) = go(None);
    assert!(opened, "the wings opened");
    assert!(
        player.on_ground && !player.glider.open,
        "landed: {player:?}"
    );
    let (replayed, rplayer, _, _) = go(Some(log));
    assert_eq!(replayed, hashes, "the replay agrees step by step");
    assert_eq!(rplayer, player);
}

/// Stone below y = 0 and air above, 64 m across (room to glide).
fn wide_world() -> World {
    use glam::{IVec3, UVec3};
    use lithium_core::PackedChunk;
    use lithium_core::config::{LevelConfig, WorldConfig};
    use lithium_core::testutil::mat::STONE;
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(16),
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
    w
}

/// A teleport is a command: the player stands at the point from the
/// next step with its speeds cleared, the log replays it, and an
/// unknown entity or a point past the world's edge is refused.
#[test]
fn a_teleport_is_a_recorded_command() {
    let go = |log: Option<Vec<(u64, Command)>>| {
        let mut w = flat_world();
        let mut sys = system(&mut w);
        let replay = log.is_some();
        let id = if replay {
            EntityId(0)
        } else {
            w.log.start();
            let at = Transform {
                position: DVec3::new(0.0, 6.0, 0.0),
                yaw: 1.0,
            };
            sys.spawn_player(&mut w, at).unwrap()
        };
        let mut s = session(sys, log);
        // Falling for a while, then up to a ledge in the air.
        s.advance(&mut w, 30);
        if !replay {
            let sys = s.entities_as_mut::<EntitySystem>().unwrap();
            let feet = DVec3::new(3.25, 5.0, -2.5);
            sys.teleport(&mut w, id, feet).unwrap();
            assert!(sys.teleport(&mut w, EntityId(9), feet).is_err());
            let far = DVec3::new(1e12, 0.0, 0.0);
            assert!(sys.teleport(&mut w, id, far).is_err());
        }
        s.advance(&mut w, 1);
        let sys = s.entities_as::<EntitySystem>().unwrap();
        let t = *sys.entities.transform(id).unwrap();
        s.advance(&mut w, 60);
        s.apply_due(&mut w);
        assert_eq!(s.replay_errors, 0);
        (t, s.step_hashes.clone(), w.log.take())
    };
    let (t, hashes, log) = go(None);
    assert_eq!(log.len(), 2, "the spawn and the teleport");
    assert_eq!((t.position.x, t.position.z), (3.25, -2.5));
    assert!(t.position.y <= 5.0 && t.position.y > 4.9, "{}", t.position);
    let (rt, rhashes, _) = go(Some(log));
    assert_eq!(rt, t);
    assert_eq!(rhashes, hashes);
}

/// A save taken mid-walk (with an input still held) loads into a fresh
/// world and walks on exactly as the saving world did.
#[test]
fn a_saved_player_walks_on() {
    let path = std::env::temp_dir()
        .join(format!("lithium-entity-player-{}", std::process::id()))
        .join("p.lith");
    let mut w = flat_world();
    let mut sys = system(&mut w);
    let at = Transform {
        position: DVec3::new(0.0, 0.5, 0.0),
        yaw: 0.0,
    };
    let id = sys.spawn_player(&mut w, at).unwrap();
    let mut s = session(sys, None);
    run(&mut s, &mut w, id, 0, 250, true);
    let sys = s.entities_as_mut::<EntitySystem>().unwrap();
    let section = sys.save_section(&w);
    let meta = SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save_sections(&path, &meta, &SaveIdentity::default(), None, &[section])
        .unwrap();
    s.step_hashes.clear();
    run(&mut s, &mut w, id, 250, 600, true);
    let want = s.step_hashes.clone();

    let mut r = flat_world();
    let mut sys = system(&mut r);
    let save = r.read_save(&path).unwrap();
    let bytes = save.section(ENTITY_SECTION).unwrap().to_vec();
    r.apply_save(save).unwrap();
    for c in r.levels[0].window_coords().collect::<Vec<_>>() {
        if r.restore_stored(0, c).is_none() {
            let p = if c.y < 0 {
                lithium_core::PackedChunk::uniform(lithium_core::testutil::mat::STONE)
            } else {
                lithium_core::PackedChunk::empty()
            };
            r.insert_packed(0, c, &p).unwrap();
        }
    }
    sys.load_section(&mut r, Some(&bytes)).unwrap();
    assert!(sys.entities.player(id).is_some());
    let mut s2 = session(sys, None);
    run(&mut s2, &mut r, id, 250, 600, true);
    assert_eq!(s2.step_hashes, want);
    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}

/// CPU cost of one player and of 33 (walking, turning, jumping on steps
/// and bumps). Timing, so ignored by default:
/// `cargo test --release -p lithium-entity -- --ignored --nocapture cost`.
#[test]
#[ignore]
fn cost_of_one_and_33_players() {
    let run = |others: usize| {
        let mut w = bumpy_world(2, 1);
        let mut sys = system(&mut w);
        let mut ids = Vec::new();
        for i in 0..=others {
            let t = Transform {
                position: DVec3::new(
                    -5.0 + (i % 8) as f64 * 1.4,
                    0.5,
                    -4.0 + (i / 8) as f64 * 2.5,
                ),
                yaw: 0.0,
            };
            ids.push(sys.spawn_player(&mut w, t).unwrap());
        }
        let mut s = session(sys, None);
        s.hash_steps = false;
        s.advance(&mut w, 120);
        s.entities_as_mut::<EntitySystem>().unwrap().stats = Default::default();
        for k in 0..1200u32 {
            if k % 60 == 0 {
                let input = PlayerInput {
                    forward: 1,
                    up: k % 240 == 0,
                    sprint: k % 480 >= 240,
                    yaw: k as f32 * 0.01,
                    ..Default::default()
                };
                let sys = s.entities_as_mut::<EntitySystem>().unwrap();
                for &id in &ids {
                    sys.send_input(&mut w, id, &input).unwrap();
                }
            }
            s.advance(&mut w, 1);
        }
        s.entities_as::<EntitySystem>().unwrap().stats
    };
    let alone = run(0);
    let us = alone.micros / alone.steps as f64;
    eprintln!("one player: {us:.2} us per step");
    let all = run(32);
    let frame_ms = all.micros / all.steps as f64 * 2.0 / 1000.0;
    eprintln!(
        "33 players: {:.2} us per entity step, {frame_ms:.3} ms per 60 Hz frame",
        all.micros_per_entity_step()
    );
    assert!(frame_ms < 1.5);
}

/// Networking (networking.md §9): a correction carries one player's
/// exact state to a world whose copy drifted, keeps the input it was
/// given that step, and changes nothing in a world that agrees.
#[test]
fn a_correction_puts_a_drifted_player_back() {
    let start = Transform {
        position: DVec3::new(0.5, 0.0, 0.5),
        yaw: 0.0,
    };
    let walk = PlayerInput {
        forward: 1,
        yaw: 0.7,
        ..Default::default()
    };
    let mut worlds = [flat_world(), flat_world()];
    let mut systems: Vec<EntitySystem> = worlds.iter_mut().map(system).collect();
    let id = systems[0].spawn_player(&mut worlds[0], start).unwrap();
    assert_eq!(systems[1].spawn_player(&mut worlds[1], start).unwrap(), id);
    for (w, s) in worlds.iter_mut().zip(systems.iter_mut()) {
        s.send_input(w, id, &walk).unwrap();
        for _ in 0..60 {
            s.update(w);
        }
    }
    // Drift the second copy.
    let t = *systems[1].entities.transform(id).unwrap();
    systems[1].entities.set_transform(
        id,
        Transform {
            position: t.position + DVec3::new(0.01, 0.0, -0.02),
            ..t
        },
    );
    let fix = systems[0].correction(&worlds[0], id).unwrap();
    // A new input the same step, before the correction.
    let turn = PlayerInput { yaw: 1.5, ..walk };
    for (w, s) in worlds.iter_mut().zip(systems.iter_mut()) {
        s.send_input(w, id, &turn).unwrap();
        w.issue(fix.clone()).unwrap();
        for _ in 0..30 {
            s.update(w);
        }
    }
    assert_eq!(worlds[0].entity_hash, worlds[1].entity_hash);
    let p = |s: &EntitySystem| *s.entities.player(id).unwrap();
    assert_eq!(p(&systems[1]).input, turn.quantised());
    assert_eq!(
        systems[0].entities.transform(id),
        systems[1].entities.transform(id)
    );
}

/// A detached step moves a copy exactly as the system moves the player,
/// and leaves the system alone.
#[test]
fn a_detached_step_matches_the_system() {
    let mut w = flat_world();
    let mut sys = system(&mut w);
    let id = sys
        .spawn_player(
            &mut w,
            Transform {
                position: DVec3::new(0.0, 0.0, 0.0),
                yaw: 0.0,
            },
        )
        .unwrap();
    sys.update(&mut w);
    let walk = PlayerInput {
        forward: 1,
        right: 1,
        yaw: 0.4,
        ..Default::default()
    }
    .quantised();
    let mut t = *sys.entities.transform(id).unwrap();
    let mut p = *sys.entities.player(id).unwrap();
    p.input = walk;
    let mut sweep = lithium_core::sweep::Sweep::default();
    for _ in 0..40 {
        sys.step_detached(&w, id, &mut t, &mut p, &mut sweep);
    }
    assert_ne!(t.position, sys.entities.transform(id).unwrap().position);
    sys.send_input(&mut w, id, &walk).unwrap();
    for _ in 0..40 {
        sys.update(&mut w);
    }
    assert_eq!(&t, sys.entities.transform(id).unwrap());
}
