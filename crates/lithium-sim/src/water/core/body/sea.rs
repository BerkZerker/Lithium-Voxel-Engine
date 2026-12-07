//! Seas beside moving water ("Seas are infinite bodies with a fixed
//! level"). A sea keeps no shape and is never re-flooded for a write, but
//! it has outlets like any body where the columns hold water: there the
//! columns link to it and it feeds them at its level (what flows out or in
//! is booked to the ledger's `sea`, `column/mod.rs`). A command in or
//! beside its water wakes it there (`Bodies::touch`, `Bodies::wake`: the
//! water in the tiles near the place goes to the columns a full voxel
//! each), so a dig beside a sea fills from it instead of standing as a wall
//! of still water.
//!
//! The outlets are listed every tick before the columns' step is prepared,
//! from the world, the sea's water and the tiles the columns hold water in,
//! so they are a function of the tick's state alone (a load, which restores
//! the columns and finds every sea again, finds the same ones; seas save no
//! outlets). A tile's are found again only when the sea's water in it or
//! one brick round it, the world's bricks in it or its chunks' loading
//! changed since (a dig beside a sea found its 26, 817 outlets again every
//! tick, 1.5-1.9 ms, and their links were built again, 1 ms); test builds
//! check them against a search of all.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use lithium_core::World;

use super::flood::{Cells, Col, Reader};
use super::shape::{self, Outlet, Shape};
use super::{Bodies, Body, OUTLETS_LISTED};
use crate::state::loaded;

/// Tiles of the columns, `(z, x)` in units of 4 x 4 bricks.
type Tiles = BTreeSet<(i32, i32)>;

/// The bricks each sea took in this round, for its brick list
/// ([`Bodies::merge_bricks`]) at the round's end.
pub(super) type Joined = std::collections::BTreeMap<u32, Vec<super::flood::BKey>>;

/// Bricks a column tile spans per axis.
const TILE_BRICKS: i32 = 4;

// A tile's outlets are those of a search of all the tiles' water that
// open in it, so every one found must be listed.
const _: () = assert!(OUTLETS_LISTED == usize::MAX);

/// A sea's outlets near the columns, by tile, kept from tick to tick
/// (see the module docs). Derived, not saved.
#[derive(Debug, Clone, Default)]
pub(super) struct NearOutlets {
    /// The level they were found at.
    level: i64,
    /// The outlets' revision when it last listed them: another change of
    /// the list finds all again.
    revision: u64,
    /// The sea's water in the brick columns of the tiles and one brick
    /// round them, in order of column and row.
    water: Vec<Row>,
    /// Per tile: the loaded flags of its chunks the search reads and the
    /// outlets opening in it, in key order.
    tiles: BTreeMap<(i32, i32), (Flags, Vec<Outlet>)>,
}

/// A brick of a sea's water: its column, row and voxels.
type Row = (Col, i32, [u64; 8]);

/// Loaded flags of a tile's chunks: the lowest chunk row and a bit a row
/// (`None`: too many rows to keep).
type Flags = Option<(i32, u64)>;

/// The tile of voxel `v`.
fn tile_of(v: IVec3) -> (i32, i32) {
    (
        (v.z >> 3).div_euclid(TILE_BRICKS),
        (v.x >> 3).div_euclid(TILE_BRICKS),
    )
}

/// The items of `rows` (in order of their column, `col`) in the brick
/// columns of tile `t` and one brick round it.
fn in_ring<R>(
    rows: &[R],
    col: impl Fn(&R) -> Col + Copy,
    t: (i32, i32),
) -> impl Iterator<Item = &R> {
    let (tz, tx) = t;
    let (x0, x1) = (tx * TILE_BRICKS - 1, (tx + 1) * TILE_BRICKS);
    (tz * TILE_BRICKS - 1..=(tz + 1) * TILE_BRICKS).flat_map(move |bz| {
        let lo = rows.partition_point(|r| col(r) < (bz, x0));
        let hi = rows.partition_point(|r| col(r) <= (bz, x1));
        &rows[lo..hi]
    })
}

