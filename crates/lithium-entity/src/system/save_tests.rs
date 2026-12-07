//! The entity store rides the world's save.

use std::path::PathBuf;
use std::sync::Arc;

use glam::{DVec3, IVec3};
use lithium_core::object::physics::PhysicsSettings;
use lithium_core::refs::ChunkRef;
use lithium_core::testutil::mat::STONE;
use lithium_core::{PackedChunk, SaveIdentity, SaveMeta, Session, World};

use super::EntitySystem;
use crate::config::PlayerConfig;
use crate::player::PlayerInput;
use crate::save::{ENTITY_SECTION, EntitySaveError};
use crate::store::Transform;
use crate::testutil::{bumpy_world, flat_world};

fn system(w: &mut World) -> EntitySystem {
    let sys = EntitySystem::new(Arc::new(PlayerConfig::default())).unwrap();
    sys.register_commands(w).unwrap();
    sys
}

fn session(sys: EntitySystem, log: Option<Vec<(u64, lithium_core::Command)>>) -> Session {
    let mut s = match log {
        Some(l) => Session::replay(PhysicsSettings::default(), l),
        None => Session::new(PhysicsSettings::default()),
    };
    s.entities = Some(Box::new(sys));
    s.hash_steps = true;
    s
}

fn meta() -> SaveMeta {
    SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    }
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir()
        .join(format!("lithium-entity-save-{}", std::process::id()))
        .join(name)
}

/// Refill the window after a load: stored chunks from the edited store,
/// the rest as the flat test generator makes them.
fn regenerate(w: &mut World) {
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if w.chunk_ref(0, c) != ChunkRef::UNLOADED || w.restore_stored(0, c).is_some() {
            continue;
        }
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
}

/// A fresh world and system loaded from `path`.
fn load(path: &std::path::Path) -> (World, EntitySystem) {
    let mut w = flat_world();
    let mut sys = system(&mut w);
    let save = w.read_save(path).unwrap();
    let section = save.section(ENTITY_SECTION).map(<[u8]>::to_vec);
    w.apply_save(save).unwrap();
    regenerate(&mut w);
    sys.load_section(&mut w, section.as_deref()).unwrap();
    (w, sys)
}

/// Save a world with a walking and a standing player part way, load it
/// into a fresh world and system, and step on: the state hash after the
/// load equals the saving world's and stays equal at every step, and so
/// does a replay of the commands logged after the save (characters.md
/// §6).
#[test]
fn a_saved_walk_continues_bit_identically() {
    let path = temp("walk.lith");
    let mut w = bumpy_world(3, 2);
    let mut sys = system(&mut w);
    let at = |x: f64, z: f64| Transform {
        position: DVec3::new(x, 0.0, z),
        yaw: 0.3,
    };
    let walk = PlayerInput {
        forward: 1,
        yaw: 0.7,
        ..Default::default()
    };
    let walker = sys.spawn_player(&mut w, at(0.0, 0.0)).unwrap();
    sys.spawn_player(&mut w, at(-3.0, 3.0)).unwrap();
    let mut live = session(sys, None);
    live.advance(&mut w, 1);
    let sys = live.entities_as_mut::<EntitySystem>().unwrap();
    sys.send_input(&mut w, walker, &walk).unwrap();
    live.advance(&mut w, 300);
    // Spawned between steps, so the save holds a queued spawn too.
    let sys = live.entities_as_mut::<EntitySystem>().unwrap();
    sys.spawn_player(&mut w, at(3.0, -3.0)).unwrap();
    let section = sys.save_section(&w);
    assert_eq!(section.name, ENTITY_SECTION);
    w.save_sections(&path, &meta(), &SaveIdentity::default(), None, &[section])
        .unwrap();
    let saved_hash = w.state_hash();
    w.log.start();
    // A despawn after the save: the replay must meet the loaded entity.
    live.advance(&mut w, 150);
    let sys = live.entities_as_mut::<EntitySystem>().unwrap();
    sys.despawn(&mut w, walker).unwrap();
    assert!(sys.despawn(&mut w, walker).is_err(), "only once");
    live.step_hashes.clear();
    live.advance(&mut w, 300);
    let want = std::mem::take(&mut live.step_hashes);
    let log = w.log.take();

    let (mut r, sys) = load(&path);
    assert_eq!(r.state_hash(), saved_hash, "hash right after the load");
    assert_eq!(sys.entities.len(), 3);
    let mut loaded = session(sys, None);
    loaded.advance(&mut r, 150);
    let sys = loaded.entities_as_mut::<EntitySystem>().unwrap();
    sys.despawn(&mut r, walker).unwrap();
    loaded.step_hashes.clear();
    loaded.advance(&mut r, 300);
    assert_eq!(loaded.step_hashes, want, "a loaded run agrees step by step");
    assert_eq!(r.state_hash(), w.state_hash());
    assert_eq!(
        loaded.entities_as::<EntitySystem>().unwrap().entities.len(),
        2
    );

    let (mut p, sys) = load(&path);
    let mut replay = session(sys, Some(log));
    replay.advance(&mut p, 150);
    replay.step_hashes.clear();
    replay.advance(&mut p, 300);
    assert_eq!(replay.replay_errors, 0);
    assert_eq!(replay.step_hashes, want, "a replay from the save agrees");
    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}

