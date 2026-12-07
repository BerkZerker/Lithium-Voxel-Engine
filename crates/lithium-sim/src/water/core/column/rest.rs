//! Water at rest on gentle ground: water looks for lower ground within
//! [`FluidParams::rest_reach`] voxels per voxel of its local depth, across
//! ground of its own floor (1 voxel deep: 5 voxels, 4 deep: 20). With
//! none in reach it rests: its side faces pass no water out, so a sheet
//! on a terrace stops where it lies. Water deeper than [`DEEP`] voxels
//! always flows (its pressure levels it), and water that sees lower
//! ground in reach flows (to it and, by its pressure, every way).
//!
//! The distances are one field a water step: from every span with lower
//! ground beside it (distance 0), across the faces between spans of one
//! floor, a cell's width a step, as far as the deepest water reaches.

use rayon::prelude::*;

use super::faces::{LayerHint, area_peek};
use super::layout::{Flat, Kind};
use super::solve::Work;
use crate::water::FILL;
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;

/// Water deeper than this many voxels always flows: the rule rests sheets,
/// not piles (provisional).
pub(crate) const DEEP: i64 = 4;

/// Water running faster than this, mm/s, carries on: a front's momentum (a
/// dam break over flat ground) is not stopped by the rule, only water that
/// has slowed (provisional).
const REST_SPEED_MM_S: i128 = 250;

/// Water slower than this, mm/s, moves too little to see (a current too
/// slow to see): the quiet clock's speed for water the reach rule does
/// not rest (the legacy `snap_speed_mm_s` threshold).
const QUIET_SPEED_MM_S: i128 = 25;

/// No lower ground in reach: a distance past every reach.
const FAR: u16 = u16::MAX;

/// Mark in `w.rest` the spans at rest by the reach rule (all `false` when
/// `rest_reach` is 0), from the levels in `w.level`.
pub(crate) fn mark(f: &Flat, w: &mut Work, p: &FluidParams) {
    let n = f.spans();
    let Work {
        rest,
        rest_d,
        rest_q,
        rest_flat,
        rest_flat_built,
        level,
        vol,
        flux,
        area,
        substeps,
        layer,
        ..
    } = w;
    let (flux, area, substeps, layer) = (&*flux, &*area, *substeps, &*layer);
    rest.resize(n, false);
    rest_d.resize(n, FAR);
    let k = p.rest_reach as i64;
    if k == 0 {
        rest[..n].fill(false);
        return;
    }
    let (level, vol) = (&*level, &*vol);
    // The farthest any water looks, voxels.
    let far = (k * DEEP).min(FAR as i64 - 1) as u16;
    rest_d[..n].par_iter_mut().enumerate().for_each(|(i, d)| {
        let y = f.geo[i].floor;
        *d = if lower_beside(f, level, layer, i, y, level[i].max(y as i64 * F)) {
            0
        } else {
            FAR
        };
    });
    // The faces between spans of one floor, on the pool (the search judged
    // them one at a time, 1.8 ms a step of 66, 000 spans), once per form:
    // they are its geometry alone (reading every face's table each step was
    // a cache miss a face).
    if !*rest_flat_built {
        rest_flat.clear();
        rest_flat.par_extend(
            f.links
                .par_iter()
                .zip(layer)
                .with_min_len(1024)
                .map(|(l, h)| {
                    let (a, b) = (l.a as usize, l.b as usize);
                    matches!(l.kind, Kind::X | Kind::Z)
                        && a < n
                        && b < n
                        && f.geo[a].floor == f.geo[b].floor
                        && area_peek(l.y_lo, &l.faces, (f.geo[a].floor as i64 + 1) * F, h).0 > 0
                }),
        );
        *rest_flat_built = true;
    }
    let flat = &*rest_flat;
    // Across ground of one floor, nearest first (buckets by distance).
    let cell = p.cell_voxels.max(1) as u16;
    rest_q.resize(far as usize + 1, Vec::new());
    for b in rest_q.iter_mut() {
        b.clear();
    }
    rest_q[0].extend((0..n as u32).filter(|&i| rest_d[i as usize] == 0));
    for d in 0..=far {
        let mut bucket = std::mem::take(&mut rest_q[d as usize]);
        for &u in &bucket {
            let u = u as usize;
            if rest_d[u] != d {
                continue;
            }
            for v in flat_beside(f, flat, u) {
                let dv = d.saturating_add(cell);
                if dv <= far && dv < rest_d[v] {
                    rest_d[v] = dv;
                    rest_q[dv as usize].push(v as u32);
                }
            }
        }
        bucket.clear();
        rest_q[d as usize] = bucket;
    }
    let rest_d = &*rest_d;
    let fast = |l: usize| fast(flux[l], area[l].0, substeps, p);
    rest[..n].par_iter_mut().enumerate().for_each(|(i, r)| {
        let g = &f.geo[i];
        let h = level[i] - g.floor as i64 * F;
        *r = vol[i] > 0
            && !g.open_below
            && h > 0
            && h <= DEEP * F
            && (rest_d[i] == FAR || rest_d[i] as i64 * F > k * h)
            && !f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                .iter()
                .any(|&e| {
                    let l = (e >> 1) as usize;
                    matches!(f.links[l].kind, Kind::X | Kind::Z) && fast(l)
                });
    });
}