/// The brick columns of tile `t` and one brick round it.
#[cfg(test)]
fn ring(t: (i32, i32)) -> impl Iterator<Item = Col> {
    let (tz, tx) = t;
    (tz * TILE_BRICKS - 1..=(tz + 1) * TILE_BRICKS)
        .flat_map(move |bz| (tx * TILE_BRICKS - 1..=(tx + 1) * TILE_BRICKS).map(move |bx| (bz, bx)))
}

/// The outlets of the sea at `level` with water `near` whose open voxel
/// lies in a tile `keep` holds, in key order.
fn search(
    rd: &mut Reader<'_>,
    near: &Cells,
    level: i64,
    keep: impl Fn((i32, i32)) -> bool,
) -> Vec<Outlet> {
    if near.is_empty() {
        return Vec::new();
    }
    let (found, _) = shape::outlets(rd, near, &Shape::default(), level, OUTLETS_LISTED);
    // In key order a row's outlets run a tile at a time.
    let mut last = None;
    found
        .into_iter()
        .filter(|o| {
            let t = tile_of(o.open);
            match last {
                Some((lt, k)) if lt == t => k,
                _ => {
                    let k = keep(t);
                    last = Some((t, k));
                    k
                }
            }
        })
        .collect()
}

/// The loaded flags of the chunks under tile `t` that a search of water
/// in bricks rows `lo..=hi` reads (its open voxels lie in the tile, at
/// the water's rows and one voxel under).
fn loaded_flags(world: &World, t: (i32, i32), lo: i32, hi: i32) -> Flags {
    let (c_lo, c_hi) = ((lo - 1) >> 3, hi >> 3);
    if c_hi - c_lo >= 64 {
        return None;
    }
    // A tile of 4 x 4 bricks lies in one chunk column.
    let (cz, cx) = ((t.0 * TILE_BRICKS) >> 3, (t.1 * TILE_BRICKS) >> 3);
    let mut bits = 0u64;
    for cy in c_lo..=c_hi {
        bits |= (loaded(world, IVec3::new(cx, cy, cz)) as u64) << (cy - c_lo);
    }
    Some((c_lo, bits))
}

/// Brick columns whose rows differ in `a` and `b`, in order.
fn differ(a: &[Row], b: &[Row]) -> Vec<Col> {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < a.len() || j < b.len() {
        let c = match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) => x.0.min(y.0),
            (Some(x), None) => x.0,
            (None, Some(y)) => y.0,
            (None, None) => unreachable!(),
        };
        let ea = i + a[i..].partition_point(|r| r.0 <= c);
        let eb = j + b[j..].partition_point(|r| r.0 <= c);
        if a[i..ea] != b[j..eb] {
            out.push(c);
        }
        (i, j) = (ea, eb);
    }
    out
}

impl Bodies {
    /// Fold sea `other` into sea `keep` when both stand at one level: a sea
    /// keeps no volume, so its water, frontier and seeds join and its
    /// bricks are indexed under `keep`, the bricks for `keep`'s list going
    /// to `joined` (as a join's do); what was due to `other` (its bricks to
    /// let go of, the water it has yet to join) is `keep`'s.
    pub(super) fn merge_sea(
        &mut self,
        keep: u32,
        other: u32,
        joined: &mut Joined,
        ledger: &mut crate::water::Ledger,
    ) {
        let level = |b: Option<&super::Body>| b.filter(|b| b.infinite).map(|b| b.level);
        let lk = level(self.list.get(&keep));
        if lk.is_none() || lk != level(self.list.get(&other)) {
            return;
        }
        let (Some(mut b), Some(mut o)) = (self.list.remove(&keep), self.list.remove(&other)) else {
            unreachable!("both seas are listed");
        };
        // Bricks indexed under `other` this round whose list merge waits.
        if let Some(more) = joined.remove(&other) {
            self.merge_bricks(&mut o, more);
        }
        self.unindex_body(&o);
        let more = joined.entry(keep).or_default();
        self.index_more(&mut b, o.owned.keys().copied(), more);
        let frontier = std::mem::take(&mut o.frontier);
        Self::absorb(&mut b, o, ledger);
        b.frontier.extend(frontier);
        b.frontier.sort_unstable_by_key(|c| (c.z, c.y, c.x));
        b.frontier.dedup();
        b.rev = b.rev.wrapping_add(1);
        for (id, _) in &mut self.leaving {
            if *id == other {
                *id = keep;
            }
        }
        self.rename_joining(other, keep);
        self.list.insert(keep, b);
    }

