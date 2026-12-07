//! What reaches the bodies from outside (see the module docs): the water
//! of chunks that come into reach, and the journal's writes, booked
//! against the bodies before their refresh.

use glam::IVec3;
use lithium_core::World;
use lithium_core::journal::{BrickChange, ChangeSource};
use lithium_core::refs::{BrickRefKind, ChunkRefKind};
use rayon::prelude::*;

use super::cells::{F, voxel_of};
use super::cost::ms;
use super::flood::{BKey, Reader, bkey, unbkey};
use super::listing::relist;
use super::nearest::nearest_first;
use super::{Bodies, Reach, TAKE_IN_BATCH, TAKE_IN_BATCH_MAX, TAKE_IN_POOL_MIN};

use crate::state::{Key, key, unkey};
use crate::water::Ledger;

/// A chunk's water no body owns, per brick in key order, and how many of
/// its bricks were of mixed materials (read voxel by voxel).
type ChunkWater = (Vec<(BKey, [u64; 8])>, u32);

impl Bodies {
    /// Take in the water of the window's chunks once they are loaded
    /// (stream-in: generated seas and lakes become bodies), and forget
    /// chunks that left it (their water is taken in again when they
    /// return). The lists move with the window ([`relist`]); the chunks
    /// not loaded yet are looked at every tick.
    pub(super) fn scan(&mut self, world: &World, water: u8, reach: Reach<'_>) {
        if self.anchors != reach.anchors {
            self.anchors = reach.anchors.to_vec();
            self.order_stale = true;
        }
        if self.window != Some(reach.window) {
            let old = self.window.replace(reach.window);
            relist(&mut self.scanned, &mut self.unscanned, old, reach.window);
            self.order_stale = true;
        }
        if self.unscanned.is_empty() {
            return;
        }
        // First sight in turns: a chunk costs [`super::SIGHT_CHUNK`]; past a
        // quarter of the tick's budget (the rest is discovery's) the loaded
        // chunks nearest the anchors are looked at (ties in key order) and
        // the rest wait for the next tick.
        let room = if self.settling {
            usize::MAX
        } else {
            ((self.sight() / 4).saturating_sub(self.spent) / super::SIGHT_CHUNK)
                .clamp(1, super::SCAN_PER_TICK as u64) as usize
        };
        let t = std::time::Instant::now();
        if self.order_stale {
            nearest_first(
                &self.unscanned,
                reach.anchors,
                &mut self.sorter,
                &mut self.order,
            );
            self.order_stale = false;
        }
        // The front's loads are tested in order on this thread (32, 768
        // table reads take about 0.3 ms; in parallel windows, the pool's
        // joins under a flight's generation load took up to 10 ms). Chunks
        // not loaded are passed over (nearer chunks not loaded took the
        // room from a loaded one for good), up to SCAN_LOOK_PER_TICK.
        let look = if self.settling {
            usize::MAX
        } else {
            super::SCAN_LOOK_PER_TICK
        };
        let mut ready: Vec<Key> = Vec::new();
        // Where each lies in `order`.
        let mut ready_at: Vec<usize> = Vec::new();
        for (i, k) in self.order.iter().enumerate() {
            if ready.len() >= room || i >= look {
                break;
            }
            if super::flood::body_loaded(world, unkey(k)) {
                ready.push(*k);
                ready_at.push(i);
            }
        }
        self.cost.front_ms += ms(t);
        // Their water is taken in nearest the anchors first, at most
        // [`super::TAKE_IN_PER_TICK`] bricks of it a tick: a chunk past it
        // waits in `unscanned`, a wall to discovery's floods meanwhile
        // (`discover.rs`). Chunks without water cost nothing.
        let budget = if self.settling {
            usize::MAX
        } else {
            self.take_in()
        };
        let mut taken = 0usize;
        let mut took: Vec<Key> = Vec::new();
        let mut took_at: Vec<usize> = Vec::new();
        // Batches double while under half the budget (a chunk step's 3, 400
        // chunks in 53 joins of 64 waited on the pool).
        let (mut at, mut size) = (0, TAKE_IN_BATCH);
        while at < ready.len() && taken < budget {
            let first = at;
            let batch = &ready[at..(at + size).min(ready.len())];
            at += batch.len();
            // Only the chunks holding water are read, on the pool from
            // [`TAKE_IN_POOL_MIN`] (a flight's dry chunks cost 0.3 us each
            // here, its joins 1-3 ms each on a loaded machine).
            let t = std::time::Instant::now();
            let wet: Vec<usize> = (0..batch.len())
                .filter(|&j| holds_water(world, water, unkey(&batch[j])))
                .collect();
            self.cost.wet_ms += ms(t);
            let mut found: Vec<ChunkWater> = vec![(Vec::new(), 0); batch.len()];
            let this = &*self;
            let read = |&j: &usize| {
                let t = std::time::Instant::now();
                let f = this.chunk_water(world, water, batch[j]);
                (f, ms(t))
            };
            let t = std::time::Instant::now();
            let pooled = wet.len() >= TAKE_IN_POOL_MIN;
            let got: Vec<_> = if pooled {
                wet.par_iter().map(read).collect()
            } else {
                wet.iter().map(read).collect()
            };
            self.cost.read_ms += ms(t);
            self.cost.pool_joins += pooled as u32;
            self.cost.chunks_read += wet.len() as u32;
            for (j, (f, call)) in wet.into_iter().zip(got) {
                self.cost.call_ms += call;
                self.cost.call_max_ms = self.cost.call_max_ms.max(call);
                found[j] = f;
            }
            for (j, (k, (f, mixed))) in batch.iter().zip(found).enumerate() {
                self.cost.bricks_mixed += mixed;
                if taken >= budget && !f.is_empty() {
                    continue;
                }
                taken += f.len();
                self.cost.bricks_taken += f.len() as u32;
                took.push(*k);
                took_at.push(ready_at[first + j]);
                self.scanned.insert(*k);
                for (bk, m) in f {
                    let slot = self.loose.entry(bk).or_insert([0; 8]);
                    for z in 0..8 {
                        slot[z] |= m[z];
                    }
                }
            }
            if taken < budget / 2 {
                size = (size * 2).min(TAKE_IN_BATCH_MAX);
            }
        }
        self.spent += super::SIGHT_CHUNK * took.len() as u64;
        if took.len() == self.unscanned.len() {
            self.unscanned.clear();
            self.order.clear();
        } else if !took.is_empty() {
            // The taken chunks lie in the tested front, at `took_at`
            // (ascending).
            let mut gone = took_at.iter().peekable();
            let mut i = 0;
            self.order.retain(|_| {
                let g = gone.next_if(|&&p| p == i).is_some();
                i += 1;
                !g
            });
            // One walk beside the sorted taken chunks.
            took.sort_unstable();
            let mut i = 0;
            self.unscanned.retain(|k| {
                while took.get(i).is_some_and(|t| t < k) {
                    i += 1;
                }
                took.get(i) != Some(k)
            });
        }
    }

