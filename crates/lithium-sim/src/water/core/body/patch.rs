//! Bounded refreshes of large bodies (§7 "re-floods are bounded to the
//! body's bricks"; water-math §22): a wake, a merge or a write re-finds
//! only the brick columns that changed, not the whole lake.
//!
//! - **What changed.** Each body keeps the brick columns whose water or
//!   open voxels changed since its last refresh (the journal's writes,
//!   wakes, water joining it). Its refresh re-finds a [`Window`] around
//!   them: the water there (split off where it no longer reaches the
//!   rest), the pool, the held groups and the region, from seeds inside
//!   the window only, checked against the stored shape on the window's
//!   outer ring; the shape outside stands. The level then follows the
//!   patched hypsometry and writes the window and the layers it crossed.
//! - **When it refreshes whole instead:** a small body (under
//!   [`PATCH_MIN_BRICKS`]: cheap to rebuild whole), a window over
//!   half the body, a ring that disagrees (the change reaches past the
//!   window: a held group joins the pool, water loses its only free
//!   surface), water inside one island of the window (its columns
//!   joined through their sides) that splits from the rest in more than
//!   one part reaching outside, another body met, the frontier, a sea, and
//!   every refresh of a save's settle (so a save holds what a load
//!   finds).
//! - **A small body meeting a large one** (a snapped group beside a lake)
//!   is taken in by it ([`Bodies::take_small`]): its water and volume
//!   join, and the large body's next refresh is bounded to the small
//!   one's columns.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use lithium_core::World;

use super::cells::{F, both, take_out, union};
use super::flood::{BKey, Cells, Held as Cols, Reader, bkey, count, flood3, halo, insert, unbkey};
use super::shape::{self, Cap};
use super::spill::spill_room;
use super::window::{self, Own, Window};
use super::write::{self, Writes};
use super::{Bodies, Body, OUTLETS_LISTED};
use crate::water::Ledger;

/// Bricks a body holds before its refreshes are bounded to what changed.
pub const PATCH_MIN_BRICKS: usize = 256;

impl Bodies {
    /// Whether every refresh runs in full (a test's reference run).
    fn unbounded(&self) -> bool {
        #[cfg(test)]
        return self.unbounded;
        #[cfg(not(test))]
        false
    }

    /// Whether body `b`'s refresh may be bounded (see the module docs).
    pub(super) fn patchable(&self, b: &Body) -> bool {
        !self.settling
            && !self.unbounded()
            && !b.full
            && !b.infinite
            && !b.bed
            && !b.join
            && !b.restored
            && b.excess == 0
            && b.bricks.len() >= PATCH_MIN_BRICKS
            && !b.shape.counts.is_empty()
            && matches!(
                b.shape.cap,
                Some(Cap::Spill { .. } | Cap::Contact { .. } | Cap::Explored | Cap::Sealed)
            )
            && b.seeds.first().is_some_and(|s| b.owns(*s))
            // Parts kept at a sill the level left: found again whole once.
            && (b.keeps_parts() || b.level > b.parts_until)
    }

    /// Whether body `into`'s bounded refresh after taking in body `b` of
    /// water `w` ([`Bodies::take_small`]) would keep its window to half its
    /// brick columns, as [`Bodies::patch`] needs. When it would not, the
    /// refresh of `b` merges `into` itself (a snapped group larger than the
    /// lake it joined was taken in, and the lake was then found again
    /// whole, its water flooded twice in one tick).
    pub(super) fn patch_would_fit(&self, into: u32, b: &Body, w: &Cells) -> bool {
        let Some(l) = self.list.get(&into) else {
            return true;
        };
        let mut changed = l.changed.clone();
        changed.extend(w.keys().map(|k| (k.0, k.2)));
        changed.extend(b.changed.iter().copied());
        let win = Window::new(&changed, (0, 0));
        let mut cols: BTreeSet<(i32, i32)> = l.bricks.iter().map(|k| (k.0, k.2)).collect();
        cols.extend(w.keys().map(|k| (k.0, k.2)));
        win.cols.len() <= cols.len() / 2
    }

