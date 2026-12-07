//! Placement record tests: queries, next slots without drift, removal
//! when the pieces are gone, `RemovePiece`, undo and redo, saves,
//! recordings and replay, and the pool use of a large wall.

use glam::{DVec3, I64Vec3, IVec3};

use super::rotate::Yaw;
use super::tests::{built, cmd, register, world};
use super::*;
use crate::command::{CommandError, CommandKind, CommandOutcome};
use crate::consts::VOXELS_PER_METER;
use crate::edit::Edit;
use crate::save::SaveMeta;
use crate::testutil::mat::{DIRT, MORTAR};
use crate::{EditHistory, FixedEdit, Session, World};

/// A box brush over voxels `[lo, hi)`.
fn boxed(lo: IVec3, hi: IVec3, material: u8) -> Edit {
    let m = VOXELS_PER_METER as f64;
    Edit::Box {
        min: lo.as_dvec3() / m,
        max: hi.as_dvec3() / m,
        material,
    }
}

fn edit(w: &mut World, e: &Edit) {
    w.issue(CommandKind::Edit(FixedEdit::from_edit(e))).unwrap();
}

#[test]
fn records_are_found_near_their_pieces() {
    let mut w = world();
    let c = cmd(
        &mut w,
        "brick_running",
        IVec3::new(-30, 0, 10),
        7000,
        [5, 3, 0],
    );
    w.issue(CommandKind::Place(c)).unwrap();
    let r = *w.placement(c.serial).unwrap();
    assert_eq!(r.command(), c);
    assert!(r.pieces >= 15, "{}", r.pieces);
    let some_brick = built(&w)
        .into_iter()
        .find(|(_, m, _)| *m == DIRT)
        .unwrap()
        .0;
    assert_eq!(w.placement_at(some_brick), Some(c.serial));
    assert_eq!(w.placements_near(some_brick, 4), vec![c.serial]);
    assert!(w.placements_near(IVec3::new(80, 0, 80), 4).is_empty());
    assert_eq!(w.placement_at(IVec3::new(80, 0, 80)), None);
    let slots = w.next_slots(c.serial);
    assert_eq!(slots.len(), 3);
    // The next slot's placement continues the wall exactly.
    let (kind, pose) = slots[0];
    assert_eq!(kind, SlotKind::Next);
    let len = 5 * 9 * 256;
    assert_eq!(
        pose.anchor,
        c.anchor + Yaw::new(c.yaw).to_world(I64Vec3::new(len, 0, 0))
    );
    let mut next = c;
    next.anchor = pose.anchor;
    next.serial = w.allocate_placement_serial();
    w.issue(CommandKind::Place(next)).unwrap();
    // The course above carries the bond's half-brick offset.
    let above = slots.iter().find(|s| s.0 == SlotKind::Above).unwrap().1;
    let d = Yaw::new(c.yaw).to_local(above.anchor - c.anchor);
    assert!(
        (d - I64Vec3::new(4 * 256 + 128, 15 * 256, 0))
            .abs()
            .max_element()
            <= 1
    );
}

/// Forty bricks chained along a rotated course stay within a fraction of
/// a voxel of where one long wall would put them.
#[test]
fn snapping_along_a_rotated_wall_does_not_drift() {
    let mut w = world();
    let mut c = cmd(
        &mut w,
        "brick_running",
        IVec3::new(0, 0, 0),
        9999,
        [1, 1, 0],
    );
    let start = c.anchor;
    for k in 1..=40i64 {
        w.issue(CommandKind::Place(c))
            .unwrap_or_else(|e| panic!("{k}: {e}"));
        let pose = w.next_slots(c.serial)[0].1;
        let exact = start + Yaw::new(c.yaw).to_world(I64Vec3::new(k * 9 * 256, 0, 0));
        assert!(
            (pose.anchor - exact).abs().max_element() <= 32,
            "brick {k}: {} from the exact pose",
            pose.anchor - exact
        );
        c.anchor = pose.anchor;
        c.serial = w.allocate_placement_serial();
        if k >= 12 {
            break; // the window ends; the poses alone go on below
        }
    }
    // Poses without placing: 40 hops.
    let r = *w.placement(0).unwrap();
    let mut pose = r.pose();
    for k in 1..=40i64 {
        let mut probe = r;
        probe.anchor = pose.anchor;
        probe.serial = 10_000 + k as u64;
        w.insert_placement(probe);
        pose = w.next_slots(probe.serial)[0].1;
        let exact = r.anchor + Yaw::new(r.yaw).to_world(I64Vec3::new(k * 9 * 256, 0, 0));
        assert!((pose.anchor - exact).abs().max_element() <= 32, "hop {k}");
    }
}

