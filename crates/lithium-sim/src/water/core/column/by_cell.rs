//! The flat form's X and Z faces by their low cell (`ByCell`), so each
//! face finds the faces beside it (the law's across-flow terms) without
//! a search of every face.

use rayon::prelude::*;

use super::geom::{CELL, NONE};
use super::layout::FLink;
use super::tile::{CELLS, TKey, cell_of, origin, tile_of};

/// The X and Z faces but necks by their low cell, for the faces beside
/// them: by tile, cell and axis (the tiles' faces come in that order),
/// then link.
#[derive(Debug, Default)]
pub(super) struct ByCell {
    fine: Vec<((TKey, u8, bool), u32)>,
    /// Per tile with column cell faces, in key order: its key and its
    /// first entry in `slot`.
    tiles: Vec<(TKey, u32)>,
    /// Per such tile, `2 CELLS + 1` entries: the first of `fine` per cell
    /// and axis (`2 c + z`), and the end.
    slot: Vec<u32>,
}

impl ByCell {
    pub(super) fn clear(&mut self) {
        self.fine.clear();
        self.tiles.clear();
        self.slot.clear();
    }

    /// Face `link` of the cell at `(x, z)`.
    pub(super) fn push(&mut self, (x, z): (i32, i32), z_axis: bool, link: u32) {
        let v = glam::IVec3::new(x, 0, z);
        self.fine.push(((tile_of(v), cell_of(v), z_axis), link));
    }

    /// Sorted by cell, then link, and the tiles' slots.
    pub(super) fn sort(&mut self) {
        if !self.fine.is_sorted() {
            self.fine.sort_unstable();
        }
        let mut i = 0;
        while i < self.fine.len() {
            let k = self.fine[i].0.0;
            self.tiles.push((k, self.slot.len() as u32));
            for q in 0..=2 * CELLS as u32 {
                while let Some(e) = self.fine.get(i)
                    && e.0.0 == k
                    && (2 * e.0.1 as u32 + e.0.2 as u32) < q
                {
                    i += 1;
                }
                self.slot.push(i as u32);
            }
        }
    }

    /// Fill fine faces' parallel neighbours. Every tile's four adjacent
    /// tile slots are looked up once; in-tile cells use this tile's slot.
    /// The candidates stay in link order, just as [`Self::of`] yields. The
    /// tiles are searched on the pool (129, 000 faces took 1.5 ms of each
    /// build on one thread).
    pub(super) fn fine_besides(&self, links: &mut [FLink], verify: bool) {
        let found: Vec<Vec<(u32, [u32; 2])>> = self
            .tiles
            .par_iter()
            .map(|&(k, base)| self.tile_besides(k, base, links, verify))
            .collect();
        for (i, beside) in found.into_iter().flatten() {
            links[i as usize].beside = beside;
        }
    }

    /// [`Self::fine_besides`] of the tile `k` whose slots start at `base`.
    fn tile_besides(
        &self,
        k: TKey,
        base: u32,
        links: &[FLink],
        verify: bool,
    ) -> Vec<(u32, [u32; 2])> {
        let mut out = Vec::new();
        let adjacent = [
            (k.0, k.1 - 1),
            (k.0, k.1 + 1),
            (k.0 - 1, k.1),
            (k.0 + 1, k.1),
        ]
        .map(|q| {
            self.tiles
                .binary_search_by_key(&q, |e| e.0)
                .ok()
                .map(|i| self.tiles[i].1)
        });
        let first = self.slot[base as usize] as usize;
        let end = self.slot[base as usize + 2 * CELLS] as usize;
        for &((_, c, z_axis), i) in &self.fine[first..end] {
            let l = &links[i as usize];
            let (lo, hi) = (l.y_lo, l.y_lo + l.len as i32);
            let (cx, cz) = (c % 8, c / 8);
            let near = if z_axis {
                [
                    if cx > 0 {
                        (Some(base), c - 1)
                    } else {
                        (adjacent[0], c + 7)
                    },
                    if cx < 7 {
                        (Some(base), c + 1)
                    } else {
                        (adjacent[1], c - 7)
                    },
                ]
            } else {
                [
                    if cz > 0 {
                        (Some(base), c - 8)
                    } else {
                        (adjacent[2], c + 56)
                    },
                    if cz < 7 {
                        (Some(base), c + 8)
                    } else {
                        (adjacent[3], c - 56)
                    },
                ]
            };
            let mut beside = [NONE; 2];
            for (j, (tile, next_cell)) in near.into_iter().enumerate() {
                if let Some(tile) = tile {
                    let q = tile as usize + 2 * next_cell as usize + z_axis as usize;
                    let (a, b) = (self.slot[q] as usize, self.slot[q + 1] as usize);
                    beside[j] = self.fine[a..b]
                        .iter()
                        .map(|e| e.1)
                        .find(|&c| {
                            let o = &links[c as usize];
                            o.y_lo < hi && lo < o.y_lo + o.len as i32
                        })
                        .unwrap_or(NONE);
                }
                if verify {
                    let (x, z) = origin(k, c);
                    let (nx, nz) = if z_axis {
                        (x + if j == 0 { -CELL } else { CELL }, z)
                    } else {
                        (x, z + if j == 0 { -CELL } else { CELL })
                    };
                    let expected = self
                        .of((nx, nz), z_axis)
                        .find(|&c| {
                            let o = &links[c as usize];
                            o.y_lo < hi && lo < o.y_lo + o.len as i32
                        })
                        .unwrap_or(NONE);
                    assert_eq!(beside[j], expected, "fine beside {k:?} link {i} side {j}");
                }
            }
            out.push((i, beside));
        }
        out
    }

    /// The faces of the cell at `(x, z)`, in link order.
    pub(super) fn of(&self, (x, z): (i32, i32), z_axis: bool) -> impl Iterator<Item = u32> + '_ {
        let v = glam::IVec3::new(x, 0, z);
        let range = match self.tiles.binary_search_by_key(&tile_of(v), |e| e.0) {
            Ok(t) => {
                let q = (self.tiles[t].1 + 2 * cell_of(v) as u32 + z_axis as u32) as usize;
                self.slot[q] as usize..self.slot[q + 1] as usize
            }
            Err(_) => 0..0,
        };
        self.fine[range].iter().map(|e| e.1)
    }
}
