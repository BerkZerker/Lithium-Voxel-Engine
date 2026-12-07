//! Moving water at the edge of the loaded window parks (simulation.md §8;
//! water.md "Bounded refreshes, seas and the frontier"): the water runs only in the chunks inside the level
//! 0 window at least one chunk from its faces (`state::in_window`). At the
//! end of every tick, before the next step is prepared, moving water in a
//! chunk outside them (the window's outer ring while it is still loaded, or
//! a chunk already gone) is taken out of the columns, kept per chunk with
//! its entry voxel and booked to the ledger's `parked`, and poured back at
//! its entry, at the rate it came in, once that chunk is inside the window
//! again. Bodies are not touched: they wait where they are, in their
//! voxels, and resume when their chunks load again. Frozen columns (resting
//! and baked tiles) with water outside them thaw and park as moving water
//! does (kept, they were drawn for ever wherever a player had left them).
//!
//! Everything here is a function of the core's state and the window, in key
//! order, and the park store is saved, so a load parks the same.

use std::collections::BTreeMap;

use glam::IVec3;
use lithium_core::World;

use super::WaterCore;
use super::body::flood::{Reader, bit_of};
use crate::state::{Key, in_window, key, unkey};

/// Water parked at one chunk (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Parked {
    /// The voxel it entered at first (where it pours back).
    pub(crate) at: IVec3,
    /// Fill units waiting.
    pub(crate) fill: i64,
    /// The most fill it took in one tick: the rate it pours back at.
    pub(crate) rate: i64,
}

/// The park store of one core.
#[derive(Debug, Clone, Default)]
pub(crate) struct Park {
    /// Parked water by chunk.
    pub(crate) store: BTreeMap<Key, Parked>,
    /// Reused lists.
    moving: Vec<Key>,
    drained: Vec<(IVec3, i64)>,
    /// Fill parked and poured back in the last tick.
    pub(crate) parked_tick: i64,
    pub(crate) poured_tick: i64,
}

impl Park {
    /// The fill parked, in all.
    pub(crate) fn parked(&self) -> i64 {
        self.store.values().map(|p| p.fill).sum()
    }

    /// A digest of the park store (0 while it is empty).
    pub(crate) fn digest(&self) -> u64 {
        use lithium_core::hash::mix64;
        if self.store.is_empty() {
            return 0;
        }
        let mut h = 0x5eed_0195u64;
        for (k, p) in &self.store {
            h = mix64(
                h ^ k.0 as u32 as u64 ^ (k.1 as u32 as u64) << 21 ^ (k.2 as u32 as u64) << 42,
            );
            h = mix64(h ^ p.fill as u64 ^ (p.rate as u64).rotate_left(29));
            h = mix64(
                h ^ p.at.x as u32 as u64
                    ^ (p.at.y as u32 as u64) << 21
                    ^ (p.at.z as u32 as u64) << 42,
            );
        }
        h
    }

    /// The save's park store.
    pub(crate) fn record(&self, r: &mut lithium_core::WaterRecord) {
        r.parked = self
            .store
            .iter()
            .map(|(k, p)| lithium_core::ParkRecord {
                chunk: unkey(k),
                at: p.at,
                fill: p.fill,
                rate: p.rate,
            })
            .collect();
    }

    /// Take a save's park store.
    pub(crate) fn restore(&mut self, r: &lithium_core::WaterRecord) {
        *self = Self::default();
        self.store = r
            .parked
            .iter()
            .map(|p| {
                (
                    key(p.chunk),
                    Parked {
                        at: p.at,
                        fill: p.fill,
                        rate: p.rate,
                    },
                )
            })
            .collect();
    }
}

impl WaterCore {
    /// The fill parked at the window's edge, in all.
    pub fn parked_fill(&self) -> i64 {
        self.park.parked()
    }

    /// Pour parked water back and park the moving water outside the
    /// window (see the module docs), from water step `now`.
    pub(super) fn park_and_pour(&mut self, world: &World, now: u64) {
        // 1. Parked water whose chunk is inside the window pours back.
        self.park.parked_tick = 0;
        self.park.poured_tick = 0;
        let back: Vec<(Key, IVec3, i64)> = self
            .park
            .store
            .iter()
            .filter(|(k, _)| in_window(world, unkey(k)))
            .map(|(k, p)| (*k, p.at, p.fill.min(p.rate.max(1))))
            .collect();
        for (k, at, fill) in back {
            let poured = self.pour_at(world, at, fill, now);
            if poured <= 0 {
                continue;
            }
            self.ledger.parked -= poured;
            self.park.poured_tick += poured;
            if let Some(p) = self.park.store.get_mut(&k) {
                p.fill -= poured;
                if p.fill <= 0 {
                    self.park.store.remove(&k);
                }
            }
        }
        // Frozen columns the window left thaw and park with the rest (kept
        // frozen, they were drawn for ever, and far from the player
        // stretched the moving water's grid past its limit).
        if !self.bakes.list.is_empty() {
            let out = self.columns.frozen_out(|k| !in_window(world, unkey(&k)));
            let mut loose = std::collections::BTreeSet::new();
            let mut bakes = std::collections::BTreeSet::new();
            for k in out {
                match self.bakes.of_tile(k) {
                    Some(id) => bakes.insert(id),
                    None => loose.insert(k),
                };
            }
            for id in bakes {
                self.thaw(id);
            }
            self.columns.set_frozen(&loose, false);
        }
        // 2. The chunks outside the window the columns' moving water is
        //    in, and 3. that water parks.
        let mut moving = std::mem::take(&mut self.park.moving);
        moving.clear();
        self.columns
            .moving_chunks(|k| !in_window(world, unkey(&k)), &mut moving);
        moving.sort_unstable();
        moving.dedup();
        let mut drained = std::mem::take(&mut self.park.drained);
        drained.clear();
        if !moving.is_empty() {
            self.columns
                .park_spans(|k| moving.binary_search(&k).is_ok(), &mut drained);
        }
        let mut tick: BTreeMap<Key, i64> = BTreeMap::new();
        for &(v, fill) in &drained {
            if fill <= 0 {
                continue;
            }
            let k = key(v.div_euclid(IVec3::splat(64)));
            let p = self.park.store.entry(k).or_insert(Parked {
                at: v,
                fill: 0,
                rate: 0,
            });
            p.fill += fill;
            *tick.entry(k).or_insert(0) += fill;
            self.ledger.parked += fill;
            self.park.parked_tick += fill;
        }
        for (k, n) in tick {
            if let Some(p) = self.park.store.get_mut(&k) {
                p.rate = p.rate.max(n);
            }
        }
        self.park.drained = drained;
        self.park.moving = moving;
    }

    /// Pour `fill` at voxel `v`: into the body owning its water (a sea's
    /// to the ledger), else down a fall stream or into the column span
    /// there. Returns the fill poured.
    fn pour_at(&mut self, world: &World, v: IVec3, fill: i64, now: u64) -> i64 {
        let mut rd = Reader::new(world, self.liquid);
        let (w, b) = bit_of(v);
        if (rd.brick(v >> 3).solid[w] >> b) & 1 != 0 {
            return 0;
        }
        if let Some(id) = self.bodies.owner(v) {
            if !self.bodies.add_fill(id, fill) {
                // A sea: the water joins it.
                self.ledger.sea += fill;
            }
            return fill;
        }
        let (min_drop, g) = self.fall_params();
        let lost = self.columns.take_spill(
            world,
            self.liquid,
            &self.bodies,
            v,
            fill,
            &mut self.streams,
            now,
            min_drop,
            g,
            &mut self.ledger,
        );
        fill - lost
    }
}
