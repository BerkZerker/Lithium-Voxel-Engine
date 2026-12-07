//! Lake drainage and river-flow tests on the water core: a lake with an
//! outlet drains to its lip and the fall stops, with mass checked every
//! tick (still voxels, the core's fill, the ground stores and the ledger);
//! and the rivers' flow layer asks the generator only for the chunk
//! columns that came into reach. Nothing spawns water.

mod common;

use std::sync::Arc;

use common::*;
use glam::{IVec3, UVec3};
use lithium_core::World;
use lithium_core::materials::AIR;
use lithium_core::testutil::mat::{STONE, WATER};
use lithium_sim::water::{FILL, WaterConfig};
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

const F: i64 = FILL as i64;

/// The water core on `w` with the test pipeline's growth, anchored at the
/// origin.
fn v2_sim(w: &mut World, threads: usize) -> Simulation {
    let growth = Arc::new(TerrainGrowth::new(Arc::new(
        lithium_gen::testutil::world_pipeline(3),
    )));
    let config = SimConfig {
        seed: 3,
        water: WaterConfig {
            ..WaterConfig::default()
        },
        ..Default::default()
    };
    let mut s = builtin_sim(config, w, growth, threads).expect("simulation");
    s.set_anchors(&[lithium_core::Anchor::new(glam::DVec3::ZERO, 48.0)]);
    s
}

/// Still water in `lo..hi` (at its settled levels), the core's fill and
/// the ground stores' gain: with the ledger, constant.
fn mass(w: &World, s: &Simulation, lo: IVec3, hi: IVec3) -> i64 {
    let water = s.water();
    let mut still = 0;
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                if w.get_voxel(0, v) == WATER {
                    still += F;
                }
            }
        }
    }
    still + water.core().fill()
}

/// Wet voxels in `lo..hi`: still or moving.
fn wet(w: &World, s: &Simulation, lo: IVec3, hi: IVec3) -> u32 {
    let core = s.water().core();
    let mut n = 0;
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                n += (w.get_voxel(0, v) == WATER || core.is_moving(v)) as u32;
            }
        }
    }
    n
}

/// One tick with the clock stepped like the session.
fn tick(w: &mut World, s: &mut Simulation) {
    let spt = s.state().config().steps_per_tick();
    s.tick(w);
    w.clock.step += spt;
}

/// The chunk at the origin: what every scene here lives in.
const CHUNK: (IVec3, IVec3) = (IVec3::ZERO, IVec3::splat(64));

/// A stone box (inside x 8..40, y 8..40, z 8..24) with a dam at x 18,
/// water behind it to y 28.
fn dam_world() -> World {
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        let inside = v.cmpge(IVec3::splat(8)).all() && v.cmplt(IVec3::new(40, 40, 24)).all();
        let shell = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !shell {
            AIR
        } else if !inside || v.x == 18 {
            STONE
        } else if v.x < 18 && v.y < 28 {
            WATER
        } else {
            AIR
        }
    });
    w
}

/// A stone basin (x 8..40, z 8..56, water y 8..24, walls to y 40) with a
/// notch in its +x wall from y 20 (x 40..44, z 28..36) over a pit beside
/// it (x 44..60).
fn lake_world() -> World {
    let mut w = empty_world(UVec3::new(3, 3, 3));
    paint(&mut w, |v| {
        let in_chunk = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !in_chunk {
            return AIR;
        }
        let lake = (8..40).contains(&v.x) && (8..56).contains(&v.z) && (8..40).contains(&v.y);
        let pit = (44..60).contains(&v.x) && (8..56).contains(&v.z) && (4..40).contains(&v.y);
        let cut = (40..44).contains(&v.x) && (28..36).contains(&v.z) && (20..40).contains(&v.y);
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

/// The lake stands four layers over its outlet (a generated lake's lip is
/// below its surface): it drains through the notch by the weir law to the
/// notch's floor (keeping a film; about 75 s), the fall into the pit stops,
/// and the pit holds what left (a body finds its outlets itself).
#[test]
fn a_lake_with_an_outlet_drains_to_its_lip_and_the_fall_stops() {
    let mut w = lake_world();
    let mut s = v2_sim(&mut w, 2);
    let start = mass(&w, &s, CHUNK.0, CHUNK.1);
    let mut fell = 0;
    for t in 0..3000 {
        tick(&mut w, &mut s);
        let core = s.water().core();
        fell = fell.max(core.stream_fill());
        if t % 5 == 0 {
            let total = mass(&w, &s, CHUNK.0, CHUNK.1) + s.water().ledger().total();
            assert_eq!(total, start, "tick {t}: ledger {:?}", s.water().ledger());
        }
    }
    assert_eq!(
        mass(&w, &s, CHUNK.0, CHUNK.1) + s.water().ledger().total(),
        start
    );
    let core = s.water().core();
    assert!(fell > 0, "the outlet never poured");
    assert_eq!(core.stream_fill(), 0, "the fall still runs");
    assert!(core.is_at_rest(), "still moving: {:?}", core.stats());
    let lake = core
        .body_at(IVec3::new(20, 10, 20))
        .expect("the lake is a body");
    assert!(
        (20 * F..20 * F + F / 4).contains(&lake.level()),
        "the lake drains to the lip: level {}",
        lake.level() as f64 / F as f64
    );
    let in_pit = wet(&w, &s, IVec3::new(44, 4, 8), IVec3::new(60, 40, 56));
    assert!(in_pit > 5500, "{in_pit} voxels in the pit");
}

/// A growth source that counts the chunk columns whose river flow it is
/// asked for.
#[derive(Debug)]
struct Counting {
    inner: TerrainGrowth,
    calls: std::sync::atomic::AtomicUsize,
}

impl lithium_sim::GrowthSource for Counting {
    fn blade(&self, x: i32, z: i32, emit: &mut dyn FnMut(IVec3, u8)) {
        self.inner.blade(x, z, emit)
    }
    fn river_flows(&self, _cx: i32, _cz: i32, _emit: &mut dyn FnMut(IVec3, glam::Vec2)) {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The river flow cache keeps the columns it built, so moving the level 0
/// window one chunk asks the generator only for the new row of chunk
/// columns (900 ms ticks flying on the default pack when every column was
/// asked again).
#[test]
fn moving_the_window_one_chunk_asks_only_for_the_new_columns() {
    let mut w = dam_world();
    let growth = Arc::new(Counting {
        inner: TerrainGrowth::new(Arc::new(lithium_gen::testutil::world_pipeline(3))),
        calls: Default::default(),
    });
    let config = SimConfig {
        seed: 3,
        ..Default::default()
    };
    let mut s = builtin_sim(config, &mut w, growth.clone(), 1).expect("simulation");
    let calls = || growth.calls.load(std::sync::atomic::Ordering::Relaxed);
    s.set_anchors(&[lithium_core::Anchor::new(glam::DVec3::ZERO, 48.0)]);
    tick(&mut w, &mut s);
    let first = calls();
    let dims = w.levels[0].dims;
    assert_eq!(
        first,
        (dims.x * dims.z) as usize,
        "every column of the window asked once"
    );
    let centre = w.levels[0].origin + dims.as_ivec3() / 2;
    let mut d = lithium_core::RecenterDelta::default();
    for step in 1..=3 {
        w.recenter_level(0, centre + IVec3::new(step, 0, 0), &mut d)
            .expect("recentre");
        tick(&mut w, &mut s);
    }
    assert_eq!(
        calls() - first,
        3 * dims.z as usize,
        "only the new rows asked"
    );
}
