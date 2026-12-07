//! The columns' part of the flow consumers read (`core/flow.rs`): every wet
//! span with its geometry, level and velocity, the velocity from its faces'
//! fluxes.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};

use rayon::prelude::*;

use super::Columns;
use super::tile::{self, TKey};
use crate::water::FILL;

/// Awake tiles past which the flow's faces are summed on the pool.
const PAR_TILES: usize = 16;
/// Tiles a pool task gathers the wet spans of.
const SPAN_RUN: usize = 16;

/// The largest Froude number a span's velocity is shown at: the speed
/// is at most `MAX_FROUDE * sqrt(g d)` for its depth `d` (at least a
/// voxel). The flux over the open area of a film a fill unit deep can
/// otherwise read as hundreds of m/s (flinging spray into the sky and
/// launching floating objects); a steep shallow flow runs at a Froude
/// number of 2 to 3.
pub(crate) const MAX_FROUDE: f32 = 3.0;

/// Velocity `vel` (m/s) of a span standing at `level` over `floor`,
/// capped as [`MAX_FROUDE`] says.
pub(crate) fn capped(vel: [f32; 2], floor: i32, level: i64) -> [f32; 2] {
    let depth_m = ((level - floor as i64 * FILL as i64) as f32 / FILL as f32).max(1.0) / 16.0;
    let max = MAX_FROUDE * (9.81 * depth_m).sqrt();
    let speed = (vel[0] * vel[0] + vel[1] * vel[1]).sqrt();
    if speed <= max {
        vel
    } else {
        let k = max / speed;
        [vel[0] * k, vel[1] * k]
    }
}

/// One wet span as the flow consumers see it.
#[derive(Debug, Clone)]
pub(crate) struct SpanFlow {
    /// Its tile and cell.
    pub(crate) tile: TKey,
    pub(crate) cell: u8,
    /// Its lowest layer and open sub-columns per layer.
    pub(crate) floor: i32,
    pub(crate) masks: Arc<[u16]>,
    /// Its level, fill units above `y = 0`.
    pub(crate) level: i64,
    /// Its horizontal velocity (x, z), m/s.
    pub(crate) vel: [f32; 2],
}

impl SpanFlow {
    /// Whether open voxel `(bit, y)` of its cell is under its level.
    pub(crate) fn wet(&self, bit: u32, y: i32) -> bool {
        let i = y - self.floor;
        i >= 0
            && (y as i64) * (FILL as i64) < self.level
            && self
                .masks
                .get(i as usize)
                .is_some_and(|m| (m >> bit) & 1 != 0)
    }
}

