//! Determinism (simulation-math §15, §17): the same commands give the same
//! per-tick hashes on 1 and 8 threads, and a replay of the recorded log
//! from a save matches the original run tick by tick.

mod common;

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_core::coords::world_to_chunk;
use lithium_core::materials::*;
use lithium_core::object::physics::{PhysicsReport, PhysicsSettings};
use lithium_core::testutil::mat::*;
use lithium_core::{Anchor, CommandKind, Edit, FixedEdit, SaveMeta, Session, World};
use lithium_entity::{ENTITY_SECTION, EntitySystem, PlayerConfig, PlayerInput, Transform};
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

use common::*;

const SEED: u64 = 7;

/// The surface point at the origin and a generated world around it (the
/// spawn meadow's: [`meadow_generator`]).
fn forest() -> (World, IVec3) {
    world_on(&meadow_generator(SEED))
}

/// The surface point at the origin of `g`'s world and the world around it.
fn world_on(g: &lithium_gen::GeneratorPipeline) -> (World, IVec3) {
    let y = g.height_at(0.0, 0.0);
    let centre = world_to_chunk(glam::Vec3::new(0.0, y, 0.0), 0);
    let w = generated_world(g, UVec3::new(5, 3, 5), centre);
    (w, IVec3::new(0, (y * 16.0) as i32, 0))
}

fn new_sim(w: &mut World, threads: usize) -> Simulation {
    new_sim_on(w, threads, meadow_generator(SEED))
}

fn new_sim_on(w: &mut World, threads: usize, g: lithium_gen::GeneratorPipeline) -> Simulation {
    let config = SimConfig {
        seed: SEED,
        ..Default::default()
    };
    let growth = Arc::new(TerrainGrowth::new(Arc::new(g)));
    let mut s = builtin_sim(config, w, growth, threads).unwrap();
    s.set_anchors(&[Anchor::new(DVec3::ZERO, 48.0)]);
    s
}

/// The scripted commands: embers among the trees and blades, a crater,
/// a sapling voxel (placed, it no longer grows), a pickaxe hit;
/// `(step, command)`.
fn script(surface: IVec3) -> Vec<(u64, CommandKind)> {
    let m = |v: IVec3| v.as_vec3() / 16.0;
    let s = surface;
    let edit = |e: Edit| CommandKind::Edit(FixedEdit::from_edit(&e));
    let pick = lithium_core::testutil::tools::pickaxe();
    vec![
        (
            6,
            edit(Edit::Sphere {
                center: (m(s + IVec3::new(20, 4, 10))).as_dvec3(),
                radius: 0.25,
                material: EMBER,
            }),
        ),
        (
            31,
            edit(Edit::Sphere {
                center: (m(s + IVec3::new(-30, 0, 0))).as_dvec3(),
                radius: 1.5,
                material: AIR,
            }),
        ),
        (
            62,
            edit(Edit::Box {
                min: (m(s + IVec3::new(-5, 1, 25))).as_dvec3(),
                max: (m(s + IVec3::new(-4, 2, 26))).as_dvec3(),
                material: SAPLING,
            }),
        ),
        (
            93,
            CommandKind::Destroy(pick.command(s + IVec3::new(8, -3, -12), Vec3::NEG_Y, 0.8, 5)),
        ),
        (
            600,
            edit(Edit::Sphere {
                center: (m(s + IVec3::new(-40, 6, -20))).as_dvec3(),
                radius: 0.4,
                material: EMBER,
            }),
        ),
    ]
}

/// Run the script for `ticks` ticks through a session; the state hash at
/// every step (and the world).
fn scenario(threads: usize, ticks: u64) -> (Vec<(u64, u64)>, World) {
    let (mut w, surface) = forest();
    let s = new_sim(&mut w, threads);
    let mut session = Session::new(PhysicsSettings::default());
    session.ticks = Some(Box::new(s));
    session.hash_steps = true;
    let script = script(surface);
    let mut report = PhysicsReport::default();
    let mut next = 0;
    while w.clock.step < ticks * 6 {
        while next < script.len() && script[next].0 == w.clock.step {
            // A command a step refuses (a crater over unloaded ground)
            // would be refused on every thread count alike.
            let _ = w.issue(script[next].1.clone());
            next += 1;
        }
        session.step(&mut w, &mut report);
    }
    (std::mem::take(&mut session.step_hashes), w)
}

#[test]
fn thread_count_independent() {
    let (h1, w1) = scenario(1, 1500);
    let (h8, w8) = scenario(8, 1500);
    assert_eq!(h1.len(), h8.len());
    for (a, b) in h1.iter().zip(&h8) {
        assert_eq!(a, b, "step {} differs", a.0);
    }
    assert_eq!(w1.state_hash(), w8.state_hash());
    // The scenario did something: the fires left ash and charcoal.
    let (lo, hi) = (IVec3::new(-100, -100, -100), IVec3::new(100, 100, 100));
    let (_, surface) = forest();
    let burnt = count(&w1, surface + lo, surface + hi, ASH)
        + count(&w1, surface + lo, surface + hi, CHARCOAL);
    assert!(burnt > 50, "burnt {burnt}");
}

/// The example pack's player for an entity system whose commands `w`
/// handles (characters.md §5).
fn entities(w: &mut World) -> EntitySystem {
    let config =
        PlayerConfig::from_toml(include_str!("../../../content/example/player.toml")).unwrap();
    let sys = EntitySystem::new(Arc::new(config)).unwrap();
    sys.register_commands(w).unwrap();
    sys
}

