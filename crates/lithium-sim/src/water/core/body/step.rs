//! One tick of the bodies (see the module docs): the journal's writes,
//! the water of chunks that came into reach, then rounds of refreshes in
//! id order (each body's water found again from its seeds, merged,
//! split, levelled and written) and of discovery for water in no body.

use std::collections::BTreeSet;

use glam::IVec3;
use lithium_core::World;
use lithium_core::journal::BrickChange;

use super::cells::{F, both, fill_level, share, take_out, top_y, union, union_owned};
use super::cost::ms;
use super::flood::{
    BKey, Cells, Held, Reader, bkey, count, flood3, halo, has, insert, lowest, minus, unbkey,
};
use super::shape;
use super::steps::{Done, Found, Plan};
use super::{Bodies, Body, DISCOVERY_PER_TICK, Reach};
use crate::water::Ledger;

/// Refresh rounds a tick runs at most (what is left waits a tick).
const MAX_ROUNDS: usize = 8;

/// Bricks of water from which a full refresh, or a discovery, reads its
/// bricks on the thread pool first ([`Reader::prefetch`]).
pub(super) const PREFETCH_MIN: usize = 256;

/// Loose bricks a discovery reads ahead at most (in key order, as it
/// takes its seeds): the bricks of a tick's budget of full ones.
pub(super) const PREFETCH_LOOSE: usize = (DISCOVERY_PER_TICK / 512) as usize;

/// One canonical anchor per retained component, visiting only its owned
/// masks. Removing each reached mask in place keeps disconnected parts
/// linear in their size instead of repeatedly scanning the whole set.
fn retained_seeds(cells: &Cells) -> Vec<IVec3> {
    let mut left = cells.clone();
    let mut budget = count(cells);
    let mut anchors = Vec::new();
    while let Some((&k, mask)) = left.first_key_value() {
        let Some((z, word)) = mask.iter().enumerate().find(|(_, word)| **word != 0) else {
            left.pop_first();
            continue;
        };
        let bit = word.trailing_zeros() as i32;
        let at = unbkey(k) * 8 + IVec3::new(bit & 7, bit >> 3, z as i32);
        let mut seed = Cells::new();
        insert(&mut seed, at);
        let (part, _) = flood3(&seed, budget, &mut |gb| {
            left.get(&bkey(gb)).copied().unwrap_or([0; 8])
        });
        let Some(anchor) = lowest(&part) else {
            break;
        };
        budget = budget.saturating_sub(count(&part));
        take_out(&mut left, &part);
        anchors.push(anchor);
    }
    anchors.sort_by_key(|v| (v.y, v.z, v.x));
    anchors
}

/// Bricks past which [`Bodies::owners_in`] runs on the pool.
const OWNERS_PAR_BRICKS: usize = 4096;

impl Bodies {
    /// Run the bodies' part of a tick alone (see the module docs; the
    /// core wakes bodies between [`Bodies::intake`] and
    /// [`Bodies::settle`]): `reach` is where the simulation reaches,
    /// `journal` the level 0 writes since the last tick; the bricks
    /// written go to `changed`.
    #[cfg(test)]
    pub(crate) fn step(
        &mut self,
        world: &mut World,
        water: u8,
        reach: Reach<'_>,
        journal: &[BrickChange],
        ledger: &mut Ledger,
        changed: &mut Vec<IVec3>,
    ) {
        self.intake(world, water, reach, journal, ledger);
        self.settle(world, water, ledger, changed, None);
    }