/// Whether a face's flux `q` (per substep of `k`) over open area `a`
/// runs faster than the rest speed: `|Q| k S 1000 > speed 16 A`.
pub(crate) fn fast(q: i64, a: i64, k: u32, p: &FluidParams) -> bool {
    faster(q, a, k, p, REST_SPEED_MM_S)
}

/// Whether a face's flux `q` (per substep of `k`) over open area `a`
/// runs faster than the quiet speed: water slower moves too little to
/// see, so the quiet clock counts it still (water.md "Rest and settling").
pub(crate) fn moving(q: i64, a: i64, k: u32, p: &FluidParams) -> bool {
    faster(q, a, k, p, QUIET_SPEED_MM_S)
}

/// `|Q| k S 1000 > speed 16 A`: the face's speed `|Q| k S / A` voxels a
/// second against `speed` mm/s, 16 voxels a metre.
fn faster(q: i64, a: i64, k: u32, p: &FluidParams, speed: i128) -> bool {
    let ks = (k.max(1) as i128) * (p.steps_per_second.max(1) as i128) * 1000;
    a > 0 && (q.abs() as i128) * ks > speed * 16 * a as i128
}

/// The X and Z neighbours of span `i` across a face open over its floor
/// whose floor is its own too (ground of the same height; `flat` per
/// link).
fn flat_beside<'a>(f: &'a Flat, flat: &'a [bool], i: usize) -> impl Iterator<Item = usize> + 'a {
    f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
        .iter()
        .filter_map(move |&e| {
            let l = &f.links[(e >> 1) as usize];
            let j = (if e & 1 == 1 { l.a } else { l.b }) as usize;
            flat[(e >> 1) as usize].then_some(j)
        })
}

/// Whether span `i` has lower water or ground beside it for water of
/// floor `y` standing at `lv`: a neighbour across an open face whose
/// floor is under `y` and whose level is under `lv`, a body under its
/// floor, or an opening under it.
fn lower_beside(f: &Flat, level: &[i64], layer: &[LayerHint], i: usize, y: i32, lv: i64) -> bool {
    let n = f.spans();
    if f.geo[i].open_below {
        return true;
    }
    f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
        .iter()
        .any(|&e| {
            let k = (e >> 1) as usize;
            let l = &f.links[k];
            let j = (if e & 1 == 1 { l.a } else { l.b }) as usize;
            match l.kind {
                Kind::X | Kind::Z if j < n => {
                    f.geo[j].floor < y
                        && level[j] < lv
                        && area_peek(l.y_lo, &l.faces, lv, &layer[k]).0 > 0
                }
                Kind::Side | Kind::Down => j >= n && level[j] < y as i64 * F,
                _ => false,
            }
        })
}
