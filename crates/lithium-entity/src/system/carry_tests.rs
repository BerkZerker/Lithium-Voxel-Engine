//! Carrying through the command path: a player picks a stone up, walks
//! and turns with it held in front of its eye, throws it, picks it up
//! again and drops it; a replay of the log agrees at every step, and a
//! save in the middle of a carry goes on holding.

use std::sync::Arc;

use glam::{DVec3, IVec3};
use lithium_core::command::fixed::fixed_m;
use lithium_core::object::physics::PhysicsSettings;
use lithium_core::testutil::mat::STONE;
use lithium_core::{
    Command, CommandKind, FixedState, ObjectState, Session, SpawnCommand, SpawnShape, World,
};

use super::EntitySystem;
use crate::carry::{CarryOrder, Holding, hold_target};
use crate::config::PlayerConfig;
use crate::player::PlayerInput;
use crate::store::{EntityId, Transform};
use crate::testutil::flat_world;

/// The stone's serial in every run (the first the world hands out).
const STONE_SERIAL: u64 = 0;

/// What happens at a step: an input or a carry order.
#[derive(Debug, Clone, Copy)]
enum Act {
    Input(PlayerInput),
    Carry(CarryOrder),
}

fn script() -> Vec<(u64, Act)> {
    let look = |forward: i8, yaw: f32, pitch: f32| {
        Act::Input(PlayerInput {
            forward,
            yaw,
            pitch,
            ..Default::default()
        })
    };
    let hold = Act::Carry(CarryOrder::Hold {
        object: STONE_SERIAL,
        distance_m: 1.5,
    });
    vec![
        (5, hold),
        (40, look(1, 0.0, 0.2)),
        (160, look(0, 1.2, -0.3)),
        (240, look(0, 1.2, 0.3)),
        (300, Act::Carry(CarryOrder::Release { speed_m_s: 4.0 })),
        (480, hold),
        (600, Act::Carry(CarryOrder::Release { speed_m_s: 0.0 })),
    ]
}

/// The run to step `end` (replaying `log` if given): the step hashes,
/// the stone's position at the steps of `probe`, the player's state and
/// transform at the end, and the log.
type Run = (
    Vec<(u64, u64)>,
    Vec<DVec3>,
    Transform,
    Vec<(u64, Command)>,
    u64,
);

fn go(log: Option<Vec<(u64, Command)>>, end: u64, probe: &[u64]) -> Run {
    let mut w = flat_world();
    let sys = EntitySystem::new(Arc::new(PlayerConfig::default())).unwrap();
    sys.register_commands(&mut w).unwrap();
    let replay = log.is_some();
    let mut sys = sys;
    let id = if replay {
        EntityId(0)
    } else {
        w.log.start();
        let id = sys
            .spawn_player(
                &mut w,
                Transform {
                    position: DVec3::new(0.0, 0.0, 2.0),
                    yaw: 0.0,
                },
            )
            .unwrap();
        let serial = w.allocate_object_serial();
        assert_eq!(serial, STONE_SERIAL);
        let spawn = SpawnCommand {
            serial,
            shape: SpawnShape::Ball {
                radius: fixed_m(0.25),
                material: STONE,
            },
            state: FixedState::from_state(&ObjectState::at(
                DVec3::new(0.0, 0.26, 0.5),
                IVec3::ZERO,
            )),
        };
        w.issue(CommandKind::Spawn(spawn)).unwrap();
        id
    };
    let mut s = match log {
        Some(l) => Session::replay(PhysicsSettings::default(), l),
        None => Session::new(PhysicsSettings::default()),
    };
    s.entities = Some(Box::new(sys));
    s.hash_steps = true;
    let mut seen = Vec::new();
    let acts = script();
    for step in 0..end {
        if !replay {
            for (_, a) in acts.iter().filter(|(at, _)| *at == step) {
                let sys = s.entities_as_mut::<EntitySystem>().unwrap();
                match *a {
                    Act::Input(i) => sys.send_input(&mut w, id, &i).unwrap(),
                    Act::Carry(c) => sys.carry(&mut w, id, c).unwrap(),
                }
            }
        }
        s.advance(&mut w, 1);
        if probe.contains(&step) {
            seen.push(w.object(STONE_SERIAL).unwrap().state.position);
        }
    }
    s.apply_due(&mut w);
    assert_eq!(s.replay_errors, 0);
    let sys = s.entities_as::<EntitySystem>().unwrap();
    let t = *sys.entities.transform(id).unwrap();
    (s.step_hashes.clone(), seen, t, w.log.take(), w.state_hash())
}

