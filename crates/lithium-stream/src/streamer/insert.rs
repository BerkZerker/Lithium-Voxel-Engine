//! The streamer's insert step (ARCHITECTURE §8): generated chunks into
//! the windows within the per-frame budgets, and what a full pool does.
//! The brick pool has one size, made for the windows' worst case, so
//! streaming reaches its limit only with a pool set too small. Then the
//! nearest chunks are the ones loaded: a nearer chunk evicts farther ones
//! for room (and: without it a camera going underground left the loaded
//! world), and a chunk nothing farther can make room for goes back to the
//! queue and marks the pool full ([`Full`]): nothing as far as it is
//! asked for again until room appears or the camera's chunk changes. No
//! timers and no second list.

use std::time::{Duration, Instant};

use glam::IVec3;
use lithium_core::refs::ChunkRefKind;
use lithium_core::stats::MIB;
use lithium_core::{ChunkKind, ChunkRef, World, WorldError};

use super::{MAX_STALE_DERIVES, Streamer};
use crate::requests::priority;

/// Fill `out` with every loaded chunk that holds pool bricks, keyed by
/// request priority for a camera at `cam`, nearest first.
fn fill_evict_order(world: &World, cam: glam::Vec3, out: &mut Vec<(u64, usize, IVec3)>) {
    out.clear();
    for (li, level) in world.levels.iter().enumerate() {
        for c in level.window_coords() {
            if matches!(level.chunk_ref(c).kind(), ChunkRefKind::Pool(_)) {
                out.push((priority(cam, level.lod, c), li, c));
            }
        }
    }
    out.sort_unstable_by_key(|&(k, li, c)| (k, li, c.z, c.y, c.x));
}

/// The pool is full for the camera in level 0 chunk `cam`: the chunk with
/// priority key `key`, which needs `need` bricks, did not fit and nothing
/// farther could be evicted for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Full {
    key: u64,
    need: usize,
    cam: IVec3,
}

impl Streamer {
    /// Whether the full pool keeps the chunk with priority key `key`
    /// from being asked for.
    pub(super) fn held_back(&self, key: u64) -> bool {
        self.full.is_some_and(|f| key >= f.key)
    }

    /// Forget a full pool once room appeared for the chunk that marked
    /// it, or the camera's chunk changed (other chunks are the nearest
    /// now, and a window move freed what left).
    pub(super) fn recheck_full(&mut self, world: &World, cam: glam::Vec3) {
        let Some(f) = self.full else {
            return;
        };
        let limit = world.config.streaming_brick_limit() as usize;
        let room = world.bricks.used() as usize + f.need <= limit && world.chunks.has_room(1);
        if room || lithium_core::coords::world_to_chunk(cam, 0) != f.cam {
            self.full = None;
        }
    }

    /// Chunk `coord` of `level`, needing `need` bricks, does not fit:
    /// back to the queue, and the pool is full from it on.
    fn refuse(
        &mut self,
        world: &World,
        cam: glam::Vec3,
        (level, coord): (usize, IVec3),
        need: usize,
        why: Option<WorldError>,
    ) {
        self.pending[level].remove(&coord);
        self.stats.pool_full_total += 1;
        self.queue.push(&world.levels, level, coord);
        let key = priority(cam, world.levels[level].lod, coord);
        let nearer = self.full.is_none_or(|f| key < f.key);
        if nearer {
            self.full = Some(Full {
                key,
                need,
                cam: lithium_core::coords::world_to_chunk(cam, 0),
            });
        }
        self.log_pool_full(world, why);
    }