    /// Let large body `into` take in small body `b` whose water `w` (its
    /// own and loose water beside it) meets only it: volumes add, the water
    /// joins, and `into` is refreshed over `w`'s columns. Water `b` owns
    /// that `w` does not reach joins too when every part of it meets
    /// `into`'s water (a snapped group's parts joined through the lake; a
    /// full merge floods them from the lake). `Some` gives `b` back for a
    /// full refresh.
    pub(super) fn take_small(
        &mut self,
        rd: &mut Reader<'_>,
        b: Body,
        into: u32,
        w: &Cells,
    ) -> Option<Body> {
        let ok = self.list.get(&into).is_some_and(|l| {
            into < b.id && self.patchable(l) && l.written + count(w) <= self.cells_cap()
        });
        if !ok || b.infinite || b.restored || b.join || b.bed || b.displaced != 0 {
            return Some(b);
        }
        let orphans = super::flood::minus(&b.owned, w);
        let wide;
        let w = if orphans.is_empty() {
            w
        } else {
            if !self.parts_meet(rd, &orphans, into) {
                return Some(b);
            }
            wide = {
                let mut x = w.clone();
                union(&mut x, &orphans);
                x
            };
            &wide
        };
        let Some(mut l) = self.list.remove(&into) else {
            return Some(b);
        };
        let joined = both(w, &self.loose);
        take_out(&mut self.loose, &joined);
        l.volume += b.volume + count(&joined) as i64 * F + self.still.claim(&joined);
        l.written += count(w);
        union(&mut l.owned, w);
        l.changed.extend(w.keys().map(|k| (k.0, k.2)));
        l.changed.extend(b.changed.iter().copied());
        self.index_keys(&mut l, w.keys().copied().collect());
        self.dirty.insert(into);
        self.list.insert(into, l);
        None
    }

    /// Whether `parts` (water a body owns) are all still water and each
    /// of their components meets body `into`'s water.
    fn parts_meet(&self, rd: &mut Reader<'_>, parts: &Cells, into: u32) -> bool {
        let Some(l) = self.list.get(&into) else {
            return false;
        };
        for (k, m) in parts {
            let water = rd.brick(unbkey(*k)).water;
            if (0..8).any(|z| m[z] & !water[z] != 0) {
                return false;
            }
        }
        let mut rest = parts.clone();
        while let Some(lo) = super::flood::lowest(&rest) {
            let mut one = Cells::new();
            insert(&mut one, lo);
            let (part, _) = flood3(&one, u64::MAX, &mut |gb| {
                rest.get(&bkey(gb)).copied().unwrap_or([0; 8])
            });
            if both(&halo(&part), &l.owned).is_empty() {
                return false;
            }
            rest = super::flood::minus(&rest, &part);
        }
        true
    }

    /// Index body `b` under the bricks `keys` too.
    pub(super) fn index_keys(&mut self, b: &mut Body, keys: Vec<BKey>) {
        for k in keys {
            let ids = self.index.entry(k).or_default();
            if let Err(i) = ids.binary_search(&b.id) {
                ids.insert(i, b.id);
            }
            if let Err(i) = b.bricks.binary_search(&k) {
                b.bricks.insert(i, k);
            }
        }
    }

