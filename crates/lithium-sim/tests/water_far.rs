//! The water simulation far from the world origin: a dam break 1,000 km out
//! runs bit for bit as the same dam break at the origin, because the core's
//! columns are keyed by global integer tiles and nothing is measured from
//! the origin in `f32`.

mod common;

use std::sync::Arc;

use glam::{IVec3, UVec3};
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::coords::ANCHOR_LATTICE_VOXELS;
use lithium_core::{Anchor, CommandKind, Edit, FixedEdit, World};
use lithium_core::{
    materials::AIR,
    testutil::mat::{STONE, WATER},
};
use lithium_sim::water::FILL;
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

use common::*;

/// The box's inside (voxels from the scene's corner, max exclusive).
const LO: IVec3 = IVec3::new(8, 8, 8);
const HI: IVec3 = IVec3::new(40, 40, 24);
/// The dam (x) and the water's height behind it.
const DAM: i32 = 18;
const TOP: i32 = 28;

/// A closed stone box with water behind a dam, its corner at voxel
/// `shift` (a whole chunk), in a 3^3 chunk window centred on its chunk
/// (only the middle chunk simulates).
fn dam_world(shift: IVec3) -> World {
    let mut w = empty_world(UVec3::splat(3));
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, shift / 64, &mut d).expect("recentre");
    paint(&mut w, |g| {
        let v = g - shift;
        let inside = v.cmpge(LO).all() && v.cmplt(HI).all();
        let shell = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !shell {
            AIR
        } else if !inside || v.x == DAM {
            STONE
        } else if v.y < TOP && v.x < DAM {
            WATER
        } else {
            AIR
        }
    });
    w
}

/// The dam at `shift` broken (a command).
fn dam_sim(shift: IVec3) -> (World, Simulation) {
    let mut w = dam_world(shift);
    let config = SimConfig {
        seed: 3,
        ..Default::default()
    };
    let growth = Arc::new(TerrainGrowth::new(Arc::new(
        lithium_gen::testutil::world_pipeline(config.seed),
    )));
    let mut s = builtin_sim(config, &mut w, growth, 2).expect("simulation");
    // The test reads the water between ticks: its step runs in the tick
    // (the same bits).
    s.set_water_off_frame(false);
    let centre = (shift + IVec3::splat(32)).as_dvec3() / VOXELS_PER_METER as f64;
    s.set_anchors(&[Anchor::new(centre, 48.0)]);
    let m = |v: IVec3| (v + shift).as_dvec3() / VOXELS_PER_METER as f64;
    let e = Edit::Box {
        min: m(IVec3::new(DAM, LO.y, LO.z)),
        max: m(IVec3::new(DAM + 1, HI.y, HI.z)),
        material: AIR,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("the dam's removal");
    (w, s)
}

/// The box's voxels at `shift`.
fn box_voxels(w: &World, shift: IVec3) -> Vec<u8> {
    let mut voxels = Vec::new();
    for z in LO.z..HI.z {
        for y in LO.y..HI.y {
            for x in LO.x..HI.x {
                voxels.push(w.get_voxel(0, IVec3::new(x, y, z) + shift));
            }
        }
    }
    voxels
}

/// Every voxel column's column level over the box's floor 40 ticks after
/// the break (from the scene's corner), and the box's voxels once the water
/// rested.
fn dam_break(shift: IVec3) -> (Vec<Option<i64>>, Vec<u8>) {
    let (mut w, mut s) = dam_sim(shift);
    run(&mut w, &mut s, 40);
    let core = s.water().core();
    let mut levels = Vec::new();
    for z in LO.z..HI.z {
        for x in LO.x..HI.x {
            let v = IVec3::new(x, LO.y, z) + shift;
            levels.push(
                core.column_level(v)
                    .map(|l| l - shift.y as i64 * FILL as i64),
            );
        }
    }
    run(&mut w, &mut s, 260);
    let core = s.water().core();
    assert_eq!(
        core.column_fill() + core.stream_fill(),
        0,
        "still moving at {shift}"
    );
    (levels, box_voxels(&w, shift))
}

#[test]
fn a_dam_break_far_out_matches_the_one_at_the_origin() {
    // About 1,000 km east and 470 km south: f32 global voxel positions
    // would be a whole voxel off there.
    let l = ANCHOR_LATTICE_VOXELS;
    let near = dam_break(IVec3::ZERO);
    assert!(
        near.0.iter().any(Option::is_some),
        "the dam break moved no water"
    );
    let far = dam_break(IVec3::new(977 * l, 0, -459 * l));
    assert!(near.0 == far.0, "the columns differ 1,000 km out");
    assert!(near.1 == far.1, "the still water differs 1,000 km out");
}
