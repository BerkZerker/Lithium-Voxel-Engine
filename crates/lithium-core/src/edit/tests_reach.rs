//! The connected fill: placed water fills only the air inside the brush
//! reachable from the start voxel, never air the shape reaches through
//! rock, and nothing from a start in rock.

use glam::{DVec3, IVec3, UVec3};

use super::*;
use crate::command::codec::{read_command, write_command};
use crate::config::{LevelConfig, WorldConfig};
use crate::save::{Reader, Writer};
use crate::testutil::mat::{STONE, WATER};
use crate::{Command, CommandKind, FixedEdit, PackedChunk};

/// One level of 4^3 empty chunks, all loaded (voxels -128..128).
fn empty() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        w.insert_packed(0, c, &PackedChunk::empty())
            .expect("in the window");
    }
    w
}

/// Write `material` into the voxels `lo..hi` (exclusive) directly.
fn block(w: &mut World, lo: IVec3, hi: IVec3, material: u8) {
    w.apply_edit(&Edit::Box {
        min: lo.as_dvec3() / 16.0,
        max: hi.as_dvec3() / 16.0,
        material,
    })
    .expect("loaded");
}

fn ball(center: DVec3) -> Edit {
    Edit::Sphere {
        center,
        radius: 1.0,
        material: WATER,
    }
}

fn place(w: &mut World, e: &Edit, start: IVec3) {
    w.issue(CommandKind::Edit(
        FixedEdit::from_edit(e).filling_from(start),
    ))
    .expect("loaded");
}

#[test]
fn a_sphere_across_a_wall_fills_only_the_near_side() {
    let mut w = empty();
    // A wall two voxels thick at x 0..2, far wider than the ball.
    block(
        &mut w,
        IVec3::new(0, -60, -60),
        IVec3::new(2, 60, 60),
        STONE,
    );
    let e = ball(DVec3::new(0.0, 0.0, 0.0));
    let before: Vec<(IVec3, u8)> = voxels_in_edit(&e).map(|v| (v, w.get_voxel(0, v))).collect();
    place(&mut w, &e, IVec3::new(-1, 0, 0));
    let mut filled = 0;
    for (v, old) in before {
        let want = if old == 0 && v.x < 0 { WATER } else { old };
        assert_eq!(w.get_voxel(0, v), want, "voxel {v} was {old}");
        filled += (want == WATER) as u32;
    }
    assert!(filled > 1000, "the near half filled: {filled}");
}

#[test]
fn a_sphere_in_a_tunnel_under_a_thin_roof_leaves_the_surface_dry() {
    let mut w = empty();
    // Rock to y = 32 (2 m), a tunnel 2 wide and 2 tall at y 20..22 along
    // x: the roof is 10 voxels, under the brush's 16-voxel radius.
    block(
        &mut w,
        IVec3::new(-100, -100, -100),
        IVec3::new(100, 32, 100),
        STONE,
    );
    block(&mut w, IVec3::new(-100, 20, 0), IVec3::new(100, 22, 2), 0);
    // The brush on the tunnel floor: centred one voxel out from the hit
    // point, starting at the voxel in front of the hit face.
    let e = ball(DVec3::new(0.5, 21.0, 1.0) / 16.0);
    let start = IVec3::new(0, 20, 1);
    // The old fill wet the slope above the roof.
    let mut old = w.clone();
    old.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("loaded");
    let wet = |w: &World| {
        voxels_in_edit(&e)
            .filter(|v| v.y >= 32 && w.get_voxel(0, *v) == WATER)
            .count()
    };
    assert!(wet(&old) > 0);
    place(&mut w, &e, start);
    assert_eq!(wet(&w), 0, "nothing above the roof");
    for v in voxels_in_edit(&e) {
        let tunnel = (20..22).contains(&v.y) && (0..2).contains(&v.z);
        let want = match (tunnel, v.y >= 32) {
            (true, _) => WATER,
            (false, true) => 0,
            (false, false) => STONE,
        };
        assert_eq!(w.get_voxel(0, v), want, "voxel {v}");
    }
}

#[test]
fn a_start_in_rock_or_outside_the_shape_adds_nothing() {
    let mut w = empty();
    block(
        &mut w,
        IVec3::new(-100, -100, -100),
        IVec3::new(100, 0, 100),
        STONE,
    );
    let e = ball(DVec3::ZERO);
    let hash = w.state_hash();
    // In rock, and in air outside the ball.
    place(&mut w, &e, IVec3::new(0, -1, 0));
    place(&mut w, &e, IVec3::new(0, 40, 0));
    assert_eq!(w.state_hash(), hash);
    assert!(voxels_in_edit(&e).all(|v| w.get_voxel(0, v) != WATER));
    // Started in the air above the floor it fills that air.
    place(&mut w, &e, IVec3::new(0, 0, 0));
    assert!(voxels_in_edit(&e).all(|v| w.get_voxel(0, v) == if v.y >= 0 { WATER } else { STONE }));
}

#[test]
fn the_connected_fill_records_its_start() {
    let e = FixedEdit::from_edit(&ball(DVec3::ONE)).filling_from(IVec3::new(-3, 7, 1 << 20));
    let c = Command::local(CommandKind::Edit(e));
    let mut bytes = Vec::new();
    write_command(&mut Writer(&mut bytes), &c).expect("written");
    let back = read_command(&mut Reader(bytes.as_slice())).expect("read");
    assert_eq!(back, c);
}
