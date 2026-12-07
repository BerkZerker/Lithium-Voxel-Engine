//! Moving water at the edge of the loaded window parks (water.md
//! "Bounded refreshes, seas and the frontier"): a pour down a ramp that reaches the level 0 window's outer
//! ring of chunks is taken out there, booked exactly (the mass is checked
//! every tick), and pours back when the window moves on and that chunk is
//! inside it again. With a simulation margin the water runs on through the
//! margin's undrawn chunks exactly as through a drawn window of the same
//! size, and parks only at the margin's edge.

mod common;

use std::sync::Arc;

use glam::{IVec3, UVec3};
use lithium_core::materials::AIR;
use lithium_core::testutil::mat::{STONE, WATER};
use lithium_core::{ChunkBase, ChunkRef, CommandKind, Edit, FixedEdit, PackedChunk, World};
use lithium_gen::ChunkBuilder;
use lithium_sim::water::FILL;
use lithium_sim::{SimConfig, Simulation};

use common::*;

const F: i64 = FILL as i64;
/// The channel's open z range and the ramp's ends (voxels): its low
/// end in chunk 0, where the water pools.
const Z0: i32 = 8;
const Z1: i32 = 24;
const X0: i32 = -376;
const X1: i32 = 60;

/// The ramp's floor at column `x`: 1 down in 8 from y 48, flat at -48.
fn floor(x: i32) -> i32 {
    (48 - (x - X0).div_euclid(8)).max(-48)
}

/// A channel down a ramp along +x, walled at both ends.
fn ramp(v: IVec3) -> u8 {
    let open = (Z0..Z1).contains(&v.z) && (X0..X1).contains(&v.x);
    if !open || v.y <= floor(v.x) {
        STONE
    } else {
        AIR
    }
}

/// The ramp as a chunk base: the world streams (the window's outer ring
/// is where moving water parks).
struct Ramp;

impl ChunkBase for Ramp {
    fn base_chunk(&self, lod: u8, c: IVec3, out: &mut PackedChunk) {
        assert_eq!(lod, 0, "one level");
        let mut b = ChunkBuilder::new();
        for z in 0..64 {
            for y in 0..64 {
                for x in 0..64 {
                    let m = ramp(c * 64 + IVec3::new(x, y, z));
                    if m != 0 {
                        b.set(x as u32, y as u32, z as u32, m);
                    }
                }
            }
        }
        b.pack_into(out);
    }
}

/// Load the window's chunks that are not loaded (stored ones restored).
fn fill(w: &mut World) {
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if w.chunk_ref(0, c) != ChunkRef::UNLOADED {
            continue;
        }
        if let Some(r) = w.restore_stored(0, c) {
            r.expect("restore");
            continue;
        }
        let mut p = PackedChunk::empty();
        Ramp.base_chunk(0, c, &mut p);
        w.insert_packed(0, c, &p).expect("insert");
    }
}

/// A 9 x 5 x 3 chunk window on chunk (`cx`, 0, 0), loaded.
fn world(cx: i32) -> World {
    world_with(cx, empty_world(UVec3::new(9, 5, 3)))
}

/// `w` streaming the ramp with its window on chunk (`cx`, 0, 0), loaded.
fn world_with(cx: i32, mut w: World) -> World {
    w.set_chunk_base(Arc::new(Ramp));
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, IVec3::new(cx, 0, 0), &mut d)
        .expect("recentre");
    fill(&mut w);
    w
}

