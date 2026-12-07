//! Edited chunks survive eviction (§4.5 "Edited chunks").
//!
//! The generator is a pure function of the chunk coordinate, so anything
//! the streamer evicts can be regenerated, except chunks the player
//! changed. [`EditedChunks`] remembers which `(level, coord)` chunks differ
//! from the generator's output: *live* ones are in their level's window,
//! *stored* ones left it and are kept in memory until the window comes
//! back, when the streamer reinserts them ([`World::restore_stored`]).
//! Save files persist exactly this set.
//!
//! Coarse chunks are never stored: one leaving its window is dropped, and
//! one streamed in over edited level 0 chunks is derived from them on a
//! stream worker (`derive.rs`, [`World::coarse_derive`]), so a crater
//! stays visible from afar after its level 0 chunks were evicted. Coarse
//! chunks rebuilt by live propagation are still marked edited while
//! loaded; saves do not write them.
//!
//! A stored level 0 chunk keeps only its changes ([`ChunkDelta`]): the
//! bricks a real write reached since the chunk was generated (the touched
//! mask, kept per live chunk with a copy of each touched brick's previous
//! content), each against that copy. Restoring it is generating the chunk
//! and overwriting the touched bricks; the streamer generates on its
//! workers. A world without a generator ([`World::set_chunk_base`])
//! stores its level 0 chunks against air.
//!
//! The store's memory is counted ([`EditedChunks::stored_bytes`]) and
//! capped ([`crate::WorldConfig::edited_store_cap_bytes`]): over the cap,
//! new brush edits are refused with [`WorldError::EditedStoreFull`]
//! (stashing never drops a chunk, so the cap is a soft limit).
//!
//! Both sets are ordered maps: [`EditedChunks::live`] and
//! [`EditedChunks::stored`] iterate in key order (level, then z, y, x),
//! so saves and state hashes built from them are the same on every run.
//!
//! The store also keeps the tick simulation's **frozen records**
//! ([`SimRecord`]): the pending work of level 0 chunks that are not being
//! simulated. A record rides in its chunk's stored copy
//! ([`ChunkDelta::sim`]) while the chunk is stored (it left the window),
//! and sits in a map of its own otherwise (the chunk is in the window but
//! a neighbour is not loaded, or it was never edited and so has no stored
//! copy: the generator remakes its voxels). [`World::restore_stored`]
//! moves a stored chunk's record back to the map, where the simulation
//! finds it ([`EditedChunks::frozen`]) and thaws it where it stopped.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

mod delta;
mod derive;
mod level0;
mod repair;
mod stash;
mod stored;
mod touch;

pub(crate) use delta::Content;
pub use delta::{ChunkDelta, DeltaBase, DeltaBrick, SPARSE_MAX};
pub use derive::CoarseDerive;
pub use repair::RepairOutcome;
pub use stored::{ChunkBase, StoredChunk, whole_chunk_bytes};

use crate::chunk::ChunkData;
use crate::level::Level;
use crate::packed::{ChunkKind, PackedChunk, SimRecord};
use crate::refs::{BrickRef, BrickRefKind, ChunkRef, ChunkRefKind};
use crate::world::{World, WorldError};
use stored::BaseSource;
use touch::Touches;

/// Key of an edited chunk: level index and level-local chunk coordinate.
pub type ChunkKey = (u8, IVec3);

/// The ordered form of a [`ChunkKey`]: level, then z, y, x (x fastest,
/// like every linear index in the engine).
type OrdKey = (u8, i32, i32, i32);

fn ord(key: ChunkKey) -> OrdKey {
    (key.0, key.1.z, key.1.y, key.1.x)
}

fn unord(k: &OrdKey) -> ChunkKey {
    (k.0, IVec3::new(k.3, k.2, k.1))
}

/// Which chunks differ from the generator, and the packed copies of the
/// ones that left their window.
#[derive(Debug, Clone, Default)]
pub struct EditedChunks {
    live: BTreeSet<OrdKey>,
    /// The chunk [`EditedChunks::mark`] marked last, while it is live (a
    /// run of brick writes marks one chunk).
    last_mark: Option<OrdKey>,
    stored: BTreeMap<OrdKey, StoredChunk>,
    /// Bytes held by `stored` (kept in step with it).
    stored_bytes: usize,
    /// Reused by [`World::stash_leaving`].
    scratch: Vec<IVec3>,
    /// Frozen simulation records of level 0 chunks without a stored copy,
    /// keyed by (z, y, x).
    sim: BTreeMap<(i32, i32, i32), SimRecord>,
    /// The touched bricks of live level 0 chunks and their base copies.
    pub(crate) touches: Touches,
    /// The generator level 0 deltas are stored against.
    pub(crate) base: BaseSource,
    /// Per coarse chunk key (level 1 and up): how many edited level 0
    /// chunks, live or stored, lie under it. Says in one lookup whether
    /// a coarse chunk streaming in must be derived.
    under: BTreeMap<OrdKey, u32>,
    /// Per loaded coarse chunk inserted as a derivation: the fingerprint
    /// of the inputs it was derived from (`derive.rs`). Forgotten when
    /// the chunk is written, replaced or unloaded, so an entry means the
    /// chunk still holds exactly that derivation.
    derived: BTreeMap<OrdKey, u64>,
    /// Upward rebuilds [`World::insert_derived`] skipped because the
    /// chunk above held its derivation already (a statistic).
    rebuilds_skipped: u64,
    /// Some stored delta's content hash waits for the generator's chunk
    /// ([`World::resolve_stale_hashes`]; a save loaded with renumbered
    /// materials).
    pub(crate) stale_hashes: bool,
}

