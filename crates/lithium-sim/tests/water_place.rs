//! Placements displace water: a wall laid into a still pond, or into
//! moving water, hands the water it covers back to the simulation beside
//! it. The level rises, mass plus ledger stays exact and the ledger's
//! `commands` is not charged.

mod common;

use glam::{IVec3, UVec3};
use lithium_core::place::families::{Bond, Masonry};
use lithium_core::place::{Overlap, PlaceCommand, PlacePose};
use lithium_core::testutil::mat::{MORTAR, STONE, WATER};
use lithium_core::{
    CommandKind, Edit, EditHistory, FixedEdit, SaveIdentity, SaveMeta, World, materials::AIR,
};
use lithium_sim::water::FILL;
use lithium_sim::{SimConfig, Simulation};

use common::*;

/// The box's inside (voxels, max exclusive), within chunk (0, 0, 0).
const LO: IVec3 = IVec3::new(8, 8, 8);
const HI: IVec3 = IVec3::new(40, 48, 24);
/// The pond's surface: water below it.
const TOP: i32 = 18;

/// The pond's voxel `v` (see [`pond`]).
fn pond_voxel(dam: bool, v: IVec3) -> u8 {
    let inside = v.cmpge(LO).all() && v.cmplt(HI).all();
    let shell = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
    if !shell {
        AIR
    } else if !inside || (dam && v.x == 18) {
        STONE
    } else if v.y < TOP && (!dam || v.x < 18) {
        WATER
    } else {
        AIR
    }
}

/// A stone box holding a pond up to `TOP`, or with `dam`, water behind a
/// one-voxel dam at x 18.
fn pond(dam: bool) -> World {
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| pond_voxel(dam, v));
    w.patterns
        .register(Masonry::new(
            "wall",
            IVec3::new(8, 4, 4),
            1,
            Bond::Running,
            [STONE, MORTAR, 0, 0],
        ))
        .expect("pattern");
    w
}

fn new_sim(w: &mut World) -> Simulation {
    let config = SimConfig {
        seed: 3,
        ..Default::default()
    };
    sim(w, config, 2)
}

/// The core's fill plus still water in the box (each voxel full; a
/// body's level is in the core's fill) and the ground stores.
fn mass(w: &World, s: &Simulation) -> i64 {
    let mut q = s.water().core().fill();
    for z in LO.z..HI.z {
        for y in LO.y..HI.y {
            for x in LO.x..HI.x {
                let v = IVec3::new(x, y, z);
                // The body's balance already counts every written voxel; a
                // lagging flow snapshot may still own a just-snapped one.
                if w.get_voxel(0, v) == WATER {
                    q += FILL as i64;
                }
            }
        }
    }
    q
}

/// The command laying a running-bond wall three bricks long and two
/// courses high with its corner at voxel `at`.
fn wall_command(w: &mut World, at: IVec3) -> PlaceCommand {
    let pose = PlacePose {
        anchor: at.as_i64vec3() * 256,
        yaw: 0,
    };
    let mut c = w.patterns.command("wall", pose, [3, 2, 0]).expect("wall");
    c.serial = w.allocate_placement_serial();
    c.overlap = Overlap::Refuse;
    c
}

/// Lay [`wall_command`]'s wall; returns the voxels written.
fn lay_wall(w: &mut World, at: IVec3) -> u32 {
    let c = wall_command(w, at);
    w.issue(CommandKind::Place(c)).expect("placed into water");
    let mut written = 0;
    for z in LO.z..HI.z {
        for y in LO.y..HI.y {
            for x in LO.x..HI.x {
                written += w.structure(IVec3::new(x, y, z)).is_built() as u32;
            }
        }
    }
    written
}

/// Tick until the water rests (at most `max` ticks).
fn settle(w: &mut World, s: &mut Simulation, max: u64) {
    let spt = s.state().config().steps_per_tick();
    for t in 1..=max {
        s.tick(w);
        w.clock.step += spt;
        if t > 2 && s.water().core().is_at_rest() {
            return;
        }
    }
}

/// Whether water moves (the core's columns or streams hold some).
fn moving(s: &Simulation) -> i64 {
    let c = s.water().core();
    c.column_fill() + c.stream_fill()
}