/// A world without players saves an empty section and loads to none
/// (the hash back to 0); corrupt sections are errors that change
/// nothing.
#[test]
fn empty_and_corrupt_sections() {
    let mut w = flat_world();
    let mut sys = system(&mut w);
    let empty = sys.save_section(&w);
    sys.load_section(&mut w, Some(&empty.bytes)).unwrap();
    assert!(sys.entities.is_empty());
    assert_eq!(w.entity_hash, 0);
    sys.spawn_player(
        &mut w,
        Transform {
            position: DVec3::ZERO,
            yaw: 0.0,
        },
    )
    .unwrap();
    let mut s = session(sys, None);
    s.advance(&mut w, 2);
    let sys = s.entities_as_mut::<EntitySystem>().unwrap();
    let full = sys.save_section(&w).bytes;
    let hash = w.entity_hash;
    assert_ne!(hash, 0);
    for n in 0..full.len() {
        assert!(
            sys.load_section(&mut w, Some(&full[..n])).is_err(),
            "truncated at {n}"
        );
    }
    let mut long = full.clone();
    long.push(0);
    assert!(sys.load_section(&mut w, Some(&long)).is_err());
    let mut old = full.clone();
    old[0] = 2;
    assert!(matches!(
        sys.load_section(&mut w, Some(&old)),
        Err(EntitySaveError::Version(2))
    ));
    assert_eq!(sys.entities.len(), 1, "a failed load changes nothing");
    assert_eq!(w.entity_hash, hash);
    sys.load_section(&mut w, Some(&full)).unwrap();
    assert_eq!(w.entity_hash, hash, "reloading the same state");
}

/// A player mid-glide (wings, attitude, speeds, timers, the steering
/// and the stick) comes back from a section bit for bit.
#[test]
fn a_gliding_player_round_trips() {
    use crate::glider::{GliderState, Steering};
    use crate::save;
    use glam::{Quat, Vec3};
    let mut p = crate::player::PlayerState::new(DVec3::new(1.0, 2.0, 3.0));
    p.input.steering = Steering::Stick;
    p.input.stick = [-127, 9];
    p.glider = GliderState {
        open: true,
        attitude: Quat::from_rotation_y(0.4),
        previous_attitude: Quat::from_rotation_x(0.1),
        spin: Vec3::new(0.1, 0.2, 0.3),
        velocity: Vec3::new(9.0, -1.0, 4.0),
        carry: Vec3::X,
        held: 1,
    };
    let mut out = save::Out::default();
    save::begin(&mut out, 5, 77);
    out.u32(1);
    let t = Transform {
        position: DVec3::ONE,
        yaw: 0.5,
    };
    save::write_entity(&mut out, crate::store::EntityId(2), &t, &p);
    let d = save::read(&out.0).unwrap();
    assert_eq!(d.entities[0].player, p);
    let mut bad = out.0.clone();
    let held = bad.len() - 1;
    bad[held] = 2;
    assert!(save::read(&bad).is_err(), "glider keys past Space");
}
