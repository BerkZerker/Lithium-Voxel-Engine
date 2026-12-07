//! Still water per chunk (`still.rs`): a body's water that leaves the world
//! keeps its still volume with its chunks and comes back exactly, a load
//! into an emptied world finds every lake once, bodies with no water in the
//! world leave the list, a sea lets go of what leaves a bounded number of
//! bricks a tick, and none of it depends on the threads. The harness checks
//! the mass every tick with the chunks away counted as the world's water.

use glam::IVec3;
use lithium_core::materials::AIR;

use crate::water::core::WaterCore;
use crate::water::core::tests::{F, T, stone, v, water};

/// A lake 80 x 24 voxels, 8 deep, over chunks x = -1 and 0.
fn two_chunk_lake() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-40, -12, 4), v(40, 0, 28), AIR),
        (v(-40, -12, 4), v(40, -4, 28), water()),
    ]
}

/// Drain `n` voxels' worth of fill out of the body at `p` (booked as a
/// command's), so its level stands inside a layer.
fn drain(t: &mut T, p: IVec3, n: i64) -> u32 {
    let id = t.core.bodies.owner(p).expect("a body");
    t.tick_after(|_, core| {
        assert!(core.bodies.add_fill(id, -n * F));
        core.ledger_mut().commands += n * F;
    });
    t.tick();
    id
}

/// Half a lake whose level stands inside a layer unloads while the lake is
/// refreshed and loads again: the lake holds the same volume at the same
/// level, nothing went to the sea, and the mass held every tick (it was
/// made: the top layer came back a full voxel each).
#[test]
fn a_lake_half_unloaded_and_loaded_again_keeps_its_volume_exactly() {
    let boxes = two_chunk_lake();
    let c = IVec3::new(0, -1, 0);
    let mut t = T::new(&boxes, 2);
    t.tick();
    t.tick();
    let id = drain(&mut t, v(20, -8, 16), 10);
    let b = t.core.bodies.get(id).expect("the lake");
    let (v0, l0) = (b.volume(), b.level());
    assert_ne!(l0.rem_euclid(F), 0, "the level stands inside a layer");
    t.evict(c);
    t.core.bodies.dirty.insert(id);
    t.tick();
    t.tick();
    assert!(
        !t.core.bodies.still.is_empty(),
        "the unloaded half keeps its pieces"
    );
    t.reload(c, &boxes);
    for _ in 0..6 {
        t.tick();
    }
    let id = t.core.bodies.owner(v(20, -8, 16)).expect("the lake");
    assert_eq!(t.core.bodies.owner(v(-20, -8, 16)), Some(id), "one lake");
    let b = t.core.bodies.get(id).expect("the lake");
    assert_eq!((b.volume(), b.level()), (v0, l0));
    assert!(t.core.bodies.still.is_empty(), "every piece claimed");
    assert_eq!(t.core.ledger().sea, 0, "no lake water booked to the sea");
}

/// A lake 240 voxels long over four chunks, a pit beyond a stone wall at
/// its low-x end.
fn long_lake() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-128, -40, 4), v(-122, 0, 28), AIR),
        (v(-120, -12, 4), v(120, 0, 28), AIR),
        (v(-120, -12, 4), v(120, -4, 28), water()),
    ]
}

/// The long lake's wall dug open at its low-x end, its far end (chunk x
/// = 1) unloaded while it drains and loaded again; the mass held every
/// tick. Returns the core's digest, the world's state hash and the
/// ledger.
fn drain_through_an_unload(threads: usize) -> (u64, u64, i64) {
    let boxes = long_lake();
    let far = IVec3::new(1, -1, 0);
    let mut t = T::new(&boxes, threads);
    t.tick();
    t.tick();
    t.edit(v(-122, -12, 4), v(-120, -4, 28), AIR);
    for _ in 0..40 {
        t.tick();
    }
    t.evict(far);
    let lake = t.core.bodies.owner(v(-60, -12, 16));
    if let Some(id) = lake {
        t.core.bodies.dirty.insert(id);
    }
    for _ in 0..80 {
        t.tick();
    }
    assert_eq!(t.core.ledger().sea, 0, "no lake water booked to the sea");
    t.reload(far, &boxes);
    for _ in 0..400 {
        t.tick();
    }
    assert!(
        t.core.bodies.still.is_empty(),
        "the far end's pieces were claimed"
    );
    assert_eq!(t.core.ledger().sea, 0);
    (t.core.digest(), t.w.state_hash(), t.core.ledger().total())
}

