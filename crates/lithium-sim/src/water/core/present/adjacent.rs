//! The wet spans' neighbours across their cells' faces, found once per flow
//! snapshot for the drawing and the presentation events (presentation
//! only). Each span looks across its four sides through a table of each
//! tile's cells (the snapshot is in key order, so a cell's spans are
//! contiguous): no search per span and side, and every span alone, so the
//! spans go in parallel in the tick.

use rayon::prelude::*;

use super::faces;
use crate::water::core::column::flow::SpanFlow;
use crate::water::core::column::geom::TILE;
use crate::water::core::column::tile::{self, TKey};

/// Cells of a tile.
const CELLS: usize = (TILE * TILE) as usize;

/// Per wet span of a snapshot: its neighbours' levels and whether it
/// foams for its drop (see the module docs). Scratch kept between ticks.
#[derive(Debug, Default)]
pub(crate) struct Adjacent {
    /// The tiles holding wet spans, key order.
    tiles: Vec<TKey>,
    /// Per tile of `tiles`, per cell: its spans' range in the snapshot.
    cells: Vec<[(u32, u32); CELLS]>,
    /// Per tile of `tiles`: the index of the tile across each side (-x,
    /// +x, -z, +z; `u32::MAX`: none holds wet spans).
    near: Vec<[u32; 4]>,
    /// Per span: its tile's index in `tiles`.
    tile: Vec<u32>,
    /// Per span: the level of the neighbour cell's span across each side
    /// (-x, +x, -z, +z) that shares an open face with it, the nearest to
    /// its own level when several do.
    pub(crate) sides: Vec<[Option<i64>; 4]>,
    /// Per span: the index in the snapshot of the span whose level
    /// `sides` holds across each side (`u32::MAX`: none), for the
    /// surface's corners (`core/heights.rs`).
    pub(crate) near_span: Vec<[u32; 4]>,
    /// Per span: its surface drops the asked drop (the drawing's foam
    /// drop, [`super::FOAM_DROP`] by default) or more to a span it
    /// shares a face with (all false unless asked for).
    pub(crate) steep: Vec<bool>,
}

impl Adjacent {
    /// Find the neighbours of `spans` (wet, key order), the drops of
    /// `drop` fill units or more when it is given; `par`: on the current
    /// rayon pool.
    pub(crate) fn build(&mut self, spans: &[SpanFlow], drop: Option<i64>, par: bool) {
        self.index(spans);
        self.steep.clear();
        self.steep.resize(spans.len(), false);
        self.sides.clear();
        self.sides.resize(spans.len(), [None; 4]);
        self.near_span.clear();
        self.near_span.resize(spans.len(), [u32::MAX; 4]);
        let (tiles, cells, near, tile) = (&self.tiles, &self.cells, &self.near, &self.tile);
        type Out<'a> = ((&'a mut [Option<i64>; 4], &'a mut [u32; 4]), &'a mut bool);
        let span = |(i, ((sides, near_span), steep)): (usize, Out)| {
            let a = &spans[i];
            let t = tile[i] as usize;
            for (axis, z_axis) in [(0, false), (1, true)] {
                for plus in [false, true] {
                    let (k, c) = if plus {
                        tile::next_cell(a.tile, a.cell, z_axis)
                    } else {
                        tile::prev_cell(a.tile, a.cell, z_axis)
                    };
                    let side = 2 * axis + plus as usize;
                    let n = if k == a.tile {
                        t
                    } else {
                        near[t][side] as usize
                    };
                    let (from, to) = cells.get(n).map_or((0, 0), |cs| cs[c as usize]);
                    for (j, b) in spans
                        .iter()
                        .enumerate()
                        .take(to as usize)
                        .skip(from as usize)
                    {
                        let open = if plus {
                            faces(a, b, z_axis)
                        } else {
                            faces(b, a, z_axis)
                        };
                        if !open {
                            continue;
                        }
                        if drop.is_some_and(|d| (a.level - b.level).abs() >= d) {
                            *steep = true;
                        }
                        let best = (&mut sides[side], &mut near_span[side]);
                        nearest(best, a.level, (b.level, j as u32));
                    }
                }
            }
            debug_assert_eq!(tiles[t], a.tile);
        };
        if par {
            let sides = self.sides.par_iter_mut().zip(self.near_span.par_iter_mut());
            let each = sides.zip(self.steep.par_iter_mut());
            each.enumerate().with_min_len(256).for_each(span);
        } else {
            let sides = self.sides.iter_mut().zip(self.near_span.iter_mut());
            let each = sides.zip(self.steep.iter_mut());
            each.enumerate().for_each(span);
        }
    }

    /// The table of each tile's cells, each tile's neighbours and each
    /// span's tile.
    fn index(&mut self, spans: &[SpanFlow]) {
        self.tiles.clear();
        self.cells.clear();
        self.tile.clear();
        for (i, s) in spans.iter().enumerate() {
            if self.tiles.last() != Some(&s.tile) {
                self.tiles.push(s.tile);
                self.cells.push([(0, 0); CELLS]);
            }
            self.tile.push(self.tiles.len() as u32 - 1);
            if let Some(cells) = self.cells.last_mut() {
                let r = &mut cells[s.cell as usize];
                if r.0 == r.1 {
                    r.0 = i as u32;
                }
                r.1 = i as u32 + 1;
            }
        }
        let at = |k: TKey| self.tiles.binary_search(&k).map_or(u32::MAX, |t| t as u32);
        let near: Vec<[u32; 4]> = self
            .tiles
            .iter()
            .map(|&(tz, tx)| {
                [
                    at((tz, tx - 1)),
                    at((tz, tx + 1)),
                    at((tz - 1, tx)),
                    at((tz + 1, tx)),
                ]
            })
            .collect();
        self.near = near;
    }
}

