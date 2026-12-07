//! Bodies at their caps: a sea found with its flood cut at the cap stays
//! one body and asleep, placed water past the cap moves as columns instead
//! of becoming a sea in the air, a full basin fed every tick spills without
//! a refresh, and one joined at a sill to puddles keeps them. The cap is
//! lowered so the small test world can hold seas.

use lithium_core::materials::AIR;

use super::tests::{T, v, water};

const F: i64 = crate::water::FILL as i64;

#[test]
fn a_sea_past_the_cap_stays_one_body_and_asleep() {
    // A 40 x 6 x 40 pool (9,600 voxels) with the cap at 1,000: a sea.
    let mut t = T::new(&[
        (v(-20, -8, -20), v(20, 0, 20), AIR),
        (v(-20, -8, -20), v(20, -2, 20), water()),
    ]);
    t.b.cap = 1000;
    let m0 = t.mass();
    t.tick();
    assert!(t.body_at(v(0, -4, 0)).is_infinite());
    // Its refresh cut the flood at the cap, split off the water past the
    // cut, the part merged back and split again, every round.
    for _ in 0..3 {
        t.tick();
        assert_eq!(t.b.refreshed, 0, "a still sea is not refreshed");
        assert_eq!(t.b.list.len(), 1);
    }
    assert_eq!(
        t.body_at(v(19, -8, 19)).id(),
        t.body_at(v(-20, -3, -20)).id()
    );
    assert_eq!(t.mass(), m0);
}

/// A sea found with more water than a tick takes in is made of its first
/// bricks, and the rest joins it over the next ticks (the mass checked
/// every tick).
#[test]
fn a_sea_found_past_what_a_tick_joins_takes_its_water_over_ticks() {
    let mut t = T::new(&[
        (v(-20, -8, -20), v(20, 0, 20), AIR),
        (v(-20, -8, -20), v(20, -2, 20), water()),
    ]);
    t.b.cap = 5000;
    t.b.join = 4;
    let m0 = t.mass();
    t.tick();
    let sea = t.body_at(v(-20, -8, -20));
    assert!(sea.is_infinite());
    let first = sea.voxels();
    assert!(first < 5000, "its first bricks only: {first}");
    let mut ticks = 1;
    while t.b.list.values().map(|b| b.voxels()).sum::<u64>() < 9600 {
        assert!(ticks < 40, "joined");
        t.tick();
        ticks += 1;
        assert_eq!(t.mass(), m0);
    }
    assert!(ticks > 2, "over ticks");
    assert_eq!(t.b.list.len(), 1);
    assert_eq!(t.mass(), m0);
}

#[test]
fn a_full_basin_fed_every_tick_spills_without_a_refresh() {
    // General case: a basin full to its rim, fed every tick
    // (by the columns, in play), was found again every tick to spill the
    // excess; it spills it at once.
    let mut t = T::new(&[
        (v(-32, -16, -8), v(36, 0, 8), AIR),
        (v(0, -24, -8), v(36, -16, 8), AIR),
        (v(0, -24, -8), v(4, -6, 8), super::tests::stone()),
        (v(-32, -16, -8), v(0, -6, 8), water()),
    ]);
    t.tick();
    let m0 = t.mass();
    for i in 1..=6 {
        t.pour(v(-10, -10, 0), 100 * F);
        t.tick();
        if i > 1 {
            assert_eq!(t.b.refreshed, 0, "tick {i}");
        }
        assert_eq!(t.spilled(), i * 100 * F);
        assert_eq!(t.mass(), m0);
    }
}

#[test]
fn a_body_joined_at_a_sill_keeps_its_parts() {
    // A basin fed every tick, full to its cap layer, whose region there
    // lies over two one-voxel puddles in the shelf beside it (each a
    // contact). Each merge kept one seed, so the next refresh split the
    // other puddle off, which met the sill again: every round, every tick.
    let mut t = T::new(&[
        (v(-16, -8, -4), v(0, -2, 4), water()),
        (v(-16, -2, -4), v(12, 0, 4), AIR),
        (v(2, -3, -1), v(3, -2, 0), water()),
        (v(6, -3, 1), v(7, -2, 2), water()),
    ]);
    t.tick();
    assert_eq!(t.b.list.len(), 3);
    let m0 = t.mass();
    let mut most = 0;
    for i in 0..12 {
        t.pour(v(-8, -5, 0), 40 * F);
        t.tick();
        if i > 1 {
            most = most.max(t.b.refreshed);
        }
        assert_eq!(t.mass(), m0);
    }
    assert!(most <= 4, "{most} refreshes in a tick");
    let main = t.body_at(v(-8, -5, 0)).id();
    assert_eq!(t.body_at(v(2, -3, -1)).id(), main);
    assert_eq!(t.body_at(v(6, -3, 1)).id(), main);
}

#[test]
fn placed_water_past_the_cap_goes_to_the_columns() {
    // A 12 x 12 x 12 block (1,728 voxels) placed in the air with the cap at
    // 1,000 stood there as a sea.
    let mut t = T::new(&[]);
    t.b.cap = 1000;
    t.tick();
    t.edit(v(-6, 20, -6), v(6, 32, 6), water());
    t.tick();
    assert!(t.b.list.is_empty(), "no body for placed water in the air");
    assert_eq!(super::flood::count(&t.b.to_columns), 12 * 12 * 12);
}
