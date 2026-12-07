//! Placed water into the columns: the voxels standing more than the least
//! drop over their span's water fall as vertical streams from the lowest of
//! them, the rest goes to its spans at once. The voxels are sorted brick by
//! brick on the pool and the new streams' arcs traced there (a 2, 300 m³
//! box of placed water, 9.4 million voxels in 18, 432 bricks, took 200 ms
//! of one tick one voxel and one stream at a time).

use std::collections::BTreeMap;

use glam::IVec3;
use lithium_core::World;
use rayon::prelude::*;

use super::tile::{TKey, Tile, cell_of, sub_of, tile_of};
use super::{Columns, F, Reader};
use crate::water::Ledger;
use crate::water::core::body::flood::{BKey, Cells, unbkey};
use crate::water::core::body::{Bodies, Woken};
use crate::water::core::fall::arc::{Q, Trace, trace};
use crate::water::core::fall::{LipKey, Streams, TRACE_GRAIN, lip_key};

/// A cell's falling placed voxels of one span floor (cell z, cell x,
/// floor): the lowest of them and their fill.
type FallRun = ((i32, i32, i32), (IVec3, i64));

/// Fewest bricks of placed water a pool task sorts.
const PLACED_GRAIN: usize = 64;

impl Columns {
    /// Placed water (just cleared from the world, `w`): the voxels standing
    /// more than `min_drop` over the water (or floor) of the span holding
    /// them fall, cell by cell, as a vertical stream from the lowest of
    /// them at water step `now` (they land after the fall time); the rest
    /// goes to its spans at once ([`Columns::take_in`]). Returns the fill
    /// no span took.
    #[allow(clippy::too_many_arguments)] // the intake's borrowed context
    pub(crate) fn take_placed(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        w: &Woken,
        streams: &mut Streams,
        now: u64,
        min_drop: i64,
        g: i64,
        ledger: &mut Ledger,
    ) -> i64 {
        // Make the spans (the tiles over the voxels) first.
        for (k, rows) in self.reach_cells(world, water, &w.cells) {
            self.cover_rows(k, &rows);
        }
        self.rebuild(world, water, bodies, ledger);
        // Per brick on the pool, then per span in key order: the falling
        // voxels' count and the lowest of them (the lowest and the sum do
        // not depend on the order; a map entry and two span searches a
        // voxel cost 18 ms for the flood's 660, 000 placed voxels; a box of
        // 9.4 million took 48 ms brick by brick).
        let bricks: Vec<(&BKey, &[u64; 8])> = w.cells.iter().collect();
        let tiles = &self.tiles;
        let parts: Vec<([u64; 8], Vec<FallRun>)> = bricks
            .par_iter()
            .with_min_len(PLACED_GRAIN)
            .map(|&(k, m)| placed_brick(tiles, unbkey(*k), m, min_drop))
            .collect();
        let mut falling: BTreeMap<(i32, i32, i32), (IVec3, i64)> = BTreeMap::new();
        let mut now_in = Cells::new();
        for (&(k, _), (stay, near)) in bricks.iter().zip(parts) {
            if stay.iter().any(|&m| m != 0) {
                now_in.insert(*k, stay);
            }
            for (c, (v, n)) in near {
                let e = falling.entry(c).or_insert((v, 0));
                if (v.y, v.z, v.x) < (e.0.y, e.0.z, e.0.x) {
                    e.0 = v;
                }
                e.1 += n;
            }
        }
        let falls: i64 = falling.values().map(|e| e.1).sum();
        let rest = Woken {
            fill: w.fill - falls,
            cells: now_in,
            top: None,
        };
        let lost = if rest.cells.is_empty() {
            rest.fill
        } else {
            self.take_in(world, water, bodies, &rest, ledger)
        };
        // The new streams' arcs are traced on the pool (one stream per
        // lowest voxel, so no two pours share one).
        let pours: Vec<(LipKey, [i64; 3], i64)> = falling
            .into_values()
            .map(|(v, fill)| {
                let from = [
                    v.x as i64 * Q + Q / 2,
                    v.y as i64 * Q + Q / 2,
                    v.z as i64 * Q + Q / 2,
                ];
                (lip_key(v, 4), from, fill)
            })
            .collect();
        let shared = &*streams;
        let mut arcs: Vec<Option<Trace>> = pours
            .par_iter()
            .with_min_len(TRACE_GRAIN)
            .map_init(
                || Reader::new(world, water),
                |rd, &(key, from, _)| {
                    let traces = shared.traces(key, from, [0; 3]);
                    traces.then(|| trace(rd, from, [0; 3], g))
                },
            )
            .collect();
        let surface = |p: IVec3| self.span_at(p).map(|s| s.level);
        for (&(key, from, fill), arc) in pours.iter().zip(&mut arcs) {
            let arc = || arc.take().expect("a pour that traces has its arc");
            streams.pour_arc(key, from, [0; 3], 16, fill, now, g, &surface, arc);
        }
        lost
    }
}

/// Brick `gb`'s placed voxels `m` (see [`Columns::take_placed`]): those
/// staying, and per cell and span floor the falling ones' lowest and
/// fill.
fn placed_brick(
    tiles: &BTreeMap<TKey, Tile>,
    gb: IVec3,
    m: &[u64; 8],
    min_drop: i64,
) -> ([u64; 8], Vec<FallRun>) {
    let mut stay = [0u64; 8];
    let mut near: Vec<FallRun> = Vec::new();
    // A brick lies in one tile.
    let tile = tiles.get(&tile_of(gb * 8));
    let mut last: Option<(u8, usize)> = None;
    for (z, &row) in m.iter().enumerate() {
        let mut bits = row;
        while bits != 0 {
            let b = bits.trailing_zeros();
            bits &= bits - 1;
            let v = gb * 8 + IVec3::new((b & 7) as i32, (b >> 3) as i32, z as i32);
            let (bit, c) = (sub_of(v), cell_of(v));
            let span = tile.and_then(|t| {
                let spans = t.cells.get(c as usize)?;
                let j = match last {
                    Some((lc, j)) if lc == c && spans[j].has(bit, v.y) => j,
                    _ => spans.iter().position(|s| s.has(bit, v.y))?,
                };
                last = Some((c, j));
                Some(&spans[j])
            });
            match span.filter(|s| v.y as i64 * F - s.level > min_drop) {
                Some(s) => {
                    let key = (v.z.div_euclid(4), v.x.div_euclid(4), s.floor);
                    match near.iter_mut().find(|e| e.0 == key) {
                        Some(e) => {
                            if (v.y, v.z, v.x) < (e.1.0.y, e.1.0.z, e.1.0.x) {
                                e.1.0 = v;
                            }
                            e.1.1 += F;
                        }
                        None => near.push((key, (v, F))),
                    }
                }
                None => stay[z] |= 1 << b,
            }
        }
    }
    (stay, near)
}
