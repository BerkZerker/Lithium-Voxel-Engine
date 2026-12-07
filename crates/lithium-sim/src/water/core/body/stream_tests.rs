//! Bodies and the world's edges: a body found with an opening already cut
//! drains like one opened after, and a chunk that leaves reach and comes
//! back keeps its water a body.

use crate::water::core::tests::{T, v, water};
use lithium_core::materials::AIR;

/// The gate-box fixture (water 16 deep behind a stone gate at the low-x end
/// of a box 128 long) with the gate already open when the water is first
/// seen.
fn open_gate_box() -> Vec<(glam::IVec3, glam::IVec3, u8)> {
    vec![
        (v(-64, -16, -16), v(64, 0, 16), AIR),
        (v(-64, -16, -16), v(-40, 0, 16), water()),
        (
            v(-40, -16, -16),
            v(-38, 0, 16),
            lithium_core::testutil::id("stone"),
        ),
    ]
}

/// The gate dug out by a command before the first tick (as `--edits` does)
/// drains the water as the same dig at a later tick does (`--edits-at`).
#[test]
fn a_gate_opened_before_the_first_tick_runs() {
    let mut t = T::new(&open_gate_box(), 2);
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
    t.tick();
    t.tick();
    t.tick();
    assert!(
        t.wet_in(v(-38, -16, -16), v(-30, -12, 16)) > 0,
        "the water runs through the open gate"
    );
}

/// A chunk under part of a lake unloads, the lake is found again while it
/// is gone (it reaches the frontier: a finite body freezes there), and the
/// chunk loads again: its water is taken in again and the lake is one
/// finite body as before, with its water (the chunk stayed listed as taken
/// in, so its water was in no body).
#[test]
fn a_chunk_unloaded_and_loaded_again_keeps_its_water_a_body() {
    let boxes = [
        (v(-40, -12, 4), v(40, 0, 28), AIR),
        (v(-40, -12, 4), v(40, -4, 28), water()),
    ];
    let c = glam::IVec3::new(0, -1, 0);
    let mut t = T::new(&boxes, 2);
    t.tick();
    t.tick();
    let id = t.core.bodies.owner(v(20, -8, 16)).expect("the lake");
    assert_eq!(t.core.bodies.owner(v(-20, -8, 16)), Some(id));
    let before = t.voxels();
    t.evict(c);
    // The lake is found again while the chunk is gone (as any write to
    // it would do; a command would wake it into the columns).
    t.core.bodies.dirty.insert(id);
    t.tick();
    t.tick();
    let frozen = t.core.bodies.owner(v(-20, -8, 16)).expect("the lake");
    assert!(t.core.bodies.get(frozen).is_some_and(|b| !b.is_infinite()));
    t.reload(c, &boxes);
    for _ in 0..4 {
        t.tick();
    }
    assert_eq!(super::flood::count(&t.core.bodies.loose), 0);
    let id = t
        .core
        .bodies
        .owner(v(20, -8, 16))
        .expect("its water is a body's again");
    assert_eq!(t.core.bodies.owner(v(-20, -8, 16)), Some(id));
    assert!(
        t.core.bodies.get(id).is_some_and(|b| !b.is_infinite()),
        "a lake again"
    );
    assert_eq!(t.voxels(), before, "the lake's water as before");
}

/// Fill added to a bed (a puddle hollow) moves its level without a full
/// refresh while the level stays in its layer.
#[test]
fn filling_a_bed_refreshes_it_only_when_its_level_changes_layer() {
    use super::tests::{T, v};
    use crate::water::FILL;
    let f = FILL as i64;
    let mut t = T::new(&[(v(-2, -2, -2), v(2, 0, 2), AIR)]);
    t.tick();
    let id = t.b.bed(v(0, -2, 0));
    t.tick();
    let m0 = t.mass();
    let mut refreshes = 0;
    // 16 voxels a layer: 40 fills of f/2 rise a layer and a quarter.
    for _ in 0..40 {
        assert!(t.b.add_fill(id, f / 2));
        t.ledger.commands -= f / 2;
        t.tick();
        refreshes += t.b.refreshed;
        assert_eq!(t.mass(), m0);
    }
    let b = t.b.get(id).expect("the bed");
    assert_eq!(b.volume(), 20 * f);
    assert_eq!(b.level(), -2 * f + 20 * f / 16);
    assert!(refreshes <= 4, "{refreshes} refreshes for 40 fills");
}