/// A body over several chunks drained at one end while its far end is
/// unloaded: its far water waits there and joins it again exactly, and
/// the result is the same on 1 and 4 threads.
#[test]
fn a_long_lake_drained_at_one_end_through_an_unload_is_exact_and_thread_free() {
    let one = drain_through_an_unload(1);
    assert_eq!(one, drain_through_an_unload(4));
}

/// A pond in one chunk (x = -2) whose level stands inside a layer.
fn pond() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-120, -12, 4), v(-80, 0, 28), AIR),
        (v(-120, -12, 4), v(-80, -4, 28), water()),
    ]
}

/// A body whose water all left the world leaves the list as pieces, and
/// comes back exactly when the window returns.
#[test]
fn a_body_out_of_the_world_dissolves_and_comes_back_exactly() {
    let boxes = pond();
    let mut t = T::new(&boxes, 2);
    t.tick();
    t.tick();
    let id = drain(&mut t, v(-100, -8, 16), 3);
    let b = t.core.bodies.get(id).expect("the pond");
    let (v0, l0) = (b.volume(), b.level());
    t.shift(IVec3::X, &boxes);
    t.tick();
    assert!(t.core.bodies.get(id).is_none(), "the pond left the list");
    assert!(t.core.bodies.index.is_empty(), "and the index");
    assert!(
        !t.core.bodies.still.is_empty(),
        "its water keeps its pieces"
    );
    t.shift(IVec3::NEG_X, &boxes);
    for _ in 0..4 {
        t.tick();
    }
    let b = t.core.body_at(v(-100, -8, 16)).expect("the pond again");
    assert_eq!((b.volume(), b.level()), (v0, l0));
    assert!(t.core.bodies.still.is_empty());
}

/// A sea over the whole window (the cap lowered): the window moves two
/// chunks along x, the sea lets go of the bricks that left at most the
/// tick's budget a tick and ends owning only water in the world, then the
/// window moves back and the water that returns joins it; the mass held
/// every tick.
#[test]
fn a_sea_lets_go_of_what_leaves_the_world_a_bounded_amount_a_tick() {
    let boxes = vec![
        (v(-128, -12, -128), v(128, 0, 128), AIR),
        (v(-128, -12, -128), v(128, -4, 128), water()),
    ];
    let mut t = T::new(&boxes, 2);
    t.core.bodies.cap = 10_000;
    t.core.bodies.leave = 64;
    t.tick();
    t.tick();
    let sea = |t: &T| {
        let b = t
            .core
            .bodies
            .list
            .values()
            .find(|b| b.is_infinite())
            .expect("a sea");
        (b.id(), b.owned.len())
    };
    let (id, all) = sea(&t);
    t.shift(IVec3::new(2, 0, 0), &boxes);
    let mut ticks = 0;
    loop {
        let before = sea(&t).1;
        t.tick();
        ticks += 1;
        let (now_id, now) = sea(&t);
        assert_eq!(now_id, id, "the same sea");
        assert!(
            before - now <= 64,
            "{} bricks let go in a tick",
            before - now
        );
        if now == all / 2 {
            break;
        }
        assert!(ticks < 100, "the sea let go of what left");
    }
    assert!(ticks >= 16, "1,024 bricks at 64 a tick: {ticks} ticks");
    let lo = t.w.levels[0].origin * 8;
    let b = t.core.bodies.get(id).expect("the sea");
    assert!(
        b.owned.keys().all(|k| k.2 >= lo.x),
        "only water in the world"
    );
    assert!(t.core.bodies.index.keys().all(|k| k.2 >= lo.x));
    t.shift(IVec3::new(-2, 0, 0), &boxes);
    for _ in 0..20 {
        t.tick();
    }
    // The water back is sea again, the one sea (a flood past the lowered
    // cap before it met the sea stayed a sea of its own, at the same
    // level).
    let seas: Vec<_> = t.core.bodies.list.values().collect();
    assert!(seas.iter().all(|b| b.is_infinite()), "no lake made of sea");
    assert_eq!(seas.len(), 1, "one sea");
    assert_eq!(seas[0].id(), id, "the sea that left");
    assert_eq!(seas[0].owned.len(), all, "all the water back is sea's");
}