/// Still water voxels at or above `y` in the box.
fn above(w: &World, y: i32) -> u32 {
    let mut n = 0;
    for z in LO.z..HI.z {
        for yy in y..HI.y {
            for x in LO.x..HI.x {
                n += (w.get_voxel(0, IVec3::new(x, yy, z)) == WATER) as u32;
            }
        }
    }
    n
}

#[test]
fn a_wall_laid_into_a_still_pond_raises_it() {
    let mut w = pond(false);
    let mut s = new_sim(&mut w);
    run(&mut w, &mut s, 4);
    let start = mass(&w, &s);
    let ledger = s.water().ledger().total();
    assert_eq!(above(&w, TOP), 0);
    let written = lay_wall(&mut w, IVec3::new(12, LO.y, 14));
    assert!(written > 400, "{written} voxels written");
    settle(&mut w, &mut s, 900);
    assert!(s.water().core().is_at_rest(), "still moving");
    assert_eq!(
        mass(&w, &s) + s.water().ledger().total(),
        start + ledger,
        "ledger {:?}",
        s.water().ledger()
    );
    assert_eq!(s.water().ledger().commands, 0, "nothing deleted");
    let risen = above(&w, TOP);
    assert!(risen > 0, "the level did not rise");
}

/// The pond's water: [`mass`] and the ledger.
fn v2_total(w: &World, s: &Simulation) -> i64 {
    mass(w, s) + s.water().ledger().total()
}

/// The core displaces a wall's water itself, from the journal: the pond
/// keeps its volume and its level rises, mass plus ledger stays exact every
/// tick, nothing is charged to commands or displaced.
#[test]
fn a_wall_laid_into_a_v2_pond_raises_it_once() {
    let mut w = pond(false);
    let mut s = new_sim(&mut w);
    run(&mut w, &mut s, 4);
    let start = v2_total(&w, &s);
    let pond_at = IVec3::new(30, TOP - 1, 12);
    let body = |s: &Simulation| {
        let b = s.water().core().body_at(pond_at).expect("the pond");
        (b.volume(), b.level())
    };
    let (volume, level) = body(&s);
    assert_eq!(level, TOP as i64 * FILL as i64, "the pond's level");
    assert_eq!(above(&w, TOP), 0);
    let written = lay_wall(&mut w, IVec3::new(12, LO.y, 14));
    assert!(written > 400, "{written} voxels written");
    let spt = s.state().config().steps_per_tick();
    for t in 0..120 {
        s.tick(&mut w);
        w.clock.step += spt;
        assert_eq!(
            v2_total(&w, &s),
            start,
            "tick {t}: ledger {:?}",
            s.water().ledger()
        );
    }
    let l = s.water().ledger();
    assert_eq!((l.commands, l.displaced), (0, 0), "nothing deleted: {l:?}");
    let (after, risen) = body(&s);
    assert_eq!(after, volume, "the pond keeps its volume");
    assert!(risen > level, "the level did not rise: {level} -> {risen}");
    assert!(above(&w, TOP) > 0, "no water over the old surface");
}

