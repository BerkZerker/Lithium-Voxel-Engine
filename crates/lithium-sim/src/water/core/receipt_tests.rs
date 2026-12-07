//! Actual intake provenance across prepared water steps: a body's spill
//! into the columns notes where it fed them.

use super::WaterCore;
use super::tests::{T, stone, v, water};
use lithium_core::materials::AIR;

fn channel(threads: usize) -> T {
    T::new(
        &[
            (v(0, 0, 0), v(64, 64, 64), stone()),
            (v(8, 20, 30), v(24, 30, 34), AIR),
            (v(24, 4, 8), v(40, 30, 56), AIR),
        ],
        threads,
    )
}

#[test]
fn intake_receipts_are_deduplicated_and_hashed_in_key_order() {
    let (a, b) = (v(9, 20, 32), v(-4, 6, -3));
    let mut one = WaterCore::new(water());
    let empty = one.digest();
    one.note_feed(a);
    one.canonical_feeds();
    let fed = one.digest();
    assert_ne!(fed, empty, "receipts affect the future snap");
    one.note_feed(a);
    one.canonical_feeds();
    assert_eq!(one.digest(), fed);
    assert_eq!(one.feeding.len(), 1);
    one.note_feed(b);
    one.canonical_feeds();
    let mut reverse = WaterCore::new(water());
    reverse.note_feed(b);
    reverse.note_feed(a);
    reverse.canonical_feeds();
    assert_eq!(one.feeding, reverse.feeding);
    assert_eq!(one.digest(), reverse.digest());
}

#[test]
fn zero_water_step_ticks_retain_receipts_until_a_step_completes() {
    let source = v(9, 20, 32);
    let mut t = channel(1);
    t.core
        .fluids_mut()
        .of_mut(water())
        .expect("water")
        .params
        .steps_per_second = 1;
    t.core.note_feed(source);
    t.tick();
    t.tick();
    t.tick();
    assert_eq!(
        t.core.feeding,
        vec![source],
        "zero-step completion retains input"
    );
    for _ in 0..25 {
        t.tick();
    }
    assert!(
        t.core.feeding.is_empty(),
        "a positive water step consumes receipts"
    );
}

#[test]
fn receipts_of_stepped_ticks_wait_for_the_next_snap_look() {
    let source = v(9, 20, 32);
    let mut t = channel(1);
    // An intake right after a look: its receipt comes from stepped
    // ticks between looks.
    t.tick();
    t.tick();
    while !t.core.columns.at_look() {
        t.tick();
    }
    t.core.note_feed(source);
    t.tick();
    assert!(!t.core.columns.at_look());
    assert_eq!(t.core.feeding, vec![source], "no look judged it yet");
    for _ in 0..8 {
        t.tick();
        if t.core.feeding.is_empty() {
            assert!(t.core.columns.at_look(), "only a look consumes receipts");
            return;
        }
        assert_eq!(t.core.feeding, vec![source]);
    }
    panic!("a look consumes the receipts within {} ticks", 8);
}
