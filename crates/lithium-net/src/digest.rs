//! Desync detection (networking.md §11, networking-math §9): at each
//! checkpoint the server reports the hashes of the level 0 chunks that
//! changed since the last one, and the client compares those and the
//! chunks it changed itself against what the server last reported. Only
//! changed chunks are hashed.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use lithium_core::World;

fn key(c: IVec3) -> (i32, i32, i32) {
    (c.z, c.y, c.x)
}

fn unkey((z, y, x): (i32, i32, i32)) -> IVec3 {
    IVec3::new(x, y, z)
}

/// The server's side: which chunks changed since the last checkpoint and
/// their hashes now.
#[derive(Debug, Default)]
pub struct ServerHashes {
    scratch: Vec<IVec3>,
}

impl ServerHashes {
    /// Turn on the world's change set (once, when the server starts).
    pub fn start(world: &mut World) {
        world.changed_chunks.enable();
        world.changed_chunks.take_into(&mut Vec::new());
    }

    /// At a checkpoint: the chunks changed since the last one with their
    /// hashes, in key order (a chunk with no hash, which cannot happen
    /// for a chunk just written, is left out).
    pub fn take(&mut self, world: &mut World) -> Vec<(IVec3, u64)> {
        self.scratch.clear();
        world.changed_chunks.take_into(&mut self.scratch);
        self.scratch
            .iter()
            .filter_map(|&c| world.chunk_hash(0, c).map(|h| (c, h)))
            .collect()
    }
}

/// The client's side: the server's last reported hash of every chunk it
/// reported, the chunks the server changed that this world does not hold
/// (stale: repaired when they load, so a client fetches only what it
/// sees), and the repairs asked for and not yet installed.
#[derive(Debug, Default)]
pub struct ClientHashes {
    known: BTreeMap<(i32, i32, i32), u64>,
    stale: BTreeSet<(i32, i32, i32)>,
    pending: BTreeSet<(i32, i32, i32)>,
    scratch: Vec<IVec3>,
}

impl ClientHashes {
    /// Start from a loaded snapshot: the world as loaded is the server's
    /// at the snapshot's checkpoint, so its edited chunks' hashes are the
    /// server's. Turns on the world's change set.
    pub fn from_snapshot(world: &mut World) -> Self {
        let mut s = Self::default();
        for c in world.edited_level0_chunks() {
            if let Some(h) = world.chunk_hash(0, c) {
                s.known.insert(key(c), h);
            }
        }
        world.changed_chunks.enable();
        world.changed_chunks.take_into(&mut Vec::new());
        s
    }

    /// The server's last reported hash of chunk `c`.
    pub fn known(&self, c: IVec3) -> Option<u64> {
        self.known.get(&key(c)).copied()
    }

    /// At a checkpoint: take in the server's `reported` hashes, and
    /// compare them, the chunks this world changed since the last
    /// checkpoint and the stale chunks with this world (networking-math
    /// §9). Returns the chunks to repair now (held here and different,
    /// not already asked for; at most `limit`, the rest wait for the next
    /// checkpoint); chunks that differ and are not held here become stale.
    pub fn compare(
        &mut self,
        world: &mut World,
        reported: &[(IVec3, u64)],
        limit: usize,
    ) -> Vec<IVec3> {
        for &(c, h) in reported {
            self.known.insert(key(c), h);
        }
        self.scratch.clear();
        world.changed_chunks.take_into(&mut self.scratch);
        let mut check: BTreeSet<(i32, i32, i32)> = self.scratch.iter().map(|&c| key(c)).collect();
        check.extend(reported.iter().map(|&(c, _)| key(c)));
        check.extend(self.stale.iter().copied());
        let mut out = Vec::new();
        for k in check {
            if self.pending.contains(&k) {
                continue;
            }
            let c = unkey(k);
            // A hash here: the chunk is loaded or stored. Neither a hash
            // here nor a report there: unedited on both.
            let mine = world.chunk_hash(0, c);
            let theirs = self.known.get(&k).copied();
            let equal = match (mine, theirs) {
                (Some(a), Some(b)) => a == b,
                (None, None) => true,
                _ => false,
            };
            if equal {
                self.stale.remove(&k);
            } else if mine.is_none() {
                self.stale.insert(k);
            } else if out.len() < limit {
                self.stale.remove(&k);
                self.pending.insert(k);
                out.push(c);
            }
        }
        out
    }

    /// Chunks the server changed that this world does not hold yet.
    pub fn stale(&self) -> usize {
        self.stale.len()
    }

    /// A repair of chunk `c` was installed: the world now holds the
    /// server's chunk, whose hash is this world's.
    pub fn repaired(&mut self, world: &mut World, c: IVec3) {
        self.pending.remove(&key(c));
        match world.chunk_hash(0, c) {
            Some(h) => {
                self.known.insert(key(c), h);
            }
            None => {
                self.known.remove(&key(c));
            }
        }
    }

    /// Repairs asked for and not yet installed.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }
}
