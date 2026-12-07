//! Still water per chunk (`docs/systems/water.md`): the still volume of
//! water no body holds, kept with its level 0 chunk.
//!
//! A body in reach is one level, so how its volume splits over its chunks
//! is a function of that level (`share`) and is not stored. The split
//! becomes state when a chunk's water stops following a level: its chunk
//! left the world (the frontier freezes) or a save wrote it. Then each
//! chunk keeps **pieces**: a seed voxel of the water and the piece's
//! balance, its still volume minus `FILL` per voxel (the voxels themselves
//! are the world's: the edited store or the generator). A chunk whose still
//! water stands at whole voxels keeps nothing. A piece is claimed by the
//! body that takes in water holding its seed, which then holds `FILL` a
//! voxel plus the balance: an unloaded part comes back exactly, a load
//! finds every lake once, and a body whose water all left the world
//! dissolves into pieces instead of staying listed for good.
//!
//! Pieces are in a `BTreeMap` by chunk key and sorted by seed in a chunk;
//! claims walk chunks in key order.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

use super::cells::{F, fill_level, share};
use super::cost::ms;
use super::flood::{BKey, Cells, has, lowest, unbkey};
use super::{Bodies, Body};
use crate::state::{Key, key, unkey};

/// Bricks of a sea's water that left the world it lets go a tick at
/// most (as many as a found sea takes in a tick, `JOIN_BRICKS_PER_TICK`):
/// a chunk row flown past leaves over the ticks its entering row joins.
pub(super) const LEAVE_BRICKS_PER_TICK: usize = 4096;

/// A box of chunks, inclusive.
type Window = (IVec3, IVec3);

/// Still water of one chunk that no body holds (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Piece {
    /// A still water voxel of it in the chunk.
    pub(crate) seed: IVec3,
    /// Its still volume minus `FILL` per voxel, in fill units.
    pub(crate) balance: i64,
}

/// The pieces per chunk (see the module docs).
#[derive(Debug, Clone, Default)]
pub(crate) struct Still {
    chunks: BTreeMap<Key, Vec<Piece>>,
}