    /// The first half of a tick: stream-in and the journal's writes
    /// booked; the refreshes wait for [`Bodies::settle`] (the core wakes
    /// bodies between the two).
    pub(crate) fn intake(
        &mut self,
        world: &World,
        water: u8,
        reach: Reach<'_>,
        journal: &[BrickChange],
        ledger: &mut Ledger,
    ) {
        self.refreshed = 0;
        self.patched = 0;
        self.visited = 0;
        self.settling = false;
        let pre_ms = self.cost.pre_ms;
        self.cost = super::BodyStats {
            pre_ms,
            ..Default::default()
        };
        let t = std::time::Instant::now();
        self.prune_commanded(world);
        self.spent = 0;
        self.flooded = 0;
        self.joined = 0;
        self.stepped = false;
        let again = std::mem::take(&mut self.again);
        self.dirty.extend(again);
        // A first refresh in steps and those waiting their turn.
        let wait = std::mem::take(&mut self.step_wait);
        self.dirty.extend(wait);
        // First refreshes that waited go first, in the order found, while
        // the first-sight budget lasts; the scan takes in what is left of
        // half of it.
        let mut n = 0;
        for &id in &self.waiting {
            if self.spent >= self.sight() {
                break;
            }
            n += 1;
            if let Some(b) = self.list.get(&id) {
                self.spent += b.written.max(1);
                self.dirty.insert(id);
            }
        }
        self.waiting.drain(..n);
        // Water whose chunks left the world leaves the bodies (still water
        // per chunk).
        let l = &world.levels[0];
        let window = (l.origin, l.origin + l.dims.as_ivec3() - 1);
        self.cost.upkeep_ms += ms(t);
        let t = std::time::Instant::now();
        if self.world_window != Some(window) {
            let t = std::time::Instant::now();
            self.window_moved(window);
            self.cost.window_ms += ms(t);
        }
        self.let_go();
        self.cost.leave_ms += ms(t);
        let t = std::time::Instant::now();
        self.scan(world, water, reach);
        self.cost.scan_ms += ms(t);
        let t = std::time::Instant::now();
        self.book(world, water, journal, ledger);
        self.cost.book_ms += ms(t);
    }

    /// Run refresh and discovery rounds until nothing waits (at most
    /// [`MAX_ROUNDS`]). `held` is where the columns hold water: never a
    /// body's region, open for its outlets.
    pub(crate) fn settle(
        &mut self,
        world: &mut World,
        water: u8,
        ledger: &mut Ledger,
        changed: &mut Vec<IVec3>,
        held: Held<'_>,
    ) {
        self.settles += 1;
        if self.settling {
            // A save's settle finds everything (a load has no first sight
            // waiting).
            let w = std::mem::take(&mut self.waiting);
            self.dirty.extend(w);
            self.steps_settle();
        }
        for r in 0..MAX_ROUNDS {
            if !self.busy() {
                break;
            }
            self.more_rounds = r + 1 < MAX_ROUNDS;
            let t = std::time::Instant::now();
            {
                let mut rd = Reader::with_held(world, water, held);
                self.relevel_all(&mut rd);
            }
            self.cost.relevel_ms += ms(t);
            let ids: Vec<u32> = std::mem::take(&mut self.dirty).into_iter().collect();
            let t = std::time::Instant::now();
            for id in ids {
                self.refresh(world, water, id, ledger, changed, held);
            }
            self.cost.refresh_ms += ms(t);
            let t = std::time::Instant::now();
            self.discover(world, water, DISCOVERY_PER_TICK, ledger);
            self.cost.discover_ms += ms(t);
        }
        self.more_rounds = false;
    }

    /// Whether the next round of this settle refreshes body `b` again in
    /// full (merged at a sill, or patched to an excess at a contact): its
    /// outlets wait for that refresh (a river's patch, full refresh and
    /// merge at a sill each searched its outlets, 3-7 ms a time, in one
    /// tick).
    pub(super) fn refinds(&self, b: &Body) -> bool {
        self.more_rounds && (b.join || b.full) && self.dirty.contains(&b.id)
    }

    /// The water of global brick `gb` that no listed body owns (a body
    /// under refresh is out of the list and the index).
    pub(super) fn unowned(&self, gb: IVec3, water: [u64; 8]) -> [u64; 8] {
        let o = self.owned_in(gb);
        let mut m = water;
        for z in 0..8 {
            m[z] &= !o[z];
        }
        m
    }