/// A sea refreshed beside a sea of its level, together past the cap, joins
/// it as discovery's water joins a sea (`Bodies::merge_seas`): one sea, the
/// lower id, owning both's water, its index and brick list a whole index's
/// (`merge_bricks` checks).
#[test]
fn a_sea_refreshed_beside_a_sea_of_its_level_joins_it() {
    use super::Body;
    use super::flood::{Cells, count, lowest};
    let boxes = vec![
        (v(-128, -12, -128), v(128, 0, 128), AIR),
        (v(-128, -12, -128), v(128, -4, 128), water()),
    ];
    let mut t = T::new(&boxes, 2);
    t.core.bodies.cap = 10_000;
    t.tick();
    t.tick();
    let bodies = &mut t.core.bodies;
    let id = *bodies
        .list
        .iter()
        .find(|(_, b)| b.is_infinite())
        .expect("a sea")
        .0;
    let mut a = bodies.list.remove(&id).expect("the sea");
    bodies.unindex_body(&a);
    let all = a.owned.clone();
    let (left, right): (Cells, Cells) = all.iter().partition(|(k, _)| k.2 < 0);
    let mut b = Body::new(bodies.take_id(), vec![lowest(&right).expect("water")], 0);
    b.infinite = true;
    b.level = a.level;
    b.written = count(&right);
    b.owned = right;
    a.written = count(&left);
    a.owned = left;
    a.seeds = vec![lowest(&a.owned).expect("water")];
    let (ia, ib) = (a.id, b.id);
    bodies.index_body(&mut a);
    bodies.index_body(&mut b);
    bodies.list.insert(ia, a);
    bodies.list.insert(ib, b);
    bodies.dirty.insert(ib);
    t.tick();
    let seas: Vec<_> = t.core.bodies.list.values().collect();
    assert_eq!(seas.len(), 1, "one sea");
    assert!(seas[0].is_infinite());
    assert_eq!(seas[0].id(), ia, "the lower id keeps");
    assert_eq!(seas[0].owned, all, "both's water");
    assert_eq!(seas[0].bricks, all.keys().copied().collect::<Vec<_>>());
}

/// A load as the app runs it (the world emptied, the water restored, the
/// chunks streamed in after) finds the lake once with its volume (it was
/// kept as a body with no water and found again beside it: its water
/// counted twice).
#[test]
fn a_load_into_an_emptied_world_finds_each_lake_once() {
    let boxes = two_chunk_lake();
    let chunks = [IVec3::new(-1, -1, 0), IVec3::new(0, -1, 0)];
    let mut t = T::new(&boxes, 2);
    t.tick();
    t.tick();
    let id = drain(&mut t, v(20, -8, 16), 7);
    let b = t.core.bodies.get(id).expect("the lake");
    let (v0, l0) = (b.volume(), b.level());
    let mut changed = Vec::new();
    t.core.settle(&mut t.w, &mut changed);
    let mut r = lithium_core::WaterRecord::default();
    t.core.record(&mut r);
    assert!(!r.still.is_empty(), "the lake's volume is saved as pieces");
    let ledger = *t.core.ledger();
    for c in chunks {
        t.evict(c);
    }
    t.core = WaterCore::new(water());
    *t.core.ledger_mut() = ledger;
    t.core.restore(&mut t.w, &r);
    assert!(
        t.core.bodies.list.is_empty(),
        "a body that found no water goes"
    );
    for c in chunks {
        t.reload(c, &boxes);
    }
    for _ in 0..6 {
        t.tick();
    }
    assert_eq!(t.core.bodies.list.len(), 1, "one lake");
    let b = t.core.body_at(v(20, -8, 16)).expect("the lake");
    assert_eq!((b.volume(), b.level()), (v0, l0));
}