#[test]
fn a_record_goes_when_its_last_piece_does() {
    let mut w = world();
    let c = cmd(&mut w, "brick_running", IVec3::new(0, 0, 0), 0, [3, 2, 0]);
    w.issue(CommandKind::Place(c)).unwrap();
    // Dig half the wall away: the record stays.
    edit(
        &mut w,
        &boxed(IVec3::new(-2, -2, -2), IVec3::new(14, 12, 6), 0),
    );
    assert!(w.placement(c.serial).is_some());
    // Leave only mortar: dig away every brick voxel.
    for (v, m, _) in built(&w) {
        if m == DIRT {
            w.set_voxel(0, v, 0).unwrap();
        }
    }
    assert!(
        w.placement(c.serial).is_some(),
        "direct writes are not commands"
    );
    // The next command that touches its bricks deletes it, mortar or not.
    edit(
        &mut w,
        &boxed(IVec3::new(20, 0, 0), IVec3::new(21, 1, 1), 0),
    );
    assert!(w.placement(c.serial).is_none());
    assert!(w.placements.at_brick(IVec3::new(2, 0, 0)).is_empty());
    assert!(built(&w).iter().any(|x| x.1 == MORTAR));
}

#[test]
fn remove_piece_takes_one_brick_and_leaves_the_mortar() {
    let mut w = world();
    let c = cmd(&mut w, "brick_stack", IVec3::new(0, 0, 0), 0, [2, 1, 0]);
    w.issue(CommandKind::Place(c)).unwrap();
    let mortar = built(&w).iter().filter(|x| x.1 == MORTAR).count();
    // The first brick spans x 1..9, y 1..5, z 0..4.
    let out = w
        .issue(CommandKind::RemovePiece(RemovePiece {
            voxel: IVec3::new(3, 2, 1),
        }))
        .unwrap();
    let CommandOutcome::PieceRemoved(report) = out else {
        panic!("{out:?}");
    };
    assert_eq!(report.replaced, vec![(DIRT, 8 * 4 * 4)]);
    assert!(report.written.is_empty());
    assert_eq!(w.get_voxel(0, IVec3::new(3, 2, 1)), 0);
    assert_eq!(
        w.get_voxel(0, IVec3::new(12, 2, 1)),
        DIRT,
        "the other brick"
    );
    assert_eq!(built(&w).iter().filter(|x| x.1 == MORTAR).count(), mortar);
    assert!(w.placement(c.serial).is_some());
    assert_eq!(
        w.issue(CommandKind::RemovePiece(RemovePiece {
            voxel: IVec3::new(0, 2, 1),
        })),
        Err(CommandError::Place(PlaceRefusal::NotAPiece)),
        "mortar is not a piece"
    );
    w.issue(CommandKind::RemovePiece(RemovePiece {
        voxel: IVec3::new(12, 2, 1),
    }))
    .unwrap();
    assert!(w.placement(c.serial).is_none(), "no piece left");
    assert_eq!(
        w.issue(CommandKind::RemovePiece(RemovePiece {
            voxel: IVec3::new(0, -5, 0),
        })),
        Err(CommandError::Place(PlaceRefusal::NotAPiece)),
        "natural stone"
    );
}

