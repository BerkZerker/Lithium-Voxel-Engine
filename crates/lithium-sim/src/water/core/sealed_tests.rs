//! A pool's water is sealed against porous ground, just as the body it
//! snaps into is: digging into a lake's sand bed wakes the lake into
//! columns, and if every span on sand soaked, the lake would feed the
//! soaking shallows indefinitely without resting. Water lying on the
//! ground with no pool soaks away
//! (`tests/water.rs`: `water_poured_on_sand_soaks_into_the_store`).

use super::terrace_tests::ticks_to_rest;
use super::tests::{T, v, water};
use lithium_core::materials::AIR;

fn sand() -> u8 {
    lithium_core::testutil::id("sand")
}

/// The porous table: sand soaks at the default pack's rate.
fn porous(t: &mut T) {
    let mut rates = vec![0u16; 256];
    rates[sand() as usize] = 2;
    t.core.set_porous(&rates);
}

/// A lake 16 voxels deep in a basin with a sand bed and, along -x, a sand
/// shelf one voxel under its surface (the shallows a generated lake's
/// sloping bank has).
fn lake() -> T {
    let mut t = T::new(
        &[
            (v(-64, -24, -48), v(64, 0, 48), AIR),
            (v(-64, -24, -48), v(64, -20, 48), sand()),
            (v(-64, -20, -48), v(64, -4, 48), water()),
            (v(-64, -20, -48), v(-32, -5, 48), sand()),
        ],
        2,
    );
    porous(&mut t);
    t
}

#[test]
fn a_lake_dug_into_through_its_sand_bed_comes_back_to_rest() {
    let mut t = lake();
    for _ in 0..4 {
        t.tick();
    }
    assert!(t.core.is_at_rest(), "the lake starts still");
    // One dig under the water into the bed: the lake wakes, pours into
    // the hole and its level falls a twentieth of a voxel, so the shelf's
    // water stands less than a voxel deep on the sand.
    t.edit(v(8, -28, -4), v(16, -20, 4), AIR);
    let rest = ticks_to_rest(&mut t, 600);
    eprintln!(
        "lake bed dig: rest after {rest:?} ticks; bodies {}, column fill {}, soaked {}",
        t.core.bodies().count(),
        t.core.column_fill(),
        t.soaked
    );
    let rest = rest.expect("the lake comes back to rest");
    assert!(rest < 200, "at rest within 10 s ({rest} ticks)");
    assert_eq!(t.core.column_fill(), 0, "the lake is still water again");
    assert_eq!(t.soaked, 0, "a pool's water does not soak into its bed");
}