    /// Insert ready chunks within the per-frame budgets. Returns `(all
    /// inserted, mixed inserted, whether mixed chunks were left over
    /// because of the budget)`.
    pub(super) fn insert_ready(
        &mut self,
        world: &mut World,
        cam: glam::Vec3,
    ) -> (usize, usize, bool) {
        let (mut mixed, mut trivial) = (0usize, 0usize);
        let mut budget_hit = false;
        self.stats.evicted_for_room_last_frame = 0;
        for _ in 0..self.ready.len() {
            let Some(mut r) = self.ready.pop_front() else {
                break;
            };
            let gone = world.levels.get(r.level).is_none_or(|level| {
                !level.contains(r.coord) || level.chunk_ref(r.coord) != ChunkRef::UNLOADED
            });
            if gone {
                // Left the window (or was filled by an edit, or its level
                // was dropped) meanwhile.
                self.pending[r.level].remove(&r.coord);
                self.stale.remove(&(r.level, r.coord));
                self.recycle(r.packed);
                continue;
            }
            if r.level > 0 && world.coarse_fingerprint(r.level, r.coord) != r.derived.fingerprint {
                // The edited level 0 chunks under it changed since the
                // snapshot (or a save was loaded): derive it again.
                let n = self.stale.entry((r.level, r.coord)).or_insert(0);
                if *n < MAX_STALE_DERIVES {
                    *n += 1;
                    self.stats.derive_stale_total += 1;
                    self.pending[r.level].remove(&r.coord);
                    self.queue.push(&world.levels, r.level, r.coord);
                    self.recycle(r.packed);
                    continue;
                }
            }
            // A stored edited copy wins at insertion (below), so budget
            // by what will actually be inserted.
            let kind = world.edited.stored_kind(r.level, r.coord).unwrap_or(r.kind);
            let is_mixed = kind == ChunkKind::Mixed;
            let allowed = if is_mixed {
                mixed < self.config.max_inserts_per_frame
            } else {
                trivial < self.config.max_trivial_inserts_per_frame
            };
            if !allowed {
                budget_hit |= is_mixed;
                self.ready.push_back(r);
                continue;
            }
            if is_mixed {
                // Streaming stops short of the reserve edits and the
                // simulation write into, evicting farther chunks to make
                // room for nearer ones.
                let need = match world.edited.stored_chunk(r.level, r.coord) {
                    Some(p) => p.mixed_count(),
                    None => r.packed.mixed.len(),
                };
                if !self.make_room(world, cam, r.level, r.coord, need) {
                    self.refuse(world, cam, (r.level, r.coord), need, None);
                    self.recycle(r.packed);
                    continue;
                }
            }
            let need = r.packed.mixed.len();
            self.pending[r.level].remove(&r.coord);
            self.stale.remove(&(r.level, r.coord));
            // An edited copy always wins over the generator (it may have
            // been stored, e.g. by loading a save, after the request): a
            // level 0 delta is patched onto the generated chunk.
            let result = match world.restore_stored_with(r.level, r.coord, Some(&mut r.packed)) {
                Some(result) => {
                    self.stats.restored_total += 1;
                    result
                }
                None if r.derived.fingerprint != 0 => {
                    self.stats.derived_total += 1;
                    world.insert_derived(
                        r.level,
                        r.coord,
                        &r.packed,
                        r.derived.bricks,
                        r.derived.fingerprint,
                    )
                }
                None => world.insert_packed(r.level, r.coord, &r.packed),
            };
            match result {
                Ok(_) if is_mixed => mixed += 1,
                Ok(_) => trivial += 1,
                Err(e @ (WorldError::BrickPoolFull(_) | WorldError::ChunkPoolFull(_))) => {
                    // Pending was cleared above; `refuse` clears it again.
                    self.refuse(world, cam, (r.level, r.coord), need, Some(e));
                }
                Err(e) => log::warn!("streamer: inserting {} at L{}: {e}", r.coord, r.level),
            }
            self.recycle(r.packed);
        }
        (mixed + trivial, mixed, budget_hit)
    }

    /// Make room under the streaming limit for `need` bricks of chunk
    /// `coord` at `level` by evicting loaded chunks farther from the
    /// camera than it (by request priority, farthest first). Returns
    /// whether the chunk fits; if not, nothing nearer than it was evicted.
    fn make_room(
        &mut self,
        world: &mut World,
        cam: glam::Vec3,
        level: usize,
        coord: IVec3,
        need: usize,
    ) -> bool {
        let limit = world.config.streaming_brick_limit() as usize;
        let used = |w: &World| w.bricks.used() as usize;
        if used(world) + need <= limit {
            return true;
        }
        if !self.evict_fresh {
            self.evict_fresh = true;
            fill_evict_order(world, cam, &mut self.evict_order);
        }
        let key = priority(cam, world.levels[level].lod, coord);
        while used(world) + need > limit {
            let Some(&(k, li, c)) = self.evict_order.last() else {
                return false;
            };
            if k <= key {
                return false;
            }
            self.evict_order.pop();
            if !matches!(world.chunk_ref(li, c).kind(), ChunkRefKind::Pool(_)) {
                continue;
            }
            world.evict_chunk(li, c);
            self.stats.evicted_for_room_last_frame += 1;
            self.stats.evicted_for_room_total += 1;
            // Wanted again once it is among the nearest that fit.
            self.queue.push(&world.levels, li, c);
        }
        true
    }

    /// Log a full pool at most once per second (`e`: the pool refused a
    /// write; `None`: the streaming limit stopped it).
    fn log_pool_full(&mut self, world: &World, e: Option<WorldError>) {
        let now = Instant::now();
        if self
            .last_pool_log
            .is_some_and(|t| now.duration_since(t) < Duration::from_secs(1))
        {
            return;
        }
        self.last_pool_log = Some(now);
        let why = match e {
            Some(e) => e.to_string(),
            None => format!(
                "streaming limit {} bricks (the rest is reserved for edits and simulation), no farther chunk to evict",
                world.config.streaming_brick_limit()
            ),
        };
        log::warn!(
            "streamer: {why}; bricks {} / {} ({:.0} MB), chunks {} / {}; the farthest chunks stay unloaded until room appears (a larger brick pool or a shorter view holds them)",
            world.bricks.used(),
            world.bricks.capacity(),
            world.bricks.used_bytes() as f64 / MIB,
            world.chunks.used(),
            world.chunks.capacity()
        );
    }
}