/// What [`snapshot`] returns.
type Snapshot = (Vec<u8>, Vec<(IVec3, u8, u8)>, Vec<PlacementRecord>);

/// The voxels, built bytes and records of the test world's middle (the
/// state hash also counts which chunks were ever edited, which undo does
/// not reset).
fn snapshot(w: &World) -> Snapshot {
    let mut voxels = Vec::new();
    for z in -48..48 {
        for y in -4..24 {
            for x in -48..48 {
                voxels.push(w.get_voxel(0, IVec3::new(x, y, z)));
            }
        }
    }
    (voxels, built(w), w.placements.iter().copied().collect())
}

#[test]
fn undo_and_redo_carry_voxels_and_records() {
    let mut w = world();
    let mut h = EditHistory::default();
    let start = snapshot(&w);
    let c = cmd(
        &mut w,
        "stone_mortared",
        IVec3::new(-10, 0, -4),
        21000,
        [20, 10, 4],
    );
    let out = h.place(&mut w, &c, &[]).unwrap();
    assert!(matches!(out, CommandOutcome::Placed { .. }));
    let placed = snapshot(&w);
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(snapshot(&w), start);
    assert!(w.placement(c.serial).is_none());
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(snapshot(&w), placed);
    assert!(w.placement(c.serial).is_some());
    // Dig the whole thing away (the record goes), then undo the dig.
    h.apply(
        &mut w,
        &boxed(IVec3::new(-40, 0, -40), IVec3::new(40, 20, 40), 0),
    )
    .unwrap();
    assert!(w.placement(c.serial).is_none());
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(snapshot(&w), placed);
    assert!(w.placement(c.serial).is_some());
    // A removed piece comes back on undo.
    let v = built(&w)
        .into_iter()
        .find(|x| crate::attr::StructureByte(x.2).colour() != 0)
        .unwrap()
        .0;
    h.remove_piece(&mut w, &RemovePiece { voxel: v }).unwrap();
    assert_eq!(w.get_voxel(0, v), 0);
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(snapshot(&w), placed);
    // A refused placement records nothing.
    let depth = h.undo_depth();
    let blocked = cmd(
        &mut w,
        "stone_mortared",
        IVec3::new(-10, 0, -4),
        21000,
        [6, 6, 4],
    );
    assert!(h.place(&mut w, &blocked, &[]).is_err());
    assert_eq!(h.undo_depth(), depth);
}

fn meta() -> SaveMeta {
    SaveMeta {
        seed: 7,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    }
}

