//! The settle before a save: the save keeps the columns and the streams as
//! they are (format 25), so the settle moves no water early. It books the
//! journal's pending writes, brings the bodies up to date and builds again
//! the column tiles the world changed in, so a load, which builds every
//! tile and refinds every body from the world, starts from the same state.

use std::collections::BTreeSet;

use glam::IVec3;
use lithium_core::World;

use super::WaterCore;

impl WaterCore {
    /// Book the journal's pending writes (the bodies, the columns, the
    /// streams' arcs and the still bakes see them now; the next tick
    /// skips them), bring every body up to date, take placed water and
    /// spills in as a tick does, and build again the column tiles the
    /// world changed in. The bodies beside the columns take their region
    /// again with the columns' room as it now is. Before a save, and in
    /// tests. Bricks written go to `changed`.
    pub fn settle(&mut self, world: &mut World, changed: &mut Vec<IVec3>) {
        // The step the last tick prepared runs and hands off first: a save
        // holds no step in flight.
        let _ = self.complete(world, changed, None, &[], self.seen);
        // A save holds no drying clock: the loaded world's start again.
        self.bodies.restart_drying();
        let mut pending = std::mem::take(&mut self.pending);
        pending.clear();
        pending.extend_from_slice(world.changes.entries());
        let from = self.seen.min(pending.len());
        let now = self.streams.now;
        self.thaw_changed(world, &pending[from..]);
        // What the completion booked already is skipped.
        let booked = self.early.take().map_or(from, |n| n.max(from));
        self.bodies
            .book(world, self.liquid, &pending[booked..], &mut self.ledger);
        // Placements beside bodies are judged now: the joined go to the
        // bodies' refresh below, the rest wait as saved wakes.
        let _ = self.bodies.join_placed(world, self.liquid, changed);
        let bricks: BTreeSet<(i32, i32, i32)> = pending[from..]
            .iter()
            .map(|e| (e.brick.z, e.brick.y, e.brick.x))
            .collect();
        self.columns
            .touch(bricks.iter().map(|b| IVec3::new(b.2, b.1, b.0)));
        if !self.streams.list.is_empty() {
            self.streams.touch(&bricks);
        }
        self.seen = pending.len();
        self.pending = pending;
        self.settle_bodies(world, changed);
        let mut n = 0;
        for round in 0..2 {
            self.take_placed(world, changed, now);
            self.take_spills(world, now);
            let late: Vec<IVec3> = changed[n..].to_vec();
            n = changed.len();
            self.columns
                .settle(world, self.liquid, &self.bodies, &late, &mut self.ledger);
            if round == 0 {
                self.bodies.refresh_near(&self.columns.held_tiles());
                self.settle_bodies(world, changed);
            }
        }
        debug_assert!(
            self.bodies.spills.is_empty() && self.bodies.to_columns.is_empty(),
            "a settle leaves no spill or placed water behind"
        );
        // No prepared step survives a save. Its intake provenance has
        // already been considered; both saved and continued runs restart
        // from the settled water state and future physical arrivals.
        self.feeding.clear();
        self.feed_stepped = false;
        self.columns.rested.clear();
        self.columns.reached.clear();
        self.bakes.restart_checks();
        self.find_broken(world);
        self.stats.bodies = self.bodies.list.len() as u32;
        self.publish_flow();
    }
}
