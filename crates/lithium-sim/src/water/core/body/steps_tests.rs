//! A large body's first refresh in steps: it takes a tick a step, ends with
//! the water and the body a one-tick refresh finds, starts again when its
//! water changes under it, and a save runs it whole. The mass is exact
//! every tick.

use glam::IVec3;
use lithium_core::materials::AIR;

use super::tests::{T, v, water};

/// A 64 x 64 pit 12 deep, water to 4 below the ground, with a 16 x 3 x 16
/// pocket of air under the water: its first refresh fills the pocket and
/// lowers the level (64 bricks of water).
fn lake() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-32, -12, -32), v(32, 0, 32), AIR),
        (v(-32, -12, -32), v(32, -4, 32), water()),
        (v(-8, -10, -8), v(8, -7, 8), AIR),
    ]
}

/// The lake's tracker, its first refresh in steps from `step_min` bricks.
fn tracker(step_min: usize) -> T {
    let mut t = T::new(&lake());
    t.b.step_min = step_min;
    t
}

/// The voxels of the pits, their air and their water, as one list.
fn pit(t: &T) -> Vec<u8> {
    let mut out = Vec::new();
    for z in -32..32 {
        for y in -12..0 {
            for x in -32..112 {
                out.push(t.at(v(x, y, z)));
            }
        }
    }
    out
}

/// What a body is: its volume, level, voxels, cap, outlets and layers.
fn body(t: &T, p: IVec3) -> (i64, i64, u64, Option<super::Cap>, u32, Vec<u64>, i32) {
    let b = t.body_at(p);
    (
        b.volume(),
        b.level(),
        b.voxels(),
        b.cap(),
        b.outlet_count(),
        b.hypsometry().to_vec(),
        b.region_floor(),
    )
}

#[test]
fn a_large_first_refresh_takes_a_tick_a_step_and_ends_as_one_tick_does() {
    let mut whole = tracker(usize::MAX);
    let mut t = tracker(8);
    let m0 = t.mass();
    whole.tick();
    t.tick();
    let p = v(-20, -10, -20);
    assert!(whole.body_at(p).cap().is_some(), "one tick shapes it");
    assert!(
        t.body_at(p).cap().is_none(),
        "its steps take more than a tick"
    );
    assert_eq!(t.mass(), m0, "mass after the first step");
    let mut ticks = 1;
    while t.b.steps.is_some() {
        t.tick();
        whole.tick();
        ticks += 1;
        assert_eq!(t.mass(), m0, "mass at tick {ticks}");
        assert!(ticks < 8, "the steps end");
    }
    assert_eq!(ticks, 4, "four steps, a tick each");
    assert!(t.body_at(p).cap().is_some(), "shaped");
    assert_eq!(
        body(&t, p),
        body(&whole, p),
        "the body a one-tick refresh finds"
    );
    assert_eq!(pit(&t), pit(&whole), "the water a one-tick refresh writes");
    // Asleep after, as the one-tick lake is.
    t.tick();
    assert_eq!(t.b.refreshed, 0, "no refresh once done");
}

#[test]
fn a_write_in_its_water_between_steps_starts_them_again() {
    let mut whole = tracker(usize::MAX);
    let mut t = tracker(8);
    let m0 = t.mass();
    whole.tick();
    t.tick();
    // A command sets a block of stone in the water between the steps (and
    // the same at the same tick in the one-tick world): the water it
    // displaced stays the lake's, whose level rises.
    for w in [&mut whole, &mut t] {
        w.edit(v(20, -12, 20), v(24, -8, 24), super::tests::stone());
    }
    t.tick();
    whole.tick();
    assert_eq!(t.b.cost.step_restarts, 1, "the found water changed: again");
    assert!(t.b.steps.is_some(), "its first step again");
    for _ in 0..4 {
        t.tick();
        whole.tick();
        assert_eq!(t.mass(), m0);
    }
    assert!(t.b.steps.is_none(), "done");
    let p = v(-20, -10, -20);
    assert_eq!(
        body(&t, p),
        body(&whole, p),
        "the body a one-tick refresh finds"
    );
    assert_eq!(pit(&t), pit(&whole), "the water a one-tick refresh writes");
}

