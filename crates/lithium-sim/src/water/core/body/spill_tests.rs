//! Where a body's cap layer spills: at the first spill its layer flood
//! reaches from the water, not at the lowest spill voxel in key order of
//! all the flood covers.

use lithium_core::materials::AIR;

use super::Cap;
use super::tests::{T, v, water};

/// A pit (x 0..8, z 0..8) full to layer -3, and at layer -2 a trench from
/// its side along z 4 to a drop at x 40..44 (z 0..8, 14 deep); the
/// trench's floor has a hole at x 10, two voxels from the pit.
fn trench() -> T {
    let mut t = T::new(&[
        (v(0, -8, 0), v(8, 0, 8), AIR),
        (v(0, -8, 0), v(8, -2, 8), water()),
        (v(8, -2, 4), v(40, -1, 5), AIR),
        (v(10, -6, 4), v(11, -2, 5), AIR),
        (v(40, -16, 0), v(44, -1, 8), AIR),
    ]);
    t.tick();
    t
}

#[test]
fn a_cap_layer_spills_where_its_flood_first_reaches_a_drop() {
    let t = trench();
    let b = t.body_at(v(4, -6, 4));
    // The old rule took the far drop's (40, -2, 0), lowest in (y, z, x).
    assert_eq!(b.cap(), Some(Cap::Spill { at: v(10, -2, 4) }));
}

#[test]
fn the_spill_point_is_the_same_on_every_refresh() {
    let mut t = trench();
    let id = t.body_at(v(4, -6, 4)).id();
    let first = t.b.get(id).and_then(|b| b.cap());
    t.b.dirty.insert(id);
    t.tick();
    assert_eq!(t.b.get(id).and_then(|b| b.cap()), first);
}