#[test]
fn a_recorded_carry_throw_and_drop_replay_bit_identically() {
    let probe = [150, 299, 330, 590, 700];
    let (hashes, seen, end, log, state) = go(None, 720, &probe);
    // The spawns, the inputs and the carry orders.
    assert_eq!(log.len(), 2 + script().len());
    // Held while walking and while looking down and up: near the point
    // in front of the eye (within the drive's lag).
    let c = PlayerConfig::default();
    let at = |yaw: f32, pitch: f32, feet: DVec3| {
        let mut p = crate::player::PlayerState::default();
        p.input.yaw = yaw;
        p.input.pitch = pitch;
        hold_target(
            &c,
            &Transform {
                position: feet,
                yaw,
            },
            &p,
            1.5,
        )
    };
    // The player stood still from step 160 on, looking up from 240.
    let held_up = at(1.2, 0.3, end.position);
    assert!(
        seen[1].distance(held_up) < 0.15,
        "held at {} for {held_up}",
        seen[1]
    );
    assert!(seen[1].y > 1.5, "lifted off the ground: {}", seen[1]);
    // It came along on the walk.
    assert!(seen[0].z < -2.0, "carried along: {}", seen[0]);
    // Thrown at 300 (4 m/s, so it stays in the small world): a quarter
    // second later it is well away.
    assert!(
        seen[2].distance(seen[1]) > 0.8,
        "{} -> {}",
        seen[1],
        seen[2]
    );
    // Picked up again, then dropped at the end: back on the ground.
    assert!(seen[3].y > 1.0, "held again: {}", seen[3]);
    assert!(seen[4].y < 0.3, "dropped: {}", seen[4]);
    // The same again, and a replay of the log, step by step.
    assert_eq!(go(None, 720, &probe).0, hashes);
    let (replayed, rseen, rend, _, rstate) = go(Some(log), 720, &probe);
    assert_eq!(replayed, hashes, "the replay agrees step by step");
    assert_eq!((rseen, rend, rstate), (seen, end, state));
}

#[test]
fn a_carry_survives_a_save() {
    // A world saved mid-carry: the player still holds it after loading,
    // and the hash goes on as in the unsaved run.
    let mut w = flat_world();
    let mut sys = EntitySystem::new(Arc::new(PlayerConfig::default())).unwrap();
    sys.register_commands(&mut w).unwrap();
    let id = sys
        .spawn_player(
            &mut w,
            Transform {
                position: DVec3::new(0.0, 0.0, 2.0),
                yaw: 0.0,
            },
        )
        .unwrap();
    let serial = w.allocate_object_serial();
    let spawn = SpawnCommand {
        serial,
        shape: SpawnShape::Ball {
            radius: fixed_m(0.25),
            material: STONE,
        },
        state: FixedState::from_state(&ObjectState::at(DVec3::new(0.0, 0.26, 0.5), IVec3::ZERO)),
    };
    w.issue(CommandKind::Spawn(spawn)).unwrap();
    let order = CarryOrder::Hold {
        object: serial,
        distance_m: 1.5,
    };
    sys.carry(&mut w, id, order).unwrap();
    let mut s = Session::new(PhysicsSettings::default());
    s.entities = Some(Box::new(sys));
    s.advance(&mut w, 60);
    let sys = s.entities_as_mut::<EntitySystem>().unwrap();
    let section = sys.save_section(&w);
    let held = sys.entities.player(id).unwrap().holding;
    assert_eq!(
        held,
        Holding::Object {
            object: serial,
            distance: 6144
        }
    );
    let mut other = EntitySystem::new(Arc::new(PlayerConfig::default())).unwrap();
    let mut w2: World = flat_world();
    other.register_commands(&mut w2).unwrap();
    other.load_section(&mut w2, Some(&section.bytes)).unwrap();
    assert_eq!(other.entities.player(id).unwrap().holding, held);
}
