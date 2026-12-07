//! Discovery (see the module docs): water in no body, placed or
//! streamed in, becomes a body, joins the body or sea it reaches, or
//! goes to the columns.

use glam::IVec3;
use lithium_core::World;

use super::cells::{F, both, take_out, top_y, union, union_owned, voxel_of, within};
use super::cost::ms;
use super::flood::{BKey, Cells, Flood3, Reader, count, insert, lowest, unbkey};
use super::partial::Partial;
use super::step::{PREFETCH_LOOSE, PREFETCH_MIN};
use super::{Bodies, Body};
use crate::water::Ledger;

/// The chunks `w` has voxels in, each once.
fn chunks_of(w: &Cells) -> impl Iterator<Item = IVec3> + '_ {
    let mut last = None;
    w.keys().filter_map(move |k| {
        let c = unbkey(*k) >> 3;
        (last != Some(c)).then(|| {
            last = Some(c);
            c
        })
    })
}

/// The first voxel of `a` in key order (brick, then bit) not in `skip`.
fn first(a: &Cells, skip: &Cells) -> Option<IVec3> {
    a.iter().find_map(|(k, m)| {
        let s = skip.get(k).copied().unwrap_or([0; 8]);
        (0..8).find_map(|z| {
            let r = m[z] & !s[z];
            (r != 0).then(|| voxel_of(unbkey(*k), z, r.trailing_zeros()))
        })
    })
}

/// Bricks discovery's floods read a tick at most: a flood past them stops
/// and goes on at the next tick, discovery waiting for it, so a sea's first
/// sight (16.8 M voxels a flood at the cap) is spread over ticks instead of
/// 50-130 ms each. About 1 M voxels, 1-4 ms.
pub(crate) const FLOOD_BRICKS_PER_TICK: u64 = 2048;

/// Loose bricks nearest the anchors the first sight's order lists (the
/// rest wait for the next tick's order).
pub(super) const SIGHT_FRONT: usize = 4 * FLOOD_BRICKS_PER_TICK as usize;

/// A discovery flood from voxel `seed`.
fn flood_from(seed: IVec3) -> Flood3 {
    let mut s = Cells::new();
    insert(&mut s, seed);
    Flood3::new(&s)
}

/// Times a flood carried over ticks may find its water changed under it and
/// start again before it runs whole.
const FLOOD_RESTARTS: u32 = 2;

