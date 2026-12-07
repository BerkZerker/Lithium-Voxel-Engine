//! The in-cell settle of the solver's substeps (`solve.rs`): water over a
//! full span's top rises to its parent, a parent's water falls into its
//! children with room, and water over a body's level joins the body. The
//! cells' own part runs on the pool, the bodies' after it in stack order.

use rayon::prelude::*;

use super::geom::NONE;
use super::layout::Flat;
use super::solve::in_top_layer;
use super::work::{BodyLevel, BodyRoom, Work};
use crate::water::FILL;

const F: i64 = FILL as i64;

/// The in-cell settle (see the module docs), cell by cell; a parent's
/// water falling more than `min_drop` into a child goes to the child's
/// `dropped` (a vertical stream).
pub(super) fn settle(
    f: &Flat,
    w: &mut Work,
    body_level: BodyLevel<'_>,
    body_room: BodyRoom<'_>,
    min_drop: i64,
    rate: &[u32],
    thr: u32,
) {
    let n = f.spans();
    let Work {
        vol,
        joined,
        dropped,
        ..
    } = w;
    // The in-cell part of every stack running at `thr` on the pool: it
    // moves water only between the cell's own spans, so the stacks are
    // independent (the drop's stacks took 2.9 ms of a tick's substeps on
    // one thread).
    let mut cells = Vec::with_capacity(f.stacks.len());
    let (mut vs, mut ds, mut at) = (&mut vol[..n], &mut dropped[..n], 0);
    for (si, &(first, end)) in f.stacks.iter().enumerate() {
        if rate[si] < thr {
            continue;
        }
        let (first, end) = (first as usize, end as usize);
        let (v, rest) = std::mem::take(&mut vs)[first - at..].split_at_mut(end - first);
        vs = rest;
        let (d, rest) = std::mem::take(&mut ds)[first - at..].split_at_mut(end - first);
        ds = rest;
        at = end;
        cells.push((first, v, d));
    }
    cells
        .into_par_iter()
        .with_min_len(STACK_GRAIN)
        .for_each(|(first, v, d)| settle_cell(f, first, v, d, min_drop));
    for (si, &(first, end)) in f.stacks.iter().enumerate() {
        if rate[si] < thr {
            continue;
        }
        let (first, end) = (first as usize, end as usize);
        // Over a body's level: into the body; from a span open to the sky
        // only as much as it takes (a brim-full pool took a sheet's water
        // as an excess it kept at rest; the rest stays on it and gathers in
        // voxels beside it). A closed span's joins whole (held, the
        // siphon's down leg stood on its lower pool and sloshed 26 s).
        for i in first..end {
            let b = f.on_body[i];
            if b == NONE || vol[i] <= 0 {
                continue;
            }
            let b = b as usize;
            let lb = body_level(b - n, vol[b]);
            let under = f.geo[i].volume_at(lb).min(vol[i]);
            let keep = if in_top_layer(f.geo[i].floor, lb) {
                0
            } else {
                under
            };
            let want = vol[i] - keep;
            let give = if f.geo[i].open_above {
                body_room(b - n, vol[b], want)
            } else {
                want
            };
            vol[b] += give;
            // The water under the body's level an overlapping span gives is the
            // body's own top layer, not inflow piling on it: the wake
            // counts only the rest (a layer boundary crossed under a
            // stream's landing woke the whole terrace).
            joined[i] += (give - (under - keep)).max(0);
            vol[i] -= give;
        }
    }
}

/// Fewest stacks a pool task settles.
pub(super) const STACK_GRAIN: usize = 64;

/// The in-cell part of [`settle`] for the stack whose spans start at node
/// `first`, `vol` and `dropped` its spans' (by node less `first`): water
/// over a full span's top up to its parent, then each parent's water down
/// into its children with room.
fn settle_cell(f: &Flat, first: usize, vol: &mut [i64], dropped: &mut [i64], min_drop: i64) {
    let end = vol.len();
    let parent = |i: usize| f.parent[first + i];
    let geo = |i: usize| &f.geo[first + i];
    // Over a full span's top: up to its parent.
    for i in 0..end {
        let p = parent(i);
        let cap = geo(i).capacity();
        if p != NONE && vol[i] > cap {
            vol[p as usize - first] += vol[i] - cap;
            vol[i] = cap;
        }
    }
    // Over the children: down into those with room.
    for i in (0..end).rev() {
        if vol[i] <= 0 {
            continue;
        }
        let node = (first + i) as u32;
        let room = |j: usize, vol: &[i64], dropped: &[i64]| {
            (geo(j).capacity() - vol[j] - dropped[j]).max(0)
        };
        let total: i64 = (0..i)
            .filter(|&j| parent(j) == node)
            .map(|j| room(j, vol, dropped))
            .sum();
        if total == 0 {
            continue;
        }
        let give = vol[i].min(total);
        let mut left = give;
        // Into child `j`: now, or after the fall from the parent's floor
        // when it is more than the least drop.
        let from = geo(i).floor as i64 * F;
        let put = |j: usize, x: i64, vol: &mut [i64], dropped: &mut [i64]| {
            if from - geo(j).level_of(vol[j]) > min_drop {
                dropped[j] += x;
            } else {
                vol[j] += x;
            }
        };
        for j in (0..i).filter(|&j| parent(j) == node) {
            let share = (give as i128 * room(j, vol, dropped) as i128 / total as i128) as i64;
            put(j, share, vol, dropped);
            left -= share;
        }
        for j in (0..i).filter(|&j| parent(j) == node) {
            let t = left.min(room(j, vol, dropped));
            put(j, t, vol, dropped);
            left -= t;
        }
        vol[i] -= give - left;
    }
}
