//! Frozen still water in a save (see the module docs of `bake`).

use std::collections::BTreeSet;

use super::{Bake, Members};
use crate::water::core::WaterCore;
use crate::water::core::column::tile::TKey;

impl WaterCore {
    /// What a save keeps of the frozen groups, into `r` (their frozen
    /// tiles are in the columns' record).
    pub(crate) fn record_bakes(&self, r: &mut lithium_core::WaterRecord) {
        r.next_bake = self.bakes.next;
        r.bakes = self
            .bakes
            .list
            .iter()
            .map(|(id, b)| lithium_core::BakeRecord {
                id: *id,
                since: b.since,
                tiles: b.members.tiles.clone(),
                bodies: b
                    .members
                    .bodies
                    .iter()
                    .copied()
                    .zip(b.volumes.iter().copied())
                    .collect(),
            })
            .collect();
    }

    /// Take a save's frozen groups (after the bodies and columns): a
    /// group with a tile in `bad` (one that no longer matched the world)
    /// thaws.
    pub(crate) fn restore_bakes(&mut self, r: &lithium_core::WaterRecord, bad: &BTreeSet<TKey>) {
        self.bakes.next = r.next_bake;
        for br in &r.bakes {
            let members = Members {
                tiles: br.tiles.clone(),
                bodies: br.bodies.iter().map(|b| b.0).collect(),
            };
            for k in &members.tiles {
                self.bakes.by_tile.insert(*k, br.id);
            }
            for b in &members.bodies {
                self.bakes.by_body.insert(*b, br.id);
            }
            self.bakes.list.insert(
                br.id,
                Bake {
                    volumes: br.bodies.iter().map(|b| b.1).collect(),
                    members,
                    since: br.since,
                },
            );
        }
        let broken: BTreeSet<u32> = bad.iter().filter_map(|k| self.bakes.of_tile(*k)).collect();
        for id in broken {
            self.thaw(id);
        }
    }
}
