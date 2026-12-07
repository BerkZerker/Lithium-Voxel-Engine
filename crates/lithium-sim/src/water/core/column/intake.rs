//! Water entering the columns from outside the solver: placed water and a
//! woken body's water at the spans now holding their voxels, spill excess
//! at its spill point, and placed water standing over its span's water by
//! more than the least drop into a vertical fall stream from its lowest
//! voxel (it lands after the fall time).

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use lithium_core::World;

use super::geom::face_floor;
use super::tile::{TKey, cell_of, origin, sub_of, tile_of, voxel};
use super::{Columns, F, Reader};
use crate::keymap::{KeyMap, KeySet};
use crate::water::Ledger;
use crate::water::core::body::flood::unbkey;
use crate::water::core::body::{Bodies, Woken};
use crate::water::core::fall::arc::Q;
use crate::water::core::fall::{Streams, lip_key};

/// A sheet this thin over its floor (fill units per sub-column) given water
/// from outside the columns starts its quiet time again.
const SETTLE_FED: i64 = F / 4;

/// The most a spill raises the spans it lands in over its spill voxel
/// (voxels): a larger spill spreads to the spans beside.
pub(crate) const SPILL_MOUND: i32 = 8;

/// The spans a spill's spread walked, (tile, cell, span index), in the
/// order it walked them.
type Reached = Vec<(TKey, u8, u8)>;

/// One side of a span for a spill's spread walk: the tile beside it
/// when that is not built yet, else the cell beside it and the spans
/// there sharing open faces with it, each with the first layer they do.
enum Side {
    Missing(TKey),
    Spans(TKey, u8, Vec<(u8, i32)>),
}

/// A spread's sides by tile and (cell, span), kept over its rounds while no
/// build makes their tiles again (every round walked from the spill point
/// building every face again, 58-77 ms a spill).
type Near = KeyMap<TKey, KeyMap<(u8, u8), [Side; 4]>>;

/// Rounds of a spill's spread that make the tiles at its edge.
const SPILL_ROUNDS: u32 = 4;

/// Times a spill the spread cannot place under its mound lifts the mound by
/// [`SPILL_MOUND`] and spreads again.
const SPILL_LIFTS: u32 = 8;

impl Columns {
    /// Add `d` fill to the span holding open voxel `v`; its level follows.
    /// A sheet given water (a pour, a spill) starts its quiet time again:
    /// fed from outside the columns, it does not settle into voxels.
    /// Whether a span holds `v`.
    pub(super) fn add_at(&mut self, v: IVec3, d: i64) -> bool {
        let wake_boundary = d > 0 && self.beside_frozen(tile_of(v));
        let (k, c, bit) = (tile_of(v), cell_of(v), sub_of(v));
        let Some(s) = self.tiles.get_mut(&k).and_then(|t| {
            t.cells
                .get_mut(c as usize)?
                .iter_mut()
                .find(|s| s.has(bit, v.y))
        }) else {
            return false;
        };
        s.volume += d;
        s.level = s.level_of(s.volume);
        if d > 0 && (wake_boundary || s.level - s.floor as i64 * F <= SETTLE_FED) {
            s.quiet = 0;
        }
        true
    }

    /// Water voxels just cleared from the world (placed water, a woken
    /// body's) become columns: a voxel's fill (a full voxel, or the
    /// level's part in the woken body's top layer; `w.fill` in all, taken
    /// off the last voxels if it is less) goes to the span now holding
    /// it. Returns the fill no span took (none, unless the voxel is solid
    /// again).
    pub(crate) fn take_in(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        w: &Woken,
        ledger: &mut Ledger,
    ) -> i64 {
        for (k, rows) in self.reach_cells(world, water, &w.cells) {
            self.cover_rows(k, &rows);
        }
        self.rebuild(world, water, bodies, ledger);
        // Water alone leaves the form as it is: the solver loads every
        // span's water at each step (`Columns::load`).
        self.add_woken(w)
    }

    /// `fill` into the span holding open voxel `at` (a body's spill with
    /// nowhere to land). Returns the fill no span took.
    pub(crate) fn take_fill(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        at: IVec3,
        fill: i64,
        ledger: &mut Ledger,
    ) -> i64 {
        if self.span_at(at).is_none() {
            let mut rd = Reader::new(world, water);
            self.reach(&mut rd, at);
            self.rebuild(world, water, bodies, ledger);
        }
        if self
            .span_at(at)
            .is_some_and(|s| fill > s.volume_at((at.y + SPILL_MOUND) as i64 * F) - s.volume)
        {
            let top = (at.y + SPILL_MOUND) as i64 * F;
            return self.spread_fill(world, water, bodies, at, fill, top, ledger);
        }
        if self.add_at(at, fill) { 0 } else { fill }
    }

