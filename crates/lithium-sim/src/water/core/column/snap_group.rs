//! A snapping group's pieces (water-math §24): the union of its spans,
//! the lake level its fill stands at over their open voxels, which faces
//! join two spans into one group and which peel apart (a group spanning
//! levels the snap's band cannot hold), and a resting sheet over a
//! hollow split into the puddle it filled and the sheet beside it.

use super::faces::FaceTable;
use super::gather;
use super::geom::{NONE, SpanGeom, area};
use super::layout::{FLink, Flat, Kind};
use super::snap::{Snap, add_cell, find};
use super::solve::{Work, sheet_held_at_lip};
use crate::water::FILL;
use crate::water::core::body::flood::Cells;

const F: i64 = FILL as i64;

/// Join the groups of `a` and `b` (the lower root keeps).
pub(super) fn union(uf: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find(uf, a), find(uf, b));
    if ra != rb {
        uf[ra.max(rb) as usize] = ra.min(rb);
    }
}

/// The largest level whose open volume over the spans `(geometry, fill,
/// level)` is at most `fill` (all of them full: the highest top).
fn lake_level(spans: &[(&SpanGeom, i64, i64)], fill: i64) -> i64 {
    let total = |l: i64| spans.iter().map(|s| s.0.volume_at(l)).sum::<i64>();
    let lo = spans
        .iter()
        .map(|s| s.0.floor as i64 * F)
        .min()
        .unwrap_or(0);
    let hi = spans
        .iter()
        .map(|s| s.2.max(s.0.top() as i64 * F))
        .max()
        .unwrap_or(lo)
        + 2 * F;
    if total(hi) <= fill {
        return hi;
    }
    // total(lo) <= fill < total(hi).
    let (mut lo, mut hi) = (lo, hi);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if total(mid) <= fill {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Whether water joins the spans at levels `la` and `lb` across a face
/// (table `t` from layer `y_lo`, lowest open layer `sill`): the lower
/// side's water reaches the opening, or the higher side stands at least a
/// film over its sill. Water thinner than that over a sill does not run
/// over it (surface tension, the outlets' film rule), so the two are lakes
/// of their own: one lake level over both stood over the lower one as an
/// open top and the quiet pair waited for ever.
fn crosses(y_lo: i32, sill: i32, t: &FaceTable, la: i64, lb: i64, film: i64) -> bool {
    let (hi, lo) = (la.max(lb), la.min(lb));
    area(y_lo, t, hi).0 > 0 && (area(y_lo, t, lo).0 > 0 || hi - sill as i64 * F >= film)
}

/// Whether a snap group joins the spans at levels `la` and `lb` across X or
/// Z link `l`: [`crosses`] for a face between two cells; through a covered
/// neck only when both sides' water reaches the opening. The orifice law
/// runs a neck and holds a pool resting at the hole whose far side stands
/// under its sill: the two are lakes of their own, which one lake level
/// over both would drain through the hole in one tick.
pub(super) fn joins(l: &FLink, la: i64, lb: i64, film: i64) -> bool {
    if l.neck {
        area(l.y_lo, &l.faces, la.min(lb)).0 > 0
    } else {
        crosses(l.y_lo, l.sill, &l.faces, la, lb, film)
    }
}

/// What [`peel`] keeps as columns: members beside water outside the
/// group standing more than `margin` over its lake level (across a face
/// water crosses, under `film`'s rule: [`crosses`]); a part of fewer
/// than `min` spans waits.
#[derive(Debug, Clone, Copy)]
pub(super) struct Peel {
    pub(super) margin: i64,
    pub(super) min: u32,
    pub(super) film: i64,
    pub(super) min_drop: i64,
}

/// Rounds of [`peel`] before a group waits instead.
const PEEL_ROUNDS: u32 = 4;

/// The snap's side of the wake's hysteresis (water-math §24): the members
/// of group `g` beside wet water outside it standing more than the
/// rule's margin over the group's lake level (across a face water
/// crosses), or stacked over or under wet water outside
/// it, stay columns (a collar the moving water runs into), round by round
/// until none is left; the lake level of the members that snap, or `None`
/// when the group waits (fewer than the rule's minimum left of a part, or the
/// rounds run out). A whole group has no wet water outside it.
pub(super) fn peel(
    f: &Flat,
    w: &Work,
    gid: &mut [u32],
    g: u32,
    members: &mut Vec<u32>,
    rule: Peel,
) -> Option<i64> {
    let Peel {
        margin,
        min,
        film,
        min_drop,
    } = rule;
    let wet = |i: u32| w.vol[i as usize] > 0;
    let level = |members: &[u32]| {
        let spans: Vec<(&SpanGeom, i64, i64)> = members
            .iter()
            .map(|&i| (&f.geo[i as usize], w.vol[i as usize], w.level[i as usize]))
            .collect();
        lake_level(&spans, spans.iter().map(|s| s.1).sum())
    };
    let whole = members.len();
    for _ in 0..PEEL_ROUNDS {
        let eta = level(members);
        if margin == i64::MAX {
            return Some(eta);
        }
        let outside =
            |j: u32, gid: &[u32]| (j as usize) < f.spans() && wet(j) && gid[j as usize] != g;
        let gid_r = &*gid;
        let keep: Vec<u32> = members
            .iter()
            .copied()
            .filter(|&i| {
                let stacked = (f.parent[i as usize] != NONE
                    && outside(f.parent[i as usize], gid_r))
                    || (f.is_parent[i as usize]
                        && f.children
                            .iter()
                            .any(|&c| f.parent[c as usize] == i && outside(c, gid_r)));
                let high = f.adj
                    [f.adj_start[i as usize] as usize..f.adj_start[i as usize + 1] as usize]
                    .iter()
                    .any(|&e| {
                        let l = &f.links[(e >> 1) as usize];
                        let j = if e & 1 == 1 { l.a } else { l.b };
                        if !matches!(l.kind, Kind::X | Kind::Z) || !outside(j, gid_r) {
                            return false;
                        }
                        joins(l, w.level[i as usize], w.level[j as usize], film)
                            && !sheet_held_at_lip(f, l, w, min_drop)
                            && !w.rest[j as usize]
                            && w.level[j as usize] - eta > margin
                    });
                !(stacked || high)
            })
            .collect();
        if keep.len() == members.len() {
            return Some(eta);
        }
        for &i in members.iter() {
            gid[i as usize] = u32::MAX;
        }
        for &i in &keep {
            gid[i as usize] = g;
        }
        *members = keep;
        if members.is_empty() || (members.len() < whole && (members.len() as u32) < min) {
            return None;
        }
    }
    None
}

/// A sheet at rest over a hollow it filled (a group whose lake level stands
/// in layer `yt` over members deeper than it, open beside only where its
/// water rests) snaps as two still waters that do not touch: the hollow
/// full to the brim (`kept`, every open voxel under `yt`) and the sheet as
/// a puddle in layer `yt` (the rest of `fill`) over the ground beside the
/// hollow's water, not over it. One body over both would spread its top
/// layer across the terrace and pour it over the step. `None` when the
/// hollow is open beside under `yt` (a sheet thicker than a layer on flat
/// ground) or the ground beside cannot hold the sheet.
pub(super) fn rest_split(
    f: &Flat,
    w: &Work,
    members: &[u32],
    yt: i32,
    fill: i64,
    kept: i64,
) -> Option<[Snap; 2]> {
    let open_under = members.iter().any(|&i| {
        f.adj[f.adj_start[i as usize] as usize..f.adj_start[i as usize + 1] as usize]
            .iter()
            .any(|&e| {
                let l = &f.links[(e >> 1) as usize];
                let other = (if e & 1 == 1 { l.a } else { l.b }) as usize;
                matches!(l.kind, Kind::X | Kind::Z)
                    && other < f.spans()
                    && w.vol[other] == 0
                    && l.sill < yt
                    && area(l.y_lo, &l.faces, yt as i64 * F).0 > 0
            })
    });
    if open_under {
        return None;
    }
    let (mut low, mut top) = (Cells::new(), Cells::new());
    let mut count = 0i64;
    for &i in members {
        let (keys, geos) = f.parts(i as usize);
        for (k, s) in keys.iter().zip(geos) {
            let rows = (s.floor..yt).map(|y| (y, gather::row_at(s, y)));
            add_cell(&mut low, k.0, k.1, rows.filter(|r| r.1 != 0));
            let m = gather::row_at(s, yt) & !gather::row_at(s, yt - 1);
            if m != 0 {
                count += m.count_ones() as i64;
                add_cell(&mut top, k.0, k.1, std::iter::once((yt, m)));
            }
        }
    }
    let rest = fill - kept;
    (kept > 0 && rest > 0 && rest <= count * F).then_some([
        Snap {
            cells: low,
            fill: kept,
            into: None,
        },
        Snap {
            cells: top,
            fill: rest,
            into: None,
        },
    ])
}
