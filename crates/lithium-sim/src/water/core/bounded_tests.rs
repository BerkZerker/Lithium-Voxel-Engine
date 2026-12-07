//! Bounded refreshes of a large body through the whole core: a lake over
//! `PATCH_MIN_BRICKS` dug into and refilled by its own woken water gives
//! the same bits at any thread count, and a save (which refreshes patched
//! bodies in full) and a load change nothing.

use lithium_core::materials::AIR;

use super::tests::{T, v, water};

/// A lake 224 x 8 x 224 (1,568 bricks) on stone: a dig wakes the tiles
/// around it, a small part of it.
fn scene() -> Vec<(glam::IVec3, glam::IVec3, u8)> {
    vec![
        (v(-112, -12, -112), v(112, 0, 112), AIR),
        (v(-112, -12, -112), v(112, -4, 112), water()),
    ]
}

/// The digest after every tick of `n` ticks on `threads` threads, a pit
/// dug under the lake's middle at tick 1; with `save`, a save at that
/// tick, with `load` through a record into a fresh core. Also the
/// patched refreshes of the run.
fn run(threads: usize, n: u32, save: Option<u32>, load: bool) -> (Vec<u64>, u32) {
    let mut t = T::new(&scene(), threads);
    // A dig wakes its own tile only, so the rest of the lake is patched.
    if let Some(f) = t.core.fluids_mut().of_mut(water()) {
        f.params.wake_tiles = 0;
    }
    let mut out = Vec::new();
    let mut patched = 0;
    for i in 0..n {
        if i == 1 {
            t.edit(v(-8, -20, -8), v(8, -12, 8), AIR);
        }
        if save == Some(i) {
            t.save(load);
        }
        t.tick();
        patched += t.core.stats().patched;
        out.push(t.core.digest() ^ t.w.state_hash());
    }
    (out, patched)
}

#[test]
fn bounded_refreshes_do_not_depend_on_threads() {
    let (base, patched) = run(1, 200, None, false);
    assert!(patched > 0, "the lake was patched");
    for threads in [2, 4, 8] {
        assert_eq!(run(threads, 200, None, false).0, base, "{threads} threads");
    }
}

#[test]
fn bounded_refreshes_save_and_load_alike() {
    for at in [20, 60] {
        let (on, _) = run(2, 200, Some(at), false);
        assert_eq!(
            run(2, 200, Some(at), true).0,
            on,
            "a save and a load at {at}"
        );
    }
}
