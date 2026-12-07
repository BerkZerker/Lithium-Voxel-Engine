//! Bounded refreshes (`patch.rs`): a dig in a large lake, water snapped
//! back into it, water placed in it, a pocket cut off from it and a level
//! raised a layer re-find only the brick columns that changed (or the
//! layers the level crossed), and give the bodies a full refresh gives; the
//! mass is exact every tick.

use glam::IVec3;
use lithium_core::materials::AIR;

use super::flood::{Cells, insert};
use super::tests::{T, stone, v, water};
use super::{Bodies, PATCH_MIN_BRICKS};
use crate::water::FILL;

const F: i64 = FILL as i64;

/// A 192 x 192 lake, its level half way up its twelfth layer (1,152
/// bricks).
fn lake() -> T {
    let t = lake_with(&[]);
    assert_eq!(t.body_at(v(0, -8, 0)).level(), -4 * F + F / 2);
    t
}

/// The lake with the boxes `extra` set after its water (walls, pockets),
/// half a layer of water added over its eleven layers and refreshed
/// twice.
fn lake_with(extra: &[(IVec3, IVec3, u8)]) -> T {
    let mut boxes = vec![
        (v(-96, -16, -96), v(96, 0, 96), AIR),
        (v(-96, -16, -96), v(96, -4, 96), water()),
    ];
    boxes.extend_from_slice(extra);
    let mut t = T::new(&boxes);
    t.tick();
    let id = t.body_at(v(0, -8, 0)).id();
    assert!(t.b.add_fill(id, 192 * 192 * F / 2));
    t.ledger.commands -= 192 * 192 * F / 2;
    t.tick();
    // Refreshed again, its region takes the layer over the water the
    // last refresh wrote (as any refresh would next).
    t.b.dirty.insert(id);
    t.tick();
    let b = t.body_at(v(0, -8, 0));
    assert!(b.bricks.len() >= PATCH_MIN_BRICKS);
    t
}

/// The lake `fixture` makes, `pre` and a tick, then `event` and two
/// ticks, every body's refresh in full when `full`. The mass is checked.
/// Returns the tracker and the voxels read, patches and refreshes run in
/// the event's tick.
fn run_on(
    fixture: &dyn Fn() -> T,
    full: bool,
    pre: &dyn Fn(&mut T),
    event: &dyn Fn(&mut T),
) -> (T, u64, u32, u32) {
    let mut t = fixture();
    let m0 = t.mass();
    pre(&mut t);
    t.tick();
    assert_eq!(t.mass(), m0, "mass after the setup");
    event(&mut t);
    for b in t.b.list.values_mut() {
        b.full = full;
    }
    t.b.unbounded = full;
    t.tick();
    assert_eq!(t.mass(), m0, "mass after the event");
    let (visited, patched, refreshed) = (t.b.visited, t.b.patched, t.b.refreshed);
    t.tick();
    assert_eq!(t.mass(), m0, "mass a tick later");
    (t, visited, patched, refreshed)
}

/// Every body alike in both trackers: volume, level, voxels, shape,
/// held groups and outlets.
fn same(a: &Bodies, b: &Bodies) {
    assert_eq!(
        a.list.keys().collect::<Vec<_>>(),
        b.list.keys().collect::<Vec<_>>(),
        "the same bodies"
    );
    for (x, y) in a.list.values().zip(b.list.values()) {
        let id = x.id;
        assert_eq!(
            (x.volume, x.level, x.written),
            (y.volume, y.level, y.written),
            "body {id}"
        );
        assert!(x.owned == y.owned, "body {id}'s voxels");
        assert_eq!(x.shape.y_lo, y.shape.y_lo, "body {id}'s floor");
        assert_eq!(x.shape.counts, y.shape.counts, "body {id}'s hypsometry");
        assert_eq!(x.shape.region, y.shape.region, "body {id}'s region");
        assert_eq!(x.shape.cap, y.shape.cap, "body {id}'s cap");
        assert_eq!(x.shape.held, y.shape.held, "body {id}'s held water");
        assert_eq!(x.outlets, y.outlets, "body {id}'s outlets");
        assert_eq!(x.seeds, y.seeds, "body {id}'s seeds");
    }
}

/// Both ways, compared; the bounded run's event tick reads under
/// `1/most` of what the full one reads. Returns the bounded run.
fn bounded_like_full(pre: &dyn Fn(&mut T), event: &dyn Fn(&mut T), most: u64) -> T {
    bounded_like_full_on(&lake, pre, event, most).0
}