    /// Refresh large body `b` (out of the list, still indexed) over the
    /// brick columns that changed (see the module docs). `Some` gives it
    /// back, unchanged but for its changed columns, for a full refresh.
    #[allow(clippy::too_many_arguments)] // the refresh's borrowed context
    pub(super) fn patch(
        &mut self,
        world: &mut World,
        water: u8,
        mut b: Body,
        ledger: &mut Ledger,
        changed: &mut Vec<IVec3>,
        cols: Cols<'_>,
    ) -> Option<Body> {
        let cap = self.cells_cap();
        let (mut ylo, mut yhi) = (b.shape.y_lo >> 3, (b.shape.cap_y() + 1) >> 3);
        for k in &b.bricks {
            ylo = ylo.min(k.1);
            yhi = yhi.max(k.1);
        }
        let win = Window::new(&b.changed, (ylo - 1, yhi + 1));
        // Over half the body's brick columns (every row of the window's
        // columns was counted against the body's bricks, so a window over a
        // small part of a shallow lake refreshed it whole).
        let body_cols = b.bricks.iter().map(|k| (k.0, k.2)).collect::<BTreeSet<_>>();
        if win.cols.len() > body_cols.len() / 2 {
            return Some(b);
        }
        // Within the reach, as the full refresh.
        let mut rd = Reader::with_held(world, water, cols).bodies();
        rd.frontier = false;
        // 1. The water in the window, in parts: the one reaching the rest
        //    of the body stays; parts reaching nothing outside split off.
        let mut pend = Cells::new();
        for k in win.bricks() {
            if let Some(m) = b.owned.get(&k) {
                let w = rd.brick(unbkey(k)).water;
                let mut r = [0u64; 8];
                for z in 0..8 {
                    r[z] = m[z] & w[z];
                }
                if r != [0; 8] {
                    pend.insert(k, r);
                }
            }
        }
        // Per island of the window, at most one part may reach outside:
        // every path between the outside and an island crosses its ring,
        // whose water did not change, so the island's one part joins all
        // the outside water it met before, as one window's did.
        let islands = win.islands();
        let mut mains: BTreeMap<u32, Cells> = BTreeMap::new();
        let mut splits = Vec::new();
        let mut kept: Vec<Cells> = Vec::new();
        while let Some((&k, m)) = pend.iter().next() {
            let z = m.iter().position(|w| *w != 0).unwrap_or(0);
            let mut seed = Cells::new();
            insert(
                &mut seed,
                super::cells::voxel_of(unbkey(k), z, m[z].trailing_zeros()),
            );
            let (c, _) = flood3(&seed, u64::MAX, &mut |gb| {
                if win.has(bkey(gb)) {
                    let m = rd.brick(gb).water;
                    self.unowned(gb, m)
                } else {
                    [0; 8]
                }
            });
            take_out(&mut pend, &c);
            if c.is_empty() {
                // Its seed is another body's water now: a full refresh.
                return Some(b);
            }
            let edge = halo(&c);
            if !self.owners_in(&edge, b.id).is_empty() {
                return Some(b);
            }
            let out = edge.iter().any(|(k, m)| {
                !win.has(*k)
                    && b.owned
                        .get(k)
                        .is_some_and(|o| (0..8).any(|z| o[z] & m[z] != 0))
            });
            if out {
                let island = islands.get(&(k.0, k.2)).copied().unwrap_or(u32::MAX);
                match mains.get_mut(&island) {
                    None => {
                        mains.insert(island, c);
                    }
                    // A second part reaching outside: one part when the
                    // body's water outside the window joins them (ice
                    // cutting a lake's surface split windows into parts the
                    // lake under it joins).
                    Some(first) if joined_outside(&b.owned, &win, first, &c) => {
                        union(first, &c);
                    }
                    Some(_) => return Some(b),
                }
            } else if b.keeps_parts() {
                // Parts of a sill merge that have not joined stay, as a
                // full refresh finds them from their seeds.
                kept.push(c);
            } else {
                splits.push(c);
            }
        }
        if rd.frontier {
            return Some(b);
        }
        if mains.is_empty() && !win.cols.is_empty() {
            return Some(b);
        }
        let mut inside = Cells::new();
        for m in mains.values().chain(&kept) {
            union(&mut inside, m);
        }
        let old_inside = count(
            &win.bricks()
                .filter_map(|k| b.owned.get(&k).map(|m| (k, *m)))
                .collect::<Cells>(),
        );
        // 2. The window's pool, held groups and region.
        let own = Own {
            win: &win,
            inside: &inside,
            owned: &b.owned,
        };
        let pool = window::pool(&mut rd, &win, &own);
        if !window::pool_agrees(&win, &pool, &b.shape, &own) {
            return Some(b);
        }
        let pool_cells = window::cells_of(&pool);
        let (groups, dropped) = window::held(&win, &inside, &pool_cells, &b.shape, &b.owned);
        // The pool's top: the stored one, the window's, and the water the
        // last refresh wrote over it.
        let old_top = b.shape.top.max(b.surface_y());
        let top = pool
            .keys()
            .next_back()
            .map_or(old_top, |&y| old_top.max(y + 1));
        let partial = (b.level.rem_euclid(F) != 0).then(|| b.level.div_euclid(F) as i32);
        let side_at = partial.filter(|&p| p == top - 1);
        let from = pool
            .keys()
            .next()
            .map_or(b.shape.y_lo, |&y| y.min(b.shape.y_lo));
        let region = if win.cols.is_empty() {
            window::Region {
                rows: Default::default(),
                stop: None,
            }
        } else {
            match window::region(&mut rd, &win, &pool, &b.shape, &own, from, side_at, cap) {
                Some(r) => r,
                None => return Some(b),
            }
        };
        // Closed-hole guard: a spill under the level the body stands at, into
        // a closed hole holding less than the water over its rim: the hole
        // takes what it holds, once a tick, and the body stands as it
        // stood, its window found again next tick, the hole full by then
        // (the core fills it between ticks).
        if let Some((y, Cap::Spill { at })) = region.stop
            && (y as i64) * F < b.level
            && let Some(room) = spill_room(&mut rd, at, b.volume - b.shape.below(y), cap)
        {
            if room > 0 && self.again.insert(b.id) {
                b.volume -= room;
                self.spills.push((at, room));
            }
            self.visited += rd.reads * 512;
            self.list.insert(b.id, b);
            return None;
        }
        // Nothing failed: commit. Loose water met joins; parts that reach
        // nothing outside split off. The window's columns are found again,
        // so the next refresh starts from what changes after this one (they
        // were kept until a full refresh, and every patch re-found all
        // columns changed since then, 221 columns and 36 ms a tick on the
        // flood's lake).
        b.changed.clear();
        let mut all = inside.clone();
        for part in &splits {
            union(&mut all, part);
        }
        let joined = both(&all, &self.loose);
        take_out(&mut self.loose, &joined);
        b.volume += count(&joined) as i64 * F + self.still.claim(&joined);
        for k in win.bricks() {
            b.owned.remove(&k);
        }
        b.written = b.written - old_inside + count(&all);
        union(&mut b.owned, &all);
        for part in splits {
            self.split_part(&mut b, part);
        }
        let mut s = std::mem::take(&mut b.shape);
        let old_cap = s.cap_y();
        window::splice(&mut s, &win, &region.rows, from);
        s.top = top;
        let mut held: Vec<_> = s
            .held
            .drain(..)
            .enumerate()
            .filter(|(i, _)| !dropped.contains(i))
            .map(|(_, h)| h)
            .collect();
        held.extend(groups);
        held.sort_by_key(|h| (h.lowest.y, h.lowest.z, h.lowest.x));
        s.held = held;
        // 3. The cap: a stop inside the window, the level's room as the
        //    volume needs it, or the stored cap (above it, explored again).
        let need = b.volume;
        let explored = (top + 1..=old_cap).find(|&y| s.below(y) >= need);
        let owned = &b.owned;
        let own_all = |c: (i32, i32), y: i32| {
            owned
                .get(&(c.0, y >> 3, c.1))
                .map_or(0, |m| super::flood::row(m, y & 7))
        };
        match (explored, region.stop) {
            (Some(ye), stop) if stop.is_none_or(|(y, _)| ye <= y) => {
                truncate(&mut s, ye);
                s.cap = Some(Cap::Explored);
            }
            (_, Some((y, c))) => {
                truncate(&mut s, y);
                s.cap = Some(c);
            }
            _ => {
                let keep = match s.cap {
                    Some(Cap::Spill { at } | Cap::Contact { at }) => {
                        !win.col((at.z >> 3, at.x >> 3))
                    }
                    Some(Cap::Sealed) => win.cols.is_empty(),
                    _ => false,
                };
                if !keep {
                    let sea = |c: (i32, i32), y: i32| self.sea_row(c, y);
                    window::extend(&mut rd, &mut s, &pool, &own_all, need, cap, &sea);
                }
            }
        }
        // 4. The level, and the voxels it writes: the window's region, and
        //    outside it the layers whose state the level changed.
        let held_fill = s.held_count() as i64 * F;
        let (level, excess) = s.level_of(b.volume - held_fill);
        let old_level = b.level;
        let mut writes = Writes::new();
        for (i, rows) in s.region.iter().enumerate() {
            let y = s.y_lo + i as i32;
            let wet = (y as i64) * F < level;
            let was = (y as i64) * F < old_level && y < old_cap;
            for &((bz, bx), m) in rows {
                let inwin = win.col((bz, bx));
                if !inwin && wet == was {
                    continue;
                }
                let k = (bz, y >> 3, bx);
                let cur = b.owned.get(&k).map_or(0, |o| super::flood::row(o, y & 7));
                // The columns' room, without a read of the brick.
                let held_row = match cols {
                    Some(h) if !inwin => super::flood::row(&h(unbkey(k)), y & 7),
                    _ => 0,
                };
                let want = if wet { m & !held_row } else { 0 };
                let (fill, clear) = (want & !cur, m & cur & !want);
                // Rows that change nothing are skipped by `write::apply`.
                if fill | clear != 0 {
                    let slot = writes.entry(k).or_insert(([0; 8], [0; 8]));
                    super::flood::or_row(&mut slot.0, y & 7, fill);
                    super::flood::or_row(&mut slot.1, y & 7, clear);
                }
            }
        }
        let reads = rd.reads;
        drop(rd);
        let (placed, cleared) = write::redraw(world, water, &writes, &mut b.owned, changed);
        b.written = b.written + placed - cleared;
        b.level = level;
        b.excess = excess;
        if let Some(seed) = lowest_pool(&s, &b.owned) {
            s.seed = Some(seed);
            b.seeds = vec![seed];
        }
        b.shape = s;
        let mut rd = Reader::with_held(world, water, cols);
        // 5. Held water whose anchor dried leaves (step.rs step 8).
        let mut detached = false;
        let mut kept = Vec::with_capacity(b.shape.held.len());
        for h in std::mem::take(&mut b.shape.held) {
            if h.anchor != i32::MIN
                && (h.anchor as i64) * F >= level
                && !shape::touches_rest(&b.owned, &h)
            {
                let cells = both(&h.cells, &b.owned);
                if !cells.is_empty() {
                    b.changed.extend(cells.keys().map(|k| (k.0, k.2)));
                    self.split_part(&mut b, cells);
                    detached = true;
                }
                continue;
            }
            kept.push(h);
        }
        b.shape.held = kept;
        // A level that fell out of the layers it cleared: what the full
        // refresh would find, without it when that is known.
        let mut dropped = None;
        if cleared > 0 && !detached {
            let clears: Cells = writes
                .iter()
                .filter(|(_, (_, c))| *c != [0; 8])
                .map(|(k, (_, c))| (*k, *c))
                .collect();
            dropped = self.settle_drop(&mut rd, &mut b, &clears, old_level);
        }
        if (cleared > 0 || detached) && dropped.is_none() {
            for (k, (_, c)) in &writes {
                if *c != [0; 8] {
                    b.changed.insert((k.0, k.2));
                }
            }
            self.dirty.insert(b.id);
        }
        // 6. Over the cap: a spill leaves now; a contact or more room
        //    waits for the next refresh, in full for a contact.
        if excess > 0 {
            match b.shape.cap {
                Some(Cap::Spill { at }) => self.spill(&mut rd, &mut b, at, excess, old_level),
                Some(Cap::Contact { .. }) | Some(Cap::Frontier) => {
                    b.full = true;
                    self.dirty.insert(b.id);
                }
                Some(Cap::Sealed) => {
                    // What a solid displaced is removed (step.rs).
                    let gone = excess.min(b.displaced);
                    b.volume -= gone;
                    b.excess -= gone;
                    ledger.displaced += gone;
                }
                _ => {
                    self.dirty.insert(b.id);
                }
            }
        }
        // 7. Outlets: the window's again, and the layers the level moved
        //    across.
        if !self.refinds(&b) {
            self.patch_outlets(&mut rd, &mut b, &win, old_level);
        }
        // 8. The index over the window and the layers the cap moved.
        self.reindex(&mut b, &win, old_cap, dropped);
        b.displaced = 0;
        b.patched = true;
        b.restored = false;
        b.join = false;
        self.patched += 1;
        self.visited += (reads + rd.reads) * 512;
        self.list.insert(b.id, b);
        None
    }