impl Columns {
    /// Every wet span (frozen tiles too) in key order (tile, cell,
    /// span) into `out`, its velocity the flux over the open area of its
    /// faces along each axis, summed in integers (the order cannot
    /// change it) at `sps` water steps a second, [`capped`] by its depth;
    /// `acc` and `base` are scratch.
    pub(crate) fn flow_into(
        &self,
        sps: u32,
        out: &mut Vec<SpanFlow>,
        acc: &mut Vec<[AtomicI64; 4]>,
        base: &mut Vec<u32>,
    ) {
        #[cfg(test)]
        let expected = tests::reference(self, sps);
        acc.clear();
        base.clear();
        if self.tiles.is_empty() {
            out.clear();
            return;
        }
        // The first span of every cell, tile by tile in key order.
        let keys: Vec<TKey> = self.tiles.keys().copied().collect();
        let mut n = 0u32;
        for t in self.tiles.values() {
            for c in 0..tile::CELLS {
                base.push(n);
                n += t.cells.get(c).map_or(0, Vec::len) as u32;
            }
            base.push(n);
        }
        acc.resize_with(n as usize, Default::default);
        let index = |k: TKey, c: u8, i: u8| -> Option<usize> {
            let ti = keys.binary_search(&k).ok()?;
            Some((base[ti * 65 + c as usize] + i as u32) as usize)
        };
        // A frozen tile's links are outside the solver and froze with no
        // flux, so none of them moves water. The awake tiles' links run on
        // the pool, their sums in integers (25, 000 flowing faces cost 1.1
        // ms on one thread).
        let tiles: Vec<(usize, &tile::Tile)> = self
            .tiles
            .values()
            .enumerate()
            .filter(|(_, t)| !t.frozen)
            .collect();
        let (base, acc_r) = (&*base, &*acc);
        let add = |i: usize, o: usize, flux: i64, a: i64| {
            acc_r[i][o].fetch_add(flux, Relaxed);
            acc_r[i][o + 1].fetch_add(a, Relaxed);
        };
        let faces = |&(ti, t): &(usize, &tile::Tile)| {
            for l in &t.links {
                // Most rested/dry faces carry nothing. Reject them before
                // resolving endpoint geometry or searching another tile.
                if l.neck || l.flux == 0 {
                    continue;
                }
                let Some(sa) = t
                    .cells
                    .get(l.a.0 as usize)
                    .and_then(|c| c.get(l.a.1 as usize))
                else {
                    continue;
                };
                let same = l.b.0 == keys[ti];
                let other = if same {
                    Some(t)
                } else {
                    self.tiles.get(&l.b.0)
                };
                let Some(sb) = other
                    .and_then(|o| o.cells.get(l.b.1 as usize))
                    .and_then(|c| c.get(l.b.2 as usize))
                else {
                    continue;
                };
                if sa.volume == 0 && sb.volume == 0 {
                    continue;
                }
                let (a, _) =
                    super::faces::area_peek(l.y_lo, &l.faces, sa.level.max(sb.level), &l.layer);
                if a <= 0 {
                    continue;
                }
                let ia = (base[ti * 65 + l.a.0 as usize] + l.a.1 as u32) as usize;
                let ib = if same {
                    (base[ti * 65 + l.b.1 as usize] + l.b.2 as u32) as usize
                } else {
                    let Some(ib) = index(l.b.0, l.b.1, l.b.2) else {
                        continue;
                    };
                    ib
                };
                let o = if l.z_axis { 2 } else { 0 };
                add(ia, o, l.flux, a);
                add(ib, o, l.flux, a);
            }
        };
        if tiles.len() >= PAR_TILES {
            tiles.par_iter().with_min_len(8).for_each(faces);
        } else {
            tiles.iter().for_each(faces);
        }
        // Voxels a substep to m/s: the substeps of a step, the steps of a
        // second, 16 voxels a metre.
        let scale = self.work.substeps.max(1) as f32 * sps as f32 / 16.0;
        let acc = &*acc;
        // Each tile's wet spans, in key order, through `put`.
        let spans = |ti: usize, k: TKey, t: &tile::Tile, put: &mut dyn FnMut(SpanFlow)| {
            for (c, spans) in t.cells.iter().enumerate() {
                let first = base[ti * 65 + c] as usize;
                for (j, s) in spans.iter().enumerate() {
                    if s.volume <= 0 {
                        continue;
                    }
                    let a = acc[first + j].each_ref().map(|v| v.load(Relaxed));
                    let u = |q: i64, area: i64| {
                        if area > 0 {
                            q as f32 / area as f32 * scale
                        } else {
                            0.0
                        }
                    };
                    put(SpanFlow {
                        tile: k,
                        cell: c as u8,
                        floor: s.floor,
                        masks: s.masks.clone(),
                        level: s.level,
                        vel: capped([u(a[0], a[1]), u(a[2], a[3])], s.floor, s.level),
                    });
                }
            }
        };
        if keys.len() >= PAR_TILES {
            // On the pool by runs of tiles (one thread spent 0.4 ms on a
            // slope's 19,000 spans), each run's spans written over the last
            // snapshot's in place: the old entries' masks drop on the pool,
            // not one thread (clearing and refilling a 100, 000-span
            // snapshot cost 2 ms of the tick's serial part).
            let all: Vec<(TKey, &tile::Tile)> = self.tiles.iter().map(|(k, t)| (*k, t)).collect();
            let counts: Vec<usize> = all
                .par_chunks(SPAN_RUN)
                .map(|run| {
                    run.iter()
                        .flat_map(|(_, t)| t.cells.iter().flatten())
                        .filter(|s| s.volume > 0)
                        .count()
                })
                .collect();
            let total: usize = counts.iter().sum();
            if out.len() > total {
                out.par_drain(total..);
            }
            let keep = out.len();
            let mut slots: Vec<&mut [SpanFlow]> = Vec::with_capacity(counts.len());
            let mut rest = &mut out[..];
            for &c in &counts {
                let c = c.min(rest.len());
                let (head, tail) = rest.split_at_mut(c);
                slots.push(head);
                rest = tail;
            }
            // Per run: its spans over its slots, the rest (past the old
            // snapshot's length) pushed to a part of its own.
            let parts: Vec<Vec<SpanFlow>> = all
                .par_chunks(SPAN_RUN)
                .zip(slots.into_par_iter())
                .enumerate()
                .map(|(r, (run, slot))| {
                    let mut part = Vec::new();
                    let mut at = 0;
                    let mut put = |v: SpanFlow| {
                        if let Some(o) = slot.get_mut(at) {
                            *o = v;
                        } else {
                            part.push(v);
                        }
                        at += 1;
                    };
                    for (j, &(k, t)) in run.iter().enumerate() {
                        spans(r * SPAN_RUN + j, k, t, &mut put);
                    }
                    part
                })
                .collect();
            debug_assert_eq!(parts.iter().map(Vec::len).sum::<usize>(), total - keep);
            for part in parts {
                out.extend(part);
            }
        } else {
            out.clear();
            for (ti, (k, t)) in self.tiles.iter().enumerate() {
                spans(ti, *k, t, &mut |v| out.push(v));
            }
        }
        #[cfg(test)]
        tests::assert_spans(out, &expected);
    }
}

#[cfg(test)]
#[path = "flow_tests.rs"]
mod tests;
