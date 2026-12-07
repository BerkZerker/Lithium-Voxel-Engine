//! The water step off the frame: a core whose prepared step runs on the
//! pool between ticks gives the same bits as one that runs it at the start
//! of the next tick, at any thread count, through a save and a load too.

use std::sync::Arc;

use lithium_core::materials::AIR;

use super::tests::{T, stone, v, water};

/// A gate opened in a dug box (the columns), and a block placed in the
/// air over a pit (fall streams whose arcs are traced at the tick).
fn scene() -> Vec<(glam::IVec3, glam::IVec3, u8)> {
    vec![
        (v(-64, -16, -16), v(64, 0, 16), AIR),
        (v(-64, -16, -16), v(-40, 0, 16), water()),
        (v(-40, -16, -16), v(-38, 0, 16), stone()),
        (v(-16, -12, 30), v(16, 0, 60), AIR),
    ]
}

/// The digest after every tick of a run of `n` ticks on `threads`
/// threads; with `off`, each tick's step runs on a pool of `threads`
/// between ticks. With `save`, the core settles at that tick, and with
/// `load` also goes through a record into a fresh core.
fn run(threads: usize, off: bool, n: u32, save: Option<u32>, load: bool) -> Vec<u64> {
    let pool = Arc::new(lithium_core::work::WorkPool::with_threads(threads).expect("a pool"));
    let mut t = T::new(&scene(), threads);
    let mut out = Vec::new();
    for i in 0..n {
        match i {
            1 => t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR),
            3 => t.edit(v(-6, 20, 38), v(6, 28, 50), water()),
            _ => {}
        }
        if save == Some(i) {
            t.save(load);
        }
        t.tick();
        out.push(t.core.digest() ^ t.total() as u64);
        if off {
            t.core.launch(&pool);
        }
    }
    out
}

#[test]
fn the_step_off_the_frame_changes_nothing() {
    let on = run(2, false, 160, None, false);
    for threads in [1, 2, 4, 8] {
        assert_eq!(
            run(threads, true, 160, None, false),
            on,
            "{threads} threads"
        );
    }
}

#[test]
fn a_save_and_a_load_with_the_step_off_the_frame_change_nothing() {
    let on = run(2, false, 120, Some(40), false);
    assert_eq!(run(4, true, 120, Some(40), false), on, "a save");
    assert_eq!(run(4, true, 120, Some(40), true), on, "a save and a load");
}