    /// A new body of `cells` (water `from` owns), its volume taken from
    /// `from` as [`Bodies::split_off`] does, at the cost of `cells`.
    fn split_part(&mut self, from: &mut Body, cells: Cells) {
        let n = count(&cells);
        let id = self.take_id();
        let lo = super::flood::lowest(&cells).unwrap_or(IVec3::ZERO);
        let (ly, part) = (from.level.div_euclid(F) as i32, from.level.rem_euclid(F));
        let top = if part > 0 {
            super::flood::layers(&cells)
                .get(&ly)
                .map_or(0, |l| l.values().map(|m| m.count_ones() as i64).sum())
        } else {
            0
        };
        let share = (n as i64 - top) * F + top * part;
        let mut b = Body::new(id, vec![lo], share);
        from.volume -= share;
        take_out(&mut from.owned, &cells);
        from.written -= n;
        b.written = n;
        b.owned = cells;
        self.index_body(&mut b);
        self.dirty.insert(id);
        self.list.insert(id, b);
    }

    /// Body `b`'s outlets after a patch: those opening into the window
    /// found again, and those of the layers between `old_level`'s and its
    /// level's; the others keep, their heads following the level.
    fn patch_outlets(&self, rd: &mut Reader<'_>, b: &mut Body, win: &Window, old_level: i64) {
        let level = b.level;
        let (a, z) = (old_level.div_euclid(F) as i32, level.div_euclid(F) as i32);
        let band = (a.min(z) - 1, a.max(z) + 1);
        let moved = a != z || (old_level.rem_euclid(F) == 0) != (level.rem_euclid(F) == 0);
        let in_band = |y: i32| moved && y >= band.0 && y <= band.1;
        let in_win = |v: IVec3| win.col((v.z >> 3, v.x >> 3));
        b.outlets_revision = b.outlets_revision.wrapping_add(1);
        b.outlets.retain(|o| !in_win(o.open) && !in_band(o.open.y));
        for o in &mut b.outlets {
            o.head = level - o.open.y as i64 * F - F / 2;
        }
        let mut near = Cells::new();
        for (k, m) in &b.owned {
            let c = (k.0, k.2);
            let by_band = moved && k.1 >= (band.0 >> 3) && k.1 <= ((band.1 + 1) >> 3);
            let by_win = [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|d| win.col((c.0 + d.0, c.1 + d.1)));
            if by_band || by_win {
                near.insert(*k, *m);
            }
        }
        let (found, _) = shape::outlets(rd, &near, &b.shape, level, OUTLETS_LISTED);
        b.outlets.extend(
            found
                .into_iter()
                .filter(|o| in_win(o.open) || in_band(o.open.y)),
        );
        b.outlets.sort_by_key(|o| (o.open.z, o.open.y, o.open.x));
        b.outlets.dedup_by_key(|o| (o.open, o.cell));
        b.outlet_count = b.outlets.len() as u32;
    }