/// A stone box placed with the edit command (the player's brush) over the
/// pond and its stone wall fills only the pond's water and air: the wall
/// stays, the water is displaced, not deleted (mass plus ledger exact every
/// tick), and the pond's level rises.
#[test]
fn a_stone_box_placed_into_a_v2_pond_raises_it_and_keeps_the_wall() {
    let mut w = pond(false);
    let mut s = new_sim(&mut w);
    run(&mut w, &mut s, 4);
    let start = v2_total(&w, &s);
    let pond_at = IVec3::new(30, TOP - 1, 12);
    let body = |s: &Simulation| {
        let b = s.water().core().body_at(pond_at).expect("the pond");
        (b.volume(), b.level())
    };
    let (volume, level) = body(&s);
    let (lo, hi) = (IVec3::new(4, LO.y, 10), IVec3::new(16, TOP + 4, 16));
    let m = |v: IVec3| v.as_dvec3() / 16.0;
    let e = Edit::Box {
        min: m(lo),
        max: m(hi),
        material: STONE,
    };
    let was: Vec<(IVec3, u8)> = (lo.z - 1..=hi.z + 1)
        .flat_map(|z| (lo.y - 1..=hi.y + 1).map(move |y| (y, z)))
        .flat_map(|(y, z)| (lo.x - 1..=hi.x + 1).map(move |x| IVec3::new(x, y, z)))
        .filter(|&v| e.contains_voxel(v))
        .map(|v| (v, w.get_voxel(0, v)))
        .collect();
    assert!(was.iter().any(|&(_, m)| m == WATER));
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("placed into water");
    for &(v, old) in &was {
        assert_eq!(w.get_voxel(0, v), STONE, "voxel {v} was {old}");
        assert_eq!(
            w.structure(v).is_built(),
            old != STONE,
            "voxel {v}: only filled voxels are built"
        );
    }
    let spt = s.state().config().steps_per_tick();
    for t in 0..120 {
        s.tick(&mut w);
        w.clock.step += spt;
        assert_eq!(
            v2_total(&w, &s),
            start,
            "tick {t}: ledger {:?}",
            s.water().ledger()
        );
    }
    let l = s.water().ledger();
    assert_eq!((l.commands, l.displaced), (0, 0), "nothing deleted: {l:?}");
    let (after, risen) = body(&s);
    assert_eq!(after, volume, "the pond keeps its volume");
    assert!(risen > level, "the level did not rise: {level} -> {risen}");
}