/// [`bounded_like_full`] on the lake `fixture` makes; also the full
/// refreshes the bounded run's event tick ran.
fn bounded_like_full_on(
    fixture: &dyn Fn() -> T,
    pre: &dyn Fn(&mut T),
    event: &dyn Fn(&mut T),
    most: u64,
) -> (T, u32) {
    let (full, fv, ..) = run_on(fixture, true, pre, event);
    let (part, pv, patched, refreshed) = run_on(fixture, false, pre, event);
    same(&part.b, &full.b);
    println!("bounded: read {pv} voxels in {patched} patches of {refreshed} refreshes; full: {fv}");
    assert!(patched >= 1, "a bounded refresh ran");
    assert!(
        pv * most < fv,
        "read {pv} voxels, more than 1/{most} of {fv}"
    );
    (part, refreshed - patched)
}

fn nothing(_: &mut T) {}

/// A 16 x 12 x 16 hole dug in the lake to its floor.
fn dig(t: &mut T) {
    t.edit(v(40, -16, 40), v(56, -4, 56), AIR);
}

#[test]
fn a_dig_in_a_large_lake_refreshes_only_its_columns() {
    let t = bounded_like_full(&nothing, &dig, 10);
    assert_eq!(t.b.list.len(), 1);
    assert!(
        t.at(v(48, -8, 48)) == AIR,
        "the hole stays open (its outlets)"
    );
}

#[test]
fn water_snapped_back_into_a_large_lake_joins_it_bounded() {
    // The hole's water comes back as a new body (as a snap gives it):
    // the lake takes it in without re-finding itself.
    let snap = |t: &mut T| {
        let mut cells = Cells::new();
        for z in 40..56 {
            for y in -16..-4 {
                for x in 40..56 {
                    insert(&mut cells, v(x, y, z));
                }
            }
        }
        let writes: super::write::Writes = cells.iter().map(|(k, m)| (*k, (*m, [0; 8]))).collect();
        let mut owned = Cells::new();
        super::write::apply(&mut t.w, water(), &writes, &mut owned, &mut Vec::new());
        let n = super::flood::count(&owned) as i64;
        t.b.adopt(owned, n * F);
        t.ledger.commands -= n * F;
    };
    let t = bounded_like_full(&dig, &snap, 10);
    assert_eq!(t.b.list.len(), 1, "one lake");
    assert_eq!(t.at(v(48, -8, 48)), water());
}

#[test]
fn water_placed_in_a_large_lake_joins_it_bounded() {
    // The hole filled again by a command: loose water beside the lake.
    let fill = |t: &mut T| t.edit(v(40, -16, 40), v(56, -4, 56), water());
    let t = bounded_like_full(&dig, &fill, 10);
    assert_eq!(t.b.list.len(), 1, "one lake");
}

#[test]
fn a_pocket_cut_from_a_large_lake_splits_off_bounded() {
    // A moat to the floor around a 16 x 16 part of the lake cuts it off:
    // a body of its own, found inside the window.
    let ring = |t: &mut T| {
        let s = stone();
        t.edit(v(0, -16, 0), v(24, -3, 4), s);
        t.edit(v(0, -16, 20), v(24, -3, 24), s);
        t.edit(v(0, -16, 4), v(4, -3, 20), s);
        t.edit(v(20, -16, 4), v(24, -3, 20), s);
    };
    // The pocket's own refresh reads the air over the lake (its region's
    // top layer): a third of the full refresh's reads.
    let t = bounded_like_full(&nothing, &ring, 2);
    assert_eq!(t.b.list.len(), 2, "the lake and the pocket");
    let pocket = t.body_at(v(10, -8, 10));
    // 12 full layers and the partial thirteenth, written whole.
    assert_eq!(pocket.voxels(), 16 * 16 * 13);
}

#[test]
fn a_large_lake_raised_a_layer_writes_only_that_layer() {
    // A layer of water added to the lake's volume.
    let raise = |t: &mut T| {
        let id = t.body_at(v(0, -8, 0)).id();
        assert!(t.b.add_fill(id, 192 * 192 * F));
        t.ledger.commands -= 192 * 192 * F;
    };
    let t = bounded_like_full(&nothing, &raise, 1);
    let lake = t.body_at(v(0, -8, 0));
    assert_eq!(lake.surface_y(), -2);
    assert_eq!(t.at(v(0, -3, 0)), water());
}

