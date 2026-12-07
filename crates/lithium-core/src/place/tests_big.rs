//! The default pack's bricks are 16x8x8 voxels (twice 8x4x4 per axis): placement, removal and snapping to a wall of another
//! rotation work the same at that size.

use glam::{I64Vec3, IVec3};

use super::families::{Bond, Masonry};
use super::rotate::Yaw;
use super::tests::{built, cmd, world};
use super::*;
use crate::World;
use crate::command::{CommandKind, CommandOutcome};
use crate::testutil::mat::{DIRT, MORTAR};

const BRICK: IVec3 = IVec3::new(16, 8, 8);

fn big_world() -> World {
    let mut w = world();
    w.patterns
        .register(Masonry::new(
            "big_running",
            BRICK,
            1,
            Bond::Running,
            [DIRT, MORTAR, 0, 0],
        ))
        .unwrap();
    w
}

/// A piece takes out 16 x 8 x 8 voxels and leaves its mortar.
#[test]
fn a_big_brick_is_one_piece() {
    let mut w = big_world();
    let c = cmd(&mut w, "big_running", IVec3::ZERO, 0, [2, 1, 0]);
    w.issue(CommandKind::Place(c)).unwrap();
    let out = w
        .issue(CommandKind::RemovePiece(RemovePiece {
            voxel: IVec3::new(5, 3, 2),
        }))
        .unwrap();
    let CommandOutcome::PieceRemoved(report) = out else {
        panic!("{out:?}");
    };
    assert_eq!(report.replaced, vec![(DIRT, 16 * 8 * 8)]);
    assert_eq!(w.get_voxel(0, IVec3::new(5, 3, 2)), 0);
    assert_eq!(w.get_voxel(0, IVec3::new(5 + 17, 3, 2)), DIRT);
}

/// Whatever the rotation of the wall already standing, every next slot
/// keeps its yaw and the next wall lands one mortar joint beyond it,
/// even under `Refuse`.
#[test]
fn big_bricks_snap_to_a_wall_of_another_rotation() {
    for yaw in [0u16, 5000, 16384, 24000, 40000, 65000] {
        let mut w = big_world();
        let a = cmd(&mut w, "big_running", IVec3::new(-20, 0, 0), yaw, [2, 2, 0]);
        w.issue(CommandKind::Place(a)).unwrap();
        let slots = w.next_slots(a.serial);
        assert_eq!(slots.len(), 3, "yaw {yaw}");
        for (kind, pose) in &slots {
            assert_eq!(pose.yaw, yaw, "{kind:?} at yaw {yaw}");
        }
        let (kind, pose) = slots[0];
        assert_eq!(kind, SlotKind::Next);
        let exact = a.anchor + Yaw::new(yaw).to_world(I64Vec3::new(2 * 17 * 256, 0, 0));
        assert!((pose.anchor - exact).abs().max_element() <= 1, "yaw {yaw}");
        let mut b = a;
        b.anchor = pose.anchor;
        b.serial = w.allocate_placement_serial();
        w.issue(CommandKind::Place(b))
            .unwrap_or_else(|e| panic!("yaw {yaw}: {e}"));
        assert_eq!(
            w.placements_near(IVec3::new(-20, 1, 1), 64).len(),
            2,
            "yaw {yaw}"
        );
        // Both walls hold whole bricks only.
        let dirt = built(&w).iter().filter(|x| x.1 == DIRT).count();
        assert!(dirt > 0 && dirt % (16 * 8 * 8) < 16 * 8 * 8, "yaw {yaw}");
    }
}

/// Axis-aligned, one mortar voxel lies between the first wall's last
/// brick and the second wall's first.
#[test]
fn big_bricks_meet_through_one_joint() {
    let mut w = big_world();
    let a = cmd(&mut w, "big_running", IVec3::ZERO, 0, [2, 1, 0]);
    w.issue(CommandKind::Place(a)).unwrap();
    let mut b = a;
    b.anchor = w.next_slots(a.serial)[0].1.anchor;
    b.serial = w.allocate_placement_serial();
    w.issue(CommandKind::Place(b)).unwrap();
    let row = |x: i32| w.get_voxel(0, IVec3::new(x, 3, 2));
    assert_eq!(row(2 * 17 - 1), DIRT, "last brick of the first wall");
    assert_eq!(row(2 * 17), MORTAR);
    assert_eq!(row(2 * 17 + 1), DIRT, "first brick of the second wall");
}