#[test]
fn records_round_trip_through_saves() {
    let dir = std::env::temp_dir().join(format!("lithium-place-{}", std::process::id()));
    let path = dir.join("w.lith");
    let mut w = world();
    for (i, name) in super::tests::NAMES.iter().enumerate() {
        let at = IVec3::new(-90 + i as i32 * 22, 0, -60 + i as i32 * 9);
        let extent = match *name {
            n if n.starts_with("brick") => [2, 2, 0],
            n if n.starts_with("stone") => [10, 8, 3],
            n if n.starts_with("plank") => [10, 3, 0],
            _ => [8, 8, 0],
        };
        let c = cmd(&mut w, name, at, (i as u16) * 7001, extent);
        w.issue(CommandKind::Place(c)).unwrap();
    }
    assert_eq!(w.placements.len(), 9);
    w.save(&path, &meta()).unwrap();
    let mut w2 = crate::testutil::world(w.config.clone());
    register(&mut w2);
    w2.load_edits(&path).unwrap();
    let records = |w: &World| w.placements.iter().copied().collect::<Vec<_>>();
    assert_eq!(records(&w2), records(&w));
    assert_eq!(
        w2.placements.next_serial(),
        w.placements.next_serial(),
        "the serial counter"
    );
    // Without the patterns the save is refused by name.
    let mut w3 = crate::testutil::world(w.config.clone());
    assert!(matches!(
        w3.load_edits(&path),
        Err(crate::save::SaveError::MissingName {
            kind: "pattern",
            ..
        })
    ));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn placements_replay_from_the_log() {
    let mut w = world();
    let start = w.clone();
    w.log.start();
    for (i, yaw) in [0u16, 12000, 40000].into_iter().enumerate() {
        let c = cmd(
            &mut w,
            "brick_flemish",
            IVec3::new(-60 + 40 * i as i32, 0, 0),
            yaw,
            [4, 3, 0],
        );
        w.issue(CommandKind::Place(c)).unwrap();
    }
    w.issue(CommandKind::RemovePiece(RemovePiece {
        voxel: built(&w).into_iter().find(|x| x.1 == DIRT).unwrap().0,
    }))
    .unwrap();
    let log = w.log.take();
    // Through the recording codec and the pattern table, by name.
    let mut rec = crate::command::codec::Recording {
        patterns: w.patterns.table(),
        commands: log,
        ..Default::default()
    };
    let path = std::env::temp_dir().join(format!("lithium-place-rec-{}.rec", std::process::id()));
    rec.save(&path).unwrap();
    rec = crate::command::codec::Recording::load(&path).unwrap();
    std::fs::remove_file(&path).ok();
    let mut r = start;
    r.patterns
        .map_recorded(&rec.patterns, &mut rec.commands)
        .unwrap();
    let mut session = Session::replay(Default::default(), rec.commands);
    session.apply_due(&mut r);
    assert_eq!(session.replay_errors, 0);
    assert_eq!(r.state_hash(), w.state_hash());
}

/// Measures brick pool use for a large masonry wall. Run
/// `cargo test -p lithium-core --release -- --ignored masonry_wall_pool_use --nocapture`
/// to print the pool statistics.
#[test]
#[ignore]
fn masonry_wall_pool_use() {
    use crate::config::{LevelConfig, WorldConfig};
    // 22 units by 40 courses: 198 x 200 voxels (12.4 m x 12.5 m), one
    // brick (4 voxels) deep; then a wall of 8-deep bricks starting on a
    // storage brick boundary, the best case for a one-material wall.
    for (name, pattern, yaw, at) in [
        (
            "4 deep, aligned",
            "brick_running",
            0u16,
            IVec3::new(-99, -100, 0),
        ),
        (
            "4 deep, turned 30 deg",
            "brick_running",
            5461,
            IVec3::new(-99, -100, 0),
        ),
        (
            "8 deep, on storage bricks",
            "thick",
            0,
            IVec3::new(-96, -96, 0),
        ),
    ] {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: glam::UVec3::splat(8),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            w.insert_packed(0, c, &crate::PackedChunk::empty()).unwrap();
        }
        register(&mut w);
        w.patterns
            .register(super::families::Masonry::new(
                "thick",
                IVec3::new(8, 4, 8),
                1,
                super::families::Bond::Running,
                [DIRT, MORTAR, 0, 0],
            ))
            .unwrap();
        let before = (w.bricks.used(), w.chunks.used());
        let c = cmd(&mut w, pattern, at, yaw, [22, 40, 0]);
        let t = std::time::Instant::now();
        let out = w.issue(CommandKind::Place(c)).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let CommandOutcome::Placed { pieces, report, .. } = out else {
            unreachable!()
        };
        let voxels = report.written_total();
        let bricks = w.bricks.used() - before.0;
        // The same voxels as one material: a solid slab of the wall's box.
        let mut s = w.clone();
        s.placements.clear();
        for (v, _, _) in built(&w) {
            s.set_voxel(0, v, DIRT).unwrap();
        }
        let solid_bricks = s.bricks.used() - before.0;
        println!(
            "{name}: {voxels} voxels, {pieces} pieces, {bricks} pool bricks \
             ({} B each, {:.1} MB), {} level 0 storage bricks touched, \
             one-material wall {solid_bricks} pool bricks, apply {ms:.1} ms",
            std::mem::size_of::<crate::Brick>(),
            bricks as f64 * std::mem::size_of::<crate::Brick>() as f64 / 1e6,
            w.structure_layer.len(),
        );
    }
}
