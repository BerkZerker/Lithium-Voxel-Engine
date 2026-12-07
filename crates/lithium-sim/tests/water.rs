//! The water simulation in a world (water-math §18): mass is exact in a
//! closed box, placed water moves at the next tick, a trench beside a
//! pool fills and settles, 1 and 8 threads give the same hashes, a
//! disturbance stays local, the ground stores take and give water, and
//! bodies and stores survive a save. The lakes' tests live in
//! `water_lakes.rs`.

mod common;

use glam::{IVec3, UVec3, Vec3};
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_core::{
    materials::AIR,
    testutil::mat::{STONE, WATER},
};
use lithium_sim::water::FILL;
use lithium_sim::{SimConfig, Simulation};

use common::*;

/// The box's inside (voxels, max exclusive), within chunk (0, 0, 0).
const LO: IVec3 = IVec3::new(8, 8, 8);
const HI: IVec3 = IVec3::new(40, 40, 24);
/// The dam's x (one voxel thick), water on its low side up to `WATER_TOP`.
const DAM: i32 = 18;
const WATER_TOP: i32 = 28;

/// A stone box with a dam, water behind it, in a 3x3x3 window (only the
/// middle chunk can simulate: it needs its neighbours loaded). The walls
/// fill the rest of the chunk: thinner than half a cell, a wall stops
/// particles but not the grid.
fn dam_world() -> World {
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        let inside = v.cmpge(LO).all() && v.cmplt(HI).all();
        let shell = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !shell {
            AIR
        } else if !inside || v.x == DAM {
            STONE
        } else if v.x < DAM && v.y < WATER_TOP {
            WATER
        } else {
            AIR
        }
    });
    w
}

fn new_sim(w: &mut World, threads: usize) -> Simulation {
    let config = SimConfig {
        seed: 3,
        ..Default::default()
    };
    sim(w, config, threads)
}

/// The water moving: the core's columns and streams, fill units (0 when
/// all is still).
fn moving(s: &Simulation) -> i64 {
    let c = s.water().core();
    c.column_fill() + c.stream_fill()
}

/// Fill a box with a material by command (max exclusive, voxels).
fn command_box(w: &mut World, lo: IVec3, hi: IVec3, material: u8) {
    let m = |v: IVec3| v.as_dvec3() / 16.0;
    let e = Edit::Box {
        min: m(lo),
        max: m(hi),
        material,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("box command");
}

/// Remove the dam (a command: it opens the water's side).
fn break_dam(w: &mut World) {
    command_box(
        w,
        IVec3::new(DAM, LO.y, LO.z),
        IVec3::new(DAM + 1, HI.y, HI.z),
        AIR,
    );
}

/// The still voxels in `lo..hi`, each full (a body's level is in the
/// core's fill).
fn mass(w: &World, lo: IVec3, hi: IVec3) -> i64 {
    let mut q = 0;
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                if w.get_voxel(0, v) == WATER {
                    q += FILL as i64;
                }
            }
        }
    }
    q
}

fn box_mass(w: &World, s: &Simulation) -> i64 {
    mass(w, LO, HI) + s.water().core().fill()
}

/// Tick until no water moves ([`moving`]; or `max` ticks); returns the
/// ticks and the most that moved.
fn until_settled(w: &mut World, s: &mut Simulation, max: u64) -> (u64, i64) {
    let spt = s.state().config().steps_per_tick();
    let mut peak = 0;
    for t in 1..=max {
        s.tick(w);
        w.clock.step += spt;
        peak = peak.max(moving(s));
        if t > 2 && moving(s) == 0 {
            return (t, peak);
        }
    }
    (max, peak)
}

