//! The water core's bodies through the simulation: a save keeps them to
//! the fill unit and a load continues alike, the thread count changes
//! nothing, and a block dropped into a pool strikes it (an impulse and a
//! splash). The bodies' own behaviour is unit tested in
//! `water/core/body/tests.rs`; the scenes in `water_scenes.rs`.

mod common;

use common::*;
use glam::{DVec3, IVec3, UVec3};
use lithium_core::materials::AIR;
use lithium_core::object::physics::PhysicsSettings;
use lithium_core::object::{ObjectState, pack_dense};
use lithium_core::testutil::mat::{STONE, WATER};
use lithium_core::{Anchor, CommandKind, Edit, FixedEdit, SaveIdentity, SaveMeta, World};
use lithium_sim::water::{FILL, WaterConfig};
use lithium_sim::{SimConfig, Simulation};

const F: i64 = FILL as i64;

/// Stone below y 32, a pit 32 x 32 x 12 holding water to y 28 at the
/// origin and another at x -160, outside the level 0 window
/// ([`near_world`]).
fn ground(v: IVec3) -> u8 {
    let x = if v.x < -64 { v.x + 160 } else { v.x };
    let pit = (0..32).contains(&x) && (0..32).contains(&v.z) && v.y >= 20;
    match v.y {
        y if y >= 32 => AIR,
        y if pit && y < 28 => WATER,
        _ if pit => AIR,
        _ => STONE,
    }
}

fn config() -> SimConfig {
    SimConfig {
        water: WaterConfig {
            ..WaterConfig::default()
        },
        ..Default::default()
    }
}

/// A 6 x 3 x 6 chunk window on chunk x 1 (chunks x -2..=3: the far pond's
/// chunk x -3 is outside it), not loaded yet.
fn near_world() -> World {
    let mut w = empty_world(UVec3::new(6, 3, 6));
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, IVec3::new(1, 0, 0), &mut d)
        .expect("recentre");
    w
}

/// Load the window's chunks that are not loaded: from the edited store,
/// else from [`ground`].
fn fill(w: &mut World) {
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if w.chunk_ref(0, c) == lithium_core::ChunkRef::UNLOADED && w.restore_stored(0, c).is_none()
        {
            let mut b = lithium_gen::ChunkBuilder::new();
            for z in 0..64 {
                for y in 0..64 {
                    for x in 0..64 {
                        let m = ground(c * 64 + IVec3::new(x, y, z));
                        if m != 0 {
                            b.set(x as u32, y as u32, z as u32, m);
                        }
                    }
                }
            }
            w.insert_packed(0, c, &b.pack()).expect("insert");
        }
    }
}

fn world_and_sim(threads: usize) -> (World, Simulation) {
    let mut w = near_world();
    fill(&mut w);
    let mut s = sim(&mut w, config(), threads);
    s.set_anchors(&[Anchor::new(DVec3::new(1.0, 1.5, 1.0), 8.0)]);
    (w, s)
}

fn edit(w: &mut World, lo: IVec3, hi: IVec3, m: u8) {
    let e = Edit::Box {
        min: lo.as_dvec3() / 16.0,
        max: hi.as_dvec3() / 16.0,
        material: m,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("edit");
}

/// The bodies as (id, volume, level, voxels).
fn bodies(s: &Simulation) -> Vec<(u32, i64, i64, u64)> {
    s.water()
        .core()
        .bodies()
        .map(|b| (b.id(), b.volume(), b.level(), b.voxels()))
        .collect()
}

/// A lake at an odd level, a stone placed in it and water dug out.
fn scenario(w: &mut World, s: &mut Simulation) {
    run(w, s, 4);
    let core = s.water_core_mut();
    let id = core.body_at(IVec3::new(10, 25, 10)).expect("the lake").id();
    assert!(core.add_fill(id, 3 * 32 * 32 * F / 2 + 7));
    run(w, s, 2);
    edit(w, IVec3::new(4, 20, 4), IVec3::new(12, 26, 12), STONE);
    run(w, s, 2);
    edit(w, IVec3::new(20, 26, 20), IVec3::new(24, 30, 24), AIR);
}

fn meta() -> SaveMeta {
    SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    }
}

fn identity() -> SaveIdentity {
    SaveIdentity {
        generator_version: 2,
        terrain_hash: 0xABCD,
        pack_name: "default".into(),
        pack_version: "1".into(),
        ..Default::default()
    }
}

/// A body as (id, volume, level, voxels).
type BodyRow = (u32, i64, i64, u64);

/// The core's state: its bodies, the columns' fill and its digest.
fn core_state(s: &Simulation) -> (Vec<BodyRow>, i64, u64) {
    let core = s.water().core();
    (bodies(s), core.column_fill(), core.digest())
}