/// The lake's volume less `layers` of its 192 x 192 voxels (taken as a
/// sink is).
fn lower(t: &mut T, layers: i64) {
    let id = t.body_at(v(0, -8, 0)).id();
    assert!(t.b.add_fill(id, -192 * 192 * F * layers));
    t.ledger.commands += 192 * 192 * F * layers;
}

#[test]
fn a_large_lake_lowered_a_layer_is_not_found_again_whole() {
    // The patch that clears its old top layer knows what the full refresh
    // would find, so none runs.
    let (t, full) = bounded_like_full_on(&lake, &nothing, &|t| lower(t, 1), 4);
    assert_eq!(full, 0, "no full refresh");
    let lake = t.body_at(v(0, -8, 0));
    assert_eq!(lake.level(), -5 * F + F / 2);
    assert_eq!(t.at(v(0, -4, 0)), AIR);
    assert_eq!(t.at(v(0, -5, 0)), water());
}

/// The lake with a wall across it under its top two layers.
fn walled() -> T {
    lake_with(&[(v(40, -16, -96), v(44, -5, 96), stone())])
}

#[test]
fn a_lake_lowered_over_a_sunken_wall_stays_one_body() {
    // Joined over the wall by its new top layer: bounded.
    let (t, full) = bounded_like_full_on(&walled, &nothing, &|t| lower(t, 1), 4);
    assert_eq!(full, 0, "no full refresh");
    assert_eq!(t.b.list.len(), 1);
}

#[test]
fn a_lake_lowered_under_a_sunken_wall_splits_as_the_full_refresh() {
    // Its top under the wall's: two basins, found by the full refresh.
    let (t, full) = bounded_like_full_on(&walled, &nothing, &|t| lower(t, 3), 1);
    assert!(full >= 1, "the full refresh splits it");
    assert_eq!(t.b.list.len(), 2, "two basins");
}

#[test]
fn a_lake_lowered_beside_a_side_pocket_fills_it_as_the_full_refresh() {
    // An air pocket at layer -5 beside the lake, floored and roofed by
    // stone: the level, once inside that layer, takes it in (the
    // partial layer's side air): the full refresh decides.
    let pocket = || {
        let t = lake_with(&[
            (v(10, -6, 10), v(14, -3, 14), stone()),
            (v(11, -5, 11), v(14, -4, 13), AIR),
        ]);
        assert_eq!(t.at(v(12, -5, 12)), AIR, "the pocket is dry");
        t
    };
    let (t, full) = bounded_like_full_on(&pocket, &nothing, &|t| lower(t, 1), 1);
    assert!(full >= 1, "the full refresh decides");
    assert_eq!(t.at(v(12, -5, 12)), water(), "the pocket filled");
}

/// Closed-hole guard: a hole whose open bottom is in the bed and which widens
/// up through the lake's floor layer (a dug sphere's lower half) is air
/// over the lake's water at its rim, under the lake's level, so the
/// refresh finds a spill there. Before the guard the lake spilled
/// everything over the rim, 423,396 voxels, into a hole of 80. Now a
/// spill into a closed hole takes what the hole holds, once a tick (the
/// core fills it between ticks; nothing does here), and the lake keeps
/// the rest and stands as it stood.
#[test]
fn a_spill_into_a_closed_hole_takes_no_more_than_the_hole_holds() {
    let mut t = lake();
    let m0 = t.mass();
    // 4 x 5 x 4 open voxels under the rim at y -15, then wider rings.
    t.edit(v(46, -20, 46), v(50, -15, 50), AIR);
    for (i, y) in (-15..-10).enumerate() {
        let r = 3 + i as i32;
        t.edit(v(48 - r, y, 48 - r), v(48 + r, y + 1, 48 + r), AIR);
    }
    let hole = 4 * 5 * 4 * F;
    let mut before = 0;
    for tick in 0..4 {
        t.tick();
        let spilled = t.spilled() - before;
        before = t.spilled();
        assert!(
            spilled <= hole,
            "tick {tick}: spilled {spilled} into a hole of {hole}"
        );
        assert_eq!(t.mass(), m0, "mass at tick {tick}");
    }
    assert!(before > 0, "the hole is offered its water");
    assert_eq!(
        t.at(v(0, -5, 0)),
        water(),
        "the lake still stands over the rim"
    );
}
