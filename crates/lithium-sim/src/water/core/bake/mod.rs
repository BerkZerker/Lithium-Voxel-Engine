//! Frozen still water (water.md "Lips, rivers and still bakes", water-math
//! §27).
//!
//! - **Groups.** Every `bake_ms` of water time the wet column tiles are
//!   cut into groups (joined to the wet tiles beside them, fall streams
//!   joined to the tiles of their lip and landing and to the bodies they
//!   touch, and the bodies the columns link). A body that gained more
//!   than a voxel since the last check, or a sea, makes its group busy.
//! - **Still.** A group with no streams or busy bodies whose water stood
//!   exactly still between two checks, with no momentum on its faces and
//!   no ice under it, freezes: its tiles leave the solver (their water
//!   kept; the queries still see them) and its bodies keep their volume.
//!   It also freezes each tile the last step found resting, alone,
//!   every `rest_freeze_ms`.
//! - **Thawed** where something changes on or beside it: a write by a
//!   command, rule or object in or a brick beside its tiles or in its
//!   bodies' bricks (or the core's own writes in its tiles), an impulse
//!   there, water from outside reaching it (a stream landing in it, wet
//!   columns beside it, active water above its level, a body's opening
//!   into it that pours), its bodies' volume changing, or its water
//!   soaked away.
//!   Thawing puts every tile back in the solver as it was.
//!
//! Nothing feeds a bake (no springs or sinks), so a frozen group moves no
//! water and costs nothing.
//!
//! Determinism: groups in key order, union-find over sorted nodes; the
//! checks' state is part of the digest, and a settle (before a save)
//! starts the checks again in both the saved and the loaded run.

use std::collections::{BTreeMap, BTreeSet};

mod check;
mod save;

use glam::IVec3;
use lithium_core::journal::{BrickChange, ChangeSource};

use super::WaterCore;
use super::body::flood::Reader;
use super::body::{Body, Outlet};
use super::column::tile::{TKey, tile_of};
use super::fall::arc::Hit;
use super::fluid::FluidParams;
use crate::water::FILL;

/// Whether body `b` pours through outlet `o` into the columns: it stands at
/// least the film it keeps over a sill over the open voxel's floor, where
/// the solver's side link starts to carry water.
fn pours(b: &Body, o: &Outlet, p: &FluidParams) -> bool {
    b.level() - o.open.y as i64 * FILL as i64 >= p.film.max(0) as i64
}

/// What a group or a bake is made of, each list in key order.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Members {
    pub(crate) tiles: Vec<TKey>,
    pub(crate) bodies: Vec<u32>,
}

/// One frozen group of still water (see the module docs).
#[derive(Debug, Clone)]
pub(crate) struct Bake {
    pub(crate) members: Members,
    /// Its bodies' volumes when it froze.
    pub(super) volumes: Vec<i64>,
    /// The water step it froze at.
    pub(super) since: u64,
}

/// Every frozen group of one world and the checks' state (see the module
/// docs).
#[derive(Debug, Default)]
pub(crate) struct Bakes {
    pub(crate) list: BTreeMap<u32, Bake>,
    pub(super) next: u32,
    /// Frozen tiles and bodies to their bake.
    pub(super) by_tile: BTreeMap<TKey, u32>,
    pub(super) by_body: BTreeMap<u32, u32>,
    /// The bodies the last check's groups touched, with their volume
    /// then (a body gaining more than a voxel between checks is busy).
    pub(super) prev_volume: BTreeMap<u32, i64>,
    /// Water steps since the last check, and since the last freeze of
    /// resting tiles.
    age: u64,
    rest_age: u64,
    /// Bakes made and thawed so far (the stats; not state).
    pub(crate) made: u32,
    pub(crate) thawed: u32,
}

impl Bake {
    /// Resting tiles only: no bodies.
    pub(crate) fn is_still(&self) -> bool {
        self.members.bodies.is_empty()
    }
}

impl Bakes {
    /// Whether nothing is baked and the checks hold nothing.
    pub(crate) fn is_empty(&self) -> bool {
        self.list.is_empty() && self.prev_volume.is_empty()
    }

    /// Start the checks again (a settle before a save: the saved and the
    /// loaded run then check alike).
    pub(crate) fn restart_checks(&mut self) {
        self.prev_volume.clear();
        self.age = 0;
        self.rest_age = 0;
    }