    /// Fold sea `id` and the seas `others` of its level into the lowest
    /// id of them ([`Bodies::merge_sea`] each, in id order).
    pub(super) fn merge_seas(
        &mut self,
        id: u32,
        mut others: BTreeSet<u32>,
        ledger: &mut crate::water::Ledger,
    ) {
        others.insert(id);
        let mut ids = others.into_iter();
        let Some(keep) = ids.next() else {
            return;
        };
        let mut joined = Joined::new();
        for other in ids {
            self.merge_sea(keep, other, &mut joined, ledger);
        }
        for (id, more) in joined {
            if let Some(mut b) = self.list.remove(&id) {
                self.merge_bricks(&mut b, more);
                self.list.insert(id, b);
            }
        }
    }

    /// Whether any sea is listed.
    pub(crate) fn has_seas(&self) -> bool {
        self.list.values().any(|b| b.infinite)
    }

    /// List every sea's outlets: the openings under its level beside its
    /// water whose open voxel lies in a tile of `tiles` (where the columns
    /// hold water), in key order. Finds again those of the tiles whose
    /// water, bricks (`written`: the bricks the world wrote since the last
    /// listing) or chunks' loading changed, reading the sea's water in
    /// them and one brick around them.
    pub(crate) fn sea_outlets(
        &mut self,
        world: &World,
        water: u8,
        tiles: &Tiles,
        written: impl Iterator<Item = IVec3>,
    ) {
        let written: BTreeSet<(i32, i32)> = written.map(|b| tile_of(b * 8)).collect();
        let mut rd = Reader::new(world, water);
        for b in self.list.values_mut().filter(|b| b.infinite) {
            near_outlets(b, &mut rd, world, tiles, &written);
            #[cfg(test)]
            {
                let mut near = Cells::new();
                for t in tiles {
                    for (bz, bx) in ring(*t) {
                        let Some(&(lo, hi)) = b.cols.get(&(bz, bx)) else {
                            continue;
                        };
                        for by in lo..=hi {
                            if let Some(m) = b.owned.get(&(bz, by, bx)) {
                                near.insert((bz, by, bx), *m);
                            }
                        }
                    }
                }
                let all = search(&mut Reader::new(world, water), &near, b.level, |t| {
                    tiles.contains(&t)
                });
                assert_eq!(
                    b.outlets, all,
                    "a sea's kept outlets against a search of all"
                );
            }
        }
        self.visited += rd.reads * 512;
    }
}

