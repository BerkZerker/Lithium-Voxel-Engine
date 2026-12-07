//! Placing never deletes: the edit command fills air, ground cover and
//! liquid with a solid, air only with a liquid, and leaves solids and
//! leaves as they are; a replace and a direct write overwrite; recordings
//! from before replay as replace.

use glam::{DVec3, IVec3, UVec3};

use super::*;
use crate::command::codec::{read_command, write_command};
use crate::config::{LevelConfig, WorldConfig};
use crate::save::{Reader, Writer};
use crate::testutil::mat::{DIRT, GRASS_BLADE, LEAVES, STONE, WATER};
use crate::{Command, CommandKind, FixedEdit, PackedChunk};

/// One level of 4^3 chunks, all loaded: stone below y = 0, then a mixed
/// layer at y 0 to 3 (blades, leaves, water, stone and air by voxel).
fn mixed() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).expect("in the window");
    }
    for z in -24..24 {
        for x in -24..24 {
            for y in 0..4 {
                let v = IVec3::new(x, y, z);
                w.set_voxel(0, v, layer(v)).expect("loaded");
            }
        }
    }
    w
}

/// The mixed layer's voxel `v` (y 0 to 3).
fn layer(v: IVec3) -> u8 {
    match (v.x + 2 * v.z).rem_euclid(5) {
        0 => GRASS_BLADE,
        1 => LEAVES,
        2 => WATER,
        3 => STONE,
        _ => 0,
    }
}

fn ball(material: u8) -> Edit {
    Edit::Sphere {
        center: DVec3::new(0.1, 0.1, -0.2),
        radius: 1.2,
        material,
    }
}

/// Every voxel the brush covers, with its material.
fn covered(w: &World, e: &Edit) -> Vec<(IVec3, u8)> {
    voxels_in_edit(e).map(|v| (v, w.get_voxel(0, v))).collect()
}

#[test]
fn a_placed_sphere_fills_air_ground_cover_and_liquid() {
    let mut w = mixed();
    let e = ball(DIRT);
    let before = covered(&w, &e);
    assert!(before.iter().any(|&(_, m)| m == GRASS_BLADE));
    assert!(before.iter().any(|&(_, m)| m == WATER));
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("loaded");
    let mut air = 0;
    for (v, old) in before {
        let now = w.get_voxel(0, v);
        match old {
            0 | WATER | GRASS_BLADE => {
                air += (old == 0) as u32;
                assert_eq!(now, DIRT, "voxel {v} was {old}");
            }
            _ => assert_eq!(now, old, "voxel {v} was {old}"),
        }
    }
    assert!(air > 0);
    // Only voxels it filled carry the built bit.
    let leaf = voxels_in_edit(&e)
        .find(|&v| layer(v) == LEAVES && v.y < 4 && v.y >= 0)
        .expect("a leaf under the ball");
    assert!(!w.structure(leaf).is_built());
}

#[test]
fn placed_water_fills_air_only() {
    let mut w = mixed();
    let stone = Edit::Box {
        min: DVec3::new(-1.0, -1.0, -1.0),
        max: DVec3::new(1.0, -0.25, 1.0),
        material: WATER,
    };
    let before = covered(&w, &stone);
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&stone)))
        .expect("loaded");
    assert_eq!(covered(&w, &stone), before, "the stone stays");
    // Water placed over the mixed layer fills its air only: blades
    // poke through, leaves and stone stay, water stays water.
    let e = ball(WATER);
    let before = covered(&w, &e);
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("loaded");
    for (v, old) in before {
        let want = if old == 0 { WATER } else { old };
        assert_eq!(w.get_voxel(0, v), want, "voxel {v} was {old}");
    }
}

#[test]
fn replace_and_remove_overwrite_everything() {
    let mut w = mixed();
    let e = ball(DIRT);
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .expect("loaded");
    assert!(covered(&w, &e).iter().all(|&(_, m)| m == DIRT));
    let mut w = mixed();
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e.with_material(0))))
        .expect("loaded");
    assert!(covered(&w, &e).iter().all(|&(_, m)| m == 0));
    // A direct write is a replace too.
    let mut w = mixed();
    w.apply_edit(&e).expect("loaded");
    assert!(covered(&w, &e).iter().all(|&(_, m)| m == DIRT));
    let mut w = mixed();
    w.apply_edit_with(&e, EditWrite::Fill).expect("loaded");
    assert!(covered(&w, &e).iter().any(|&(_, m)| m == LEAVES));
}

#[test]
fn the_write_mode_records() {
    let fill = FixedEdit::from_edit(&ball(DIRT));
    for e in [fill, fill.replacing()] {
        let c = Command::local(CommandKind::Edit(e));
        let mut bytes = Vec::new();
        write_command(&mut Writer(&mut bytes), &c).expect("written");
        let back = read_command(&mut Reader(bytes.as_slice())).expect("read");
        assert_eq!(back, c);
    }
}