/// Keep in `best` the level nearer to `own` of `best` and `level` (the
/// lower one on a tie of distances, the first met on equal levels), and
/// the index of its span.
fn nearest(best: (&mut Option<i64>, &mut u32), own: i64, (level, index): (i64, u32)) {
    let key = |l: i64| ((l - own).abs(), l);
    if best.0.is_none_or(|b| key(level) < key(b)) {
        *best.0 = Some(level);
        *best.1 = index;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use glam::IVec3;

    use super::*;
    use crate::water::FILL;
    use crate::water::core::column::geom::CELL;
    use crate::water::core::column::tile::{cell_of, tile_of};
    use crate::water::core::present::FOAM_DROP;

    /// The neighbour level of `spans[i]` across one side, by a search of
    /// every span (reference O(n) neighbour lookup).
    fn side(spans: &[SpanFlow], i: usize, z_axis: bool, plus: bool) -> Option<i64> {
        let s = &spans[i];
        let (x, z) = tile::origin(s.tile, s.cell);
        let d = if plus { CELL } else { -CELL };
        let v = if z_axis {
            IVec3::new(x, 0, z + d)
        } else {
            IVec3::new(x + d, 0, z)
        };
        let (k, c) = (tile_of(v), cell_of(v));
        spans
            .iter()
            .filter(|b| (b.tile, b.cell) == (k, c))
            .filter(|b| {
                if plus {
                    faces(s, b, z_axis)
                } else {
                    faces(b, s, z_axis)
                }
            })
            .map(|b| b.level)
            .min_by_key(|&l| ((l - s.level).abs(), l))
    }

    #[test]
    fn the_sweep_finds_what_a_search_of_every_span_finds() {
        let f = FILL as i64;
        for seed in 0..40u64 {
            let mut n = 0u64;
            let mut rand = |m: u64| {
                n += 1;
                lithium_core::hash::mix64(seed << 32 ^ n) % m
            };
            let mut spans = Vec::new();
            for tz in -1..1 {
                for tx in -1..1 {
                    for cell in 0..CELLS as u8 {
                        if rand(3) == 0 {
                            continue;
                        }
                        let mut floor = rand(4) as i32 - 2;
                        for _ in 0..1 + rand(2) {
                            let layers = 1 + rand(6) as usize;
                            let masks: Vec<u16> =
                                (0..layers).map(|_| rand(1 << 16) as u16 | 1).collect();
                            let level = floor as i64 * f + rand(layers as u64 * f as u64) as i64;
                            spans.push(SpanFlow {
                                tile: (tz, tx),
                                cell,
                                floor,
                                masks: Arc::from(masks),
                                level,
                                vel: [0.0; 2],
                            });
                            floor += layers as i32 + 1;
                        }
                    }
                }
            }
            let mut a = Adjacent::default();
            a.build(&spans, Some(FOAM_DROP), seed % 2 == 0);
            for i in 0..spans.len() {
                let want = [
                    side(&spans, i, false, false),
                    side(&spans, i, false, true),
                    side(&spans, i, true, false),
                    side(&spans, i, true, true),
                ];
                assert_eq!(a.sides[i], want, "seed {seed}, span {i}");
                for (side, &level) in want.iter().enumerate() {
                    let j = a.near_span[i][side];
                    let Some(level) = level else {
                        assert_eq!(j, u32::MAX, "seed {seed}, span {i}, side {side}");
                        continue;
                    };
                    let b = &spans[j as usize];
                    let (z_axis, plus) = (side >= 2, side % 2 == 1);
                    let cell = if plus {
                        tile::next_cell(spans[i].tile, spans[i].cell, z_axis)
                    } else {
                        tile::prev_cell(spans[i].tile, spans[i].cell, z_axis)
                    };
                    assert_eq!((b.tile, b.cell), cell, "seed {seed}, span {i}, side {side}");
                    assert_eq!(b.level, level, "seed {seed}, span {i}, side {side}");
                    let open = if plus {
                        faces(&spans[i], b, z_axis)
                    } else {
                        faces(b, &spans[i], z_axis)
                    };
                    assert!(open, "seed {seed}, span {i}, side {side}");
                }
                let steep = want
                    .iter()
                    .flatten()
                    .any(|&l| (l - spans[i].level).abs() >= FOAM_DROP);
                // A steep side is one face's drop; the nearest level per
                // side may hide another, so check the drop directly.
                let any_drop = spans.iter().enumerate().any(|(j, b)| {
                    j != i
                        && [false, true].iter().any(|&z| {
                            let (k, c) = tile::next_cell(spans[i].tile, spans[i].cell, z);
                            let (k2, c2) = tile::next_cell(b.tile, b.cell, z);
                            let a_to_b = (b.tile, b.cell) == (k, c) && faces(&spans[i], b, z);
                            let b_to_a = (spans[i].tile, spans[i].cell) == (k2, c2)
                                && faces(b, &spans[i], z);
                            (a_to_b || b_to_a) && (spans[i].level - b.level).abs() >= FOAM_DROP
                        })
                });
                assert_eq!(a.steep[i], any_drop, "seed {seed}, span {i}");
                assert!(!steep || any_drop);
            }
        }
    }
}