/// Record the commands of a run, save it part way (with the simulation's
/// records and the characters), load the save into a fresh world with a
/// fresh simulation and entity system and replay the rest of the log: the
/// state hash matches at every step. One player walks through the scene,
/// turning, and another stands.
#[test]
fn replay_from_save() {
    replay_from_save_on("meadow", meadow_generator);
}

/// The same on the test world without the spawn meadow, whose origin is
/// under the sea, so the save holds settled sea water.
#[test]
fn replay_from_save_at_sea() {
    let g = sea_generator(SEED);
    assert!(g.height_at(0.0, 0.0) < -4.0, "the origin is under the sea");
    replay_from_save_on("sea", sea_generator);
}

/// The engine test world of `seed` as configured (no spawn meadow).
fn sea_generator(seed: u64) -> lithium_gen::GeneratorPipeline {
    lithium_gen::GeneratorPipeline::from_config(
        &lithium_gen::testutil::world_config(seed),
        &lithium_gen::testutil::world_materials(),
    )
    .expect("the test world's stages resolve")
}

fn replay_from_save_on(name: &str, generator: fn(u64) -> lithium_gen::GeneratorPipeline) {
    let (mut w, surface) = world_on(&generator(SEED));
    let s = new_sim_on(&mut w, 4, generator(SEED));
    let mut players = entities(&mut w);
    let mut session = Session::new(PhysicsSettings::default());
    session.ticks = Some(Box::new(s));
    session.hash_steps = true;
    w.log.start();
    let ground = surface.y as f64 / 16.0;
    let at = |x: f64, z: f64| Transform {
        position: DVec3::new(x, ground, z),
        yaw: 0.4,
    };
    let walker = players.spawn_player(&mut w, at(2.0, 2.0)).unwrap();
    players.spawn_player(&mut w, at(-3.0, 1.0)).unwrap();
    let walk = |yaw: f32| PlayerInput {
        forward: 1,
        yaw,
        ..Default::default()
    };
    players.send_input(&mut w, walker, &walk(0.4)).unwrap();
    session.entities = Some(Box::new(players));
    let script = script(surface);
    let mut report = PhysicsReport::default();
    let save_at = 700 * 6;
    let end = 1400 * 6;
    let dir = Scratch::new(name);
    let path = dir.0.join("mid.lith");
    let mut next = 0;
    while w.clock.step < end {
        if w.clock.step == save_at {
            // The save data settles the moving water first.
            let sim: &mut Simulation = session.ticks_as_mut().unwrap();
            let data = sim.save_data(&mut w);
            let meta = SaveMeta {
                seed: SEED,
                camera_position: DVec3::ZERO,
                yaw: 0.0,
                pitch: 0.0,
            };
            let players = session.entities_as_mut::<EntitySystem>().unwrap();
            assert_eq!(players.entities.len(), 2);
            let section = players.save_section(&w);
            w.save_sections(&path, &meta, &Default::default(), Some(&data), &[section])
                .unwrap();
            session.step_hashes.clear();
            w.log.take();
        }
        while next < script.len() && script[next].0 == w.clock.step {
            let _ = w.issue(script[next].1.clone());
            next += 1;
        }
        if w.clock.step % 600 == 300 {
            // Turn: the walker wanders through the scene.
            let players = session.entities_as_mut::<EntitySystem>().unwrap();
            let yaw = (w.clock.step / 600) as f32 * 1.9;
            players.send_input(&mut w, walker, &walk(yaw)).unwrap();
        }
        session.step(&mut w, &mut report);
    }
    let original = std::mem::take(&mut session.step_hashes);
    let log = w.log.take();

    // A fresh world: load the save, stream the chunks back (the generator
    // remakes what the save does not hold), replay the log tail.
    let (mut r, _) = world_on(&generator(SEED));
    let mut sim = new_sim_on(&mut r, 2, generator(SEED));
    let mut players = entities(&mut r);
    let mut save = r.read_save(&path).unwrap();
    save.map_rules(&sim.rule_table()).unwrap();
    let hash = save.sim().unwrap().hash;
    let water = save.sim().unwrap().water.clone();
    let section = save.section(ENTITY_SECTION).unwrap().to_vec();
    r.apply_save(save).unwrap();
    regenerate(&mut r, &generator(SEED));
    sim.reset(&mut r, hash);
    sim.load_water(&mut r, &water);
    players.load_section(&mut r, Some(&section)).unwrap();
    assert_eq!(players.entities.len(), 2);
    let mut rs = Session::replay(PhysicsSettings::default(), log);
    rs.ticks = Some(Box::new(sim));
    rs.entities = Some(Box::new(players));
    rs.hash_steps = true;
    while r.clock.step < end {
        rs.step(&mut r, &mut report);
    }
    assert_eq!(rs.replay_errors, 0);
    assert_eq!(original.len(), rs.step_hashes.len());
    for (a, b) in original.iter().zip(&rs.step_hashes) {
        assert_eq!(a, b, "step {} differs", a.0);
    }
}

/// A replay test's own save directory (the tests of this binary run in one
/// process), removed when it drops, a failed test's too.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("lithium-sim-replay-{name}-{}", std::process::id())))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Refill the window after a load: stored chunks from the edited store,
/// the rest from the generator (what the streamer does).
fn regenerate(w: &mut World, g: &lithium_gen::GeneratorPipeline) {
    let mut b = lithium_gen::ChunkBuilder::new();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if let Some(r) = w.restore_stored(0, c) {
            r.unwrap();
            continue;
        }
        g.generate_box(0, c * 64, &mut b);
        w.insert_packed(0, c, &b.pack()).unwrap();
    }
}