#[test]
fn a_wall_laid_into_moving_water_moves_it_aside() {
    let mut w = pond(true);
    let mut s = new_sim(&mut w);
    let start = mass(&w, &s);
    // Break the dam and let the water run.
    let m = |v: IVec3| v.as_dvec3() / 16.0;
    let e = Edit::Box {
        min: m(IVec3::new(18, LO.y, LO.z)),
        max: m(IVec3::new(19, HI.y, HI.z)),
        material: AIR,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("dam");
    run(&mut w, &mut s, 20);
    let before = moving(&s);
    assert!(before > 0, "the water is not moving");
    lay_wall(&mut w, IVec3::new(12, LO.y, 14));
    let spt = s.state().config().steps_per_tick();
    s.tick(&mut w);
    w.clock.step += spt;
    assert!(moving(&s) > 0);
    settle(&mut w, &mut s, 1200);
    assert_eq!(
        mass(&w, &s) + s.water().ledger().total(),
        start,
        "ledger {:?}",
        s.water().ledger()
    );
    assert_eq!(s.water().ledger().commands, 0, "nothing deleted");
}

/// Undo of a wall laid into a pond writes air where the pond was, not the
/// water again (the simulation released it beside the wall, and the core
/// woke the pond into its columns), whether the undo comes after the water
/// moved or before any tick took it.
#[test]
fn undoing_a_wall_laid_into_a_pond_keeps_its_water_once() {
    for ticks_before_undo in [0, 3] {
        let mut w = pond(false);
        let mut s = new_sim(&mut w);
        run(&mut w, &mut s, 4);
        let start = mass(&w, &s) + s.water().ledger().total();
        let mut h = EditHistory::default();
        let c = wall_command(&mut w, IVec3::new(12, LO.y, 14));
        h.place(&mut w, &c, &[]).expect("placed into water");
        run(&mut w, &mut s, ticks_before_undo);
        assert!(h.undo(&mut w).expect("undo"));
        settle(&mut w, &mut s, 900);
        assert!(s.water().core().is_at_rest(), "still moving");
        assert_eq!(
            mass(&w, &s) + s.water().ledger().total(),
            start,
            "after {ticks_before_undo} ticks: ledger {:?}",
            s.water().ledger()
        );
        assert_eq!(
            s.water().ledger().commands,
            0,
            "after {ticks_before_undo} ticks: nothing deleted"
        );
        assert_eq!(
            above(&w, TOP),
            0,
            "after {ticks_before_undo} ticks: the level did not fall back"
        );
    }
}

/// Undo of a wall laid into a pond after its displaced water settled keeps
/// that water (the restore writes whole storage bricks back, the risen
/// water in them included), and redo, after the water flowed back into the
/// wall's space, displaces it again as the placement did: mass plus ledger
/// stays, nothing charged to commands.
#[test]
fn undo_and_redo_of_a_wall_after_its_water_settled_keep_the_water() {
    let mut w = pond(false);
    let mut s = new_sim(&mut w);
    run(&mut w, &mut s, 4);
    let start = mass(&w, &s) + s.water().ledger().total();
    let mut h = EditHistory::default();
    let c = wall_command(&mut w, IVec3::new(12, LO.y, 14));
    h.place(&mut w, &c, &[]).expect("placed into water");
    settle(&mut w, &mut s, 900);
    assert!(h.undo(&mut w).expect("undo"));
    settle(&mut w, &mut s, 900);
    assert_eq!(above(&w, TOP), 0, "the water flowed back");
    assert_eq!(mass(&w, &s) + s.water().ledger().total(), start, "undone");
    assert!(h.redo(&mut w).expect("redo"));
    settle(&mut w, &mut s, 900);
    assert!(s.water().core().is_at_rest(), "still moving");
    assert_eq!(
        mass(&w, &s) + s.water().ledger().total(),
        start,
        "ledger {:?}",
        s.water().ledger()
    );
    assert_eq!(s.water().ledger().commands, 0, "nothing deleted");
    assert!(above(&w, TOP) > 0, "the level rose again");
}

/// A save taken after a placement and before the next tick keeps the water the
/// wall displaced: the loaded world releases what the unsaved one does from
/// there (the water a wall covers is not in the mass until released). The save
/// data settles first (`Simulation::save_data`) (a save holds no water step in
/// flight).
#[test]
fn a_save_between_a_placement_and_the_next_tick_keeps_the_water() {
    let mut w = pond(false);
    let mut s = new_sim(&mut w);
    run(&mut w, &mut s, 4);
    lay_wall(&mut w, IVec3::new(12, LO.y, 14));
    let dir = std::env::temp_dir().join(format!("lithium-water-place-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("pending.lsave");
    let meta = SaveMeta {
        seed: 1,
        camera_position: glam::DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    let identity = SaveIdentity::default();
    let start = mass(&w, &s) + s.water().ledger().total();
    // The save data settles first: it completes the step in flight and
    // books the placement.
    let data = s.save_data(&mut w);
    w.save_with(&path, &meta, &identity, Some(&data))
        .expect("save");
    let before = mass(&w, &s) + s.water().ledger().total();
    settle(&mut w, &mut s, 900);
    let after = mass(&w, &s) + s.water().ledger().total();
    let released = after - before;
    assert!(after - start > 0, "the wall displaced nothing");

    let mut w2 = pond(false);
    let mut s2 = new_sim(&mut w2);
    let save = w2.read_save(&path).expect("read");
    let hash = save.sim().expect("sim").hash;
    let water = save.sim().expect("sim").water.clone();
    w2.apply_save(save).expect("apply");
    let coords: Vec<IVec3> = w2.levels[0].window_coords().collect();
    let mut b = lithium_gen::ChunkBuilder::new();
    for c in coords {
        if w2.chunk_ref(0, c) != lithium_core::ChunkRef::UNLOADED {
            continue;
        }
        if let Some(r) = w2.restore_stored(0, c) {
            r.expect("restore");
            continue;
        }
        b.clear();
        for z in 0..64 {
            for y in 0..64 {
                for x in 0..64 {
                    let m = pond_voxel(false, c * 64 + IVec3::new(x, y, z));
                    if m != 0 {
                        b.set(x as u32, y as u32, z as u32, m);
                    }
                }
            }
        }
        w2.insert_packed(0, c, &b.pack()).expect("insert");
    }
    s2.reset(&mut w2, hash);
    s2.load_water(&mut w2, &water);
    let _ = std::fs::remove_dir_all(&dir);
    let loaded = mass(&w2, &s2) + s2.water().ledger().total();
    settle(&mut w2, &mut s2, 900);
    assert!(s2.water().core().is_at_rest(), "still moving");
    assert_eq!(
        mass(&w2, &s2) + s2.water().ledger().total() - loaded,
        released,
        "ledger {:?}",
        s2.water().ledger()
    );
    assert!(above(&w2, TOP) > 0, "the level did not rise");
}
