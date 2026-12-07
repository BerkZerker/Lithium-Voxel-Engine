//! Detached foliage by its support (`foliage/drop.rs`): a part that
//! touches nothing falls as one object, a part held by something dies
//! over [`FALL_TICKS`], placed leaves stay.

use super::*;

/// A leaf crown on the trunk at x = 0: x -6..=7, y 30..=34, z -4..=5.
const CROWN_LO: IVec3 = IVec3::new(-6, 30, -4);
const CROWN_HI: IVec3 = IVec3::new(7, 34, 5);

fn no_stamps() -> crate::Session {
    crate::Session::new(crate::object::physics::PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    })
}

#[test]
fn a_crown_cut_off_from_everything_falls_as_one_object_and_bursts() {
    let mut w = world();
    trunk(&mut w, 0);
    fill(&mut w, CROWN_LO, CROWN_HI, LEAVES);
    let leaves = count(&w, CROWN_LO, CROWN_HI, LEAVES);
    let mut h = EditHistory::default();
    h.apply(&mut w, &cut_trunk(0)).unwrap();
    assert_eq!(w.foliage.falling(), 0, "nothing dies");
    assert_eq!(count(&w, CROWN_LO, CROWN_HI, LEAVES), 0);
    assert_eq!(w.objects.len(), 1);
    let o = w.objects.iter().next().unwrap().1;
    assert_eq!(o.shape.voxel_count as usize, leaves);
    assert!(o.leaves);
    let serial = o.serial;
    // Undo puts the crown back and takes the object away; redo drops it
    // again.
    h.undo(&mut w).unwrap();
    assert_eq!(count(&w, CROWN_LO, CROWN_HI, LEAVES), leaves);
    assert!(!w.has_object(serial));
    h.redo(&mut w).unwrap();
    assert_eq!(count(&w, CROWN_LO, CROWN_HI, LEAVES), 0);
    assert_eq!(w.objects.len(), 1);
    let serial = w.objects.iter().next().unwrap().1.serial;
    // It falls about 1.9 m and bursts into leaves on the ground.
    let report = no_stamps().simulate(&mut w, 3.0);
    assert_eq!(report.shed, 1);
    assert!(!w.has_object(serial));
}

#[test]
fn a_crown_that_touches_the_ground_dies_in_fall_ticks() {
    let mut w = world();
    trunk(&mut w, 0);
    fill(&mut w, CROWN_LO, CROWN_HI, LEAVES);
    // A leaf pillar from the crown's edge to the ground.
    fill(&mut w, IVec3::new(6, 0, 4), IVec3::new(7, 29, 5), LEAVES);
    let leaves = count(&w, IVec3::new(-6, 0, -4), CROWN_HI, LEAVES);
    EditHistory::default().apply(&mut w, &cut_trunk(0)).unwrap();
    assert_eq!(w.objects.len(), 0, "held: nothing falls as an object");
    assert_eq!(w.foliage.falling(), leaves);
    let (ticks, fell) = fall_out(&mut w);
    assert!(ticks <= FALL_TICKS && ticks + 3 >= FALL_TICKS, "{ticks}");
    assert_eq!(fell as usize, leaves);
}

#[test]
fn placed_leaves_survive_a_cut_trunk() {
    let mut w = world();
    trunk(&mut w, 0);
    let crown = Edit::Box {
        min: CROWN_LO.as_dvec3() / 16.0,
        max: (CROWN_HI + 1).as_dvec3() / 16.0,
        material: LEAVES,
    };
    w.issue(CommandKind::Edit(crate::command::FixedEdit::from_edit(
        &crown,
    )))
    .unwrap();
    let leaves = count(&w, CROWN_LO, CROWN_HI, LEAVES);
    assert!(leaves > 500, "{leaves}");
    EditHistory::default().apply(&mut w, &cut_trunk(0)).unwrap();
    assert_eq!((w.objects.len(), w.foliage.falling()), (0, 0));
    assert_eq!(count(&w, CROWN_LO, CROWN_HI, LEAVES), leaves);
}
