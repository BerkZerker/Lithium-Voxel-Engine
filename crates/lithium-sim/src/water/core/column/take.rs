//! A woken body's or placed water's fill into the spans holding its voxels
//! ([`Columns::take_in`]'s last part): the voxels in runs of a cell's row,
//! not one at a time.
//!
//! The voxels go in voxel order (brick by brick in key order, then row
//! `z`, layer `y`, `x`), voxel `i` of `n` taking its layer's fill (a full
//! voxel, or the woken level's part in its top layer), plus `per` and
//! one more when `i < rest` (the body held more than its voxels), less
//! the fill it held less, taken off the last voxels first. A span takes
//! the sum over its voxels, so the voxels of a run in one cell row and
//! layer (consecutive in that order) go in together: the spans' volumes
//! are the same integers a voxel at a time gives.

use glam::IVec3;

use super::tile::{TKey, Tile, cell_of, tile_of};
use super::{Columns, F};
use crate::water::core::body::Woken;
use crate::water::core::body::flood::unbkey;

/// The fill of voxels `i0..i0 + n` (all in layer `y`) before the cut.
struct Share {
    top: Option<(i32, i64)>,
    per: i64,
    rest: usize,
}

impl Share {
    fn each(&self, y: i32) -> i64 {
        match self.top {
            Some((t, part)) if y == t => part,
            _ => F,
        }
    }

    fn run(&self, y: i32, i0: usize, n: usize) -> i64 {
        let extra = self.rest.saturating_sub(i0).min(n);
        n as i64 * (self.each(y) + self.per) + extra as i64
    }
}

impl Columns {
    /// `w`'s fill into the spans holding its voxels (see the module docs;
    /// the tiles are built). Returns the fill no span took; the spans'
    /// levels are set again.
    pub(super) fn add_woken(&mut self, w: &Woken) -> i64 {
        // The voxels and their fill before the cut.
        let (mut n, mut top_n) = (0usize, 0i64);
        for (k, m) in &w.cells {
            n += m.iter().map(|x| x.count_ones() as usize).sum::<usize>();
            if let Some((ty, _)) = w.top
                && k.1 == ty >> 3
            {
                let ly = ty & 7;
                top_n += m
                    .iter()
                    .map(|x| ((x >> (8 * ly)) & 0xFF).count_ones() as i64)
                    .sum::<i64>();
            }
        }
        let held = n as i64 * F + w.top.map_or(0, |(_, part)| top_n * (part - F));
        let short = held - w.fill;
        let nn = n.max(1) as i64;
        let share = Share {
            top: w.top,
            per: if short < 0 { -short / nn } else { 0 },
            rest: if short < 0 { (-short % nn) as usize } else { 0 },
        };
        // The cut off the last voxels: voxel `tail + j` gives up `cuts[j]`.
        let mut cuts: Vec<i64> = Vec::new();
        let mut tail = n;
        if short > 0 {
            let mut left = short;
            'back: for (k, m) in w.cells.iter().rev() {
                let gb = unbkey(*k);
                for &word in m.iter().rev() {
                    let mut bits = word;
                    while bits != 0 {
                        let b = 63 - bits.leading_zeros();
                        bits &= !(1u64 << b);
                        tail -= 1;
                        let f = share.each(gb.y * 8 + (b >> 3) as i32);
                        let cut = left.min(f);
                        cuts.push(cut);
                        left -= cut;
                        if left == 0 {
                            break 'back;
                        }
                    }
                }
            }
            cuts.reverse();
        }
        let cut_of = |i: usize| if i >= tail { cuts[i - tail] } else { 0 };
        let mut lost = 0;
        let mut touched: Vec<(TKey, u8, usize)> = Vec::new();
        let mut here: Vec<(u8, usize)> = Vec::new();
        let mut i = 0usize;
        for (k, m) in &w.cells {
            let gb = unbkey(*k);
            let base = gb * 8;
            let tk = tile_of(base);
            let mut tile: Option<&mut Tile> = self.tiles.get_mut(&tk);
            // The spans this brick's voxels went to (a brick lies in one
            // tile: a few cells' spans).
            here.clear();
            for (z, &word) in m.iter().enumerate() {
                if word == 0 {
                    continue;
                }
                let sz = 4 * (z as u32 & 3);
                for ly in 0..8 {
                    let byte = (word >> (8 * ly)) & 0xFF;
                    if byte == 0 {
                        continue;
                    }
                    let y = base.y + ly;
                    for h in 0..2 {
                        let nib = ((byte >> (4 * h)) & 0xF) as u16;
                        if nib == 0 {
                            continue;
                        }
                        let cnt = nib.count_ones() as usize;
                        let v0 = base + IVec3::new(4 * h, ly, z as i32);
                        let c = cell_of(v0);
                        let Some(spans) = tile
                            .as_deref_mut()
                            .and_then(|t| t.cells.get_mut(c as usize))
                        else {
                            for j in 0..cnt {
                                lost += share.run(y, i + j, 1) - cut_of(i + j);
                            }
                            i += cnt;
                            continue;
                        };
                        let mask = nib << sz;
                        let whole = if i + cnt <= tail {
                            spans.iter().position(|s| {
                                let li = y - s.floor;
                                li >= 0
                                    && s.masks
                                        .get(li as usize)
                                        .is_some_and(|&mm| mm & mask == mask)
                            })
                        } else {
                            None
                        };
                        match whole {
                            Some(j) => {
                                spans[j].volume += share.run(y, i, cnt);
                                if !here.contains(&(c, j)) {
                                    here.push((c, j));
                                }
                                i += cnt;
                            }
                            None => {
                                let mut bits = nib;
                                while bits != 0 {
                                    let bx = bits.trailing_zeros();
                                    bits &= bits - 1;
                                    let f = share.run(y, i, 1) - cut_of(i);
                                    let bit = bx + sz;
                                    match spans.iter().position(|s| s.has(bit, y)) {
                                        Some(j) => {
                                            spans[j].volume += f;
                                            if !here.contains(&(c, j)) {
                                                here.push((c, j));
                                            }
                                        }
                                        None => lost += f,
                                    }
                                    i += 1;
                                }
                            }
                        }
                    }
                }
            }
            touched.extend(here.iter().map(|&(c, j)| (tk, c, j)));
        }
        touched.sort_unstable();
        touched.dedup();
        for (k, c, j) in touched {
            let wake_boundary = self.beside_frozen(k);
            if let Some(s) = self.tiles.get_mut(&k).map(|t| &mut t.cells[c as usize][j]) {
                if wake_boundary {
                    s.quiet = 0;
                }
                // The level the bodies' reads see until the next step.
                s.level = s.level_of(s.volume);
            }
        }
        lost
    }
}
