//! Save format 3 with simulation records, eviction with records riding in
//! the edited store, and a chunk outside the loaded window pausing until it
//! loads again (simulation-math §17).

mod common;

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::{
    Anchor, CommandKind, Edit, FixedEdit, SaveError, SaveIdentity, SaveMeta, SimAttributePage,
    World,
};
use lithium_sim::rules::RulesFile;
use lithium_sim::water::WaterConfig;
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

use common::*;

fn ground(v: IVec3) -> u8 {
    match v.y {
        y if y > 31 => AIR,
        y if y > 20 => DIRT,
        _ => STONE,
    }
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

fn place(w: &mut World, at: IVec3, m: u8) {
    let e = Edit::Box {
        min: at.as_dvec3() / 16.0,
        max: (at + 1).as_dvec3() / 16.0,
        material: m,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .unwrap();
}

fn save(w: &mut World, s: &mut Simulation, path: &std::path::Path) {
    let data = s.save_data(w);
    w.save_with(path, &meta(), &identity(), Some(&data))
        .unwrap();
}

/// Load `path` into a fresh painted world and simulation.
fn load(path: &std::path::Path) -> (World, Simulation) {
    let mut w = empty_world(UVec3::new(6, 3, 6));
    let config = SimConfig {
        water: WaterConfig::default(),
        ..Default::default()
    };
    let mut s = sim(&mut w, config, 2);
    s.set_anchors(&[Anchor::new(DVec3::new(2.0, 2.0, 2.0), 8.0)]);
    let mut save = w.read_save(path).unwrap();
    save.check_identity(&identity()).unwrap();
    save.map_rules(&s.rule_table()).unwrap();
    let hash = save.sim().unwrap().hash;
    let water = save.sim().unwrap().water.clone();
    w.apply_save(save).unwrap();
    refill(&mut w);
    s.reset(&mut w, hash);
    s.load_water(&mut w, &water);
    (w, s)
}

/// Fill the window: stored chunks back from the edited store, the rest
/// painted (what the streamer does with the generator).
fn refill(w: &mut World) {
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    let mut b = lithium_gen::ChunkBuilder::new();
    for c in coords {
        if w.chunk_ref(0, c) != lithium_core::ChunkRef::UNLOADED {
            continue;
        }
        if let Some(r) = w.restore_stored(0, c) {
            r.unwrap();
            continue;
        }
        b.clear();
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
        w.insert_packed(0, c, &b.pack()).unwrap();
    }
}

/// Pending entries, awake masks, quiet counters, disturbed masks and an
/// attribute page survive a save and load, in active chunks and in a
/// frozen record; saving the loaded world gives the same bytes; two
/// saves of one world are identical files.
#[test]
fn save_v3_round_trip() {
    let dir = std::env::temp_dir().join(format!("lithium-sim-save-{}", std::process::id()));
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, ground);
    let config = SimConfig {
        water: WaterConfig::default(),
        ..Default::default()
    };
    let mut s = sim(&mut w, config, 2);
    s.set_anchors(&[Anchor::new(DVec3::new(2.0, 2.0, 2.0), 8.0)]);
    // Embers on bare dirt: burn-outs pending; one in a chunk on the
    // window's face (its neighbours past it are not loaded), which stays
    // frozen.
    place(&mut w, IVec3::new(3, 32, 3), EMBER);
    place(&mut w, IVec3::new(150, 32, 5), EMBER);
    place(&mut w, IVec3::new(10, 32, -3), SAPLING);
    run(&mut w, &mut s, 5);
    // Freeze everything (the window leaves; the edited chunks are
    // stashed with their records), let time pass, come back, and attach
    // an attribute page to the frozen record.
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, IVec3::new(500, 0, 0), &mut d).unwrap();
    run(&mut w, &mut s, 300);
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    refill(&mut w);
    let c = IVec3::new(2, 0, 0);
    let mut rec = w.edited.take_sim_record(c).expect("frozen record");
    rec.attributes.push(SimAttributePage {
        layer: 1,
        brick: 7,
        values: Box::new([42; 512]),
    });
    w.edited.put_sim_record(c, rec.clone());
    // The chunks inside the window thaw, the one on its face does not:
    // the save has active and frozen records.
    run(&mut w, &mut s, 1);
    assert!(s.state().active_chunks() > 0);
    // A save settles the water first, as the app's does (the water core's
    // prepared step is not saved).
    s.settle_water(&mut w);
    let (a, b) = (dir.join("a.lith"), dir.join("b.lith"));
    save(&mut w, &mut s, &a);
    save(&mut w, &mut s, &b);
    assert!(std::fs::read(&a).unwrap() == std::fs::read(&b).unwrap());
    let (mut w2, mut s2) = load(&a);
    let c2 = dir.join("c.lith");
    save(&mut w2, &mut s2, &c2);
    assert!(std::fs::read(&a).unwrap() == std::fs::read(&c2).unwrap());
    assert_eq!(w2.edited.sim_record(c), Some(&rec));
    assert_eq!(w2.clock.step, w.clock.step);
    assert_eq!(w2.state_hash(), w.state_hash());
    std::fs::remove_dir_all(&dir).ok();
}