    /// The bake frozen tile `k` belongs to.
    pub(crate) fn of_tile(&self, k: TKey) -> Option<u32> {
        self.by_tile.get(&k).copied()
    }

    /// A digest of the bakes and the checks' state.
    pub(crate) fn digest(&self) -> u64 {
        use lithium_core::hash::mix64;
        if self.is_empty() {
            return 0;
        }
        let mut h = mix64(0xBA4E ^ self.next as u64 ^ self.age << 32 ^ self.rest_age << 48);
        for (id, b) in &self.list {
            h = mix64(h ^ *id as u64 ^ b.since.rotate_left(13));
            for t in &b.members.tiles {
                h = mix64(h ^ (t.0 as u32 as u64) << 32 ^ t.1 as u32 as u64);
            }
            for id in &b.members.bodies {
                h = mix64(h ^ *id as u64 ^ 1 << 63);
            }
        }
        for (id, v) in &self.prev_volume {
            h = mix64(h ^ *id as u64 ^ (*v as u64).rotate_left(32));
        }
        h
    }
}

impl WaterCore {
    /// The bake holding voxel `v`: through a frozen body owning its
    /// water, or the frozen tile holding it.
    pub(super) fn bake_at(&self, v: IVec3) -> Option<u32> {
        if self.bakes.list.is_empty() {
            return None;
        }
        if let Some(id) = self.bodies.owner(v) {
            return self.bakes.by_body.get(&id).copied();
        }
        self.bakes.by_tile.get(&tile_of(v)).copied()
    }

    /// The bakes a write to global brick `gb` touches: its tiles within a
    /// brick of it (or the rest reach), its bodies' bricks.
    fn bakes_touched(&self, gb: IVec3, out: &mut BTreeSet<u32>) {
        // The tiles within a brick of it, or within the farthest any
        // resting water looks for lower ground (a dig there can unrest a
        // baked sheet that no water touches).
        let reach = self
            .fluids
            .of(self.liquid)
            .map_or(0, |f| {
                f.params.rest_reach as i32 * super::column::rest::DEEP as i32
            })
            .max(8);
        let (lo, hi) = (
            gb * 8 - IVec3::splat(reach),
            gb * 8 + IVec3::splat(7 + reach),
        );
        let (k0, k1) = (tile_of(lo), tile_of(hi));
        for tz in k0.0..=k1.0 {
            for tx in k0.1..=k1.1 {
                if let Some(&b) = self.bakes.by_tile.get(&(tz, tx)) {
                    out.insert(b);
                }
            }
        }
        for id in self.bodies.ids_in(gb) {
            if let Some(&b) = self.bakes.by_body.get(&id) {
                out.insert(b);
            }
        }
    }

    /// At the start of a tick: thaw the bakes the journal's writes or
    /// the impulses change.
    pub(super) fn thaw_changed(&mut self, world: &lithium_core::World, journal: &[BrickChange]) {
        if self.bakes.list.is_empty() {
            return;
        }
        let mut thaw = BTreeSet::new();
        let mut rd = Reader::new(world, self.liquid);
        let mut near = BTreeSet::new();
        for e in journal.iter().filter(|e| !e.source.is_water()) {
            near.clear();
            self.bakes_touched(e.brick, &mut near);
            // A rule turning ground into other ground (grass dying,
            // spreading) opens no room, so resting water beside it stays at
            // rest; a command, or any write leaving a voxel open, thaws as
            // before.
            let solid = rd.brick(e.brick).solid;
            let closed = e.source == ChangeSource::Simulation
                && e.changed.iter().zip(&solid).all(|(c, s)| c & !s == 0);
            if closed {
                near.retain(|id| !self.bakes.list.get(id).is_some_and(Bake::is_still));
            }
            thaw.extend(near.iter().copied());
        }
        for i in &self.impulses {
            for d in [IVec3::ZERO, IVec3::NEG_Y] {
                if let Some(b) = self.bake_at(i.at + d) {
                    thaw.insert(b);
                }
            }
        }
        for id in thaw {
            self.thaw(id);
        }
    }