fn zyx(c: IVec3) -> (i32, i32, i32) {
    (c.z, c.y, c.x)
}

fn from_zyx(k: &(i32, i32, i32)) -> IVec3 {
    IVec3::new(k.2, k.1, k.0)
}

impl EditedChunks {
    /// Edited chunks currently in their window.
    pub fn live_count(&self) -> usize {
        self.live.len()
    }

    /// Edited chunks kept in memory outside their window.
    pub fn stored_count(&self) -> usize {
        self.stored.len()
    }

    /// Whether `(level, coord)` is an edited chunk in its window.
    pub fn is_live(&self, level: usize, coord: IVec3) -> bool {
        self.live.contains(&ord((level as u8, coord)))
    }

    /// Whether a packed copy of `(level, coord)` is waiting to be restored.
    pub fn is_stored(&self, level: usize, coord: IVec3) -> bool {
        self.stored.contains_key(&ord((level as u8, coord)))
    }

    /// What the stored copy of `(level, coord)` is, if one is waiting.
    pub fn stored_kind(&self, level: usize, coord: IVec3) -> Option<ChunkKind> {
        self.stored
            .get(&ord((level as u8, coord)))
            .map(StoredChunk::kind)
    }

    /// The live edited chunk keys, in key order.
    pub fn live(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.live.iter().map(unord)
    }

    /// The stored copy of `(level, coord)`, if one is waiting.
    pub fn stored_chunk(&self, level: usize, coord: IVec3) -> Option<&StoredChunk> {
        self.stored.get(&ord((level as u8, coord)))
    }