#[test]
fn mass_is_conserved_exactly_in_a_closed_box() {
    let mut w = dam_world();
    let mut s = new_sim(&mut w, 2);
    let start = box_mass(&w, &s);
    assert_eq!(
        start,
        (DAM - LO.x) as i64 * (WATER_TOP - LO.y) as i64 * 16 * FILL as i64
    );
    break_dam(&mut w);
    let spt = s.state().config().steps_per_tick();
    for t in 0..400 {
        s.tick(&mut w);
        w.clock.step += spt;
        let total = box_mass(&w, &s) + s.water().ledger().total();
        assert_eq!(total, start, "tick {t}: ledger {:?}", s.water().ledger());
    }
}

/// The core feeds the sound: while the dam break runs, bricks with flowing
/// water report flow in brick order and the fast water foams; at rest
/// neither reports anything.
#[test]
fn moving_water_feeds_the_sound() {
    let mut w = dam_world();
    let mut s = new_sim(&mut w, 2);
    break_dam(&mut w);
    let (mut flow, mut foam, mut bricks) = (0u64, 0u64, 0);
    for _ in 0..20 {
        run(&mut w, &mut s, 1);
        let mut last = None;
        s.water().for_each_flow(|gb, v| {
            let k = (gb.z >> 3, gb.y >> 3, gb.x >> 3);
            assert!(
                last.is_none_or(|l| l <= k),
                "flow bricks out of chunk order"
            );
            last = Some(k);
            flow += v as u64;
            bricks += 1;
        });
        s.water().for_each_foam(|_, v| foam += v as u64);
    }
    println!("sound over 1 s: flow {flow} in {bricks} brick reports, foam {foam}");
    assert!(flow > 0 && bricks > 0, "no flow reported");
    assert!(foam > 0, "the dam break made no foam");
    let (ticks, _) = until_settled(&mut w, &mut s, 600);
    assert_eq!(moving(&s), 0, "still moving after {ticks} ticks");
    let mut left = 0;
    s.water().for_each_flow(|_, _| left += 1);
    s.water().for_each_foam(|_, _| left += 1);
    assert_eq!(left, 0, "still water sounds");
}

#[test]
fn threads_do_not_change_the_water() {
    let run_with = |threads: usize| {
        let mut w = dam_world();
        let mut s = new_sim(&mut w, threads);
        break_dam(&mut w);
        let h = run(&mut w, &mut s, 120);
        (h, w.state_hash())
    };
    let (a, wa) = run_with(1);
    let (b, wb) = run_with(8);
    assert_eq!(a, b, "per-tick hashes differ between 1 and 8 threads");
    assert_eq!(wa, wb);
}

/// Water a command places in the air moves at the next tick: the core
/// takes it from the world into its columns and the mass stays exact.
#[test]
fn placed_water_moves_next_tick() {
    let mut w = dam_world();
    let mut s = new_sim(&mut w, 2);
    run(&mut w, &mut s, 4);
    let start = box_mass(&w, &s) + s.water().ledger().total();
    assert_eq!(moving(&s), 0, "the pond rests");
    // A 0.5 m cube of water in the air in the far top corner.
    let (lo, hi) = (IVec3::new(32, 32, 8), IVec3::new(40, 40, 16));
    command_box(&mut w, lo, hi, WATER);
    let placed = start + 8 * 8 * 8 * FILL as i64;
    let spt = s.state().config().steps_per_tick();
    s.tick(&mut w);
    w.clock.step += spt;
    assert!(moving(&s) > 0, "the placed water waits");
    assert_eq!(count(&w, lo, hi, WATER), 0, "the cube still stands");
    // The core books the commanded water it takes from the world
    // (`commands`); `placed` counts it in the world already.
    let l = s.water().ledger();
    assert_eq!(box_mass(&w, &s) + l.total() - l.commands, placed, "{l:?}");
}