impl Still {
    /// Whether no chunk keeps a piece.
    pub(crate) fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Keep `balance` with the water of seed `seed` (nothing for 0; a
    /// piece with the same seed adds).
    pub(crate) fn put(&mut self, seed: IVec3, balance: i64) {
        if balance == 0 {
            return;
        }
        let c = key(seed >> 6);
        let list = self.chunks.entry(c).or_default();
        let s = (seed.y, seed.z, seed.x);
        match list.binary_search_by_key(&s, |p| (p.seed.y, p.seed.z, p.seed.x)) {
            Ok(i) => {
                list[i].balance += balance;
                if list[i].balance == 0 {
                    list.remove(i);
                }
            }
            Err(i) => list.insert(i, Piece { seed, balance }),
        }
        if list.is_empty() {
            self.chunks.remove(&c);
        }
    }

    /// Take the pieces whose seed `w` holds: their balances' sum.
    pub(crate) fn claim(&mut self, w: &Cells) -> i64 {
        if self.chunks.is_empty() || w.is_empty() {
            return 0;
        }
        let chunks: BTreeSet<Key> = w.keys().map(|k| key(unbkey(*k) >> 3)).collect();
        let mut sum = 0;
        for c in chunks {
            let Some(list) = self.chunks.get_mut(&c) else {
                continue;
            };
            list.retain(|p| {
                let take = has(w, p.seed);
                if take {
                    sum += p.balance;
                }
                !take
            });
            if list.is_empty() {
                self.chunks.remove(&c);
            }
        }
        sum
    }

    /// Take the pieces whose seed is one of `seeds`: their balances' sum.
    pub(crate) fn claim_seeds(&mut self, seeds: &[IVec3]) -> i64 {
        if self.chunks.is_empty() {
            return 0;
        }
        let mut w = Cells::new();
        for s in seeds {
            super::flood::insert(&mut w, *s);
        }
        self.claim(&w)
    }

    /// Take the pieces of brick `k` whose seed is among the voxels `gone`
    /// (they stopped being water before a body claimed them).
    pub(crate) fn claim_gone(&mut self, k: BKey, gone: &[u64; 8]) -> i64 {
        if self.chunks.is_empty() || *gone == [0; 8] {
            return 0;
        }
        let mut w = Cells::new();
        w.insert(k, *gone);
        self.claim(&w)
    }

    /// Fill the pieces hold beyond their voxels.
    pub(crate) fn fill(&self) -> i64 {
        self.chunks.values().flatten().map(|p| p.balance).sum()
    }

    /// Mix the pieces into digest `h`, in key order (`h` itself when
    /// there are none).
    pub(crate) fn digest(&self, mut h: u64) -> u64 {
        use lithium_core::hash::mix64;
        let pack =
            |v: IVec3| (v.x as u32 as u64) ^ (v.y as u32 as u64) << 21 ^ (v.z as u32 as u64) << 42;
        for (c, list) in &self.chunks {
            h = mix64(h ^ pack(unkey(c)) ^ 0x5717);
            for p in list {
                h = mix64(h ^ pack(p.seed));
                h = mix64(h ^ p.balance as u64);
            }
        }
        h
    }

    /// The pieces as a save keeps them, by chunk in key order.
    pub(crate) fn record(&self) -> Vec<lithium_core::StillRecord> {
        self.chunks
            .iter()
            .map(|(c, list)| lithium_core::StillRecord {
                chunk: unkey(c),
                pieces: list.iter().map(|p| (p.seed, p.balance)).collect(),
            })
            .collect()
    }

    /// Take a save's pieces.
    pub(crate) fn restore(&mut self, records: &[lithium_core::StillRecord]) {
        self.chunks.clear();
        for r in records {
            for &(seed, balance) in &r.pieces {
                self.put(seed, balance);
            }
        }
    }
}

/// The pieces of body `b`'s voxels `cells` (all its own) at its level,
/// one per chunk, seeded at the chunk's lowest voxel of them: `(seed,
/// balance, share)` in chunk key order, `share` the fill they hold.
pub(super) fn pieces_of(b: &Body, cells: &Cells) -> Vec<(IVec3, i64, i64)> {
    // A body not levelled yet (a snap's, a split's or discovery's: level 0)
    // holds its voxels to the level its volume fills them to.
    let level = if b.level == 0 {
        fill_level(&b.owned, b.volume)
    } else {
        b.level
    };
    let mut per: BTreeMap<Key, Cells> = BTreeMap::new();
    for (k, m) in cells {
        per.entry(key(unbkey(*k) >> 3)).or_default().insert(*k, *m);
    }
    per.into_values()
        .filter_map(|c| {
            let seed = lowest(&c)?;
            let n = super::flood::count(&c) as i64;
            let s = share(level, &c);
            Some((seed, s - n * F, s))
        })
        .collect()
}

/// Whether brick `k` lies in the chunks of `w`.
fn inside(w: Window, k: &BKey) -> bool {
    let c: IVec3 = unbkey(*k) >> 3;
    c.cmpge(w.0).all() && c.cmple(w.1).all()
}

impl Bodies {
    /// Keep finite body `b`'s voxels `cells` (all its own, in chunks out of
    /// the world) as pieces and take them out of its volume: the fill they
    /// hold at its level, all of it at most (they were booked to the sea
    /// and came back a whole voxel each).
    pub(super) fn keep_out(&mut self, b: &mut Body, cells: &Cells) {
        let pieces = pieces_of(b, cells);
        let whole: i64 = pieces.iter().map(|p| p.2).sum();
        let gone = whole.min(b.volume.max(0));
        let mut short = whole - gone;
        for (seed, balance, _) in pieces {
            // What the volume could not give comes off the first piece.
            self.still.put(seed, balance - std::mem::take(&mut short));
        }
        b.volume -= gone;
    }

    /// Dissolve finite body `b` (out of the list and the index) into the
    /// pieces of its water: one per chunk, its remainder and excess on the
    /// first.
    fn dissolve(&mut self, b: Body) {
        let pieces = pieces_of(&b, &b.owned);
        let whole: i64 = pieces.iter().map(|p| p.2).sum();
        let mut rest = b.volume - whole;
        for (seed, balance, _) in pieces {
            self.still.put(seed, balance + std::mem::take(&mut rest));
        }
    }