    /// The stored chunks, in key order.
    pub fn stored(&self) -> impl Iterator<Item = (ChunkKey, &StoredChunk)> + '_ {
        self.stored.iter().map(|(k, v)| (unord(k), v))
    }

    /// Bytes held by stored chunks (deltas, and whole coarse chunks).
    pub fn stored_bytes(&self) -> usize {
        self.stored_bytes
    }

    /// Record that `(level, coord)` now differs from the generator.
    #[inline]
    pub(crate) fn mark(&mut self, level: usize, coord: IVec3) {
        let k = ord((level as u8, coord));
        if self.last_mark == Some(k) {
            return;
        }
        self.last_mark = Some(k);
        if self.live.insert(k) && level == 0 && !self.stored.contains_key(&k) {
            self.under_add(coord);
        }
    }

    /// Forget that `(level, coord)` is a live edited chunk.
    fn unmark(&mut self, level: usize, coord: IVec3) {
        let k = ord((level as u8, coord));
        self.last_mark = None;
        if self.live.remove(&k) && level == 0 && !self.stored.contains_key(&k) {
            self.under_remove(coord);
        }
    }

    /// Count level 0 chunk `c` under every coarse chunk above it.
    fn under_add(&mut self, c: IVec3) {
        for l in 1..crate::consts::MAX_LEVELS {
            *self.under.entry(ord((l as u8, c >> l as i32))).or_insert(0) += 1;
        }
    }

    /// Undo [`EditedChunks::under_add`].
    fn under_remove(&mut self, c: IVec3) {
        for l in 1..crate::consts::MAX_LEVELS {
            let k = ord((l as u8, c >> l as i32));
            if let Some(n) = self.under.get_mut(&k) {
                *n -= 1;
                if *n == 0 {
                    self.under.remove(&k);
                }
            }
        }
    }

    /// Whether an edited level 0 chunk, live or stored, lies under
    /// coarse chunk `(level, coord)` (level 1 and up): a coarse chunk
    /// streaming in is then derived ([`World::coarse_derive`]).
    pub fn has_edits_under(&self, level: usize, coord: IVec3) -> bool {
        level > 0 && self.under.contains_key(&ord((level as u8, coord)))
    }

    /// Put a whole chunk into the store (replacing any older copy): a
    /// level 0 chunk as its delta against air (its base is not known; it
    /// compacts once restored onto the generator's chunk and stashed
    /// again). A coarse chunk is dropped: coarse chunks are derived from
    /// level 0 when they load.
    pub(crate) fn store(&mut self, level: usize, coord: IVec3, mut packed: PackedChunk) {
        if level > 0 {
            self.unmark(level, coord);
            return;
        }
        let mut d = ChunkDelta::encode(&packed, DeltaBase::Air, |_| Some(Some(Content::Empty)));
        d.structure = std::mem::take(&mut packed.structure);
        d.sim = packed.sim.take();
        self.store_entry(level, coord, StoredChunk::Delta(d));
    }

    /// Put level 0 `entry` into the store (replacing any older copy).
    pub(crate) fn store_entry(&mut self, level: usize, coord: IVec3, entry: StoredChunk) {
        debug_assert_eq!(level, 0, "store invariant: only level 0 chunks are stored");
        let k = ord((level as u8, coord));
        self.last_mark = None;
        let was_live = self.live.remove(&k);
        if let Some(t) = self.touches.take(coord) {
            self.touches.release(t);
        }
        self.stored_bytes += entry.bytes();
        match self.stored.insert(k, entry) {
            Some(old) => self.stored_bytes -= old.bytes(),
            None if !was_live => self.under_add(coord),
            None => {}
        }
    }

    /// Take the stored copy of `key` out of the store.
    fn take_stored(&mut self, key: ChunkKey) -> Option<StoredChunk> {
        let k = ord(key);
        let p = self.stored.remove(&k)?;
        self.stored_bytes -= p.bytes();
        if key.0 == 0 && !self.live.contains(&k) {
            self.under_remove(key.1);
        }
        Some(p)
    }

    /// Forget every edit (a new or reloaded world). The chunk base stays:
    /// the generator is the same.
    pub fn clear(&mut self) {
        self.live.clear();
        self.last_mark = None;
        self.stored.clear();
        self.under.clear();
        self.derived.clear();
        self.stored_bytes = 0;
        self.sim.clear();
        self.touches.clear();
        self.stale_hashes = false;
    }

    /// Whether level 0 chunks are stored against a generator.
    pub fn has_chunk_base(&self) -> bool {
        self.base.0.is_some()
    }

    /// The frozen simulation record of level 0 chunk `c`, wherever it is
    /// kept (the map or the stored copy).
    pub fn sim_record(&self, c: IVec3) -> Option<&SimRecord> {
        self.sim
            .get(&zyx(c))
            .or_else(|| self.stored.get(&ord((0, c))).and_then(StoredChunk::sim))
    }

    /// Take the frozen simulation record of level 0 chunk `c` out of the
    /// store (to thaw it).
    pub fn take_sim_record(&mut self, c: IVec3) -> Option<SimRecord> {
        if let Some(r) = self.sim.remove(&zyx(c)) {
            return Some(r);
        }
        self.stored
            .get_mut(&ord((0, c)))
            .and_then(|p| p.sim_slot().take())
            .map(|b| *b)
    }

    /// Keep `record` as the frozen simulation state of level 0 chunk `c`
    /// (with the stored copy if the chunk is stored, in the map
    /// otherwise), replacing any older one. An empty record is dropped.
    pub fn put_sim_record(&mut self, c: IVec3, record: SimRecord) {
        self.sim.remove(&zyx(c));
        let stored = self.stored.get_mut(&ord((0, c)));
        if record.is_empty() {
            if let Some(p) = stored {
                *p.sim_slot() = None;
            }
            return;
        }
        match stored {
            Some(p) => *p.sim_slot() = Some(Box::new(record)),
            None => {
                self.sim.insert(zyx(c), record);
            }
        }
    }

    /// Level 0 chunks with a frozen record in the map (not in a stored
    /// copy), in key order (z, y, x): the chunks a simulation may thaw.
    pub fn frozen(&self) -> impl Iterator<Item = IVec3> + '_ {
        self.sim.keys().map(from_zyx)
    }

    /// Every frozen record, in the map and in stored copies, in key order
    /// (z, y, x) (saves).
    pub fn sim_records(&self) -> Vec<(IVec3, &SimRecord)> {
        let mut out: Vec<(IVec3, &SimRecord)> =
            self.sim.iter().map(|(k, r)| (from_zyx(k), r)).collect();
        out.extend(
            self.stored
                .iter()
                .filter(|(k, _)| k.0 == 0)
                .filter_map(|(k, p)| p.sim().map(|r| (unord(k).1, r))),
        );
        out.sort_unstable_by_key(|(c, _)| zyx(*c));
        out
    }
}

#[cfg(test)]
pub(crate) mod tests_delta;
#[cfg(test)]
pub(crate) mod tests_save;

#[cfg(test)]
pub(crate) mod tests_derive;

#[cfg(test)]
mod tests;
