//! How water passes an opening between two of the columns' nodes, apart
//! from the face law: the sill a donor must stand over (`held`), holes
//! and the head pressing into them (`hole_top`, `head`), the orifice
//! flows of a jet and a submerged opening, and the lip a settling sheet
//! does not pour over (`sheet_held_at_lip`). Used by the substep's laws
//! (`solve.rs`) and the fall streams (`fall.rs`).

use super::geom::{NONE, SpanGeom};
use super::layout::{FLink, Flat, Kind};
use super::work::Work;
use crate::water::FILL;
use crate::water::core::body::orifice_flow;
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;

/// Flux `q` across a face with sill `sill` between levels `level`, or none when
/// the side it leaves stands under the sill (a non-zero holding depth over the
/// sill brought no scene to rest sooner and was settled at 0). The law's
/// momentum (q-centring, the dead-band's coasting) can push toward a side the
/// donor's surface no longer reaches over the sill, and the limiter would take
/// it from the donor's water below the sill: water climbing a step from below.
pub(super) fn held(q: i64, level: [i64; 2], sill: i64) -> i64 {
    let from = if q > 0 { level[0] } else { level[1] };
    if q != 0 && from < sill { 0 } else { q }
}

/// The top of the opening X or Z link `l` (face table `t`) makes, fill
/// units, when it is a hole: closed above (rows over it closed, or a
/// span ending there under a ceiling). None for a face open to the sky.
pub(crate) fn hole_top(f: &Flat, l: &FLink, t: &[u8]) -> Option<i64> {
    let r = t.iter().rposition(|&c| c > 0)?;
    let top = l.y_lo + r as i32 + 1;
    let (ga, gb) = (&f.geo[l.a as usize], &f.geo[l.b as usize]);
    let lid = |g: &SpanGeom| g.top() == top && !g.open_above;
    (top < ga.top().min(gb.top()) || lid(ga) || lid(gb)).then_some(top as i64 * F)
}

/// Closed spans a pressure head passes through at most ([`head`]).
pub(crate) const PRESS_HOPS: u32 = 4;

/// The head driving span `i`'s water out toward node `to` (fill units): its
/// level, or for a closed span with its top layer wet (a tunnel through a
/// wall, full of water) the highest level pressing into it through a face
/// under that level's water, read through up to `hops` such spans (a full
/// span's level is capped at its ceiling, so a hole it feeds would run
/// under no head at all).
pub(crate) fn head(f: &Flat, level: &[i64], i: usize, to: usize, hops: u32) -> i64 {
    let own = level[i];
    if i >= f.spans() {
        return own;
    }
    let g = &f.geo[i];
    if g.open_above || f.parent[i] != NONE || own <= (g.top() as i64 - 1) * F {
        return own;
    }
    let mut best = own;
    for &e in &f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize] {
        let l = &f.links[(e >> 1) as usize];
        let j = (if e & 1 == 1 { l.a } else { l.b }) as usize;
        if j == to || !matches!(l.kind, Kind::X | Kind::Z | Kind::Side) {
            continue;
        }
        let lj = if hops > 0 {
            head(f, level, j, i, hops - 1)
        } else {
            level[j]
        };
        if lj > best && lj > (l.y_lo + l.len as i32) as i64 * F {
            best = lj;
        }
    }
    best
}

/// Orifice flow through the face table `t` (from layer `y_lo`) under a
/// donor level `l`, row by row under its head, fill units per substep of `k`.
pub(super) fn orifice(y_lo: i32, t: &[u8], l: i64, p: &FluidParams, k: u32) -> i64 {
    let per = p.steps_per_second.max(1) * k.max(1);
    t.iter()
        .enumerate()
        .map(|(r, &c)| {
            let head = l - (y_lo as i64 + r as i64) * F - F / 2;
            orifice_flow(head, per) * c as i64
        })
        .sum()
}

/// Orifice flow through the face table `t` (from layer `y_lo`) from a
/// side at level `hi` to one at `lo`, row by row under the head to the
/// far side's level or the row's centre, whichever is higher (a free jet
/// where the far side stands under the row, submerged over it), fill
/// units per substep of `k`.
pub(super) fn submerged(y_lo: i32, t: &[u8], hi: i64, lo: i64, p: &FluidParams, k: u32) -> i64 {
    let per = p.steps_per_second.max(1) * k.max(1);
    t.iter()
        .enumerate()
        .map(|(r, &c)| {
            let mid = (y_lo as i64 + r as i64) * F + F / 2;
            orifice_flow(hi - lo.max(mid), per) * c as i64
        })
        .sum()
}

/// Whether X or Z link `l` is a lip between two settling thin sheets, the
/// higher one over it: pass 3c pours none of that sheet off it
/// (it gathers on the ledge), so no water crosses there and the snap does
/// not join the two sides (one lake level over sheets on three terraces
/// stood half a voxel into the top one, an open top that waited for ever).
/// A sheet over a lake below still joins it.
pub(crate) fn sheet_held_at_lip(f: &Flat, l: &FLink, w: &Work, min_drop: i64) -> bool {
    let (a, b) = (l.a as usize, l.b as usize);
    let n = f.spans();
    if !matches!(l.kind, Kind::X | Kind::Z) || a >= n || b >= n {
        return false;
    }
    let (d, q) = if w.level[a] >= w.level[b] {
        (a, 1)
    } else {
        (b, -1)
    };
    f.geo[d].open_above && w.thin[d] && w.thin[a + b - d] && falls_over(l, q, &w.level, min_drop)
}

/// Whether link `l`'s limited flux `q` falls: its receiver's level stands
/// under the sill by more than `min_drop` and (but for a body's floor
/// opening, a vertical stream) by more than the water's depth over the sill
/// (the bed drops more than the depth: a lip).
pub(super) fn falls_over(l: &FLink, q: i64, level: &[i64], min_drop: i64) -> bool {
    if q == 0 {
        return false;
    }
    let (d, r) = if q > 0 { (l.a, l.b) } else { (l.b, l.a) };
    let (d, r) = (d as usize, r as usize);
    let sill = match l.kind {
        Kind::Down => l.y_lo as i64 * F,
        _ => l.sill as i64 * F,
    };
    let drop = sill - level[r];
    if drop <= min_drop {
        return false;
    }
    if l.kind == Kind::Down {
        return true;
    }
    let top = (l.y_lo + l.len as i32) as i64 * F;
    drop > (level[d].min(top) - sill).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_water_leaves_a_side_standing_under_the_sill() {
        // A lake at 4 beside a step whose sill is 40: momentum toward the
        // step passes nothing; the step's water runs down.
        let (lake, step, sill) = (4 * F, 41 * F, 40 * F);
        assert_eq!(held(7, [lake, step], sill), 0);
        assert_eq!(held(-7, [step, lake], sill), 0);
        assert_eq!(held(-7, [lake, step], sill), -7);
        assert_eq!(held(7, [step, lake], sill), 7);
    }
}