    /// `fill` from open voxel `at` over the spans beside the one holding
    /// it, none raised over level `top`: a breadth first walk through the
    /// faces open under that height, in a fixed order, making the tiles it
    /// reaches the edge of (at most [`SPILL_ROUNDS`] times), the mound
    /// lifted by [`SPILL_MOUND`] when all it reaches is full to it (at most
    /// [`SPILL_LIFTS`] times); what no span took goes to the span at `at`
    /// (a projected pour's whole excess went into one 4 x 4 cell, a level
    /// thousands of voxels high, and the window grew 8 layers a tick
    /// chasing it, rebuilding every tile at each step; a lake's 13,
    /// 000-voxel spill into a one-voxel strip of column water beside it
    /// stood 800 voxels high in one cell and ran over the scene's rim).
    #[allow(clippy::too_many_arguments)] // the intake's borrowed context
    fn spread_fill(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        at: IVec3,
        fill: i64,
        mound: i64,
        ledger: &mut Ledger,
    ) -> i64 {
        let c0 = (tile_of(at), cell_of(at));
        let mut left = fill;
        let mut round = 0;
        // The last walk's spans and height, while no build since made them
        // stale.
        let mut last: Option<(i64, Reached)> = None;
        let mut near = Near::default();
        let mut seen: KeySet<(TKey, u8, u8)> = KeySet::default();
        while round < SPILL_ROUNDS * SPILL_LIFTS {
            let top = mound + (round / SPILL_ROUNDS) as i64 * SPILL_MOUND as i64 * F;
            round += 1;
            let Some(i0) = self.tiles.get(&c0.0).and_then(|t| {
                let bit = sub_of(at);
                t.cells
                    .get(c0.1 as usize)?
                    .iter()
                    .position(|s| s.has(bit, at.y))
            }) else {
                break;
            };
            // The walk's queue is the spans it reached in order: `head`
            // the next to visit; `seen` for lookups only.
            seen.clear();
            let mut walked: Reached = vec![(c0.0, c0.1, i0 as u8)];
            let mut missing: BTreeSet<TKey> = BTreeSet::new();
            seen.insert((c0.0, c0.1, i0 as u8));
            let mut head = 0;
            while let Some(&(k, c, i)) = walked.get(head) {
                head += 1;
                if left == 0 {
                    break;
                }
                let Some(s) = self
                    .tiles
                    .get(&k)
                    .and_then(|t| t.cells.get(c as usize)?.get(i as usize))
                else {
                    continue;
                };
                let room = (s.volume_at(top) - s.volume).max(0);
                let take = room.min(left);
                if take > 0 {
                    let bit = s.masks.first().map_or(0, |m| m.trailing_zeros());
                    if self.add_at(voxel(k, c, bit, s.floor), take) {
                        left -= take;
                    }
                }
                let sides = near
                    .entry(k)
                    .or_default()
                    .entry((c, i))
                    .or_insert_with(|| self.sides(k, c, i));
                for side in sides.iter() {
                    match side {
                        Side::Missing(nk) => {
                            missing.insert(*nk);
                        }
                        Side::Spans(nk, nc, open) => {
                            // A face opens under the mound over its
                            // first layer's floor.
                            for &(j, y) in open {
                                if (y as i64) * F < top && seen.insert((*nk, *nc, j)) {
                                    walked.push((*nk, *nc, j));
                                }
                            }
                        }
                    }
                }
            }
            if left == 0 {
                break;
            }
            if missing.is_empty() {
                // All it reaches is full to the mound: lift it.
                last = Some((top, walked));
                round = round.next_multiple_of(SPILL_ROUNDS);
                continue;
            }
            last = None;
            // The tiles at its edge, and again.
            let mut rd = Reader::new(world, water);
            for &k in &missing {
                let (x, z) = origin(k, 0);
                self.reach(&mut rd, IVec3::new(x, at.y, z));
            }
            // The tiles it reached, up to the mound.
            let mut reached: BTreeSet<TKey> = walked.iter().map(|w| w.0).collect();
            reached.extend(missing);
            for k in reached {
                self.cover(k, at.y - 1, top.div_euclid(F) as i32 + 2);
            }
            // The tiles the build makes again, and their neighbours,
            // find their sides again; the rest keep theirs.
            for &(z, x) in &self.pending {
                for nk in [(z, x), (z, x - 1), (z, x + 1), (z - 1, x), (z + 1, x)] {
                    near.remove(&nk);
                }
            }
            self.rebuild(world, water, bodies, ledger);
        }
        if left > 0
            && let Some((top, seen)) = last
        {
            left = self.level_fill(&seen, top, left);
        }
        if left > 0 && !self.add_at(at, left) {
            return left;
        }
        0
    }