impl Bodies {
    /// Bodies for the water in no body, in key order, reading at most
    /// `budget` voxels. Water that reaches a body's goes to that body's
    /// refresh; water that reaches only seas joins the first of them.
    pub(super) fn discover(&mut self, world: &World, water: u8, budget: u64, ledger: &mut Ledger) {
        // A sea found last tick takes the rest of its water first.
        let t = std::time::Instant::now();
        let joining = self.join_rest(ledger);
        self.cost.loose_bricks = self.loose.len() as u32;
        let join_ms = ms(t);
        // Its part of discovery's time is the join's.
        self.cost.join_ms += join_ms;
        self.cost.discover_ms -= join_ms;
        if joining {
            return;
        }
        if self.loose.is_empty() {
            let t = std::time::Instant::now();
            self.release_held(world, None);
            self.cost.held_ms += ms(t);
            if self.loose.is_empty() {
                return;
            }
        }
        // The floods read [`FLOOD_BRICKS_PER_TICK`] bricks a tick at most
        // over the settle's rounds; a flood carried over ticks goes on
        // alone.
        let carry = self.partial.is_some();
        let room = if self.settling {
            u64::MAX
        } else {
            FLOOD_BRICKS_PER_TICK.saturating_sub(self.flooded)
        };
        if room == 0 {
            return;
        }
        let cap = self.cells_cap();
        let mut rd = Reader::new(world, water).bodies();
        rd.timed = true;
        // First sight in turns: when the streamed water in no body would
        // not fit the tick's budget (its flood and its first refresh),
        // placed water is found first, in key order, then the streamed
        // water nearest the anchors first while the budget lasts; a body
        // whose first refresh does not fit waits for the next tick.
        let t_sight = std::time::Instant::now();
        let over = !self.settling && self.spent >= self.sight() / 2;
        let order = if self.settling || over || carry {
            Vec::new()
        } else {
            self.sight_order()
        };
        // Past half the budget only placed water is found (in key order).
        let spread = over || !order.is_empty();
        let ahead = PREFETCH_LOOSE.min(room.try_into().unwrap_or(usize::MAX));
        if spread {
            rd.prefetch(order.iter().take(ahead).map(|e| e.1));
        } else if !carry && self.loose.len() >= PREFETCH_MIN {
            rd.prefetch(self.loose.keys().take(ahead).copied());
        }
        self.cost.sight_ms += ms(t_sight);
        let t_skip = std::time::Instant::now();
        let mut next = 0;
        let mut skip = Cells::new();
        // Water in chunks whose stream-in waits is no seed yet (a flood
        // carried over ticks takes none).
        if !carry && !self.unscanned.is_empty() {
            let mut at = None;
            for (k, m) in &self.loose {
                let c = unbkey(*k) >> 3;
                let waits = match at {
                    Some((d, w)) if d == c => w,
                    _ => {
                        let w = self.waits(world, c);
                        at = Some((c, w));
                        w
                    }
                };
                if waits {
                    skip.insert(*k, *m);
                }
            }
        }
        self.cost.skip_ms += ms(t_skip);
        let mut used = 0u64;
        // The bricks each sea took in, merged into its list once at the end.
        let mut joined = super::sea::Joined::new();
        let mut carried_done = false;
        // The carried flood while placed water takes its turn.
        let mut aside: Option<Partial> = None;
        // Water a carried flood held at its end, still in the loose water.
        let mut kept = None;
        while used < budget
            && !carried_done
            && (self.settling || self.flooded < FLOOD_BRICKS_PER_TICK)
        {
            if let Some(a) = aside.take() {
                self.partial = Some(a);
            }
            // Placed water goes before a carried flood, on its own (water
            // placed after a flight stood still for seconds behind a sea's
            // first sight): its flood stops at water in no body that is not
            // placed or that the carried flood reached, and water touching
            // that waits for the carried flood to find it. A carried flood
            // of placed water takes no turns: other placed water waits for
            // it.
            let turn = match &self.partial {
                Some(c) if !super::flood::has(&self.placed, c.seed) => {
                    first_placed(&self.loose, &self.placed, &skip).map(|s| (s, c))
                }
                _ => None,
            };
            let turn = match turn {
                Some((s, c)) => {
                    let k = super::flood::bkey(s >> 3);
                    let (z, bit) = super::flood::bit_of(s);
                    if c.flood.reached_in(k)[z] >> bit & 1 != 0 {
                        let mut m = both_brick(&self.loose, &self.placed, k);
                        if let Some(o) = skip.get(&k) {
                            for z in 0..8 {
                                m[z] |= o[z];
                            }
                        }
                        skip.insert(k, m);
                        continue;
                    }
                    aside = self.partial.take();
                    Some(s)
                }
                None => None,
            };
            let mut walls = Cells::new();
            // A flood the last tick stopped goes on first; once it ends
            // this round ends (the next finds in the usual order).
            let resumed = if turn.is_some() {
                None
            } else {
                self.partial.take()
            };
            let carried = resumed.is_some();
            let restarts = resumed.as_ref().map_or(0, |p| p.restarts);
            let t = std::time::Instant::now();
            let (seed, streamed) = if let Some(p) = &resumed {
                (Some(p.seed), p.streamed)
            } else if let Some(s) = turn {
                (Some(s), false)
            } else if spread {
                match first_placed(&self.loose, &self.placed, &skip) {
                    Some(s) => (Some(s), false),
                    None if self.spent < self.sight() / 2 => {
                        (self.next_streamed(&order, &mut next, &skip), true)
                    }
                    None => (None, false),
                }
            } else {
                (first(&self.loose, &skip), false)
            };
            self.cost.seed_ms += ms(t);
            let Some(seed) = seed else {
                break;
            };
            let mut p = resumed.unwrap_or_else(|| Partial {
                seed,
                streamed,
                flood: flood_from(seed),
                restarts,
                ..Partial::default()
            });
            rd.frontier = p.frontier;
            rd.touched = std::mem::take(&mut p.touched);
            // The flood stops at bodies' water (it ran through a lake
            // beside placed water); the bodies beside it are its owners.
            // Chunks whose water waits to be taken in are walls, and so is
            // held water; a flood that meets either and no body is held
            // with it.
            let (mut pending, mut met_held, mut met_sea) = (p.pending, p.met_held, p.met_sea);
            let mut met = std::mem::take(&mut p.met);
            let mut edge = std::mem::take(&mut p.edge);
            let mut at: Option<(IVec3, bool)> = None;
            let reads = if self.settling || p.restarts >= FLOOD_RESTARTS {
                u64::MAX
            } else {
                FLOOD_BRICKS_PER_TICK.saturating_sub(self.flooded)
            };
            let mut flood = std::mem::take(&mut p.flood);
            let before = flood.bricks();
            let reads_before = rd.reads;
            let (mixed_before, read_before) = (rd.mixed, rd.read_time);
            let room = flood.room();
            let work = flood.work();
            let t_run = std::time::Instant::now();
            let done = flood.run(cap, reads, &mut |gb| {
                let m = rd.water_once(gb);
                if !self.unscanned.is_empty() {
                    let c = gb >> 3;
                    let waits = match at {
                        Some((d, w)) if d == c => w,
                        _ => {
                            let w = self.waits(rd.world, c);
                            at = Some((c, w));
                            w
                        }
                    };
                    if waits {
                        if m != [0; 8] {
                            pending = true;
                            met.push(crate::state::key(c));
                            edge.insert(super::flood::bkey(gb));
                        }
                        return [0; 8];
                    }
                }
                let mut u = self.unowned(gb, m);
                if u != m {
                    edge.insert(super::flood::bkey(gb));
                    if !met_sea {
                        met_sea = self
                            .ids_in(gb)
                            .any(|id| self.list.get(&id).is_some_and(|b| b.infinite));
                    }
                }
                if let Some(h) = self.held_back.get(&super::flood::bkey(gb)) {
                    for z in 0..8 {
                        met_held |= u[z] & h[z] != 0;
                        u[z] &= !h[z];
                    }
                }
                if let Some(c) = aside.as_ref().filter(|_| turn.is_some()) {
                    let k = super::flood::bkey(gb);
                    let p = self.placed.get(&k).copied().unwrap_or([0; 8]);
                    let r = c.flood.reached_in(k);
                    let mut wall = [0u64; 8];
                    for z in 0..8 {
                        wall[z] = u[z] & (!p[z] | r[z]);
                        u[z] &= !wall[z];
                    }
                    if wall != [0; 8] {
                        walls.insert(k, wall);
                    }
                }
                u
            });
            self.cost.flood_ms += ms(t_run);
            self.flooded += flood.bricks() - before;
            self.cost.bricks_flooded += (flood.bricks() - before) as u32;
            self.cost.flood_reads += (rd.reads - reads_before) as u32;
            self.cost.flood_mixed += (rd.mixed - mixed_before) as u32;
            self.cost.flood_read_ms += (rd.read_time - read_before).as_secs_f32() * 1000.0;
            let done_work = flood.work();
            self.cost.flood_pops += (done_work.pops - work.pops) as u32;
            self.cost.flood_idle += (done_work.idle - work.idle) as u32;
            self.cost.flood_passes += (done_work.passes - work.passes) as u32;
            self.cost.flood_eligible_ms += (done_work.eligible_ns - work.eligible_ns) as f32 * 1e-6;
            self.cost.flood_out_ms += (done_work.out_ns - work.out_ns) as f32 * 1e-6;
            self.cost.flood_size = self.cost.flood_size.max(flood.bricks() as u32);
            let now = flood.room();
            self.cost.map_grown += (now.0 != room.0) as u32;
            self.cost.queue_grown += (now.1 != room.1) as u32;
            // Out of reads beside a sea: what it reached since it last
            // stopped joins the sea now, as the whole flood would have
            // joined it, and the flood goes on from where it stopped next
            // tick (started again from the nearest water, each tick sorted
            // 140, 000 loose bricks again).
            let mut goes_on = false;
            let mut mixed = p.mixed;
            let mut owners_now = std::mem::take(&mut p.owners);
            let mut recheck = std::mem::take(&mut p.recheck);
            let (mut stop_halo_ms, mut stop_ms, mut reached_ms) = (0.0, 0.0, 0.0);
            let done = done.or_else(|| {
                if !met_sea || mixed || self.settling || turn.is_some() {
                    return None;
                }
                // The halo of what it reached since its last stop, and
                // where writes met it since, lies in bricks beside those
                // that it has not read yet or whose reads met a body's
                // water (a stop costs what the tick read, not all it
                // reached).
                let t_stop = std::time::Instant::now();
                let mut at: Vec<BKey> = flood
                    .take_fresh()
                    .into_iter()
                    .flat_map(super::seven)
                    .chain(recheck.drain(..))
                    .filter(|k| edge.contains(k) || !flood.has_brick(*k))
                    .collect();
                at.sort_unstable();
                at.dedup();
                stop_ms += ms(t_stop);
                let t_halo = std::time::Instant::now();
                owners_now.extend(self.halo_owners(&|k| flood.reached_in(k), &at));
                stop_halo_ms += ms(t_halo);
                mixed = owners_now
                    .iter()
                    .any(|id| self.list.get(id).is_none_or(|b| !b.infinite));
                if owners_now.is_empty() || mixed {
                    return None;
                }
                let t_reached = std::time::Instant::now();
                let w = flood.reached();
                reached_ms += ms(t_reached);
                #[cfg(test)]
                assert_eq!(
                    owners_now,
                    self.owners_in(&super::flood::halo(&w), u32::MAX),
                    "halo_owners: a stopped flood's"
                );
                goes_on = true;
                Some((w, false))
            });
            self.cost.halo_ms += stop_halo_ms;
            self.cost.stop_ms += stop_ms;
            self.cost.reached_ms += reached_ms;
            if turn.is_some() && done.is_none() {
                // Out of reads: a turn ends within a tick or never (placed
                // water past a tick's flood was dropped every tick and
                // stood in the air). It floods on from its seed as the
                // carried flood from the next tick, without walls; the
                // flood it stood aside for is dropped, and its water is
                // found again after.
                aside = None;
                self.partial = Some(Partial {
                    seed,
                    flood: flood_from(seed),
                    ..Partial::default()
                });
                break;
            }
            if turn.is_some()
                && done
                    .as_ref()
                    .is_none_or(|(w, _)| !both(&super::flood::halo(w), &walls).is_empty())
            {
                // Out of reads, or touching water the carried flood is to
                // find: it waits for that flood.
                let w = match done {
                    Some((w, _)) => w,
                    None => flood.reached(),
                };
                union(&mut skip, &w);
                insert(&mut skip, seed);
                continue;
            }
            let Some((mut w, over)) = done else {
                // Out of reads: the flood goes on at the next tick, and
                // discovery with it.
                let t = std::time::Instant::now();
                self.partial = Some(Partial {
                    flood,
                    pending,
                    met_held,
                    met_sea,
                    mixed,
                    owners: owners_now,
                    recheck,
                    met,
                    edge,
                    frontier: rd.frontier,
                    touched: std::mem::take(&mut rd.touched),
                    ..p
                });
                self.cost.carry_ms += ms(t);
                break;
            };
            // A flood carried over ticks whose bricks an unload met, or
            // whose water a body took, floods again (a write edits it,
            // `edit_partial`).
            let again = carried && {
                let t = std::time::Instant::now();
                let again = p.stale
                    || !self.owners_in(&w, u32::MAX).is_empty()
                    || !chunks_of(&w).all(|c| super::flood::body_loaded(world, c));
                self.cost.check_ms += ms(t);
                again
            };
            if again {
                self.cost.restarts += 1;
                self.partial = Some(Partial {
                    seed,
                    streamed,
                    restarts: p.restarts + 1,
                    flood: flood_from(seed),
                    ..Partial::default()
                });
                continue;
            }
            if goes_on {
                let t = std::time::Instant::now();
                flood.told();
                self.cost.reached_ms += ms(t);
                let t = std::time::Instant::now();
                self.partial = Some(Partial {
                    flood,
                    pending,
                    met_held,
                    met_sea,
                    met: std::mem::take(&mut met),
                    edge: std::mem::take(&mut edge),
                    frontier: rd.frontier,
                    touched: rd.touched.clone(),
                    ..p
                });
                self.cost.carry_ms += ms(t);
            }
            carried_done = carried || goes_on;
            used += count(&w);
            if spread {
                self.spent += count(&w);
            }
            let t_hand = std::time::Instant::now();
            if w.is_empty() {
                let c = seed >> 6;
                if super::flood::body_loaded(world, c) {
                    // Not water any more: forget its brick's loose voxels
                    // that are not (one flood a voxel cost 8 s).
                    let gb = seed >> 3;
                    let m = self.unowned(gb, rd.water_once(gb));
                    let k = super::flood::bkey(gb);
                    for set in [&mut self.loose, &mut self.placed] {
                        if let Some(s) = set.get_mut(&k) {
                            for z in 0..8 {
                                s[z] &= m[z];
                            }
                            if *s == [0; 8] {
                                set.remove(&k);
                            }
                        }
                    }
                } else {
                    // Its chunk left the bodies' reach: forget the chunk's
                    // loose water at once, taken in again when it returns.
                    self.forget_chunk(c);
                    self.rescan(c);
                }
                self.cost.forgot_ms += ms(t_hand);
                continue;
            }
            // Found at its stops already for a flood that joins a sea as
            // it goes.
            let owners = if goes_on {
                owners_now
            } else {
                let mut at: Vec<BKey> = edge.iter().copied().collect();
                at.sort_unstable();
                let t_halo = std::time::Instant::now();
                let owners = self.halo_owners(&|k| w.get(&k).copied().unwrap_or([0; 8]), &at);
                self.cost.halo_ms += ms(t_halo);
                owners
            };
            #[cfg(test)]
            assert_eq!(
                owners,
                self.owners_in(&super::flood::halo(&w), u32::MAX),
                "halo_owners"
            );
            // Water past the cap is a sea whatever the chunks still waiting
            // hold (a sea's first floods were held back and flooded to the
            // cap again until every chunk had streamed in).
            let t_hand = std::time::Instant::now();
            if (pending || met_held) && owners.is_empty() && !over {
                self.cost.held_bricks += w.len() as u32;
                self.held_on.extend(met);
                if carried_done {
                    // The round ends here: whether it is held is known at
                    // the release ([`Bodies::release_held`]).
                    kept = Some(w);
                    self.cost.held_back_ms += ms(t_hand);
                    continue;
                }
                take_out(&mut self.loose, &w);
                union_owned(&mut self.held_back, w);
                self.cost.held_back_ms += ms(t_hand);
                continue;
            }
            let seas = owners
                .iter()
                .all(|id| self.list.get(id).is_some_and(|b| b.infinite));
            if let (Some(&sea), true) = (owners.iter().next(), seas) {
                let t = std::time::Instant::now();
                // Seas of the sea's level this water joins are the one sea
                // (a flood past the cap before it met the sea was a sea of
                // its own, at the same level, for good).
                for &other in owners.iter().skip(1) {
                    self.merge_sea(sea, other, &mut joined, ledger);
                }
                // All the water it reached (in reach, all of it is loose).
                let join = w;
                let streamed = !within(&join, &self.placed);
                take_out(&mut self.loose, &join);
                // A sea keeps no volume: the pieces' balance is its.
                ledger.sea += self.still.claim(&join);
                if let Some(mut b) = self.list.remove(&sea) {
                    b.written += count(&join);
                    union(&mut b.owned, &join);
                    let more = joined.entry(sea).or_default();
                    let t_index = std::time::Instant::now();
                    self.index_more(&mut b, join.keys().copied(), more);
                    self.cost.sea_index_ms += ms(t_index);
                    // Its frontier: the unloaded chunks still unloaded, and
                    // those this water's flood reached.
                    let t_frontier = std::time::Instant::now();
                    b.frontier.retain(|c| !super::flood::body_loaded(world, *c));
                    b.frontier.extend(rd.touched.iter().copied());
                    b.frontier.sort_unstable_by_key(|c| (c.z, c.y, c.x));
                    b.frontier.dedup();
                    self.cost.sea_frontier_ms += ms(t_frontier);
                    // A sea under the cap taking in a chunk's water that
                    // loaded later is found again: it may be a lake whose
                    // last chunk came in or came back (one still at the
                    // frontier stays a sea; placed water just joins).
                    if streamed && b.written <= cap && b.frontier.is_empty() {
                        self.dirty.insert(sea);
                    }
                    self.list.insert(sea, b);
                }
                self.cost.sea_ms += ms(t);
                continue;
            }
            if !owners.is_empty() {
                for id in &owners {
                    if let Some(b) = self.list.get_mut(id) {
                        b.changed.extend(w.keys().map(|k| (k.0, k.2)));
                    }
                }
                self.dirty.extend(owners);
                take_out(&mut self.placed, &w);
                union(&mut skip, &w);
                self.cost.to_refresh_ms += ms(t_hand);
                continue;
            }
            // Placed water that reaches no body moves: the columns take it,
            // at the frontier too unless streamed water is with it (seas
            // are for generated and streamed water).
            let placed_only = within(&w, &self.placed);
            if !both(&self.placed, &w).is_empty() && !over && (!rd.frontier || placed_only) {
                take_out(&mut self.loose, &w);
                take_out(&mut self.placed, &w);
                // The columns take a full voxel each.
                ledger.basins += self.still.claim(&w);
                union(&mut self.to_columns, &w);
                self.cost.to_columns_ms += ms(t_hand);
                continue;
            }
            // Placed water past the cap moves too, a flood's worth at a
            // time (it became a sea standing in the air); seas are for
            // generated and streamed water.
            if over && !rd.frontier {
                let p = both(&self.placed, &w);
                if !p.is_empty() {
                    take_out(&mut self.loose, &p);
                    take_out(&mut self.placed, &p);
                    ledger.basins += self.still.claim(&p);
                    union(&mut self.to_columns, &p);
                    self.cost.to_columns_ms += ms(t_hand);
                    continue;
                }
            }
            let t = std::time::Instant::now();
            let n = count(&w);
            // A flood of streamed water past the tick's first-sight budget
            // (it reached water the scan had not listed: TFL's 6.75 M-voxel
            // sea from a seed at the reach's edge) waits for its first
            // refresh as water found in turns does, so its flood and its
            // refresh take two ticks.
            let streamed = streamed
                || (!self.settling && self.spent + n > self.sight() && !within(&w, &self.placed));
            let id = self.take_id();
            let mut b = Body::new(id, vec![lowest(&w).unwrap_or(seed)], n as i64 * F);
            if over || rd.frontier {
                b.infinite = true;
                if rd.frontier {
                    b.frontier = rd.touched.clone();
                    b.frontier.sort_unstable_by_key(|c| (c.z, c.y, c.x));
                    b.frontier.dedup();
                }
                b.volume = 0;
                b.level = (top_y(&w).unwrap_or(seed.y) as i64 + 1) * F;
            }
            // A sea past what a tick takes in joins the rest of its water
            // in the next ticks (`join.rs`).
            let rest = if b.infinite {
                self.split_join(&mut w)
            } else {
                Cells::new()
            };
            take_out(&mut self.loose, &w);
            // The still pieces its water holds (`still.rs`): a sea's
            // balance is its (it keeps no volume).
            let gain = self.still.claim(&w);
            if b.infinite {
                ledger.sea += gain;
            } else {
                b.volume += gain;
            }
            b.written = if rest.is_empty() { n } else { count(&w) };
            b.owned = w;
            if !b.infinite {
                b.found_in = self.settles;
            }
            let sea = b.infinite;
            self.index_body(&mut b);
            if over && !rd.frontier {
                // A sea found whole past the cap: its first refresh would
                // flood the same water to the cap again and find the same
                // sea (36 M voxels read in one tick).
            } else if streamed && self.spent + n > self.sight() {
                self.waiting.push(id);
            } else {
                if streamed {
                    self.spent += n;
                }
                self.dirty.insert(id);
            }
            self.list.insert(id, b);
            // Dug into before it was found: woken there first, its first
            // refresh after the wake (as a body found before the dig is).
            if self.wake_found(id) && !sea && !self.settling && self.dirty.remove(&id) {
                self.again.insert(id);
            }
            self.cost.make_ms += ms(t);
            if !rest.is_empty() {
                self.start_join(id, rest);
                break;
            }
        }
        if let Some(a) = aside.take() {
            self.partial = Some(a);
        }
        let t = std::time::Instant::now();
        for (id, more) in joined {
            if let Some(mut b) = self.list.remove(&id) {
                self.merge_bricks(&mut b, more);
                self.list.insert(id, b);
            }
        }
        self.cost.merge_ms += ms(t);
        self.visited += rd.reads * 512;
        if order.capacity() > 0 {
            self.sight_buf = order;
        }
        let t = std::time::Instant::now();
        self.release_held(world, kept);
        self.cost.held_ms += ms(t);
    }