/// A save made with another pack, generator or rule set is refused; a
/// renumbered material table is remapped by name.
#[test]
fn save_identity_and_names() {
    let dir = std::env::temp_dir().join(format!("lithium-sim-names-{}", std::process::id()));
    let path = dir.join("n.lith");
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, ground);
    let mut s = sim(&mut w, SimConfig::default(), 1);
    place(&mut w, IVec3::new(3, 32, 3), EMBER);
    run(&mut w, &mut s, 2);
    save(&mut w, &mut s, &path);
    let fresh = empty_world(UVec3::new(6, 3, 6));
    let loaded = fresh.read_save(&path).unwrap();
    let other = SaveIdentity {
        pack_name: "other".into(),
        ..identity()
    };
    assert!(matches!(
        loaded.check_identity(&other),
        Err(SaveError::Identity(_))
    ));
    let newer = SaveIdentity {
        generator_version: 3,
        ..identity()
    };
    assert!(matches!(
        loaded.check_identity(&newer),
        Err(SaveError::Identity(_))
    ));
    let mut loaded = fresh.read_save(&path).unwrap();
    let missing = vec![(1u16, "fire_ignite".to_string())];
    assert!(matches!(
        loaded.map_rules(&missing),
        Err(SaveError::MissingName { kind: "rule", .. })
    ));
    // A pack that lists sand and gravel in the other order: the saved
    // bytes are remapped by name.
    place(&mut w, IVec3::new(-5, 32, 7), SAND);
    run(&mut w, &mut s, 1);
    save(&mut w, &mut s, &path);
    let text = lithium_gen::testutil::world_materials_toml();
    let blocks: Vec<&str> = text.split("[[material]]").collect();
    let find = |name: &str| {
        blocks
            .iter()
            .position(|b| b.contains(&format!("name = \"{name}\"\n")))
            .unwrap()
    };
    let (si, gi) = (find("sand"), find("gravel"));
    let mut swapped: Vec<&str> = blocks.clone();
    swapped.swap(si, gi);
    let swapped = swapped.join("[[material]]");
    let reg = lithium_core::MaterialRegistry::from_toml(&swapped).unwrap();
    let new_sand = reg.id_of("sand").unwrap();
    assert_ne!(new_sand, SAND);
    let mut other = empty_world(UVec3::new(6, 3, 6));
    other.materials = reg;
    let mut loaded = other.read_save(&path).unwrap();
    loaded.map_rules(&s.rule_table()).unwrap();
    other.apply_save(loaded).unwrap();
    refill(&mut other);
    assert_eq!(other.get_voxel(0, IVec3::new(-5, 32, 7)), new_sand);
    std::fs::remove_dir_all(&dir).ok();
}

/// A save naming a retired built-in rule (`damage_heal`) loads without it.
#[test]
fn a_retired_rule_name_loads_without_it() {
    let dir = std::env::temp_dir().join(format!("lithium-sim-retired-{}", std::process::id()));
    let path = dir.join("r.lith");
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, ground);
    // The rule set of a save from before it went: a rule by that name.
    let text = r#"
        builtins = ["fire_ignite", "fire_burn", "ember_place"]
        [[rule]]
        kind = "transform"
        name = "damage_heal"
        id = 1500
        from = "sand"
        to = "stone"
        one_in = 2
        away = "gravel"
        disturbed = true
    "#;
    let full = EXAMPLE_RULES;
    let roles = &full[full.find("[roles]").expect("roles")..];
    let file = RulesFile::from_toml(&format!("{text}\n{roles}")).unwrap();
    let growth = Arc::new(TerrainGrowth::new(Arc::new(meadow_generator(1))));
    let rules = file.build(&w.materials, growth.clone()).unwrap();
    let mut s = Simulation::with_rules(SimConfig::default(), &mut w, rules, growth, 1).unwrap();
    s.set_anchors(&[Anchor::new(DVec3::ZERO, 48.0)]);
    let at = IVec3::new(3, 32, 3);
    place(&mut w, at, EMBER);
    run(&mut w, &mut s, 2);
    assert!(s.rule_table().iter().any(|(_, n)| n == "damage_heal"));
    save(&mut w, &mut s, &path);
    // Loaded with the current rules, which lack it.
    let (w2, s2) = load(&path);
    assert!(!s2.rule_table().iter().any(|(_, n)| n == "damage_heal"));
    assert_ne!(w2.get_voxel(0, at), 0, "the save's edits loaded");
    std::fs::remove_dir_all(&dir).ok();
}