    /// Whether loaded chunk `c`'s water waits to be taken in
    /// ([`Bodies::scan`]): discovery's floods stop at it.
    pub(super) fn waits(&self, world: &World, c: IVec3) -> bool {
        !self.unscanned.is_empty()
            && self.unscanned.binary_search(&key(c)).is_ok()
            && super::flood::body_loaded(world, c)
    }

    /// List waiting chunk `k` in the scan's order: in its place, without
    /// sorting the whole order again.
    fn wait_in_order(&mut self, k: Key) {
        if self.order_stale {
            return;
        }
        let at = |o: &Key| (crate::state::distance2(&self.anchors, unkey(o)), *o);
        let t = at(&k);
        let p = self.order.partition_point(|o| at(o) < t);
        self.order.insert(p, k);
    }

    /// Forget chunk `c`'s loose water (its chunk left the bodies' reach
    /// before the scan's listing did).
    pub(super) fn forget_chunk(&mut self, c: IVec3) {
        for bi in 0..lithium_core::consts::CHUNK_BRICK_COUNT {
            let k = bkey(c * 8 + lithium_core::consts::brick_coord(bi).as_ivec3());
            self.touch_partial(k);
            self.forget_joining(k);
            self.loose.remove(&k);
            self.placed.remove(&k);
        }
    }

    /// Take chunk `c` in again once it is loaded: a refresh read it
    /// unloaded, so the water its body owned there left the body.
    pub(super) fn rescan(&mut self, c: IVec3) {
        let k = key(c);
        if self.scanned.remove(&k)
            && let Err(i) = self.unscanned.binary_search(&k)
        {
            self.unscanned.insert(i, k);
            self.wait_in_order(k);
        }
    }