    /// The level 0 window moved to `window` (chunks, inclusive): finite
    /// bodies with no water left in it dissolve into pieces, and the seas
    /// with water out of it list those bricks to let go of over the next
    /// ticks ([`Bodies::let_go`]). A body costs a pass over its brick list
    /// (a sea's region bricks out of the window stay listed, so every move
    /// also walked all its water, 300, 000 bricks, and let go of it with a
    /// set lookup per listed brick: 7-15 ms a chunk step).
    pub(super) fn window_moved(&mut self, window: Window) {
        self.world_window = Some(window);
        let near = (window.0 - 1, window.1 + 1);
        let mut gone = Vec::new();
        self.leaving.clear();
        for b in self.list.values_mut() {
            if b.bed {
                continue;
            }
            // In key order, as its water's (a subset of them).
            let away: Vec<BKey> = b
                .bricks
                .iter()
                .filter(|k| !inside(window, k))
                .copied()
                .collect();
            if away.is_empty() {
                continue;
            }
            if b.infinite {
                let out: Vec<BKey> = away
                    .into_iter()
                    .filter(|k| b.owned.contains_key(k))
                    .collect();
                // Its frontier keeps the chunks beside the window (those
                // farther are no longer beside its water).
                b.frontier
                    .retain(|c| c.cmpge(near.0).all() && c.cmple(near.1).all());
                if !out.is_empty() {
                    self.leaving.push((b.id, out));
                }
            } else if !b.owned.keys().any(|k| inside(window, k)) {
                gone.push(b.id);
            }
        }
        for id in gone {
            if let Some(b) = self.list.remove(&id) {
                self.unindex_body(&b);
                self.dissolve(b);
            }
        }
    }

    /// Let the seas listed by [`Bodies::window_moved`] go of their water
    /// out of the window, [`LEAVE_BRICKS_PER_TICK`] bricks a tick at most
    /// (all of it when settling), in id order: the chunks join their
    /// frontier (water-math §36b), and a sea with no water left in the
    /// world goes (its level stands at a layer's top: no pieces). Bricks
    /// back in the window since stay.
    pub(super) fn let_go(&mut self) {
        let Some(window) = self.world_window else {
            return;
        };
        let mut budget = if self.settling {
            usize::MAX
        } else {
            if self.leave == 0 {
                LEAVE_BRICKS_PER_TICK
            } else {
                self.leave
            }
        };
        while budget > 0 && !self.leaving.is_empty() {
            let (id, list) = &mut self.leaving[0];
            let id = *id;
            let n = list.len().min(budget);
            let out: Vec<BKey> = list.drain(..n).filter(|k| !inside(window, k)).collect();
            budget -= n;
            if list.is_empty() {
                self.leaving.remove(0);
            }
            let Some(mut b) = self.list.remove(&id) else {
                continue;
            };
            let mut cols: BTreeSet<(i32, i32)> = BTreeSet::new();
            let t = std::time::Instant::now();
            let mut gone = Vec::with_capacity(out.len());
            for k in &out {
                let Some(m) = b.owned.remove(k) else {
                    continue;
                };
                b.written -= m.iter().map(|w| w.count_ones() as u64).sum::<u64>();
                gone.push(*k);
                cols.insert((k.0, k.2));
                let c = unbkey(*k) >> 3;
                if b.frontier.last() != Some(&c) {
                    b.frontier.push(c);
                }
            }
            self.cost.let_go_owned_ms += ms(t);
            self.cost.let_go_bricks += gone.len() as u32;
            let t = std::time::Instant::now();
            for k in &gone {
                if let Some(ids) = self.index.get_mut(k) {
                    ids.retain(|&i| i != id);
                    if ids.is_empty() {
                        self.index.remove(k);
                    }
                }
            }
            self.cost.let_go_index_ms += ms(t);
            let t = std::time::Instant::now();
            // Both in key order: one walk.
            debug_assert!(out.is_sorted(), "a sea's bricks to let go in key order");
            let mut at = 0;
            b.bricks.retain(|k| {
                while out.get(at).is_some_and(|o| o < k) {
                    at += 1;
                }
                out.get(at) != Some(k)
            });
            self.cost.let_go_list_ms += ms(t);
            let t = std::time::Instant::now();
            for c in cols {
                let Some(&(y0, y1)) = b.cols.get(&c) else {
                    continue;
                };
                let mut ys = (y0..=y1).filter(|&y| b.owned.contains_key(&(c.0, y, c.1)));
                match (ys.next(), ys.next_back()) {
                    (Some(a), Some(z)) => b.cols.insert(c, (a, z)),
                    (Some(a), None) => b.cols.insert(c, (a, a)),
                    _ => b.cols.remove(&c),
                };
            }
            b.frontier.sort_unstable_by_key(|c| (c.z, c.y, c.x));
            b.frontier.dedup();
            self.cost.let_go_cols_ms += ms(t);
            b.rev = b.rev.wrapping_add(1);
            if b.owned.is_empty() {
                self.unindex_body(&b);
                continue;
            }
            self.list.insert(id, b);
        }
    }
}