/// The bodies' volumes (to the fill unit), levels and voxels and the
/// columns' moving water survive a save (format 25: the dig
/// woke the lake, so its water is moving when the save is made), with a
/// write still in the journal; the loaded world has the saved state
/// hash and goes on exactly as the saved one does.
#[test]
fn bodies_survive_a_save() {
    let (mut w, mut s) = world_and_sim(2);
    scenario(&mut w, &mut s);
    s.settle_water(&mut w);
    let saved = core_state(&s);
    assert!(saved.1 > 0, "no moving water at the save: {saved:?}");
    assert!(
        (saved.1 + saved.0.iter().map(|b| b.1).sum::<i64>()) % F != 0,
        "an odd volume: {saved:?}"
    );
    let dir = std::env::temp_dir().join(format!("lithium-sim-bodies-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("bodies.lsav");
    let data = s.save_data(&mut w);
    w.save_with(&path, &meta(), &identity(), Some(&data))
        .expect("save");

    let mut w2 = near_world();
    let mut s2 = sim(&mut w2, config(), 2);
    s2.set_anchors(&[Anchor::new(DVec3::new(1.0, 1.5, 1.0), 8.0)]);
    let mut save = w2.read_save(&path).expect("read");
    save.check_identity(&identity()).expect("identity");
    save.map_rules(&s2.rule_table()).expect("rules");
    let hash = save.sim().expect("sim").hash;
    let water = save.sim().expect("sim").water.clone();
    assert_eq!(water.bodies.len(), saved.0.len());
    assert!(
        !water.columns.tiles.is_empty(),
        "the save holds the columns"
    );
    w2.apply_save(save).expect("apply");
    let _ = std::fs::remove_dir_all(&dir);
    fill(&mut w2);
    s2.reset(&mut w2, hash);
    s2.load_water(&mut w2, &water);
    assert_eq!(core_state(&s2), saved);
    assert_eq!(w2.sim_hash, w.sim_hash);
    // Both go on alike, with another edit.
    for (wx, sx) in [(&mut w, &mut s), (&mut w2, &mut s2)] {
        run(wx, sx, 3);
        edit(wx, IVec3::new(0, 22, 0), IVec3::new(4, 24, 4), STONE);
        run(wx, sx, 3);
    }
    assert_eq!(core_state(&s2), core_state(&s));
    assert_eq!(w2.sim_hash, w.sim_hash);
}

/// Stream-in: water in chunks outside the loaded window is in no body;
/// when the window reaches them and they load, their water becomes
/// bodies.
#[test]
fn water_becomes_bodies_as_its_chunks_load() {
    let (mut w, mut s) = world_and_sim(2);
    run(&mut w, &mut s, 2);
    let core = s.water().core();
    assert!(core.body_at(IVec3::new(10, 25, 10)).is_some());
    assert!(core.body_at(IVec3::new(-150, 25, 10)).is_none());
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, IVec3::ZERO, &mut d).expect("recentre");
    fill(&mut w);
    run(&mut w, &mut s, 1);
    let core = s.water().core();
    let b = core
        .body_at(IVec3::new(-150, 25, 10))
        .expect("the far pond is a body");
    assert_eq!(b.voxels(), 32 * 32 * 8);
    assert_eq!(b.volume(), 32 * 32 * 8 * F);
    assert_eq!(b.level(), 28 * F);
    // The near lake keeps its body and is not taken in twice when the
    // window moves back.
    let near = core.body_at(IVec3::new(10, 25, 10)).map(|b| b.volume());
    w.recenter_level(0, IVec3::new(1, 0, 0), &mut d)
        .expect("recentre");
    fill(&mut w);
    run(&mut w, &mut s, 2);
    let core = s.water().core();
    assert_eq!(
        core.body_at(IVec3::new(10, 25, 10)).map(|b| b.volume()),
        near
    );
}

/// The water the pit's area holds (still voxels at their settled levels,
/// out to 2 m round the pit: a splash's drops settle as voxels where they
/// land), the core's fill, the ground stores and the ledger: constant while
/// nothing is placed.
fn mass(w: &World, s: &Simulation) -> i64 {
    let water = s.water();
    let mut still = 0;
    for z in -32..64 {
        for y in 16..48 {
            for x in -32..64 {
                let v = IVec3::new(x, y, z);
                if w.get_voxel(0, v) == WATER {
                    still += F;
                }
            }
        }
    }
    still + water.core().fill() + water.ledger().total()
}

/// A stone block dropped into the pool strikes it: the pool wakes where it
/// enters, a splash is recorded, the mass stays exact every tick, and the
/// water settles back into one body.
#[test]
fn a_block_dropped_into_a_pool_strikes_it() {
    let mut w = near_world();
    fill(&mut w);
    let mut s = sim(&mut w, config(), 2);
    s.set_anchors(&[Anchor::new(DVec3::new(1.0, 1.5, 1.0), 8.0)]);
    let mut session = lithium_core::Session::new(PhysicsSettings::default());
    session.ticks = Some(Box::new(s));
    let sim = |session: &lithium_core::Session| {
        let c = session
            .ticks_as::<Simulation>()
            .expect("the simulation")
            .water()
            .core();
        (c.stats().columns.woken, c.column_fill(), c.bodies().count())
    };
    session.advance(&mut w, 24);
    let s = session.ticks_as::<Simulation>().expect("the simulation");
    let m0 = mass(&w, s);
    w.observe.enable();
    let packed = pack_dense(|v| {
        if v.cmplt(IVec3::splat(8)).all() {
            STONE
        } else {
            AIR
        }
    });
    w.add_object(
        &packed,
        ObjectState::at(DVec3::new(16.0, 40.0, 16.0) / 16.0, IVec3::ZERO),
    )
    .expect("room for the block");
    let (mut woke, mut moved, mut splashes) = (0, 0, 0);
    for _ in 0..240 {
        session.advance(&mut w, 1);
        let (woken, columns, _) = sim(&session);
        woke += woken;
        moved = moved.max(columns);
        splashes += w.observe.splashes().len();
        w.observe.clear();
        let s = session.ticks_as::<Simulation>().expect("the simulation");
        assert_eq!(mass(&w, s), m0, "the mass changed");
    }
    assert!(woke > 0 && moved > 0, "the block woke no water");
    assert!(splashes > 0, "no splash");
    for _ in 0..20 {
        session.advance(&mut w, 120);
        let s = session.ticks_as::<Simulation>().expect("the simulation");
        assert_eq!(mass(&w, s), m0, "the mass changed");
        // The block, at rest, is written into the world (displacing
        // water) on its own clock; the stable window starts after it.
        if s.water().core().is_at_rest() && w.objects.is_empty() {
            break;
        }
    }
    let (_, columns, _) = sim(&session);
    // The pool is one body again. Resting-sheet freezing can preserve the splash's shallow
    // drops as exact fractional sheets in frozen columns.
    let s = session.ticks_as::<Simulation>().expect("the simulation");
    let pools = s
        .water()
        .core()
        .bodies()
        .filter(|b| b.level() <= 32 * FILL as i64)
        .count();
    let core = s.water().core();
    assert_eq!(pools, 1, "the main pool is one body again");
    assert!(core.is_at_rest(), "the splash water settles");
    assert_eq!(core.stream_fill(), 0, "no water remains in flight");
    assert!(
        columns == 0 || core.baked().iter().any(|b| b.0 > 0),
        "remaining fractional sheets are frozen"
    );
    let bodies = |s: &Simulation| {
        s.water()
            .core()
            .bodies()
            .map(|b| (b.id(), b.volume(), b.level()))
            .collect::<Vec<_>>()
    };
    // The session advances its clock and other simulation hashes even
    // while water sleeps. Compare voxel chunks and water state directly.
    let voxels = |w: &World| {
        w.levels[0]
            .window_coords()
            .map(|c| (c, w.chunk_hash(0, c)))
            .collect::<Vec<_>>()
    };
    let settled = (voxels(&w), columns, bodies(s), core.baked());
    for _ in 0..20 {
        session.advance(&mut w, 1);
        let s = session.ticks_as::<Simulation>().expect("the simulation");
        let core = s.water().core();
        assert_eq!(mass(&w, s), m0, "the mass changed at rest");
        assert!(core.is_at_rest());
        assert_eq!(core.stream_fill(), 0);
        let stats = core.stats();
        assert_eq!(
            (
                stats.columns.work,
                stats.columns.woken,
                stats.columns.snapped,
                stats.refreshed,
                stats.traced,
            ),
            (0, 0, 0, 0, 0),
            "the settled splash does no water simulation work"
        );
        assert_eq!(
            (voxels(&w), core.column_fill(), bodies(s), core.baked()),
            settled,
            "the pool and frozen sheets remain stable"
        );
    }
}

/// The bodies and the state hash do not depend on the thread count.
#[test]
fn bodies_do_not_depend_on_threads() {
    let mut hashes = Vec::new();
    for threads in [1, 2, 4, 8] {
        let (mut w, mut s) = world_and_sim(threads);
        scenario(&mut w, &mut s);
        let h = run(&mut w, &mut s, 4);
        hashes.push((h, bodies(&s), s.water().digest()));
    }
    for h in &hashes[1..] {
        assert_eq!(h, &hashes[0]);
    }
}
