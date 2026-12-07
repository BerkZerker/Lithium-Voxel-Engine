//! A brim-full lake (its level a hair under a layer's boundary) raised by
//! under a voxel and lowered again: the layer the rise wets is taken back
//! whole with the level, the lake stays one body and rests. The freezing
//! rule's side (the redraw disturbs nothing) is `tests/reactions.rs`.

use super::tests::{F, T, v, water};
use lithium_core::materials::AIR;

/// A lake 12 m wide and 1.5 m deep, surface at `y = -8`, half a metre
/// under its banks.
fn lake() -> T {
    T::new(
        &[
            (v(-96, -32, -96), v(96, 0, 96), AIR),
            (v(-96, -32, -96), v(96, -8, 96), water()),
        ],
        2,
    )
}

#[test]
fn a_brim_full_lake_raised_and_lowered_stays_one_body() {
    let mut t = lake();
    for _ in 0..10 {
        t.tick();
    }
    let id = t.core.body_at(v(0, -20, 0)).expect("the lake").id();
    let voxels = t.core.body(id).expect("the lake").voxels();
    // Brim full: a voxel's fill evaporates, the level a hair under -8.
    t.tick_after(|_, core| {
        assert!(core.add_fill(id, -F));
        core.ledger_mut().commands += F;
    });
    t.tick();
    assert!(t.core.body(id).expect("the lake").level() < -8 * F);
    // A pour raising it by 0.07 voxel (joined): the next layer is written
    // whole.
    t.edit(v(-8, -8, -8), v(8, 2, 8), water());
    t.tick();
    let lake = t.core.body(id).expect("the lake");
    assert!(lake.level() > -8 * F && lake.level() < -8 * F + F / 10);
    assert_eq!(lake.voxels(), voxels + 192 * 192);
    // Evaporation lowers it under -8 again: the layer goes back whole.
    for i in 0..40 {
        let take = if i < 30 { 100 * F } else { 0 };
        t.tick_after(|_, core| {
            if take > 0 && core.add_fill(id, -take) {
                core.ledger_mut().commands += take;
            }
        });
    }
    let lake = t.core.body(id).expect("the lake");
    assert!(lake.level() < -8 * F);
    assert_eq!(lake.voxels(), voxels, "no remnant of the layer");
    assert_eq!(t.wet_in(v(-96, -8, -96), v(96, 0, 96)), 0);
    assert_eq!(t.core.stats().bodies, 1, "one body");
    assert!(t.core.is_at_rest());
}