/// A pool in the low half of the box; a trench dug beside it fills,
/// the water settles, and the ledger balances.
#[test]
fn a_trench_dug_beside_a_pool_fills_and_settles() {
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        let inside = v.cmpge(LO).all() && v.cmplt(HI).all();
        let shell = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !shell {
            AIR
        } else if !inside || (v.x >= 24 && v.y < 20) {
            // Ground beside the pool, up to y 20.
            STONE
        } else if v.y < 18 {
            WATER
        } else {
            AIR
        }
    });
    let mut s = new_sim(&mut w, 2);
    let start = box_mass(&w, &s);
    // A trench into the ground next to the pool, down to y 12.
    command_box(
        &mut w,
        IVec3::new(24, 12, LO.z),
        IVec3::new(36, 20, HI.z),
        AIR,
    );
    let (ticks, peak) = until_settled(&mut w, &mut s, 600);
    assert!(peak > 0, "the trench did not wake the pool");
    assert_eq!(moving(&s), 0, "still moving after {ticks} ticks");
    let in_trench = count(
        &w,
        IVec3::new(24, 12, LO.z),
        IVec3::new(36, 20, HI.z),
        WATER,
    );
    assert!(in_trench > 200, "{in_trench} voxels in the trench");
    assert_eq!(box_mass(&w, &s) + s.water().ledger().total(), start);
}

/// A still pool never wakes, and a stone dropped into its bed wakes only
/// the blocks next to it, which settle again.
#[test]
fn still_water_stays_asleep_and_a_disturbance_stays_local() {
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        if v.y < 8 {
            STONE
        } else if v.y < 24
            && v.cmpge(IVec3::new(-64, 0, -64)).all()
            && v.cmplt(IVec3::new(128, 64, 128)).all()
        {
            WATER
        } else {
            AIR
        }
    });
    let mut s = new_sim(&mut w, 2);
    run(&mut w, &mut s, 100);
    assert_eq!(moving(&s), 0);
    let mut foam = 0;
    s.water().for_each_foam(|_, _| foam += 1);
    assert_eq!(foam, 0, "still water foams");
    let e = Edit::Box {
        min: Vec3::new(2.0, 0.5, 2.0).as_dvec3(),
        max: Vec3::new(2.0 + 1.0 / 16.0, 0.5 + 1.0 / 16.0, 2.0 + 1.0 / 16.0).as_dvec3(),
        material: STONE,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .unwrap();
    let (_, peak) = until_settled(&mut w, &mut s, 400);
    assert_eq!(peak, 0, "a stone placed in still water woke {peak} fill");
}

/// A stone basin (x 8..40, z 8..56, water y 8..24, walls to y 30) in
/// chunk (0, 0, 0) with a pit beside it (x 44..60) for what leaves it;
/// `notch`: an outlet in its +x wall from y 20 at z 28..36.
fn lake_world(notch: bool) -> World {
    lake_world_with(notch, false)
}

/// [`lake_world`], its pit with a stone floor (`floor`): open, the pit runs
/// out of the chunk into the air below, which the core's fall streams leave
/// (their water waits in flight at the window's edge).
fn lake_world_with(notch: bool, floor: bool) -> World {
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        let in_chunk = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !in_chunk {
            return AIR;
        }
        let lake = (8..40).contains(&v.x) && (8..56).contains(&v.z) && (8..40).contains(&v.y);
        let pit =
            (44..60).contains(&v.x) && (8..56).contains(&v.z) && v.y < 40 && (!floor || v.y > 0);
        let cut =
            notch && (40..44).contains(&v.x) && (28..36).contains(&v.z) && (20..40).contains(&v.y);
        if lake {
            if v.y < 24 { WATER } else { AIR }
        } else if pit || cut || v.y >= 40 {
            AIR
        } else {
            STONE
        }
    });
    w
}

/// The lake's mass: still voxels and the core's fill.
fn lake_mass(w: &World, s: &Simulation) -> i64 {
    mass(w, IVec3::ZERO, IVec3::splat(64)) + s.water().core().fill()
}

