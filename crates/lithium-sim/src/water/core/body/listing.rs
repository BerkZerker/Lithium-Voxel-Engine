//! The stream-in scan's listing of the window's chunks
//! ([`super::Bodies::scan`]): which were taken in, which wait.
//!
//! A window step changes one slab of the window, so the lists are moved
//! by the chunks that left and entered, not built again (a flight's
//! 69,000-chunk window, relisted on most ticks, took 1.2 ms of each).

use std::collections::BTreeSet;

use glam::IVec3;

use crate::state::Key;

/// A box of chunks, inclusive.
pub(super) type Window = (IVec3, IVec3);

/// Call `f` with the chunks of `a` outside `b`, in key order.
fn outside(a: Window, b: Window, mut f: impl FnMut(Key)) {
    let (lo, hi) = a;
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            let row = (b.0.y..=b.1.y).contains(&y) && (b.0.z..=b.1.z).contains(&z);
            if !row || b.0.x > b.1.x {
                (lo.x..=hi.x).for_each(|x| f((z, y, x)));
                continue;
            }
            (lo.x..=hi.x.min(b.0.x - 1)).for_each(|x| f((z, y, x)));
            (lo.x.max(b.1.x + 1)..=hi.x).for_each(|x| f((z, y, x)));
        }
    }
}

/// List window `new`'s chunks: those in `scanned` stay taken in, every
/// other one waits in `unscanned` (key order). `old` is the window the
/// lists were made for (`None`: none, they are built whole); the lists
/// then hold exactly its chunks, `scanned` and `unscanned` apart.
pub(super) fn relist(
    scanned: &mut BTreeSet<Key>,
    unscanned: &mut Vec<Key>,
    old: Option<Window>,
    new: Window,
) {
    let overlap = |a: Window, b: Window| a.0.max(b.0).cmple(a.1.min(b.1)).all();
    let Some(old) = old.filter(|&old| overlap(old, new)) else {
        // The chunks taken in that stay in the window, and the rest, by one
        // walk beside the sorted set (a tree lookup for each chunk on every
        // chunk step).
        let mut kept = Vec::with_capacity(scanned.len());
        let mut waiting = Vec::new();
        let mut it = scanned.iter().peekable();
        outside(new, (IVec3::ONE, IVec3::ZERO), |k| {
            while it.next_if(|s| **s < k).is_some() {}
            if it.next_if(|s| **s == k).is_some() {
                kept.push(k);
            } else {
                waiting.push(k);
            }
        });
        *scanned = kept.into_iter().collect();
        *unscanned = waiting;
        return;
    };
    outside(old, new, |k| {
        scanned.remove(&k);
    });
    unscanned.retain(|k| inside(k, new));
    let mut entered = Vec::new();
    outside(new, old, |k| entered.push(k));
    if entered.is_empty() {
        return;
    }
    // One merge of two sorted lists without common chunks.
    let waiting = std::mem::take(unscanned);
    unscanned.reserve(waiting.len() + entered.len());
    let (mut a, mut b) = (
        waiting.into_iter().peekable(),
        entered.into_iter().peekable(),
    );
    while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
        let next = if x < y { a.next() } else { b.next() };
        unscanned.extend(next);
    }
    unscanned.extend(a);
    unscanned.extend(b);
}

fn inside(k: &Key, (lo, hi): Window) -> bool {
    let c = crate::state::unkey(k);
    c.cmpge(lo).all() && c.cmple(hi).all()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lists moved with the window equal the lists made whole for it,
    /// through steps, jumps, resizes and chunks taken in or put back.
    #[test]
    fn moved_lists_equal_whole_lists() {
        let mut rng = 0x5CA7_u64;
        let mut next = |n: i32| {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((rng >> 33) % n as u64) as i32
        };
        let (mut scanned, mut unscanned) = (BTreeSet::new(), Vec::new());
        let mut window: Option<Window> = None;
        let mut lo = IVec3::new(-3, -2, 5);
        for step in 0..400 {
            let size = IVec3::new(4 + next(3), 2 + next(2), 4 + next(3));
            lo += match next(6) {
                0 => IVec3::new(next(20) - 10, next(6) - 3, next(20) - 10),
                _ => IVec3::new(next(3) - 1, next(3) - 1, next(3) - 1),
            };
            let new = (lo, lo + size - 1);
            // The scan takes some in; a rescan puts some back.
            for k in unscanned.clone() {
                if next(3) == 0 {
                    scanned.insert(k);
                    unscanned.retain(|u| *u != k);
                }
            }
            if let Some(&k) = scanned.iter().nth(next(4) as usize) {
                scanned.remove(&k);
                let i = unscanned.binary_search(&k).unwrap_err();
                unscanned.insert(i, k);
            }
            let (mut ws, mut wu) = (scanned.clone(), unscanned.clone());
            relist(&mut ws, &mut wu, None, new);
            relist(&mut scanned, &mut unscanned, window, new);
            assert_eq!(scanned, ws, "step {step}");
            assert_eq!(unscanned, wu, "step {step}");
            window = Some(new);
        }
    }
}