    /// Body `b`'s bricks in the index again over the window's columns and
    /// the brick rows of the layers its cap moved across (from `old_cap`)
    /// and of those found again from layer `from` up.
    fn reindex(&mut self, b: &mut Body, win: &Window, old_cap: i32, from: Option<i32>) {
        let new_cap = b.shape.cap_y();
        let lo = from
            .map_or(i32::MAX, |y| y >> 3)
            .min(old_cap.min(new_cap) >> 3);
        let hi = (old_cap.max(new_cap) + 1) >> 3;
        let rows_moved = old_cap != new_cap || from.is_some();
        let scope = |k: &BKey| win.col((k.0, k.2)) || (rows_moved && k.1 >= lo && k.1 <= hi);
        let mut now: BTreeSet<BKey> = b.owned.keys().filter(|k| scope(k)).copied().collect();
        for (i, rows) in b.shape.region.iter().enumerate() {
            let y = b.shape.y_lo + i as i32;
            for ((bz, bx), _) in rows {
                let k = (*bz, y >> 3, *bx);
                if scope(&k) {
                    now.insert(k);
                }
            }
        }
        for h in &b.shape.held {
            now.extend(h.cells.keys().filter(|k| scope(k)).copied());
        }
        let old: Vec<BKey> = b.bricks.iter().filter(|k| scope(k)).copied().collect();
        for k in &old {
            if !now.contains(k)
                && let Some(ids) = self.index.get_mut(k)
            {
                ids.retain(|&i| i != b.id);
                if ids.is_empty() {
                    self.index.remove(k);
                }
            }
        }
        b.bricks.retain(|k| !scope(k));
        let add: Vec<BKey> = now.into_iter().collect();
        self.index_keys(b, add);
    }
}