    /// Chunk `k`'s water that no body owns, per brick in key order (what
    /// [`Bodies::scan`] takes in as loose; nothing unless [`holds_water`]),
    /// and its bricks of mixed materials read.
    fn chunk_water(&self, world: &World, water: u8, k: Key) -> ChunkWater {
        let mut out = Vec::new();
        let mut mixed = 0;
        let c = unkey(&k);
        let pool = match world.level0_ref(c).kind() {
            ChunkRefKind::Uniform(m) if m == water => None,
            ChunkRefKind::Pool(ci) => Some(ci),
            _ => return (out, 0),
        };
        for bi in 0..lithium_core::consts::CHUNK_BRICK_COUNT {
            let gb = c * 8 + lithium_core::consts::brick_coord(bi).as_ivec3();
            let mut m = match pool.map(|ci| world.chunk_data(ci).bricks[bi].kind()) {
                None => [u64::MAX; 8],
                Some(BrickRefKind::Uniform(m)) if m == water => [u64::MAX; 8],
                // Most bricks hold no water: their materials skip them
                // before their masks are found (the chunks a 4 m chunk step
                // brings into reach cost 3-6 ms; a byte search of every
                // brick still cost a flight's take-in 1-6 ms a tick).
                Some(BrickRefKind::Pool(i)) => {
                    if !world.bricks.holds(i, water) {
                        continue;
                    }
                    mixed += 1;
                    super::flood::read(world, water, gb).water
                }
                Some(_) => continue,
            };
            let k = bkey(gb);
            for id in self.index.get(&k).into_iter().flatten() {
                if let Some(o) = self.list.get(id).and_then(|b| b.owned.get(&k)) {
                    for z in 0..8 {
                        m[z] &= !o[z];
                    }
                }
            }
            if m != [0; 8] {
                out.push((k, m));
            }
        }
        (out, mixed)
    }

    /// Book the journal's writes against the bodies: water a command
    /// displaced with a solid stays in its body (the level rises at the
    /// refresh), water a command removed is booked as gone, water a rule
    /// changed was booked by the rule, and placed water is loose until a
    /// body takes it.
    pub(crate) fn book(
        &mut self,
        world: &World,
        water: u8,
        journal: &[BrickChange],
        ledger: &mut Ledger,
    ) {
        if journal.is_empty() {
            return;
        }
        // The entries by brick in key order, each brick's in journal
        // order (sorting (key, index) pairs avoids per-brick vector map
        // allocation overhead).
        let mut by_brick: Vec<(BKey, usize)> = journal
            .iter()
            .enumerate()
            .map(|(i, e)| (bkey(e.brick), i))
            .collect();
        by_brick.sort_unstable();
        let mut rd = Reader::new(world, water);
        let mut now_of = vec![[0u64; 8]; journal.len()];
        let mut idx = Vec::new();
        for run in by_brick.chunk_by(|a, b| a.0 == b.0) {
            let k = &run[0].0;
            idx.clear();
            idx.extend(run.iter().map(|&(_, i)| i));
            let gb = unbkey(*k);
            // Rule writes to a brick without water, before or after (a
            // burning field's 3,600 a tick): no water to find, and its
            // solid voxels are read only for commands and water that went,
            // so the brick is not read.
            let dry = idx.iter().all(|&i| {
                journal[i].source == ChangeSource::Simulation && journal[i].water_before == [0; 8]
            }) && holds_no_water(world, water, gb);
            let m = if dry {
                Default::default()
            } else {
                rd.brick(gb)
            };
            // Each entry's result: the state after it, walking back from
            // the world as it is.
            let mut state = m.water;
            for &i in idx.iter().rev() {
                let e = &journal[i];
                for z in 0..8 {
                    now_of[i][z] = state[z] & e.changed[z];
                    state[z] = (state[z] & !e.changed[z]) | (e.water_before[z] & e.changed[z]);
                }
            }
            if self.partial.is_some() || self.joining.is_some() {
                let gone: [u64; 8] = std::array::from_fn(|z| state[z] & !m.water[z]);
                self.edit_partial(*k, &gone);
                self.edit_joining(*k, &gone);
            }
            for &i in &idx {
                let e = &journal[i];
                if e.source.is_water() {
                    continue;
                }
                if self.steps.is_some() {
                    self.touch_steps(*k, &e.changed);
                }
                let command = e.source == ChangeSource::Command;
                // What a command left open (air now): where a sea wakes.
                let mut opened = [0u64; 8];
                if command {
                    let air = m.air();
                    for z in 0..8 {
                        opened[z] = e.changed[z] & air[z];
                    }
                    if opened != [0; 8] {
                        self.commanded.push((*k, opened));
                    }
                }
                // Surface water a rule turned solid where that changes
                // nothing beyond the voxel leaves its body in place
                // (`skin.rs`): no touch, no refresh.
                let mut skin = [0u64; 8];
                if e.source == ChangeSource::Simulation {
                    for z in 0..8 {
                        let mut bits =
                            e.water_before[z] & e.changed[z] & !now_of[i][z] & m.solid[z];
                        while bits != 0 {
                            let b = bits.trailing_zeros();
                            bits &= bits - 1;
                            let v = voxel_of(gb, z, b);
                            // Judged in order, each after the ones before
                            // it left.
                            if let Some(id) = self.owner(v)
                                && self.skin_local(&mut rd, id, v)
                            {
                                self.skin_take(id, v);
                                skin[z] |= 1 << b;
                            }
                        }
                    }
                }
                // A command that only placed water: every voxel it changed
                // is water now and was not.
                let placed = command
                    && (0..8).all(|z| {
                        let was = e.water_before[z] & e.changed[z];
                        e.changed[z] & !(now_of[i][z] & !was) == 0
                    });
                if skin == [0; 8] {
                    self.touch(*k, &e.changed, command, placed, &opened);
                } else {
                    let mut rest = e.changed;
                    for z in 0..8 {
                        rest[z] &= !skin[z];
                    }
                    self.touch(*k, &rest, command, placed, &opened);
                }
                // The brick's owners, looked up once for its words.
                let mut ids: Option<Vec<u32>> = None;
                for (z, &now) in now_of[i].iter().enumerate() {
                    let was = e.water_before[z] & e.changed[z];
                    // The water gone, a word per body owning some of it (an
                    // owner lookup a voxel); a command's solid displaced
                    // it.
                    let mut gone = was & !now & !skin[z];
                    let displaced = if command { m.solid[z] } else { 0 };
                    let owners: &[u32] = if gone == 0 {
                        &[]
                    } else {
                        ids.get_or_insert_with(|| self.index.get(k).cloned().unwrap_or_default())
                    };
                    for &id in owners {
                        let Some(body) = self.list.get_mut(&id) else {
                            continue;
                        };
                        let Some(o) = body.owned.get_mut(k) else {
                            continue;
                        };
                        let mine = o[z] & gone;
                        if mine == 0 {
                            continue;
                        }
                        o[z] &= !mine;
                        if *o == [0; 8] {
                            body.owned.remove(k);
                        }
                        gone &= !mine;
                        body.found_in = 0;
                        body.changed.insert((k.0, k.2));
                        let n = mine.count_ones() as i64;
                        let d = (mine & displaced).count_ones() as i64;
                        body.written -= n as u64;
                        if body.infinite {
                            ledger.sea += d * F;
                        } else {
                            body.displaced += d * F;
                            body.volume -= (n - d) * F;
                            self.dirty.insert(id);
                        }
                        if command {
                            ledger.commands += (n - d) * F;
                        }
                    }
                    let free = gone;
                    // Water in no body, and water placed, a word at a time
                    // (the flood's placed water, a tree insert a voxel, was
                    // 24 ms of the dam's opening).
                    clear_word(&mut self.loose, *k, z, free);
                    clear_word(&mut self.placed, *k, z, free);
                    // A still piece whose seed went before a body claimed
                    // it: its balance goes with the water (`still.rs`).
                    if free != 0 && !self.still.is_empty() {
                        let mut g = [0u64; 8];
                        g[z] = free;
                        ledger.basins += self.still.claim_gone(*k, &g);
                    }
                    let came = now & !was;
                    or_word(&mut self.loose, *k, z, came);
                    or_word(&mut self.placed, *k, z, came);
                    if command {
                        ledger.commands +=
                            (free.count_ones() as i64 - came.count_ones() as i64) * F;
                    }
                }
            }
        }
    }
}