    /// Bodies owning any voxel of `w`, but `not`.
    pub(super) fn owners_in(&self, w: &Cells, not: u32) -> BTreeSet<u32> {
        let find = |out: &mut BTreeSet<u32>, k: &BKey, m: &[u64; 8]| {
            for id in self.index.get(k).into_iter().flatten() {
                if *id == not || out.contains(id) {
                    continue;
                }
                if let Some(o) = self.list.get(id).and_then(|b| b.owned.get(k))
                    && (0..8).any(|z| o[z] & m[z] != 0)
                {
                    out.insert(*id);
                }
            }
        };
        if w.len() < OWNERS_PAR_BRICKS {
            let mut out = BTreeSet::new();
            for (k, m) in w {
                find(&mut out, k, m);
            }
            return out;
        }
        // On the pool (a sea's halo, 133, 000 bricks, 7 ms).
        use rayon::prelude::*;
        let all: Vec<(&BKey, &[u64; 8])> = w.iter().collect();
        all.par_chunks(1024)
            .map(|c| {
                let mut out = BTreeSet::new();
                for (k, m) in c {
                    find(&mut out, k, m);
                }
                out
            })
            .reduce(BTreeSet::new, |mut a, b| {
                a.extend(b);
                a
            })
    }

    /// Fold body `from` into `into` (a merge at a sill or through
    /// water): volumes add; a sea takes a finite body's balance.
    pub(super) fn absorb(into: &mut Body, from: Body, ledger: &mut Ledger) {
        match (into.infinite, from.infinite) {
            (false, false) => into.volume += from.volume,
            (true, false) => ledger.sea += from.balance(),
            (false, true) => {
                ledger.sea += into.balance();
                into.infinite = true;
                into.volume = 0;
                into.level = from.level;
            }
            (true, true) => {}
        }
        union_owned(&mut into.owned, from.owned);
        into.written += from.written;
        into.seeds.extend(from.seeds);
        into.seeds.sort_by_key(|s| (s.z, s.y, s.x));
        into.seeds.dedup();
        into.restored &= from.restored;
        into.found_in = 0;
    }

    /// A new body of `cells` (water the body `from` owned), its volume
    /// taken from `from`: a full voxel each, but those of the layer
    /// `from`'s level is inside of hold that layer's share (so both
    /// parts keep the level).
    pub(super) fn split_off(&mut self, from: &mut Body, cells: Cells) -> u32 {
        let n = count(&cells);
        let id = self.take_id();
        let lo = lowest(&cells).expect("a split has water");
        // A body not levelled yet (made this tick by a snap, a split or
        // discovery: level 0, its partial top layer written whole) shares
        // at the level its volume fills its own voxels to; full voxels each
        // took more than it held (the parent's negative volume booked to
        // `basins` as water made).
        let level = if from.level == 0 {
            fill_level(&from.owned, from.volume)
        } else {
            from.level
        };
        let mut share = share(level, &cells);
        if !from.infinite {
            share = share.min(from.volume.max(0));
        }
        let mut b = Body::new(id, vec![lo], share);
        if !from.infinite {
            from.volume -= share;
        }
        from.owned = minus(&from.owned, &cells);
        from.written -= n;
        b.written = n;
        b.owned = cells;
        self.index_body(&mut b);
        self.dirty.insert(id);
        self.list.insert(id, b);
        id
    }