#[test]
fn a_save_between_steps_runs_the_refresh_whole() {
    let mut whole = tracker(usize::MAX);
    let mut t = tracker(8);
    let m0 = t.mass();
    whole.tick();
    t.tick();
    t.tick();
    t.tick();
    assert!(
        t.b.steps
            .as_ref()
            .is_some_and(|s| matches!(s.done, super::steps::Done::Shaped { .. })),
        "shaped, not written"
    );
    // A save's settle (`WaterCore::settle`) finds everything.
    t.b.refresh_patched();
    let mut changed = Vec::new();
    let mut ledger = std::mem::take(&mut t.ledger);
    t.b.settle(&mut t.w, water(), &mut ledger, &mut changed, None);
    t.ledger = ledger;
    assert!(t.b.steps.is_none() && t.b.step_wait.is_empty());
    assert_eq!(t.mass(), m0);
    let p = v(-20, -10, -20);
    assert_eq!(
        body(&t, p),
        body(&whole, p),
        "the body a one-tick refresh finds"
    );
    assert_eq!(pit(&t), pit(&whole), "the water a one-tick refresh writes");
}

/// Two large lakes found in one tick: the second waits for the first's
/// steps, then takes its own; both end as one tick finds them.
#[test]
fn large_first_refreshes_step_one_body_at_a_time() {
    let two = |step_min: usize| {
        let mut boxes = lake();
        boxes.extend([
            (v(48, -12, -32), v(112, 0, 32), AIR),
            (v(48, -12, -32), v(112, -6, 32), water()),
        ]);
        let mut t = T::new(&boxes);
        t.b.step_min = step_min;
        t
    };
    let mut whole = two(usize::MAX);
    let mut t = two(8);
    let m0 = t.mass();
    whole.tick();
    let mut ticks = 0;
    loop {
        t.tick();
        ticks += 1;
        assert_eq!(t.mass(), m0);
        if t.b.steps.is_none() && t.b.step_wait.is_empty() {
            break;
        }
        assert!(ticks < 12, "the steps end");
    }
    assert_eq!(ticks, 8, "four steps each, one body at a time");
    for p in [v(-20, -10, -20), v(60, -10, 0)] {
        assert_eq!(body(&t, p), body(&whole, p), "the lake at {p}");
    }
    assert_eq!(pit(&t), pit(&whole));
}

/// A sea found at the frontier (a chunk under it not loaded) is found
/// again as a lake once the chunk loads: that refresh, the sea's first as
/// a lake, runs in steps and ends as one tick does.
#[test]
fn a_sea_found_again_as_a_lake_in_steps_ends_as_one_tick_does() {
    use crate::water::core::tests::T as Core;
    let boxes = [
        (v(-40, -12, 4), v(40, 0, 28), AIR),
        (v(-40, -12, 4), v(40, -4, 28), water()),
    ];
    let c = IVec3::new(0, -1, 0);
    let run = |step_min: usize| {
        let mut t = Core::new(&boxes, 2);
        t.core.bodies.step_min = step_min;
        t.evict(c);
        t.tick();
        let id = t.core.bodies.owner(v(-20, -8, 16)).expect("found");
        assert!(
            t.core.bodies.get(id).is_some_and(|b| b.is_infinite()),
            "a sea at the frontier"
        );
        t.reload(c, &boxes);
        let mut steps = 0;
        for _ in 0..8 {
            t.tick();
            steps += t.core.bodies.cost.steps;
        }
        let id = t.core.bodies.owner(v(20, -8, 16)).expect("a lake");
        assert_eq!(t.core.bodies.owner(v(-20, -8, 16)), Some(id));
        let b = t.core.bodies.get(id).expect("listed");
        assert!(!b.is_infinite(), "a lake again");
        let water: Vec<bool> = (-40..40)
            .flat_map(|x| (-12..0).map(move |y| (x, y)))
            .flat_map(|(x, y)| (4..28).map(move |z| v(x, y, z)))
            .map(|p| t.w.get_voxel(0, p) == water())
            .collect();
        ((b.volume(), b.level(), b.voxels(), b.cap()), water, steps)
    };
    let (a, wa, sa) = run(usize::MAX);
    let (b, wb, sb) = run(8);
    assert_eq!(sa, 0, "whole");
    assert!(sb >= 4, "in steps ({sb})");
    assert_eq!(a, b, "the lake one tick finds");
    assert_eq!(wa, wb, "its water");
}