/// A breached lake drains to the trench floor with the ledger exact at
/// every tick (a body's level follows its volume, no layer is cleared over
/// ticks).
#[test]
fn a_breached_lake_drains_to_the_trench_floor() {
    let mut w = lake_world_with(false, true);
    let mut s = new_sim(&mut w, 2);
    let start = lake_mass(&w, &s);
    // A trench through the +x wall, floor at y 16.
    command_box(&mut w, IVec3::new(40, 16, 28), IVec3::new(44, 40, 36), AIR);
    let spt = s.state().config().steps_per_tick();
    let mut peak = 0;
    for t in 0..4000 {
        s.tick(&mut w);
        w.clock.step += spt;
        peak = peak.max(moving(&s));
        assert_eq!(
            lake_mass(&w, &s) + s.water().ledger().total(),
            start,
            "tick {t}: ledger {:?}",
            s.water().ledger()
        );
    }
    assert!(peak > 0, "the breach never poured");
    assert_eq!(moving(&s), 0, "still pouring");
    // The lake's body (the largest; the trench's water below the breach
    // is its own).
    let b = s
        .water()
        .core()
        .bodies()
        .max_by_key(|b| (b.voxels(), b.id()))
        .expect("the lake is a body");
    assert_eq!(
        b.surface_y(),
        17,
        "the lake drains to the trench floor (level {})",
        b.level()
    );
}

/// A growth source whose porous ground soaks, for the water cycle's
/// tests.
#[derive(Debug)]
struct Cycle {
    inner: lithium_sim::TerrainGrowth,
}

impl lithium_sim::GrowthSource for Cycle {
    fn blade(&self, x: i32, z: i32, emit: &mut dyn FnMut(IVec3, u8)) {
        self.inner.blade(x, z, emit)
    }
    fn soaks(&self) -> bool {
        true
    }
}

fn cycle_sim(w: &mut World) -> Simulation {
    use std::sync::Arc;
    let growth = Arc::new(Cycle {
        inner: lithium_sim::TerrainGrowth::new(Arc::new(lithium_gen::testutil::world_pipeline(3))),
    });
    let mut s = builtin_sim(SimConfig::default(), w, growth, 2).unwrap();
    s.set_anchors(&[lithium_core::Anchor::new(glam::DVec3::ZERO, 48.0)]);
    s
}