/// Whether level 0 brick `gb` holds no `water`, by its materials alone
/// (`false` when they are not known).
fn holds_no_water(world: &World, water: u8, gb: IVec3) -> bool {
    let bi = lithium_core::consts::brick_index_v((gb & 7).as_uvec3());
    match world.brick_ref(0, gb >> 3, bi).kind() {
        BrickRefKind::Empty => true,
        BrickRefKind::Uniform(m) => m != water,
        BrickRefKind::Pool(i) => world.bricks.materials()[i as usize]
            .ids()
            .is_some_and(|ids| !ids.contains(&water)),
    }
}

/// Set `bits` of word `z` of brick `k` in `cells`. Whether level 0 chunk
/// `c` holds a voxel of `water` (from its bricks' materials).
fn holds_water(world: &World, water: u8, c: IVec3) -> bool {
    match world.level0_ref(c).kind() {
        ChunkRefKind::Uniform(m) => m == water,
        ChunkRefKind::Pool(ci) => world.chunk_data(ci).bricks.iter().any(|b| match b.kind() {
            BrickRefKind::Uniform(m) => m == water,
            BrickRefKind::Pool(i) => world.bricks.holds(i, water),
            _ => false,
        }),
        _ => false,
    }
}

fn or_word(cells: &mut super::flood::Cells, k: BKey, z: usize, bits: u64) {
    if bits != 0 {
        cells.entry(k).or_insert([0; 8])[z] |= bits;
    }
}

/// Clear `bits` of word `z` of brick `k` in `cells` (an emptied brick
/// leaves it, as [`remove`] does).
fn clear_word(cells: &mut super::flood::Cells, k: BKey, z: usize, bits: u64) {
    if bits == 0 {
        return;
    }
    if let Some(m) = cells.get_mut(&k) {
        m[z] &= !bits;
        if *m == [0; 8] {
            cells.remove(&k);
        }
    }
}