/// Pour a box of water on the ramp from column `x` (70 columns long,
/// 24 voxels deep).
fn pour(w: &mut World, x: i32) {
    let lo = IVec3::new(x, floor(x) + 1, Z0);
    let hi = IVec3::new(x + 70, floor(x) + 25, Z1);
    let e = Edit::Box {
        min: lo.as_dvec3() / 16.0,
        max: hi.as_dvec3() / 16.0,
        material: WATER,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("pour");
}

/// Every water voxel of the loaded ramp, the core's fill, the ground
/// stores and the ledger (the parked water's among it): constant while
/// the window stands still.
fn mass(w: &World, s: &Simulation) -> i64 {
    let mut still = 0;
    for z in Z0..Z1 {
        for x in X0..X1 {
            for y in floor(x) + 1..floor(x) + 64 {
                if w.get_voxel(0, IVec3::new(x, y, z)) == WATER {
                    still += F;
                }
            }
        }
    }
    let water = s.water();
    still + water.core().fill() + water.ledger().total()
}

#[test]
fn water_parks_at_the_window_edge_and_pours_back() {
    // Chunks x -8..=0: the water runs in -7..=-1, chunk 0 is the ring.
    let mut w = world(-4);
    let mut s = sim(
        &mut w,
        SimConfig {
            seed: 5,
            ..SimConfig::default()
        },
        4,
    );
    run(&mut w, &mut s, 1);
    pour(&mut w, -300);
    run(&mut w, &mut s, 1);
    let m0 = mass(&w, &s);
    let mut parked = 0;
    for t in 0..800 {
        run(&mut w, &mut s, 1);
        assert_eq!(mass(&w, &s), m0, "tick {t}: the mass moved");
        parked = s.water().core().parked_fill();
        assert_eq!(
            s.water().ledger().parked,
            parked,
            "tick {t}: the park unbooked"
        );
        if parked > 0 && t > 100 {
            break;
        }
    }
    assert!(parked > 0, "the water never reached the window's edge");
    // The window moves on a chunk (only the stone past the ramp's end
    // leaves it): chunk 0 is inside it, the parked water pours back.
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, IVec3::new(-3, 0, 0), &mut d)
        .expect("recentre");
    fill(&mut w);
    for t in 0..400 {
        run(&mut w, &mut s, 1);
        assert_eq!(
            s.water().ledger().parked,
            s.water().core().parked_fill(),
            "tick {t}"
        );
        if s.water().core().parked_fill() == 0 {
            return;
        }
    }
    panic!(
        "the parked water never poured back ({} left of {parked})",
        s.water().core().parked_fill()
    );
}

/// One level of a traced cube `dims` with `margin` chunks of simulation
/// margin (`WorldConfig::sim_margin`).
fn margin_world(dims: UVec3, margin: u32) -> World {
    lithium_gen::testutil::test_world(
        lithium_core::WorldConfig::from_levels(vec![lithium_core::LevelConfig {
            dims,
            max_trace_distance: f32::INFINITY,
        }])
        .with_sim_margin(margin),
    )
}

/// The sim hash after every tick of the pour, and the first tick with
/// parked water (if any within `ticks`).
fn pour_run(mut w: World, ticks: u64) -> (Vec<u64>, Option<u64>) {
    let mut s = sim(
        &mut w,
        SimConfig {
            seed: 5,
            ..SimConfig::default()
        },
        4,
    );
    run(&mut w, &mut s, 1);
    pour(&mut w, -300);
    let mut hashes = Vec::new();
    let mut parked = None;
    for t in 0..ticks {
        hashes.extend(run(&mut w, &mut s, 1));
        if parked.is_none() && s.water().core().parked_fill() > 0 {
            parked = Some(t);
        }
    }
    (hashes, parked)
}

/// A 5-chunk traced cube with 2 chunks of simulation margin simulates like
/// a 9-chunk drawn window (the same hashes every tick, the water parking at
/// the same tick at the far ring), and the water runs farther than in the
/// 5-chunk window without a margin, which parks it first.
#[test]
fn a_simulation_margin_runs_the_water_like_a_drawn_window() {
    let ticks = 300;
    let drawn = world_with(-4, margin_world(UVec3::new(9, 5, 7), 0));
    let margin = world_with(-4, margin_world(UVec3::new(5, 5, 3), 2));
    assert_eq!(margin.levels[0].dims, UVec3::new(9, 5, 7));
    assert_eq!(margin.levels[0].trace_dims(), UVec3::new(5, 5, 3));
    let (a, parked_a) = pour_run(drawn, ticks);
    let (b, parked_b) = pour_run(margin, ticks);
    assert_eq!(a, b, "the margin simulates like a drawn window");
    assert_eq!(parked_a, parked_b);
    let (_, parked_c) = pour_run(world_with(-4, margin_world(UVec3::new(5, 5, 3), 0)), ticks);
    let first = parked_c.expect("without a margin the water parks at chunk -2");
    let later = parked_b.expect("the water reaches the margin's far ring");
    assert!(
        later > first,
        "with the margin the water runs on before it parks: {later} against {first}"
    );
}
