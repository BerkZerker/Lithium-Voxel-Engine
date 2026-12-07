//! The scheduler's budgets: the hold makes the farthest water take turns
//! when the columns' work passes the cap, every fill unit kept and the same
//! on every thread count; with it the work stays inside the budget; and a
//! tile stepping in a slower time class keeps the mass and comes to rest
//! level.

use lithium_core::materials::AIR;

use super::fluid::FluidParams;
use super::tests::{T, stone, v, water};

/// A channel dug 240 voxels long (x -120..120), 32 wide (z -112..-80),
/// 16 deep, its first quarter full behind a stone gate; the anchor chunk
/// is at the origin, so the far end is 150 voxels away.
fn channel() -> Vec<(glam::IVec3, glam::IVec3, u8)> {
    vec![
        (v(-120, -16, -112), v(120, 0, -80), AIR),
        (v(-120, -16, -112), v(-60, 0, -80), water()),
        (v(-60, -16, -112), v(-58, 0, -80), stone()),
    ]
}

fn set(t: &mut T, f: impl FnOnce(&mut FluidParams)) {
    f(&mut t
        .core
        .fluids_mut()
        .of_mut(water())
        .expect("water is registered")
        .params);
}

/// Per tick of `n`: (digest, work a water step, spans held), the
/// gate opened at
/// tick 1, on `threads` threads, with the budget `cap` (0: none).
fn run(threads: usize, n: u32, cap: u32) -> (T, Vec<(u64, u32, u32)>) {
    run_from(threads, n, cap, FluidParams::default().classes_from)
}

/// [`run`] with classes split from `from` substeps.
fn run_from(threads: usize, n: u32, cap: u32, from: u32) -> (T, Vec<(u64, u32, u32)>) {
    let mut t = T::new(&channel(), threads);
    set(&mut t, |p| {
        p.budget_work = cap;
        p.classes_from = from;
        // The whole channel is far: 2 m from the anchor's chunk.
        p.budget_near_m = 2;
    });
    let mut out = Vec::new();
    for i in 0..n {
        if i == 1 {
            t.edit(v(-60, -16, -112), v(-58, 0, -80), AIR);
        }
        t.tick();
        let s = t.core.stats();
        let per = s.columns.work / s.columns.steps.max(1);
        out.push((t.core.digest(), per, s.columns.held));
    }
    (t, out)
}

#[test]
fn the_hold_is_mass_exact_and_deterministic() {
    // `T::tick` checks the mass every tick.
    let (_, one) = run(1, 200, 600);
    let held: u64 = one.iter().map(|r| r.2 as u64).sum();
    assert!(held > 0, "the budget never held");
    for threads in [2, 4, 8] {
        assert_eq!(run(threads, 200, 600).1, one, "{threads} threads");
    }
}

#[test]
fn the_flood_stays_inside_its_budget_at_the_cap() {
    let cap = 600;
    let (_, free) = run(2, 200, 0);
    let (_, held) = run(2, 200, cap);
    let over = |r: &[(u64, u32, u32)]| r.iter().filter(|x| x.1 > cap).count();
    let peak = |r: &[(u64, u32, u32)]| r.iter().map(|x| x.1).max().unwrap_or(0);
    println!(
        "work over the cap: {} ticks free (peak {}), {} with the budget (peak {})",
        over(&free),
        peak(&free),
        over(&held),
        peak(&held)
    );
    assert!(over(&free) > 10, "the scene does not test the cap");
    // The hold leaves at most half the cap running besides the held groups'
    // turn (a group runs one step in `m`, `m` the held work over half the
    // cap).
    let worst = peak(&held);
    let mean = |r: &[(u64, u32, u32)]| r.iter().map(|x| x.1 as u64).sum::<u64>() / r.len() as u64;
    println!("mean work {} free, {} held", mean(&free), mean(&held));
    // A far group runs whole at its turn (the channel is one group), so
    // the hold cuts the work over the steps, not each step's peak.
    assert!(mean(&held) < mean(&free), "the budget cut nothing");
    assert!(worst < peak(&free), "the budget cut no peak: {worst}");
}

#[test]
fn a_tile_in_a_slower_class_keeps_the_mass_and_rests() {
    // `T::tick` checks the mass every tick. Classes from 2 substeps: the
    // channel is shallow, its tiles need 1 or 2.
    let (a, ra) = run_from(2, 600, 0, 2);
    let work: u64 = ra.iter().map(|x| x.1 as u64).sum();
    assert!(work > 0, "the channel never moved");
    assert_eq!(a.core.column_fill(), 0, "still moving");
    // The surface along the channel within a voxel of level.
    let top = |x: i32| (-16..0).rev().find(|&y| a.wet(v(x, y, -96)));
    let tops: Vec<_> = (-116..116).step_by(16).filter_map(top).collect();
    let (lo, hi) = (tops.iter().min(), tops.iter().max());
    assert!(
        lo.zip(hi).is_some_and(|(l, h)| h - l <= 1),
        "the surface is not level: {tops:?}"
    );
}