    /// The sides of span `i` of cell `c` of tile `k` for a spread's walk
    /// (+x, -x, +z, -z).
    fn sides(&self, k: TKey, c: u8, i: u8) -> [Side; 4] {
        let a = &self.tiles[&k].cells[c as usize][i as usize];
        let (x, z) = origin(k, c);
        [(1, false), (-1, false), (1, true), (-1, true)].map(|(dir, z_axis)| {
            let n = if z_axis {
                IVec3::new(x, 0, z + dir * 4)
            } else {
                IVec3::new(x + dir * 4, 0, z)
            };
            let (nk, nc) = (tile_of(n), cell_of(n));
            // A tile made but not built yet holds no cells.
            let Some(cell) = self.tiles.get(&nk).and_then(|t| t.cells.get(nc as usize)) else {
                return Side::Missing(nk);
            };
            let open = cell
                .iter()
                .enumerate()
                .filter_map(|(j, b)| {
                    let y = if dir > 0 {
                        face_floor(a, b, z_axis)
                    } else {
                        face_floor(b, a, z_axis)
                    };
                    y.map(|y| (j as u8, y))
                })
                .collect();
            Side::Spans(nk, nc, open)
        })
    }

    /// The spans a spread's last walk reached (all full to `top`, none of
    /// their faces open to more) take `fill` to one common level over
    /// `top`: the highest whose room is at most `fill` (past its lifts the
    /// rest went into the one span at the spill point, a pile thousands of
    /// voxels high that grew the window to its 1, 024 layers for good).
    /// Returns what is left, less than one level step holds.
    fn level_fill(&mut self, reached: &Reached, top: i64, fill: i64) -> i64 {
        let room = |cols: &Self, l: i64| -> i64 {
            reached
                .iter()
                .filter_map(|&(k, c, i)| cols.tiles.get(&k)?.cells.get(c as usize)?.get(i as usize))
                .map(|s| (s.volume_at(l) - s.volume).max(0))
                .sum()
        };
        let (mut lo, mut hi) = (top, top.saturating_add(fill));
        // The level rises a few voxels over `top`: gallop up from it by
        // doubling steps first (the room grows with the level, so the
        // search below finds the same level in fewer sums).
        let mut d = F;
        loop {
            let probe = lo.saturating_add(d);
            if probe >= hi {
                break;
            }
            if room(self, probe) <= fill {
                lo = probe;
                d = d.saturating_mul(2);
            } else {
                hi = probe - 1;
                break;
            }
        }
        while lo < hi {
            let mid = lo + (hi - lo + 1) / 2;
            if room(self, mid) <= fill {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut left = fill;
        for &(k, c, i) in reached {
            let Some(s) = self
                .tiles
                .get(&k)
                .and_then(|t| t.cells.get(c as usize)?.get(i as usize))
            else {
                continue;
            };
            let take = (s.volume_at(lo) - s.volume).max(0).min(left);
            if take > 0 {
                let bit = s.masks.first().map_or(0, |m| m.trailing_zeros());
                if self.add_at(voxel(k, c, bit, s.floor), take) {
                    left -= take;
                }
            }
        }
        left
    }

    /// Each voxel column of `cells`' tile and window, made from its first
    /// voxel in voxel order (brick by brick, row by row), and the tiles
    /// holding them marked for a build; returns per tile, per brick
    /// layer the voxels' lowest and highest layer.
    pub(super) fn reach_cells(
        &mut self,
        world: &World,
        water: u8,
        cells: &crate::water::core::body::flood::Cells,
    ) -> BTreeMap<TKey, BTreeMap<i32, (i32, i32)>> {
        // The voxel columns met, per brick column (bit `x + 8 z`), the last
        // one's mask at hand (a set entry per column cost 7 ms for a woken
        // lake's 660, 000 voxels).
        let mut cols: BTreeMap<(i32, i32), u64> = BTreeMap::new();
        let (mut col_at, mut seen): (Option<(i32, i32)>, u64) = (None, 0);
        let mut firsts: Vec<IVec3> = Vec::with_capacity(8);
        // Each column's first voxel, in the order met.
        let mut reached: Vec<IVec3> = Vec::new();
        // Per tile, per brick layer, the voxels' lowest and highest layer.
        let mut rows: BTreeMap<TKey, BTreeMap<i32, (i32, i32)>> = BTreeMap::new();
        for (k, m) in cells {
            let gb = unbkey(*k);
            let bc = (k.0, k.2);
            let (mut lo, mut hi) = (i32::MAX, i32::MIN);
            if col_at != Some(bc) {
                if let Some(c) = col_at {
                    cols.insert(c, seen);
                }
                seen = cols.get(&bc).copied().unwrap_or(0);
                col_at = Some(bc);
            }
            for (z, &w) in m.iter().enumerate() {
                if w == 0 {
                    continue;
                }
                // Each column's lowest voxel in this row, in voxel order
                // (y, then x): where it is reached from.
                firsts.clear();
                for x in 0..8 {
                    let col = (w >> x) & 0x0101_0101_0101_0101;
                    if col != 0 {
                        let y = (col.trailing_zeros() / 8) as i32;
                        firsts.push(gb * 8 + IVec3::new(x, y, z as i32));
                    }
                }
                firsts.sort_unstable_by_key(|v| (v.y, v.x));
                for v in &firsts {
                    let bit = 1u64 << ((v.x & 7) + 8 * (v.z & 7));
                    if seen & bit == 0 {
                        seen |= bit;
                        reached.push(*v);
                        // A tile built while these were a body's water
                        // (solid for the columns) is built again.
                        self.pending.insert(tile_of(*v));
                    }
                }
                let (y0, y1) = (
                    gb.y * 8 + (w.trailing_zeros() / 8) as i32,
                    gb.y * 8 + ((63 - w.leading_zeros()) / 8) as i32,
                );
                (lo, hi) = (lo.min(y0), hi.max(y1));
            }
            if lo <= hi {
                let r = rows
                    .entry(tile_of(gb * 8))
                    .or_default()
                    .entry(gb.y)
                    .or_insert((lo, hi));
                *r = (r.0.min(lo), r.1.max(hi));
            }
        }
        self.reach_each(world, water, &reached);
        rows
    }

    /// Take at most `want` fill from the span holding open voxel `v` (a
    /// sink). Returns the fill taken.
    pub(crate) fn drain(&mut self, v: IVec3, want: i64) -> i64 {
        let Some(s) = self.span_at(v) else {
            return 0;
        };
        let take = want.min(s.volume).max(0);
        if take > 0 {
            self.add_at(v, -take);
        }
        take
    }

    /// A body's spill excess `fill` over open voxel `at`: it falls as a
    /// vertical stream at water step `now` when the span holding `at`
    /// stands more than `min_drop` under it, else the span takes it now
    /// ([`Columns::take_fill`]). Returns the fill no span took.
    #[allow(clippy::too_many_arguments)] // the intake's borrowed context
    /// Make the tiles and the window hold every point of `at` that no span
    /// holds, then build the pending tiles once (a tick's spills each grew
    /// the window and rebuilt every tile, 4 x 200 tiles in one tick of a
    /// pour down a TFL mountainside, 110 ms).
    pub(crate) fn reach_all(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        at: &[IVec3],
        ledger: &mut Ledger,
    ) {
        let mut rd = Reader::new(world, water);
        let mut any = false;
        for &v in at {
            if self.span_at(v).is_none() {
                self.reach(&mut rd, v);
                any = true;
            }
        }
        if any {
            self.rebuild(world, water, bodies, ledger);
        }
    }

    #[allow(clippy::too_many_arguments)] // the world's context, the spill and the batch's state
    pub(crate) fn take_spill(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        at: IVec3,
        fill: i64,
        streams: &mut Streams,
        now: u64,
        min_drop: i64,
        g: i64,
        ledger: &mut Ledger,
    ) -> i64 {
        if self.span_at(at).is_none() {
            let mut rd = Reader::new(world, water);
            self.reach(&mut rd, at);
            self.rebuild(world, water, bodies, ledger);
        }
        let falls = self
            .span_at(at)
            .is_some_and(|s| at.y as i64 * F - s.level > min_drop);
        if !falls {
            return self.take_fill(world, water, bodies, at, fill, ledger);
        }
        // More than the span it falls to holds a mound high: spread over
        // the spans there instead of one stream landing in one cell (a
        // landing of 83, 000 voxels made the same pile).
        if let Some(top) = self.span_at(at).and_then(|s| {
            let top = s.level + SPILL_MOUND as i64 * F;
            (fill > s.volume_at(top) - s.volume).then_some(top)
        }) {
            return self.spread_fill(world, water, bodies, at, fill, top, ledger);
        }
        let mut rd = Reader::new(world, water);
        let from = [
            at.x as i64 * Q + Q / 2,
            at.y as i64 * Q + Q / 2,
            at.z as i64 * Q + Q / 2,
        ];
        let surface = |p: IVec3| self.span_at(p).map(|s| s.level);
        streams.pour(
            Some(&mut rd),
            lip_key(at, 4),
            from,
            [0; 3],
            16,
            fill,
            now,
            g,
            &surface,
        );
        0
    }
}