    /// Whether `w` (a body's water, out of the index) is still water no
    /// body owns, and no such water lies in `edge` (`w`'s halo): then `w`
    /// is a whole component of it, if it was one. Reads the bricks a flood
    /// of `w` reads.
    pub(super) fn still_whole(&self, rd: &mut Reader<'_>, w: &Cells, edge: &Cells) -> bool {
        let free = |rd: &mut Reader<'_>, k: &super::flood::BKey| {
            let gb = unbkey(*k);
            self.unowned(gb, rd.brick(gb).water)
        };
        w.iter()
            .all(|(k, m)| free(rd, k).iter().zip(m).all(|(u, m)| m & !u == 0))
            && edge
                .iter()
                .all(|(k, m)| free(rd, k).iter().zip(m).all(|(u, m)| m & u == 0))
    }

    /// Step 1 of body `b`'s refresh: its water found from its seeds (or
    /// checked whole when this settle's discovery found it), at most `cap`
    /// voxels: the water, the seeds of its parts, whether the flood stopped
    /// at the cap, the bodies owning a seed, the water's halo if known, and
    /// its seeds that are open air.
    #[allow(clippy::type_complexity)] // the refresh's state at its first cut
    fn find_water(
        &self,
        rd: &mut Reader<'_>,
        b: &Body,
        found_now: bool,
        cap: u64,
    ) -> (
        Cells,
        Vec<IVec3>,
        bool,
        BTreeSet<u32>,
        Option<Cells>,
        Vec<IVec3>,
    ) {
        if b.owned.len() >= PREFETCH_MIN {
            rd.prefetch(b.owned.keys().copied());
        }
        // 1. Its water: the component of its first seed (of every seed
        //    while parts merged at a sill have not joined yet).
        let mut seeds: Vec<IVec3> = b
            .seeds
            .iter()
            .copied()
            .filter(|s| rd.is_water(*s))
            .collect();
        if !(b.join || b.restored || b.keeps_parts()) {
            seeds.truncate(1);
        }
        if seeds.is_empty()
            && let Some(lo) = lowest(&b.owned)
        {
            seeds.push(lo);
        }
        let air: Vec<IVec3> = b.seeds.iter().copied().filter(|s| rd.is_air(*s)).collect();
        let mut w = Cells::new();
        let mut found = Vec::new();
        let mut over = false;
        rd.frontier = false;
        rd.touched.clear();
        // The flood stops at other bodies' water (it ran through every body
        // it met); those beside it, or owning a seed (a restored body's
        // water another's refresh took first), merge in.
        let others: BTreeSet<u32> = seeds.iter().filter_map(|s| self.owner(*s)).collect();
        // Found by this settle's discovery: if its water is still all of
        // its component, that is what the flood would find (a lake in reach
        // at a cold start was flooded twice in one tick).
        let mut edge = None;
        if found_now && others.is_empty() && seeds.len() == 1 && lowest(&b.owned) == Some(seeds[0])
        {
            let h = halo(&b.owned);
            if self.still_whole(rd, &b.owned, &h) {
                w = b.owned.clone();
                found.push(seeds[0]);
                edge = Some(h);
                seeds.clear();
            } else {
                rd.frontier = false;
                rd.touched.clear();
            }
        }
        for s in seeds {
            if has(&w, s) || !rd.is_water(s) {
                continue;
            }
            let mut one = Cells::new();
            insert(&mut one, s);
            let left = cap.saturating_sub(count(&w));
            let (c, o) = flood3(&one, left, &mut |gb| {
                let m = rd.brick(gb).water;
                self.unowned(gb, m)
            });
            over |= o;
            if c.is_empty() {
                continue;
            }
            found.push(lowest(&c).unwrap_or(s));
            union(&mut w, &c);
        }
        (w, found, over, others, edge, air)
    }

    /// Find body `id`'s water again and bring it up to date (see the
    /// module docs).
    fn refresh(
        &mut self,
        world: &mut World,
        water: u8,
        id: u32,
        ledger: &mut Ledger,
        changed: &mut Vec<IVec3>,
        cols: Held<'_>,
    ) {
        let cap = self.cells_cap();
        let Some(mut b) = self.list.remove(&id) else {
            return;
        };
        // Found by a discovery and not changed since (its first refresh may
        // wait a tick).
        let found_in = std::mem::take(&mut b.found_in);
        let found_now = found_in != 0;
        // A large first refresh takes a step a tick (`steps.rs`).
        let (done, mut restarts) = match self.plan(&b, world) {
            Plan::Wait => {
                b.found_in = found_in;
                self.list.insert(id, b);
                self.step_wait.insert(id);
                return;
            }
            Plan::Whole => (None, None),
            Plan::Step(done, r) => {
                self.cost.steps += 1;
                (done, Some(r))
            }
        };
        self.refreshed += 1;
        let before_found = match done {
            Some(Done::Unshaped { air, .. }) => {
                // The third step: its shape, the body as it was.
                self.stepped = true;
                let mut rd = Reader::with_held(world, water, cols).bodies();
                if b.owned.len() >= PREFETCH_MIN {
                    rd.prefetch(b.owned.keys().copied());
                }
                let shape = self.shape_of(&mut rd, &b, &air, cap);
                self.visited += rd.reads * 512;
                drop(rd);
                let w = b.owned.clone();
                self.keep_steps(&b, restarts.unwrap_or(0), Done::Shaped { w, shape });
                self.list.insert(b.id, b);
                return;
            }
            Some(Done::Shaped { shape, .. }) => {
                // The last step: its level, held water and outlets.
                self.stepped = true;
                self.unindex_body(&b);
                self.finish(world, water, b, shape, false, false, ledger, changed, cols);
                return;
            }
            Some(Done::Found(f)) => {
                self.stepped = true;
                Some(f)
            }
            None => None,
        };
        // A large body whose first seed is no longer water (the columns
        // woke it) is led by the seed a full refresh would flood from: its
        // first seed that is water, else its lowest voxel. The seed that
        // left stays listed (as open air it seeds the region).
        if !b.infinite
            && b.bricks.len() >= super::PATCH_MIN_BRICKS
            && !(b.join || b.restored || b.keeps_parts())
            && let Some(&s0) = b.seeds.first()
            && !b.owns(s0)
        {
            let mut rd = Reader::new(world, water);
            if !rd.is_water(s0) {
                match b.seeds.iter().position(|s| rd.is_water(*s)) {
                    Some(i) => b.seeds.swap(0, i),
                    None => {
                        if let Some(lo) = lowest(&b.owned) {
                            b.seeds.insert(0, lo);
                        }
                    }
                }
            }
        }
        // A large body re-finds only the brick columns that changed.
        if self.patchable(&b) {
            match self.patch(world, water, b, ledger, changed, cols) {
                None => return,
                Some(back) => b = back,
            }
        }
        // Found within the reach, as discovery finds it (a finite body's
        // flood read the window's outer ring as loaded and took its water
        // in without its volume).
        let mut rd = Reader::with_held(world, water, cols).bodies();
        // The second step takes the water the first found while it is still
        // all of its component.
        let mut step2 = false;
        let mut kept = None;
        if let Some(f) = before_found {
            if f.w.len() >= PREFETCH_MIN {
                rd.prefetch(f.w.keys().copied());
            }
            let holds = if f.over {
                self.still_water(&mut rd, &f.w)
            } else {
                self.still_whole(&mut rd, &f.w, &f.edge)
            };
            rd.frontier = false;
            rd.touched.clear();
            if holds {
                step2 = true;
                kept = Some(f);
            } else if let Plan::Step(_, r) = self.restart(restarts.unwrap_or(0)) {
                restarts = Some(r);
            } else {
                restarts = None;
            }
        }
        let (mut w, mut found, mut over, mut others, edge, air) = match kept {
            Some(f) => {
                rd.frontier = f.frontier;
                rd.touched = f.touched;
                (f.w, f.found, f.over, f.others, Some(f.edge), f.air)
            }
            None => self.find_water(&mut rd, &b, found_now, cap),
        };
        if let Some(r) = restarts
            && !step2
            && !w.is_empty()
        {
            // The first step: what its flood found waits for the next
            // tick, the body as it was.
            let f = Found {
                edge: edge.unwrap_or_else(|| halo(&w)),
                w,
                found,
                air,
                over,
                others,
                frontier: rd.frontier,
                touched: std::mem::take(&mut rd.touched),
            };
            self.visited += rd.reads * 512;
            drop(rd);
            b.found_in = found_in;
            self.keep_steps(&b, r, Done::Found(f));
            self.list.insert(b.id, b);
            return;
        }
        self.unindex_body(&b);
        others.extend(self.owners_in(&edge.unwrap_or_else(|| halo(&w)), b.id));
        // A sea that meets only seas of its level, together past the cap,
        // is found as a sea alone and joins them as discovery's water joins
        // a sea (the merge took in all of the old sea, 322 ms for 189, 000
        // bricks).
        let seas = if b.infinite
            && !others.is_empty()
            && others.iter().all(|o| {
                self.list
                    .get(o)
                    .is_some_and(|x| x.infinite && x.level == b.level)
            })
            && (over
                || others
                    .iter()
                    .any(|o| self.list.get(o).is_some_and(|x| count(&x.owned) > cap)))
        {
            std::mem::take(&mut others)
        } else {
            BTreeSet::new()
        };
        // 2. Bodies its water touches merge in (the lowest id keeps). A
        //    large body beside a small one takes it in without a re-flood of
        //    its own water (`patch.rs`). Beside small bodies too (snapped
        //    groups beside a lake): the small ones merge into it first, so the
        //    large one still takes it in.
        if !over && !rd.frontier && !others.is_empty() {
            let l = others.first().copied().unwrap_or(u32::MAX);
            let large = |o: &u32| self.list.get(o).is_some_and(|x| self.patchable(x));
            if l < b.id && large(&l) && !others.iter().skip(1).any(large) {
                let mut small: BTreeSet<u32> = others.iter().copied().skip(1).collect();
                while !small.is_empty() && !over {
                    let mut grown = Cells::new();
                    for o in std::mem::take(&mut small) {
                        let Some(ob) = self.list.remove(&o) else {
                            continue;
                        };
                        self.unindex_body(&ob);
                        union(&mut grown, &ob.owned);
                        if o < b.id {
                            let cur = std::mem::replace(&mut b, ob);
                            Self::absorb(&mut b, cur, ledger);
                        } else {
                            Self::absorb(&mut b, ob, ledger);
                        }
                    }
                    union(&mut w, &grown);
                    let edge = halo(&grown);
                    let left = cap.saturating_sub(count(&w));
                    let have = &w;
                    let (c, o) = flood3(&edge, left, &mut |gb| {
                        let mut m = self.unowned(gb, rd.brick(gb).water);
                        if let Some(x) = have.get(&bkey(gb)) {
                            for z in 0..8 {
                                m[z] &= !x[z];
                            }
                        }
                        m
                    });
                    over |= o;
                    union(&mut w, &c);
                    small = self.owners_in(&halo(&w), b.id);
                    small.remove(&l);
                    if small
                        .iter()
                        .any(|o| self.list.get(o).is_some_and(|x| self.patchable(x)))
                    {
                        // Another large body: the full merge.
                        break;
                    }
                }
                others.extend(self.owners_in(&halo(&w), b.id));
                others.retain(|o| self.list.contains_key(o));
            }
        }
        if others.len() == 1
            && !over
            && !rd.frontier
            && others
                .first()
                .is_some_and(|l| self.patch_would_fit(*l, &b, &w))
        {
            let l = others.first().copied().unwrap_or(u32::MAX);
            match self.take_small(&mut rd, b, l, &w) {
                None => {
                    self.visited += rd.reads * 512;
                    return;
                }
                Some(back) => b = back,
            }
        }
        let merged = !others.is_empty();
        // Its water before the merges: the others' is all in `w`.
        let before = merged.then(|| b.owned.clone());
        // A sea past the cap that keeps its id stays indexed: the merged
        // sea's index only grows (a sea's 189, 000 bricks unindexed and
        // indexed again whole for a merge).
        let mut indexed = None;
        while !others.is_empty() {
            let mut grown = Cells::new();
            let mut large = false;
            for o in std::mem::take(&mut others) {
                let Some(mut ob) = self.list.remove(&o) else {
                    continue;
                };
                if indexed.is_none()
                    && o < b.id
                    && ob.infinite
                    && ob.shape.region.is_empty()
                    && ob.shape.held.is_empty()
                    && count(&ob.owned) > cap
                {
                    indexed = Some(o);
                } else {
                    self.unindex_body(&ob);
                }
                large |= ob.owned.len() >= PREFETCH_MIN;
                // Past the cap the merged body's water is `w` alone.
                if indexed == Some(o) {
                    union_owned(&mut grown, std::mem::take(&mut ob.owned));
                } else {
                    union_owned(&mut grown, ob.owned.clone());
                }
                if o < b.id {
                    if indexed == Some(b.id) {
                        self.unindex_body(&b);
                        indexed = None;
                    }
                    // The other keeps: fold this body into it.
                    let cur = std::mem::replace(&mut b, ob);
                    Self::absorb(&mut b, cur, ledger);
                } else {
                    Self::absorb(&mut b, ob, ledger);
                }
            }
            // The water beyond them (more of this body's, loose water)
            // and the bodies beside that.
            let edge = halo(&grown);
            union_owned(&mut w, grown);
            others = self.owners_in(&edge, b.id);
            let left = cap.saturating_sub(count(&w));
            // Read ahead only for a flood that can go on (a sea's 189, 000
            // bricks read for a flood past the cap at once).
            if large && left > 0 {
                rd.prefetch(w.keys().copied());
            }
            let have = &w;
            let (c, o) = flood3(&edge, left, &mut |gb| {
                let mut m = self.unowned(gb, rd.brick(gb).water);
                if let Some(x) = have.get(&bkey(gb)) {
                    for z in 0..8 {
                        m[z] &= !x[z];
                    }
                }
                m
            });
            over |= o;
            others.extend(self.owners_in(&halo(&c), b.id));
            union(&mut w, &c);
        }
        over |= count(&w) > cap;
        let frontier = rd.frontier;
        let mut touched = std::mem::take(&mut rd.touched);
        if merged {
            b.seeds = found.clone();
        }
        // 3. Loose water in it joins, a full voxel each and the still
        //    pieces whose seeds it holds (`still.rs`); a restored body takes
        //    all the water it found so (its volume is its pieces). A sea books
        //    the pieces' balance.
        let joined = both(&w, &self.loose);
        if !joined.is_empty() {
            take_out(&mut self.loose, &joined);
        }
        let came = if b.restored { &w } else { &joined };
        let mut gain = self.still.claim(came);
        if b.restored {
            // A body saved with no water (a bed) keeps its fill at a seed
            // that is open air (loaded).
            gain += self.still.claim_seeds(&air);
        }
        if b.infinite {
            ledger.sea += gain;
        } else {
            b.volume += count(came) as i64 * F + gain;
        }
        if b.restored {
            b.owned = w.clone();
            b.written = count(&w);
        }
        // 4. Water it owned that no longer connects leaves. A flood that
        //    stopped at the cap or the frontier (a sea) did not reach all of
        //    it: what it owned past the cut stays while it is water (split
        //    off, the part's own flood ran back into the sea and merged, and
        //    the next refresh split it again, every round of every tick).
        let mut orphans = match &before {
            Some(o) if !b.restored => minus(o, &w),
            _ => minus(&b.owned, &w),
        };
        // Owned voxels that are not water any more were written without a
        // booking (the tick books every write the world holds before a
        // refresh): they leave its water, counted, their fill kept as its
        // balance; a split's flood from one found nothing and the split
        // never ended. An unloaded one is handled as at the frontier: taken
        // in again when its chunk loads.
        let mut unloaded = false;
        let mut unbooked = 0u32;
        orphans.retain(|k, m| {
            let masks = rd.brick(unbkey(*k));
            unloaded |= masks.unloaded;
            if !masks.unloaded {
                for (o, w) in m.iter_mut().zip(masks.water) {
                    unbooked += (*o & !w).count_ones();
                    *o &= w;
                }
            }
            *m != [0; 8]
        });
        if unbooked > 0 {
            log::warn!(
                "water: body {} owned {unbooked} voxels that are no longer water (not booked)",
                b.id
            );
        }
        debug_assert_eq!(unbooked, 0, "body {} owned unbooked voxels", b.id);
        if over || frontier || unloaded {
            let mut left = Cells::new();
            let mut retained = Cells::new();
            for (k, m) in &orphans {
                let masks = rd.brick(unbkey(*k));
                if masks.unloaded {
                    // Its chunk left: taken in again when it loads, so a
                    // finite body's volume goes with it (it was counted
                    // again when the chunk came back).
                    self.rescan(unbkey(*k) >> 3);
                    left.insert(*k, *m);
                }
                let water = masks.water;
                let mut kept = [0u64; 8];
                for z in 0..8 {
                    kept[z] = m[z] & water[z];
                }
                if kept != [0; 8] {
                    retained.insert(*k, kept);
                    let slot = w.entry(*k).or_insert([0; 8]);
                    for z in 0..8 {
                        slot[z] |= kept[z];
                    }
                }
            }
            if !b.infinite && !left.is_empty() {
                // Kept with its chunks as still pieces at the level's share
                // (booked to the sea, it came back a full voxel each).
                self.keep_out(&mut b, &left);
            }
            if !over && !b.infinite {
                // At a frontier disconnected water stays owned. A load
                // starts with no owned mask, so every retained component
                // needs an anchor in the existing seed record.
                found.extend(retained_seeds(&retained));
            }
            orphans.clear();
        }
        // The parts: a split's floods read at most `cap` voxels in all;
        // past that the rest leaves as one part, which its own refresh
        // splits (a bound on the refresh, whatever its orphans).
        let mut splits = Vec::new();
        let mut budget = cap;
        while let Some(lo) = lowest(&orphans) {
            if budget == 0 {
                splits.push(std::mem::take(&mut orphans));
                break;
            }
            let mut one = Cells::new();
            insert(&mut one, lo);
            let (c, _) = flood3(&one, budget, &mut |gb| rd.brick(gb).water);
            budget = budget.saturating_sub(count(&c));
            let part = both(&c, &orphans);
            orphans = minus(&orphans, &part);
            splits.push(part);
        }
        for part in splits {
            self.split_off(&mut b, part);
        }
        b.owned = w;
        b.written = count(&b.owned);
        b.seeds = if found.is_empty() { air.clone() } else { found };
        // 5. A sea keeps its level and no shape, and lists no outlets (as a
        //    sea found at stream-in; a body that became one kept the outlets
        //    of its last refresh as a finite body, which a load does not
        //    have). A body becomes one past the cap; at the frontier only a
        //    sea stays one: a finite body freezes there, its water past the
        //    cut kept, its region stopped at the frontier and an excess
        //    waiting (poured water that ran to the frontier became a sea at
        //    its top layer's brim and fed the meadow from it for ever).
        debug_assert!(indexed.is_none() || over, "a sea past the cap stays one");
        if over || (frontier && b.infinite) || !seas.is_empty() {
            touched.sort_unstable_by_key(|c| (c.z, c.y, c.x));
            touched.dedup();
            b.frontier = if frontier { touched } else { Vec::new() };
            if !b.infinite {
                ledger.sea += b.balance();
                b.infinite = true;
                b.volume = 0;
                b.level = (top_y(&b.owned).unwrap_or(0) as i64 + 1) * F;
            }
            b.shape = Default::default();
            b.outlets_revision = b.outlets_revision.wrapping_add(1);
            b.outlets.clear();
            b.outlet_count = 0;
            b.restored = false;
            b.changed.clear();
            b.patched = false;
            b.full = false;
            self.visited += rd.reads * 512;
            if indexed != Some(b.id) || !self.index_grown(&mut b) {
                if indexed == Some(b.id) {
                    self.unindex_body(&b);
                }
                self.index_body(&mut b);
            }
            let id = b.id;
            self.list.insert(id, b);
            if !seas.is_empty() {
                self.merge_seas(id, seas, ledger);
            }
            return;
        }
        if b.infinite {
            b.infinite = false;
            b.volume = b.written as i64 * F;
        }
        if let Some(r) = restarts.filter(|_| step2 && !frontier && !unloaded) {
            // The second step: the shape waits for the next tick, the body
            // found and not yet shaped.
            self.visited += rd.reads * 512;
            drop(rd);
            let w = b.owned.clone();
            self.index_body(&mut b);
            self.keep_steps(&b, r, Done::Unshaped { w, air });
            self.list.insert(b.id, b);
            return;
        }
        let shape = self.shape_of(&mut rd, &b, &air, cap);
        self.visited += rd.reads * 512;
        drop(rd);
        self.finish(
            world, water, b, shape, frontier, unloaded, ledger, changed, cols,
        );
    }

    /// Step 6 of body `b`'s refresh: its shape and level (a top layer the
    /// level is inside of takes the air beside it too), its region
    /// stopping at the frontier as at a wall.
    fn shape_of(&self, rd: &mut Reader<'_>, b: &Body, air: &[IVec3], cap: u64) -> shape::Shape {
        let partial = (b.level.rem_euclid(F) != 0).then(|| b.level.div_euclid(F) as i32);
        rd.walls = true;
        let sea = |c: (i32, i32), y: i32| self.sea_row(c, y);
        shape::analyse(rd, &b.owned, air, partial, b.volume, cap, &sea)
    }
}