/// A save and load into a full world keeps every body's id, volume and
/// level (the volume now saved as pieces), so the digest is the saved
/// one, with pieces of an unloaded chunk in the record too.
#[test]
fn a_save_keeps_volumes_as_pieces_and_a_load_finds_them_again() {
    let mut boxes = two_chunk_lake();
    boxes.push((v(-120, -12, 4), v(-80, 0, 28), AIR));
    boxes.push((v(-120, -12, 4), v(-80, -4, 28), water()));
    boxes.push((v(-80, -12, 4), v(-78, 0, 28), stone()));
    let mut t = T::new(&boxes, 2);
    t.tick();
    t.tick();
    drain(&mut t, v(20, -8, 16), 5);
    drain(&mut t, v(-100, -8, 16), 2);
    t.evict(IVec3::new(0, -1, 0));
    let lake = t.core.bodies.owner(v(-20, -8, 16)).expect("the lake");
    t.core.bodies.dirty.insert(lake);
    t.tick();
    t.save(false);
    let before = t.core.digest();
    t.save(true);
    assert_eq!(t.core.digest(), before, "the load finds the saved bodies");
    t.reload(IVec3::new(0, -1, 0), &boxes);
    for _ in 0..6 {
        t.tick();
    }
    assert!(t.core.bodies.still.is_empty());
}

/// A lake's end leaves the world and comes back into the window's outer
/// ring of chunks (loaded, but not the bodies' to take in) while the lake
/// is refreshed: the mass holds every tick and the lake keeps its volume
/// (its refresh read the ring as loaded and took the end's water in without
/// its pieces or a voxel's fill, so the level fell and water went).
#[test]
fn a_lake_end_back_in_the_outer_ring_is_not_taken_without_its_volume() {
    // In chunk row y = 0 (the window is 3 chunks tall: the bodies run in
    // its middle row).
    let boxes = vec![
        (v(-192, 0, -128), v(192, 24, 128), stone()),
        (v(-60, 8, 4), v(120, 24, 28), AIR),
        (v(-60, 8, 4), v(120, 16, 28), water()),
    ];
    let mut t = T::streamed(glam::UVec3::new(5, 3, 5), &boxes, 2);
    for _ in 0..4 {
        t.tick();
    }
    let id = drain(&mut t, v(20, 10, 16), 7);
    let b = t.core.bodies.get(id).expect("the lake");
    let (v0, l0) = (b.volume(), b.level());
    // The low-x end into the ring, out of the world, back into the ring.
    for d in [1, 1, -1] {
        t.shift(IVec3::new(d, 0, 0), &boxes);
        t.core.bodies.dirty.insert(id);
        for _ in 0..4 {
            t.tick();
        }
    }
    assert!(
        !crate::state::in_window(&t.w, IVec3::new(-1, 0, 0)),
        "the end's chunk is the outer ring"
    );
    assert!(
        t.core.bodies.owner(v(-30, 10, 16)).is_none(),
        "the ring's water is no body's"
    );
    // Back in reach: the lake as it was.
    t.shift(IVec3::NEG_X, &boxes);
    t.core.bodies.dirty.insert(id);
    for _ in 0..6 {
        t.tick();
    }
    let b = t.core.bodies.get(id).expect("the lake");
    assert_eq!((b.volume(), b.level()), (v0, l0));
}