/// Everything the water cycle holds: still voxels in the chunk and the
/// core's fill.
fn cycle_mass(w: &World, s: &Simulation) -> i64 {
    use lithium_core::refs::{BrickRefKind, ChunkRefKind};
    // The open pit runs below chunk (0,0,0). Water written there is
    // still physical water, including voxels under a stale flow mask.
    let mut voxels = 0i64;
    for c in w.levels[0].window_coords() {
        match w.chunk_ref(0, c).kind() {
            ChunkRefKind::Uniform(m) if m == WATER => voxels += 64 * 64 * 64,
            ChunkRefKind::Pool(ci) => {
                for r in &w.chunks.get(ci).bricks {
                    match r.kind() {
                        BrickRefKind::Uniform(m) if m == WATER => voxels += 512,
                        BrickRefKind::Pool(i) => {
                            voxels += w
                                .bricks
                                .get(i)
                                .voxels
                                .iter()
                                .filter(|&&m| m == WATER)
                                .count() as i64;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    voxels * FILL as i64 + s.water().core().fill()
}

#[test]
fn water_poured_on_sand_soaks_into_the_ground() {
    use lithium_core::testutil::mat::SAND;
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        let in_chunk = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !in_chunk || v.y >= 40 {
            AIR
        } else if v.y < 8 {
            SAND
        } else if (8..56).contains(&v.x) && (8..56).contains(&v.z) {
            AIR
        } else {
            STONE
        }
    });
    let mut s = cycle_sim(&mut w);
    // A 16 x 2 x 16 slab of water poured onto the sand.
    command_box(
        &mut w,
        IVec3::new(24, 12, 24),
        IVec3::new(40, 14, 40),
        WATER,
    );
    let start = cycle_mass(&w, &s);
    assert_eq!(start, 16 * 2 * 16 * FILL as i64);
    let spt = s.state().config().steps_per_tick();
    let mut half = None;
    for t in 0..3000u64 {
        s.tick(&mut w);
        w.clock.step += spt;
        // The water core books the commanded water it takes from the world
        // (`commands`); `start` counts it in the world already.
        let l = s.water().ledger();
        assert_eq!(
            cycle_mass(&w, &s) + l.total() - l.commands,
            start,
            "tick {t}"
        );
        if half.is_none() && l.soaked * 2 >= start {
            half = Some(t);
        }
        if l.soaked == start {
            break;
        }
    }
    // Sand takes 2 fill units per clock step per wet sub-column: the
    // core's columns spread the slab over the whole 48 x 48 floor at once
    // (a fifth of a voxel deep), so it soaks in about a second; no sooner
    // than the whole floor soaking at the sand's rate allows.
    let half = half.unwrap_or_else(|| panic!("the sand never soaked up half the water"));
    println!("half soaked after {half} ticks");
    let soonest = (start / 2 / (2 * 48 * 48 * spt as i64)) as u64;
    assert!(
        (soonest..400).contains(&half),
        "half soaked after {half} ticks"
    );
    assert_eq!(
        s.water().ledger().soaked,
        start,
        "water left above the sand"
    );
    assert_eq!(moving(&s), 0);
    assert_eq!(count(&w, IVec3::ZERO, IVec3::splat(64), WATER), 0);
}

/// What porous ground soaks up is counted in the absorbed-water budget: a
/// game's threshold crossing fires once as it rises, spending takes it
/// down, and the save record carries it. The water itself left the world
/// into the ledger's `soaked`.
#[test]
fn soaked_water_fills_the_absorbed_budget_and_crosses_a_threshold_once() {
    use lithium_core::testutil::mat::SAND;
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        let in_chunk = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !in_chunk || v.y >= 40 {
            AIR
        } else if v.y < 8 {
            SAND
        } else if (8..56).contains(&v.x) && (8..56).contains(&v.z) {
            AIR
        } else {
            STONE
        }
    });
    let mut s = cycle_sim(&mut w);
    command_box(
        &mut w,
        IVec3::new(24, 12, 24),
        IVec3::new(40, 14, 40),
        WATER,
    );
    let poured = 16 * 2 * 16 * FILL as i64;
    s.set_absorbed_threshold(Some(poured / 2));
    let spt = s.state().config().steps_per_tick();
    let mut crossings = Vec::new();
    for _ in 0..3000u64 {
        s.tick(&mut w);
        w.clock.step += spt;
        s.take_absorbed_crossings(&mut crossings);
        assert_eq!(s.water().absorbed(), s.water().ledger().soaked);
        if s.water().absorbed() == poured {
            break;
        }
    }
    assert_eq!(s.water().absorbed(), poured, "every soaked unit is counted");
    assert_eq!(
        crossings.len(),
        1,
        "one rise to the threshold: {crossings:?}"
    );
    assert!(crossings[0].absorbed >= poured / 2);
    s.settle_water(&mut w);
    assert_eq!(s.water().record().absorbed, poured);
    assert_eq!(s.spend_absorbed(poured / 4), poured / 4);
    assert_eq!(
        s.spend_absorbed(poured),
        poured - poured / 4,
        "at most the budget"
    );
    assert_eq!(s.water().absorbed(), 0);
    assert_eq!(s.water().ledger().soaked, poured, "spending moves no water");
}

/// The bodies go into the save's water record and come back from it.
#[test]
fn basins_survive_a_save() {
    use lithium_core::{SaveIdentity, SaveMeta};
    let mut w = lake_world(true);
    let mut s = new_sim(&mut w, 2);
    run(&mut w, &mut s, 300);
    let before_save = cycle_mass(&w, &s) + s.water().ledger().total();
    s.settle_water(&mut w);
    let saved = s.save_data(&mut w).water;
    assert_eq!(
        cycle_mass(&w, &s) + s.water().ledger().total(),
        before_save,
        "settling for a save conserves all water"
    );
    assert!(!saved.bodies.is_empty(), "no body to save");
    let dir = std::env::temp_dir().join(format!("lithium-water-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("water.lith");
    let meta = SaveMeta {
        seed: 3,
        camera_position: glam::DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    let data = s.save_data(&mut w);
    let saved_mass = cycle_mass(&w, &s);
    w.save_with(&path, &meta, &SaveIdentity::default(), Some(&data))
        .unwrap();
    let mut fresh = empty_world(UVec3::new(3, 3, 3));
    let mut loaded = fresh.read_save(&path).unwrap();
    assert_eq!(loaded.sim().unwrap().water, saved);
    // A simulation restored from it finds the bodies' water again.
    let mut s2 = new_sim(&mut fresh, 2);
    loaded.map_rules(&s2.rule_table()).unwrap();
    let hash = loaded.sim().unwrap().hash;
    let record = loaded.sim().unwrap().water.clone();
    fresh.apply_save(loaded).unwrap();
    paint_missing(&mut fresh, &w);
    s2.reset(&mut fresh, hash);
    s2.load_water(&mut fresh, &record);
    let restored = s2.water().record();
    let vol = |s: &Simulation, id: u32| s.water().core().body(id).map(|b| b.volume());
    for (a, b) in restored.bodies.iter().zip(&saved.bodies) {
        if (a.id, a.level, vol(&s2, a.id)) != (b.id, b.level, vol(&s, b.id)) {
            let old = s
                .water()
                .core()
                .body(b.id)
                .map(|b| (b.voxels(), b.capacity(), b.balance(), b.excess(), b.cap()));
            let new = s2
                .water()
                .core()
                .body(a.id)
                .map(|b| (b.voxels(), b.capacity(), b.balance(), b.excess(), b.cap()));
            eprintln!(
                "body {} saved/loaded (voxels, capacity, balance, excess, cap): {old:?} / {new:?}",
                b.id
            );
        }
        assert_eq!(
            (a.id, a.level, vol(&s2, a.id)),
            (b.id, b.level, vol(&s, b.id)),
            "restored body scalar state"
        );
    }
    assert_eq!(
        cycle_mass(&fresh, &s2),
        saved_mass,
        "restoring a save conserves physical water without a compensating ledger entry"
    );
    assert!(restored == saved, "restored water record differs");
    std::fs::remove_dir_all(&dir).ok();
}

/// Put `from`'s level 0 chunks into `to`'s window where `to` has none
/// (what the streamer does after a load).
fn paint_missing(to: &mut World, from: &World) {
    let coords: Vec<IVec3> = to.levels[0].window_coords().collect();
    for c in coords {
        if to.chunk_ref(0, c) == lithium_core::ChunkRef::UNLOADED {
            let mut b = lithium_gen::ChunkBuilder::new();
            for z in 0..64 {
                for y in 0..64 {
                    for x in 0..64 {
                        let m = from.get_voxel(0, c * 64 + IVec3::new(x, y, z));
                        if m != 0 {
                            b.set(x as u32, y as u32, z as u32, m);
                        }
                    }
                }
            }
            to.insert_packed(0, c, &b.pack()).expect("insert");
        }
    }
}

/// Water poured onto a still pool settles nearly level.
#[test]
fn water_poured_onto_a_pool_settles_level() {
    const POOL: i32 = 20;
    {
        let mut w = empty_world(UVec3::new(3, 3, 3));
        paint(&mut w, |v| {
            let inside = v.cmpge(IVec3::splat(4)).all() && v.cmplt(IVec3::splat(60)).all();
            let shell = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
            if !shell {
                AIR
            } else if !inside || v.y < 12 {
                STONE
            } else if v.y < POOL {
                WATER
            } else {
                AIR
            }
        });
        let mut s = new_sim(&mut w, 2);
        command_box(
            &mut w,
            IVec3::new(28, 30, 28),
            IVec3::new(36, 34, 36),
            WATER,
        );
        let (ticks, peak) = until_settled(&mut w, &mut s, 600);
        assert!(peak > 0, "the poured water never moved");
        assert_eq!(moving(&s), 0, "moving after {ticks} ticks");
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        for z in 4..60 {
            for x in 4..60 {
                let top = (12..60)
                    .rev()
                    .find(|&y| w.get_voxel(0, IVec3::new(x, y, z)) == WATER)
                    .unwrap_or(11);
                (lo, hi) = (lo.min(top), hi.max(top));
            }
        }
        // 256 voxels over 3136 columns raise the pool by a tenth of a voxel:
        // within a voxel of level.
        assert!(
            lo >= POOL - 1 && hi <= POOL,
            "the surface runs from y {lo} to {hi} after {ticks} ticks (pool top {})",
            POOL - 1
        );
    }
}

/// A body whose floor opens pours through faces wider than its area, and
/// must not draw more water than it holds. The water in the box never
/// exceeds what was there.
#[test]
fn a_basin_whose_floor_opens_draws_no_more_than_it_holds() {
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        let in_chunk = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        let inside = v.cmpge(IVec3::splat(8)).all() && v.cmplt(IVec3::splat(56)).all();
        let block = (16..48).contains(&v.x) && (16..48).contains(&v.z);
        if !in_chunk {
            AIR
        } else if !inside || (block && v.y == 31) {
            STONE
        } else if block && (32..56).contains(&v.y) {
            WATER
        } else {
            AIR
        }
    });
    let mut s = new_sim(&mut w, 2);
    let lo = IVec3::splat(8);
    let hi = IVec3::splat(56);
    let start = mass(&w, lo, hi);
    assert_eq!(start, 32 * 32 * 24 * FILL as i64);
    command_box(&mut w, IVec3::new(16, 31, 16), IVec3::new(48, 32, 48), AIR);
    let spt = s.state().config().steps_per_tick();
    let mut poured = false;
    for t in 0..200 {
        s.tick(&mut w);
        w.clock.step += spt;
        poured |= moving(&s) > 0;
        let held = mass(&w, lo, hi) + s.water().core().fill();
        assert!(
            held <= start,
            "tick {t}: {held} fill held, {start} at the start (ledger {:?})",
            s.water().ledger()
        );
    }
    assert!(poured, "the block never fell");
    assert!(
        s.water().ledger().basins.abs() <= 32 * 32 * FILL as i64,
        "basin debt {:?}",
        s.water().ledger()
    );
}

/// A frame takes the moving water the tick laid out (a swap, no layout on
/// the frame); it is the layout the frame would make itself. The second
/// simulation changes its look and back before each frame, which drops the
/// tick's pages, so its frames lay out their own.
#[test]
fn the_tick_lays_out_the_moving_water_a_frame_would() {
    use lithium_core::water::MovingWater;
    use lithium_sim::water::MovingWaterLook;
    let (mut wa, mut wb) = (dam_world(), dam_world());
    let (mut a, mut b) = (new_sim(&mut wa, 2), new_sim(&mut wb, 2));
    break_dam(&mut wa);
    break_dam(&mut wb);
    let look = MovingWaterLook::default();
    let other = MovingWaterLook {
        foam_drop: look.foam_drop + 1,
        ..look
    };
    let (mut ma, mut mb) = (MovingWater::default(), MovingWater::default());
    let (mut drawn, mut last_gen) = (0, ma.generation);
    for t in 0..60 {
        run(&mut wa, &mut a, 1);
        run(&mut wb, &mut b, 1);
        a.water_present(&mut ma);
        b.set_water_draw_look(other);
        b.set_water_draw_look(look);
        b.water_present(&mut mb);
        assert_eq!(ma, mb, "tick {t}: the frames' moving water differs");
        assert_ne!(ma.generation, last_gen, "tick {t}: the generation stood");
        last_gen = ma.generation;
        drawn += (ma.height_count() > 0) as u32;
    }
    assert!(drawn > 30, "moving water drawn on {drawn} of 60 frames");
}