/// Voxels [`joined_outside`] visits at most.
const JOIN_VISITS: usize = 1 << 14;

/// Whether water parts `a` and `c` of a window are joined through the
/// body's water `owned` outside the window (unchanged since its last
/// refresh), found within [`JOIN_VISITS`] voxels from `c`.
fn joined_outside(owned: &Cells, win: &Window, a: &Cells, c: &Cells) -> bool {
    let Some(start) = super::flood::lowest(c) else {
        return false;
    };
    let water = |v: IVec3| {
        let k = bkey(v >> 3);
        if win.has(k) {
            super::flood::has(c, v) || super::flood::has(a, v)
        } else {
            super::flood::has(owned, v)
        }
    };
    let key = |v: IVec3| (v.y, v.z, v.x);
    let mut seen = BTreeSet::from([key(start)]);
    let mut queue = vec![start];
    let mut i = 0;
    while i < queue.len() && queue.len() < JOIN_VISITS {
        let v = queue[i];
        i += 1;
        for d in [
            IVec3::X,
            IVec3::NEG_X,
            IVec3::Y,
            IVec3::NEG_Y,
            IVec3::Z,
            IVec3::NEG_Z,
        ] {
            let n = v + d;
            if water(n) && seen.insert(key(n)) {
                if super::flood::has(a, n) {
                    return true;
                }
                queue.push(n);
            }
        }
    }
    false
}

/// Drop the shape's layers from `y` up (its region stops there).
fn truncate(s: &mut super::shape::Shape, y: i32) {
    let n = (y - s.y_lo).clamp(0, s.region.len() as i32) as usize;
    s.region.truncate(n);
    s.counts.truncate(n);
}

/// The lowest voxel (y, z, x) of the region that `owned` holds: where a
/// body is found from (its pool's lowest voxel).
fn lowest_pool(s: &super::shape::Shape, owned: &Cells) -> Option<IVec3> {
    for (i, rows) in s.region.iter().enumerate() {
        let y = s.y_lo + i as i32;
        let mut best: Option<IVec3> = None;
        for &((bz, bx), m) in rows {
            let k = (bz, y >> 3, bx);
            let w = owned.get(&k).map_or(0, |o| super::flood::row(o, y & 7)) & m;
            if w != 0 {
                let v = super::flood::voxel((bz, bx), y, w.trailing_zeros());
                if best.is_none_or(|b| (v.z, v.x) < (b.z, b.x)) {
                    best = Some(v);
                }
            }
        }
        if best.is_some() {
            return best;
        }
    }
    None
}