/// A chunk that leaves the loaded window mid-fire pauses: its record rides
/// in the edited store's packed copy, nothing of it runs while it is away
/// however long, and when it loads again its entries run the delays they
/// had left when it froze; then the fire burns out.
#[test]
fn a_chunk_outside_the_window_pauses_and_resumes() {
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, ground);
    let mut s = sim(&mut w, SimConfig::default(), 2);
    for i in 0..6 {
        place(&mut w, IVec3::new(4 + 9 * i, 32, 6 - 5 * i), EMBER);
    }
    run(&mut w, &mut s, 10);
    let spt = s.state().config().steps_per_tick();
    // What waits at the tick the chunks freeze, by delay left.
    let left = |s: &Simulation, t: u64| -> Vec<(u64, IVec3, u16)> {
        let mut v: Vec<_> = s
            .state()
            .scheduled()
            .iter()
            .map(|e| (e.due.saturating_sub(t), e.voxel, e.rule.0))
            .collect();
        v.sort_unstable_by_key(|e| (e.0, e.1.z, e.1.y, e.1.x, e.2));
        v
    };
    let frozen_at = w.clock.step / spt;
    let before = left(&s, frozen_at);
    assert!(before.len() >= 6, "burn-outs wait");
    let (lo, hi) = (IVec3::new(-64, 0, -64), IVec3::new(128, 64, 64));
    let embers = count(&w, lo, hi, EMBER) + count(&w, lo, hi, EMBER_DYING);
    assert!(embers > 0);
    // The window leaves: the edited chunks freeze with their records.
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, IVec3::new(500, 0, 0), &mut d).unwrap();
    // Longer than any burn-out waits.
    let away = 270;
    run(&mut w, &mut s, away);
    assert_eq!(s.state().pending(), 0, "nothing waits in the wheel");
    let stored_with_record = w.edited.stored().filter(|(_, p)| p.sim().is_some()).count();
    assert!(stored_with_record > 0, "records ride with stored chunks");
    // Back: the chunks load as they left, and thaw at the next tick
    // with the delays they had left.
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    refill(&mut w);
    assert_eq!(
        count(&w, lo, hi, EMBER) + count(&w, lo, hi, EMBER_DYING),
        embers,
        "nothing burned while away"
    );
    let thawed_at = w.clock.step / spt;
    run(&mut w, &mut s, 1);
    let after = left(&s, thawed_at);
    for e in before.iter().filter(|e| e.0 > 0) {
        assert!(after.contains(e), "{e:?} waits its delay after the thaw");
    }
    // Then the fire burns out.
    run(&mut w, &mut s, away);
    assert_eq!(count(&w, lo, hi, EMBER) + count(&w, lo, hi, EMBER_DYING), 0);
    assert_eq!(s.state().pending(), 0);
}

/// An ember placed in a chunk on the window's face (its neighbours past the
/// face are not loaded, so it cannot simulate) keeps its on-place rule in
/// the frozen record: nothing burns while the chunk stays on the face, and
/// once the window moves so it can simulate, the ember burns out.
#[test]
fn a_command_on_the_window_face_meets_its_rules_when_the_chunk_thaws() {
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, ground);
    let mut s = sim(&mut w, SimConfig::default(), 2);
    let c = IVec3::new(2, 0, 0);
    let at = IVec3::new(150, 32, 5);
    place(&mut w, at, EMBER);
    run(&mut w, &mut s, 300);
    let burning = |w: &World| count(w, at, at + 1, EMBER) + count(w, at, at + 1, EMBER_DYING);
    assert_eq!(burning(&w), 1, "nothing burns on the face");
    assert!(
        w.edited.sim_record(c).is_some_and(|r| !r.placed.is_empty()),
        "the frozen record keeps the write"
    );
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, IVec3::new(1, 0, 0), &mut d).unwrap();
    refill(&mut w);
    run(&mut w, &mut s, 300);
    assert_eq!(burning(&w), 0, "the ember burned out after the thaw");
}
