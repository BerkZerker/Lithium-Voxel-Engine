//! A dig beside a sea fills from it: a sea's level is fixed and its volume
//! endless, so the pit beyond an opened gate fills to the sea's level from
//! it, booked to the ledger's `sea`, then rests as part of the sea and
//! costs nothing; the same at any thread count and through a save and a
//! load.

use glam::IVec3;
use lithium_core::materials::AIR;

use super::tests::{T, stone, v, water};

const F: i64 = crate::water::FILL as i64;

/// A sea (its water reaches the edge of the loaded world at x = -128,
/// the frontier) 12 voxels deep behind a stone gate, a dry pit beyond.
fn scene() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-128, -16, -16), v(64, 0, 16), AIR),
        (v(-128, -16, -16), v(-40, -4, 16), water()),
        (v(-40, -16, -16), v(-38, 0, 16), stone()),
    ]
}

fn open_gate(t: &mut T) {
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
}

/// Water voxels (still) in `lo..hi`.
fn still_in(t: &T, lo: IVec3, hi: IVec3) -> u32 {
    let mut n = 0;
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                n += (t.w.get_voxel(0, v(x, y, z)) == water()) as u32;
            }
        }
    }
    n
}

/// Run until the core rests (at most `max` ticks); the ticks it took.
fn until_still(t: &mut T, max: u32) -> u32 {
    for i in 0..max {
        t.tick();
        if t.core.is_at_rest() && t.core.column_fill() == 0 {
            return i + 1;
        }
    }
    panic!("not at rest within {max} ticks");
}

/// The pit is full to the sea's level from the sea, all of it one sea
/// again, and the next ticks do no work.
fn check_filled(t: &mut T) {
    let pit = 104 * 12 * 32;
    assert_eq!(
        still_in(t, v(-40, -16, -16), v(64, -4, 16)),
        pit,
        "the pit is full to the sea's level"
    );
    assert_eq!(
        still_in(t, v(-40, -4, -16), v(64, 0, 16)),
        0,
        "and no higher"
    );
    assert!(
        t.core.ledger().sea <= -(pit as i64) * F,
        "the sea gave it: {:?}",
        t.core.ledger()
    );
    let seas: Vec<_> = t.core.bodies().filter(|b| b.is_infinite()).collect();
    assert_eq!(seas.len(), 1);
    assert!(seas[0].owns(v(60, -10, 0)), "the pit's water is the sea's");
    t.tick();
    for i in 0..50 {
        t.tick();
        let s = t.core.stats();
        assert_eq!(
            (s.refreshed, s.columns.woken, s.awake_tiles, s.streams),
            (0, 0, 0, 0),
            "work {i} ticks after rest"
        );
    }
}

#[test]
fn a_dig_beside_a_sea_fills_from_it() {
    let mut t = T::new(&scene(), 2);
    t.tick();
    assert!(t.core.bodies().any(|b| b.is_infinite()), "a sea");
    open_gate(&mut t);
    t.tick();
    assert!(t.core.stats().columns.woken > 0, "the dig woke the sea");
    let ticks = until_still(&mut t, 4000);
    println!("rest after {ticks} ticks, ledger {:?}", t.core.ledger());
    check_filled(&mut t);
}

#[test]
fn a_dig_beside_a_sea_before_the_first_tick_fills_from_it() {
    // The opening was there when the sea was found.
    let mut t = T::new(&scene(), 2);
    open_gate(&mut t);
    t.tick();
    assert!(t.core.bodies().any(|b| b.is_infinite()), "a sea");
    until_still(&mut t, 4000);
    check_filled(&mut t);
}

/// The digest after every tick of `n` ticks on `threads` threads, the
/// gate opened at tick 1; with `save`, a save at that tick, with `load`
/// through a record into a fresh core.
fn run(threads: usize, n: u32, save: Option<u32>, load: bool) -> Vec<u64> {
    let mut t = T::new(&scene(), threads);
    let mut out = Vec::new();
    for i in 0..n {
        if i == 1 {
            open_gate(&mut t);
        }
        if save == Some(i) {
            t.save(load);
        }
        t.tick();
        out.push(t.core.digest() ^ t.w.state_hash() ^ t.core.ledger().sea as u64);
    }
    out
}

#[test]
fn a_sea_feeding_a_dig_does_not_depend_on_threads() {
    let base = run(1, 160, None, false);
    for threads in [2, 4, 8] {
        assert_eq!(run(threads, 160, None, false), base, "{threads} threads");
    }
}

#[test]
fn a_sea_feeding_a_dig_saves_and_loads_alike() {
    let on = run(2, 160, Some(30), false);
    assert_eq!(run(2, 160, Some(30), true), on, "a save and a load");
}