    /// Let held water go once no chunk its floods met waits, after the
    /// floods of the water taken in this tick listed the chunks the growing
    /// water meets next: a sea streaming in is let go once.
    ///
    /// `kept` is water held this tick but left in the loose water, held
    /// only if the rest is (a sea's carried flood that ended beside chunks
    /// taken in since took 35, 000 bricks out of the loose water and put
    /// them back on the same tick, 5 ms).
    fn release_held(&mut self, world: &World, kept: Option<Cells>) {
        if !self.held_on.is_empty() {
            let mut on = std::mem::take(&mut self.held_on);
            on.retain(|k| self.waits(world, crate::state::unkey(k)));
            self.held_on = on;
            if self.held_on.is_empty() {
                // Back to the loose water, but what a body took meanwhile
                // (one brick at a time; building a set and merging cost
                // ~4.3 ms vs 2.4 ms for 35,000 bricks).
                for (k, mut m) in std::mem::take(&mut self.held_back) {
                    let o = self.owned_in(unbkey(k));
                    for z in 0..8 {
                        m[z] &= !o[z];
                    }
                    if m != [0; 8] {
                        let slot = self.loose.entry(k).or_insert([0; 8]);
                        for z in 0..8 {
                            slot[z] |= m[z];
                        }
                    }
                }
                // Let go with the rest: it is loose already, and no body
                // owns it (the carried flood's check).
                #[cfg(test)]
                if let Some(w) = &kept {
                    assert!(within(w, &self.loose), "kept water is loose");
                    assert!(
                        self.owners_in(w, u32::MAX).is_empty(),
                        "kept water has no owner"
                    );
                }
                return;
            }
        }
        if let Some(w) = kept {
            take_out(&mut self.loose, &w);
            union_owned(&mut self.held_back, w);
        }
    }
}

/// Brick `k`'s voxels in both `a` and `b`.
fn both_brick(a: &Cells, b: &Cells, k: BKey) -> [u64; 8] {
    let (x, y) = (
        a.get(&k).copied().unwrap_or([0; 8]),
        b.get(&k).copied().unwrap_or([0; 8]),
    );
    std::array::from_fn(|z| x[z] & y[z])
}

/// The first voxel of `loose` that `placed` holds (water a write placed),
/// in key order, not in `skip`.
fn first_placed(loose: &Cells, placed: &Cells, skip: &Cells) -> Option<IVec3> {
    placed.iter().find_map(|(k, p)| {
        let m = loose.get(k).copied().unwrap_or([0; 8]);
        let s = skip.get(k).copied().unwrap_or([0; 8]);
        (0..8).find_map(|z| {
            let r = m[z] & p[z] & !s[z];
            (r != 0).then(|| voxel_of(unbkey(*k), z, r.trailing_zeros()))
        })
    })
}
