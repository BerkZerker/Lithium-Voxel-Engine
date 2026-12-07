//! The stream-in scan's order ([`super::Bodies::scan`]): the waiting chunks
//! nearest the anchors first, ties in key order.
//!
//! A stable radix sort on the distance over the chunks in key order, so
//! ties stay in key order without comparing keys (a comparison sort of a
//! flight's 55, 000 waiting chunks, on each tick the window or the anchors
//! moved, took 3-16 ms of the tick on the busy pool).

use glam::IVec3;

use crate::state::{Key, distance2, unkey};

/// Scratch of [`nearest_first`], kept between ticks: (distance, index).
#[derive(Debug, Clone, Default)]
pub(super) struct Sorter {
    a: Vec<(u64, u32)>,
    b: Vec<(u64, u32)>,
}

/// `keys` (in key order) nearest `anchors` first, ties in key order, into
/// `out`: what sorting by `(distance2, key)` gives.
pub(super) fn nearest_first(keys: &[Key], anchors: &[IVec3], s: &mut Sorter, out: &mut Vec<Key>) {
    debug_assert!(keys.is_sorted(), "the waiting chunks are in key order");
    s.a.clear();
    s.a.extend(
        keys.iter()
            .enumerate()
            .map(|(i, k)| (distance2(anchors, unkey(k)) as u64, i as u32)),
    );
    let (min, max) =
        s.a.iter()
            .fold((u64::MAX, 0), |(lo, hi), e| (lo.min(e.0), hi.max(e.0)));
    let bytes = (u64::BITS - max.saturating_sub(min).leading_zeros()).div_ceil(8) as usize;
    let mut counts = [[0u32; 256]; 8];
    for e in &mut s.a {
        e.0 -= min;
        for (byte, c) in counts[..bytes].iter_mut().enumerate() {
            c[(e.0 >> (byte * 8)) as usize & 255] += 1;
        }
    }
    s.b.resize(s.a.len(), (0, 0));
    for (byte, c) in counts[..bytes].iter().enumerate() {
        // A byte all distances share orders nothing (the low bits of
        // whole-chunk distances).
        if c.iter().any(|&n| n as usize == s.a.len()) {
            continue;
        }
        let mut at = [0u32; 256];
        let mut sum = 0;
        for (a, &n) in at.iter_mut().zip(c) {
            *a = sum;
            sum += n;
        }
        for &e in &s.a {
            let d = (e.0 >> (byte * 8)) as usize & 255;
            s.b[at[d] as usize] = e;
            at[d] += 1;
        }
        std::mem::swap(&mut s.a, &mut s.b);
    }
    out.clear();
    out.extend(s.a.iter().map(|e| keys[e.1 as usize]));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference box-based [`distance2`] implementation.
    fn distance2_box(anchors: &[IVec3], c: IVec3) -> i64 {
        anchors
            .iter()
            .map(|a| {
                let centre = (*a * 64 + 32).as_i64vec3();
                let lo = (c * 64).as_i64vec3();
                let hi = lo + 64;
                let d = (lo - centre).max(centre - hi).max(glam::I64Vec3::ZERO);
                d.length_squared()
            })
            .min()
            .unwrap_or(i64::MAX)
    }

    /// Reference full-sort ordering for comparison.
    fn by_sort(keys: &[Key], anchors: &[IVec3]) -> Vec<Key> {
        let mut o: Vec<(i64, Key)> = keys
            .iter()
            .map(|k| (distance2_box(anchors, unkey(k)), *k))
            .collect();
        o.sort_unstable();
        o.into_iter().map(|e| e.1).collect()
    }

    /// The radix order equals the comparison sort's, for windows with
    /// chunks missing, anchors inside, outside and far from the window,
    /// several anchors and none.
    #[test]
    fn nearest_first_is_the_sorted_order() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut s = Sorter::default();
        let mut out = Vec::new();
        for case in 0..200 {
            let lo = IVec3::new(
                next(200) as i32 - 100,
                next(40) as i32 - 20,
                next(200) as i32 - 100,
            );
            let dims = IVec3::new(
                1 + next(30) as i32,
                1 + next(12) as i32,
                1 + next(30) as i32,
            );
            let keep = 1 + next(100);
            let mut keys = Vec::new();
            for z in lo.z..lo.z + dims.z {
                for y in lo.y..lo.y + dims.y {
                    for x in lo.x..lo.x + dims.x {
                        if next(100) < keep {
                            keys.push((z, y, x));
                        }
                    }
                }
            }
            let reach = if case % 10 == 0 { 100_000 } else { 60 };
            let anchors: Vec<IVec3> = (0..case % 4)
                .map(|_| {
                    lo + IVec3::new(
                        next(2 * reach) as i32 - reach as i32 / 2,
                        next(20) as i32 - 5,
                        next(2 * reach) as i32 - reach as i32 / 2,
                    )
                })
                .collect();
            nearest_first(&keys, &anchors, &mut s, &mut out);
            assert_eq!(out, by_sort(&keys, &anchors), "case {case}");
        }
    }
}
