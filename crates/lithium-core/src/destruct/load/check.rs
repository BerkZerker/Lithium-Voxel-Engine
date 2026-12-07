//! Which pieces of a seam graph hold (`destruction-math.md`
//! §13.2).
//!
//! *Supported* pieces are the grounded ones and, transitively, those
//! resting on a supported piece (standing on support costs nothing).
//! Every other piece gets, per *sector* (the horizontal direction, `+x`,
//! `-x`, `+z` or `-z` by the larger centroid offset, in which its path
//! left the last supported piece), the fewest hops from a supported
//! piece: one beside, two hanging below, none resting on top. A piece
//! of material `m` holds while
//!
//! - some sector is within its cantilever limit `C(m)`, or
//! - two opposite sectors are both reached and the pieces between the
//!   two supports, `d₊ + d₋ − 1`, are within its span limit `S(m)`;
//!
//! and a piece resting on a held piece holds. A piece with no path at all
//! falls whatever its limits. Pieces that fail are taken out and the rest
//! checked again (a path through a fallen piece no longer holds anything)
//! until nothing more fails. Integer hop counts, a bucket queue and
//! sorted inputs: the same answer on every machine.

use super::Limits;
use super::graph::{ABOVE, BELOW, Graph, SIDE};

/// No path in this sector.
const FAR: u8 = u8::MAX;
/// Rounds of take-out-and-recheck at most (each takes at least one
/// piece out; past it the last round's failures are final).
const MAX_ROUNDS: usize = 64;

/// A piece that fails: its id and how far out it was (fewest hops over
/// its sectors when it failed, [`u8::MAX`] for no path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Failed {
    pub id: u32,
    pub reach: u8,
}

/// The sector of the step from a piece with centroid sums `a` (of `na`
/// voxels) to one with `b` (of `nb`): 0 `+x`, 1 `-x`, 2 `+z`, 3 `-z`.
fn sector(a: (i64, i64), na: u32, b: (i64, i64), nb: u32) -> usize {
    // (b / nb - a / na) scaled by na * nb, exact in i128.
    let dx = b.0 as i128 * na as i128 - a.0 as i128 * nb as i128;
    let dz = b.1 as i128 * na as i128 - a.1 as i128 * nb as i128;
    if dx.abs() >= dz.abs() {
        if dx >= 0 { 0 } else { 1 }
    } else if dz >= 0 {
        2
    } else {
        3
    }
}

/// Whether a piece of `material` with sector hops `l` holds by its
/// limits.
fn within(l: &[u8; 4], material: u8, limits: &Limits) -> bool {
    let c = limits.cantilever[material as usize];
    let s = limits.span[material as usize];
    let near = *l.iter().min().expect("four sectors");
    if near == FAR {
        return false;
    }
    if c == FAR && s == FAR {
        return true;
    }
    if near <= c {
        return true;
    }
    let span = |a: u8, b: u8| a != FAR && b != FAR && (a as u32 + b as u32 - 1) <= s as u32;
    s != FAR && (span(l[0], l[1]) || span(l[2], l[3]))
}

/// Lower piece `q`'s hops in sector `s` to `d` if that is fewer, and
/// queue it.
fn push(hops: &mut [[u8; 4]], buckets: &mut [Vec<(u32, u8)>], q: u32, s: usize, d: u32) {
    if d < FAR as u32 && (d as u8) < hops[q as usize][s] {
        hops[q as usize][s] = d as u8;
        buckets[d as usize].push((q, s as u8));
    }
}

/// The failing pieces of `g`, outermost first (largest reach, then key
/// order: piece ids follow the key).
pub(super) fn failing(g: &Graph, limits: &Limits) -> Vec<Failed> {
    let n = g.pieces.len();
    let mut removed = vec![false; n];
    let mut out: Vec<Failed> = Vec::new();
    let mut supported = vec![false; n];
    let mut held = vec![false; n];
    let mut hops = vec![[FAR; 4]; n];
    let mut stack: Vec<u32> = Vec::new();
    let mut buckets: Vec<Vec<(u32, u8)>> = vec![Vec::new(); FAR as usize];
    for _ in 0..MAX_ROUNDS {
        // Supported: grounded, then up through resting pieces.
        supported.fill(false);
        stack.clear();
        for (p, info) in g.pieces.iter().enumerate() {
            if info.grounded && !removed[p] {
                supported[p] = true;
                stack.push(p as u32);
            }
        }
        while let Some(p) = stack.pop() {
            for &(q, f) in g.neighbours(p) {
                if f & ABOVE != 0 && !removed[q as usize] && !supported[q as usize] {
                    supported[q as usize] = true;
                    stack.push(q);
                }
            }
        }
        // Hops per sector from the supported pieces.
        hops.fill([FAR; 4]);
        for p in 0..n {
            if !supported[p] {
                continue;
            }
            let a = &g.pieces[p];
            for &(q, f) in g.neighbours(p as u32) {
                let qi = q as usize;
                if removed[qi] || supported[qi] {
                    continue;
                }
                let cost = if f & SIDE != 0 {
                    1
                } else if f & BELOW != 0 {
                    // q lies below p: it hangs from it.
                    2
                } else {
                    continue;
                };
                let b = &g.pieces[qi];
                let s = sector(a.sum_xz, a.count, b.sum_xz, b.count);
                push(&mut hops, &mut buckets, q, s, cost);
            }
        }
        let mut d = 0;
        while d < buckets.len() {
            let Some((p, s)) = buckets[d].pop() else {
                d += 1;
                continue;
            };
            if hops[p as usize][s as usize] as usize != d {
                continue;
            }
            for &(q, f) in g.neighbours(p) {
                let qi = q as usize;
                if removed[qi] || supported[qi] {
                    continue;
                }
                let cost = if f & ABOVE != 0 {
                    0
                } else if f & SIDE != 0 {
                    1
                } else {
                    2
                };
                push(&mut hops, &mut buckets, q, s as usize, d as u32 + cost);
            }
        }
        // Verdicts, then up through resting pieces.
        stack.clear();
        for p in 0..n {
            held[p] =
                !removed[p] && (supported[p] || within(&hops[p], g.pieces[p].material, limits));
            if held[p] {
                stack.push(p as u32);
            }
        }
        while let Some(p) = stack.pop() {
            for &(q, f) in g.neighbours(p) {
                let qi = q as usize;
                if f & ABOVE != 0 && !removed[qi] && !held[qi] {
                    held[qi] = true;
                    stack.push(q);
                }
            }
        }
        let before = out.len();
        for p in 0..n {
            if !removed[p] && !held[p] {
                removed[p] = true;
                out.push(Failed {
                    id: p as u32,
                    reach: *hops[p].iter().min().expect("four sectors"),
                });
            }
        }
        if out.len() == before {
            break;
        }
    }
    out.sort_unstable_by_key(|f| (std::cmp::Reverse(f.reach), f.id));
    out
}