/// Sea `b`'s outlets in `tiles` (see [`Bodies::sea_outlets`]).
fn near_outlets(
    b: &mut Body,
    rd: &mut Reader<'_>,
    world: &World,
    tiles: &Tiles,
    written: &BTreeSet<(i32, i32)>,
) {
    let mut kept = std::mem::take(&mut b.near_outlets);
    if tiles.is_empty() || b.owned.is_empty() {
        if !b.outlets.is_empty() {
            b.outlets.clear();
            b.outlet_count = 0;
            b.outlets_revision = b.outlets_revision.wrapping_add(1);
        }
        return;
    }
    // The rows of brick columns of the tiles and one brick round them,
    // each row's spans merged: a range of the sea's columns a span.
    let mut spans: BTreeMap<i32, Vec<(i32, i32)>> = BTreeMap::new();
    for &(tz, tx) in tiles {
        for bz in tz * TILE_BRICKS - 1..=(tz + 1) * TILE_BRICKS {
            spans
                .entry(bz)
                .or_default()
                .push((tx * TILE_BRICKS - 1, (tx + 1) * TILE_BRICKS));
        }
    }
    let mut near: Vec<Row> = Vec::new();
    for (bz, mut row) in spans {
        row.sort_unstable();
        let mut merged: Vec<(i32, i32)> = Vec::new();
        for (a, z) in row {
            match merged.last_mut() {
                Some(l) if a <= l.1 + 1 => l.1 = l.1.max(z),
                _ => merged.push((a, z)),
            }
        }
        for (a, z) in merged {
            for (&(_, bx), &(lo, hi)) in b.cols.range((bz, a)..=(bz, z)) {
                for by in lo..=hi {
                    if let Some(m) = b.owned.get(&(bz, by, bx)) {
                        near.push(((bz, bx), by, *m));
                    }
                }
            }
        }
    }
    // Without the world's journal its writes are not known: all again.
    let reuse =
        kept.level == b.level && kept.revision == b.outlets_revision && world.changes.is_enabled();
    if !reuse {
        kept.tiles.clear();
    }
    let moved = differ(&kept.water, &near);
    let mut list_again = kept
        .tiles
        .iter()
        .any(|(t, (_, o))| !o.is_empty() && !tiles.contains(t));
    kept.tiles.retain(|t, _| tiles.contains(t));
    let mut again: Vec<((i32, i32), Flags)> = Vec::new();
    for &t in tiles {
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        for &(_, by, _) in in_ring(&near, |r| r.0, t) {
            lo = lo.min(by);
            hi = hi.max(by);
        }
        // No water near: no reads, nothing found.
        let flags = if lo <= hi {
            loaded_flags(world, t, lo, hi)
        } else {
            Some((0, 0))
        };
        let same = kept.tiles.get(&t).is_some_and(|(f, _)| {
            f.is_some()
                && *f == flags
                && !written.contains(&t)
                && in_ring(&moved, |c| *c, t).next().is_none()
        });
        if !same {
            again.push((t, flags));
        }
    }
    let mut water = Cells::new();
    if again.len() == tiles.len() {
        water.extend(near.iter().map(|&((bz, bx), by, m)| ((bz, by, bx), m)));
    } else {
        for (t, _) in &again {
            water.extend(in_ring(&near, |r| r.0, *t).map(|&((bz, bx), by, m)| ((bz, by, bx), m)));
        }
    }
    let whole = again.len() == tiles.len();
    let mut listed = None;
    if !again.is_empty() {
        let wanted: BTreeSet<(i32, i32)> = again.iter().map(|(t, _)| *t).collect();
        let all = search(rd, &water, b.level, |t| wanted.contains(&t));
        // In key order a row's outlets run a tile at a time.
        let mut found: BTreeMap<(i32, i32), Vec<Outlet>> = BTreeMap::new();
        let mut i = 0;
        while i < all.len() {
            let t = tile_of(all[i].open);
            let n = all[i..].iter().take_while(|o| tile_of(o.open) == t).count();
            found
                .entry(t)
                .or_default()
                .extend_from_slice(&all[i..i + n]);
            i += n;
        }
        for (t, flags) in again {
            let out = found.remove(&t).unwrap_or_default();
            list_again |= kept
                .tiles
                .get(&t)
                .map_or(!out.is_empty(), |(_, o)| *o != out);
            kept.tiles.insert(t, (flags, out));
        }
        // Every tile searched: the search's list is the whole list.
        listed = whole.then_some(all);
    }
    if list_again || !reuse {
        let all = listed.unwrap_or_else(|| {
            let all: Vec<Outlet> = kept
                .tiles
                .values()
                .flat_map(|(_, o)| o.iter().copied())
                .collect();
            shape::sort_outlets(all)
        });
        if all != b.outlets {
            b.outlets = all;
            b.outlet_count = b.outlets.len() as u32;
            b.outlets_revision = b.outlets_revision.wrapping_add(1);
        }
    }
    kept.level = b.level;
    kept.revision = b.outlets_revision;
    kept.water = near;
    b.near_outlets = kept;
}