    /// Thaw bake `id` (see the module docs).
    pub(super) fn thaw(&mut self, id: u32) {
        let Some(b) = self.bakes.list.remove(&id) else {
            return;
        };
        self.bakes.thawed += 1;
        let tiles: BTreeSet<TKey> = b.members.tiles.iter().copied().collect();
        self.columns.set_frozen(&tiles, false);
        for k in &b.members.tiles {
            self.bakes.by_tile.remove(k);
        }
        for id in &b.members.bodies {
            self.bakes.by_body.remove(id);
        }
    }

    /// After a tick of `steps` water steps whose writes are `changed`,
    /// the next step `next`: thaw what water from outside reached, and
    /// every `rest_freeze_ms` and `bake_ms` freeze the still water.
    pub(super) fn bake_upkeep(&mut self, changed: &[IVec3], steps: u32, next: u64) {
        let p = self
            .fluids
            .of(self.liquid)
            .map(|f| f.params)
            .unwrap_or_default();
        let mut thaw = BTreeSet::new();
        for (id, b) in &self.bakes.list {
            let bodies_moved = b.members.bodies.iter().zip(&b.volumes).any(|(m, v)| {
                self.bodies
                    .get(*m)
                    .is_none_or(|x| x.volume() != *v || x.is_infinite())
            });
            if bodies_moved {
                thaw.insert(*id);
            }
        }
        if !self.bakes.list.is_empty() {
            for s in self.streams.list.values().filter(|s| !s.ring.is_empty()) {
                let b = match s.arc.hit {
                    Some(Hit::Open(v)) => self.bakes.by_tile.get(&tile_of(v)).copied(),
                    Some(Hit::Water(v)) => self
                        .bodies
                        .owner(v)
                        .and_then(|id| self.bakes.by_body.get(&id).copied()),
                    None => None,
                };
                thaw.extend(b);
            }
            let still = |k: TKey| {
                self.bakes
                    .of_tile(k)
                    .and_then(|id| self.bakes.list.get(&id))
                    .is_some_and(Bake::is_still)
            };
            for k in self.columns.frozen_beside_wet(&p, &still) {
                thaw.extend(self.bakes.of_tile(k));
            }
            for k in std::mem::take(&mut self.columns.reached) {
                if still(k) {
                    thaw.extend(self.bakes.of_tile(k));
                }
            }
            // A body's opening that pours into resting water thaws it (the
            // solver links no frozen tile).
            for b in self.bodies.list.values() {
                for o in b.outlets().iter().filter(|o| pours(b, o, &p)) {
                    let k = tile_of(o.open);
                    if still(k) {
                        thaw.extend(self.bakes.of_tile(k));
                    }
                }
            }
            // Resting water the ground drank to the last fill unit goes
            // back to the solver, which drops its dry tiles.
            for (id, b) in &self.bakes.list {
                if b.is_still() && !b.members.tiles.iter().any(|k| self.columns.tile_wet(*k)) {
                    thaw.insert(*id);
                }
            }
            for gb in changed {
                for x in [gb.x * 8, gb.x * 8 + 7] {
                    for z in [gb.z * 8, gb.z * 8 + 7] {
                        thaw.extend(self.bakes.of_tile(tile_of(IVec3::new(x, 0, z))));
                    }
                }
            }
        }
        for id in thaw {
            self.thaw(id);
        }
        if p.rest_freeze_ms > 0 {
            self.bakes.rest_age += steps as u64;
            let period = (p.rest_freeze_ms as u64 * p.steps_per_second.max(1) as u64 / 1000).max(1);
            if self.bakes.rest_age >= period {
                self.bakes.rest_age = 0;
                self.freeze_rested(next, &p);
            }
        }
        if p.bake_ms == 0 {
            return;
        }
        self.bakes.age += steps as u64;
        let period = (p.bake_ms as u64 * p.steps_per_second.max(1) as u64 / 1000).max(1);
        if self.bakes.age >= period {
            self.bakes.age = 0;
            self.bake_check(next, &p);
        }
    }

    /// Frozen groups now (their tiles, bodies), for tests and the scene
    /// tables.
    pub fn baked(&self) -> Vec<(usize, usize)> {
        self.bakes
            .list
            .values()
            .map(|b| (b.members.tiles.len(), b.members.bodies.len()))
            .collect()
    }

    /// Frozen groups made and thawed since the core began (the stats).
    pub fn bake_counts(&self) -> (u32, u32) {
        (self.bakes.made, self.bakes.thawed)
    }
}
