//! The water core: bodies hold still water, columns move water on floors
//! and in caves, and fall streams carry water through the air without
//! simulated particles. [`crate::water::WaterSim`] dispatches its tick,
//! ledger, digest and moving-water queries here.
//!
//! It holds the ledger, the fluid registry and the [bodies](body): every
//! still water voxel belongs to one, found when its chunk comes into reach
//! or a write touches it. The rest of the core lives in submodules:
//! `column/` (moving water), `fall/` (falling streams), `bake/` (frozen
//! still water), `schedule.rs` (stepping budget), and `present.rs` /
//! `flow.rs` for rendering and gameplay consumers.
//!
//! Determinism: integer volumes, Jacobi face fluxes applied as
//! antisymmetric integer transfers, and events emitted in key order.

mod bake;
pub mod body;
#[cfg(test)]
mod booking_tests;
#[cfg(test)]
mod bounded_tests;
#[cfg(test)]
mod brim_tests;
mod budget;
#[cfg(test)]
mod budget_tests;
pub(crate) mod column;
#[cfg(test)]
mod drain_tests;
#[cfg(test)]
mod drop_tests;
mod dry;
#[cfg(test)]
mod dry_tests;
pub(crate) mod events;
pub mod fall;
mod flow;
pub mod fluid;
mod handoff;
mod heights;
#[cfg(test)]
mod offframe_tests;
pub(crate) mod park;
pub(crate) mod present;
#[cfg(test)]
mod pressure;
#[cfg(test)]
mod receipt_tests;
#[cfg(test)]
mod rest_tests;
mod schedule;
#[cfg(test)]
mod sea_tests;
#[cfg(test)]
mod sealed_tests;
mod settle;
mod sheets;
#[cfg(test)]
mod still_tests;
#[cfg(test)]
mod terrace_tests;
#[cfg(test)]
mod tests;

use std::time::Instant;

use glam::IVec3;
use lithium_core::World;
use lithium_core::journal::BrickChange;

/// Voxels a spill point climbs out of a plant to find the columns.
const SPILL_CLIMB: i32 = 4;

pub use body::{Body, BodyStats, Cap, Outlet};
pub use column::{ColumnStats, StageMs};
pub use fall::impulse::Impulse;
pub use flow::CoreFlow;
pub(crate) use flow::SoundScratch;
pub use fluid::{Face, Fluid, FluidParams, Fluids, FluxLaw, WaterLaw};
pub use handoff::WAKE_PER_TICK;

use super::Ledger;
use crate::state::SimState;

/// What the water core's last tick did (the scene tables, logs, the HUD
/// later).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CoreStats {
    /// Wall milliseconds of the tick.
    pub tick_ms: f32,
    /// Column tiles awake after the tick.
    pub awake_tiles: u32,
    /// Bodies after the tick.
    pub bodies: u32,
    /// Fall streams after the tick.
    pub streams: u32,
    /// Fill held outside the world's voxels after the tick: the bodies'
    /// balances (a partial top layer, excess over a cap), and later the
    /// columns and the water in flight in the streams' delay lines.
    pub moving_fill: i64,
    /// Bodies refreshed in the tick (found again, levelled, written).
    pub refreshed: u32,
    /// Of them, bounded to the brick columns that changed.
    pub patched: u32,
    /// Voxels the bodies' refreshes and discovery read in the tick (512 a
    /// brick).
    pub body_voxels: u64,
    /// Arcs the fall streams traced in the tick.
    pub traced: u32,
    /// The columns' part of the tick.
    pub columns: ColumnStats,
    /// Wall milliseconds per stage of the tick.
    pub stages: StageMs,
    /// The bodies' stages.
    pub body: BodyStats,
}

/// The water core of one world (see the module docs).
#[derive(Debug)]
pub struct WaterCore {
    liquid: u8,
    fluids: Fluids,
    ledger: Ledger,
    stats: CoreStats,
    bodies: body::Bodies,
    columns: column::Columns,
    /// Water in the air.
    streams: fall::Streams,
    /// Impacts for the next tick, in the order given (applied in key
    /// order).
    impulses: Vec<Impulse>,
    /// Leading entries of the next tick's journal already booked (by the
    /// last tick, which booked the writes the world held then, or a
    /// settle before a save).
    seen: usize,
    /// The journal a settle reads (reused).
    pending: Vec<BrickChange>,
    /// The world's journal entries a step's completion booked before its
    /// refreshes this tick ([`WaterCore::complete`]), so the tick's own
    /// booking skips them. Between ticks always `None` (not saved).
    early: Option<usize>,
    /// The writes that early booking reads (reused).
    early_list: Vec<BrickChange>,
    /// Actual positive intake points for the prepared step. Canonical
    /// (z, y, x) order, consumed by its snap; settle clears them before save.
    feeding: Vec<IVec3>,
    /// A water step completed since the receipts' last look: the next
    /// look consumes them.
    feed_stepped: bool,
    /// Baked steady flows.
    bakes: bake::Bakes,
    /// The flow consumers read, published at the end of every tick.
    flow: std::sync::Arc<CoreFlow>,
    /// The water step the last tick prepared, not yet run.
    step: Option<column::Step>,
    /// That step running on the pool, off the frame.
    flight: Option<schedule::Flight>,
    /// The players' anchor chunks at the last tick (the budget).
    anchors: std::sync::Arc<[IVec3]>,
    /// The columns' and the streams' fill when the step left the tick (what
    /// readers between ticks see while it runs).
    away: (i64, i64),
    /// The water parked at the window's edge (`park.rs`).
    park: park::Park,
    /// The fill stray bodies soaked into porous ground this tick
    /// (`dry.rs`).
    dry_soaked: i64,
}

impl WaterCore {
    /// A core moving `liquid` (the world's first flowing material) as
    /// water.
    pub fn new(liquid: u8) -> Self {
        Self {
            liquid,
            fluids: Fluids::water(liquid),
            ledger: Ledger::default(),
            stats: CoreStats::default(),
            bodies: body::Bodies::default(),
            columns: column::Columns::default(),
            streams: fall::Streams::default(),
            impulses: Vec::new(),
            seen: 0,
            pending: Vec::new(),
            early: None,
            early_list: Vec::new(),
            feeding: Vec::new(),
            feed_stepped: false,
            bakes: bake::Bakes::default(),
            flow: Default::default(),
            step: None,
            flight: None,
            anchors: std::sync::Arc::from(Vec::new()),
            away: (0, 0),
            park: park::Park::default(),
            dry_soaked: 0,
        }
    }

    /// Every body, by id.
    pub fn bodies(&self) -> impl Iterator<Item = &Body> {
        self.bodies.list.values()
    }

    /// Body `id`.
    pub fn body(&self, id: u32) -> Option<&Body> {
        self.bodies.get(id)
    }

    /// The body owning water voxel `v`.
    pub fn body_at(&self, v: IVec3) -> Option<&Body> {
        self.bodies.owner(v).and_then(|id| self.bodies.get(id))
    }

    /// Add `fill` fill units (negative: take) to body `id`; its level and
    /// voxels follow at the next tick or [`WaterCore::settle`]. The
    /// caller books where the water came from or went (the ledger).
    /// Refused for a sea, an unknown body or more than it holds.
    pub fn add_fill(&mut self, id: u32, fill: i64) -> bool {
        self.bodies.add_fill(id, fill)
    }

    /// A dry body on the bed at open voxel `v` (a puddle's hollow): kept
    /// with no water, it fills from [`WaterCore::add_fill`].
    pub fn bed(&mut self, v: IVec3) -> u32 {
        self.bodies.bed(v)
    }

    /// The bodies' refreshes, with the columns' water kept out of their
    /// regions.
    fn settle_bodies(&mut self, world: &mut World, changed: &mut Vec<IVec3>) {
        let cols = &self.columns;
        let held = |gb: IVec3| cols.held_in(gb);
        self.bodies
            .settle(world, self.liquid, &mut self.ledger, changed, Some(&held));
    }

    /// The held groups whose intake surfaced, found again from the state at
    /// the end of a tick, settle or restore (the next wake drains them, and
    /// a load finds the same set).
    fn find_broken(&mut self, world: &World) {
        let cols = &self.columns;
        let held = |gb: IVec3| cols.held_in(gb);
        self.bodies.find_broken(world, self.liquid, Some(&held));
    }

    /// Placed water that reached no body leaves the world for the columns:
    /// cleared through the water's change source, its fill into the spans
    /// now holding its voxels, or falling there through a stream from water
    /// step `now` when it stands over them.
    fn take_placed(&mut self, world: &mut World, changed: &mut Vec<IVec3>, now: u64) {
        let placed = std::mem::take(&mut self.bodies.to_columns);
        if placed.is_empty() {
            return;
        }
        let writes: body::write::Writes = placed.iter().map(|(k, m)| (*k, ([0; 8], *m))).collect();
        let mut none = body::flood::Cells::new();
        let (_, cleared) = body::write::apply(world, self.liquid, &writes, &mut none, changed);
        let n = body::flood::count(&placed);
        let f = super::FILL as i64;
        // Voxels not cleared (none: discovery just found them) stay
        // water and are booked as created.
        self.ledger.basins -= (n - cleared) as i64 * f;
        let w = body::Woken {
            fill: n as i64 * f,
            cells: placed,
            top: None,
        };
        let (min_drop, g) = self.fall_params();
        let lost = self.columns.take_placed(
            world,
            self.liquid,
            &self.bodies,
            &w,
            &mut self.streams,
            now,
            min_drop,
            g,
            &mut self.ledger,
        );
        self.ledger.displaced += lost;
    }

    /// The least drop a fall stream takes (fill units) and gravity (Q16
    /// voxels per water step²).
    fn fall_params(&self) -> (i64, i64) {
        let p = self
            .fluids
            .of(self.liquid)
            .map(|f| f.params)
            .unwrap_or_default();
        (
            p.fall_min_drop as i64,
            fall::arc::gravity(p.steps_per_second),
        )
    }

    /// Record actual intake for the prepared step. Sorting once at the
    /// tick boundary keeps a large spill batch linear while appending.
    fn note_feed(&mut self, v: IVec3) {
        self.feeding.push(v);
    }

    /// Canonicalize the reused receipts before snaps and published hashes,
    /// also bounding repeated input points during zero-step ticks.
    fn canonical_feeds(&mut self) {
        self.feeding.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        self.feeding.dedup();
    }

    /// Spill excess leaves at the spill point: it falls through a stream
    /// from water step `now` where the spill point stands over the water
    /// under it, else the columns there take it.
    fn take_spills(&mut self, world: &World, now: u64) {
        let (min_drop, g) = self.fall_params();
        if self.bodies.spills.len() > 1 {
            let at: Vec<IVec3> = self.bodies.spills.iter().map(|s| s.0).collect();
            self.columns
                .reach_all(world, self.liquid, &self.bodies, &at, &mut self.ledger);
        }
        for (at, fill) in std::mem::take(&mut self.bodies.spills) {
            let mut lost = fill;
            // A spill point in a plant (open to a body's region, not to the
            // columns) leaves over it (a puddle's spill into grass was
            // lost).
            for dy in 0..SPILL_CLIMB {
                let v = at + IVec3::Y * dy;
                if dy > 0 && world.level0_voxel(v - IVec3::Y) == lithium_core::materials::AIR {
                    break;
                }
                // A body spill is physical inflow without an edit or stream
                // landing: thaw its exact receiving bake before a direct
                // column fill can change frozen water.
                if lost > 0
                    && let Some(id) = self.bakes.of_tile(column::tile::tile_of(v))
                {
                    self.thaw(id);
                }
                let before = lost;
                lost = self.columns.take_spill(
                    world,
                    self.liquid,
                    &self.bodies,
                    v,
                    lost,
                    &mut self.streams,
                    now,
                    min_drop,
                    g,
                    &mut self.ledger,
                );
                if before > 0 && lost < before {
                    self.note_feed(v);
                }
                if lost == 0 {
                    break;
                }
            }
            // Over a body's water (a puddle beside the one spilling, no
            // column there to take it): that body takes it.
            if lost != 0
                && let Some(id) = self.bodies.owner(at - IVec3::Y)
            {
                if !self.bodies.add_fill(id, lost) {
                    self.ledger.sea += lost;
                }
                lost = 0;
            }
            self.ledger.displaced += lost;
        }
    }

    /// Fill streams landed in bodies outside the columns' flat form
    /// this tick goes to them (a sea's to the ledger).
    fn land_into_bodies(&mut self) {
        for (id, fill) in std::mem::take(&mut self.streams.into_bodies) {
            if !self.bodies.add_fill(id, fill) {
                self.ledger.sea += fill;
            }
        }
    }

    /// What a save keeps, into `r`: the next body id, the journal entries
    /// booked, every body, every fall stream, the columns and the
    /// pending wakes, and the baked flows.
    pub fn record(&self, r: &mut lithium_core::WaterRecord) {
        debug_assert!(
            !self.step_pending(),
            "settle before a record: a prepared water step is not saved"
        );
        debug_assert!(
            self.feeding.is_empty(),
            "settle clears intake receipts before a record"
        );
        (r.next_body, r.bodies, r.still) = self.bodies.record();
        r.journal_seen = self.seen as u32;
        r.streams = self.streams.record();
        r.columns = self.columns.record();
        r.woken = self.bodies.woken_at.clone();
        self.record_bakes(r);
        self.park.record(r);
    }

    /// Take a save's bodies, columns and streams (after a reset): the
    /// columns' tiles are built again from `world`, the bodies find
    /// their water there again now with the columns' room left out, the
    /// streams trace their arcs at the next tick.
    pub(crate) fn restore(&mut self, world: &mut World, r: &lithium_core::WaterRecord) {
        self.columns.dries = self.dries();
        self.feeding.clear();
        self.feed_stepped = false;
        self.park.restore(r);
        self.bodies.restore(r.next_body, &r.bodies, &r.still);
        self.streams.restore(&r.streams);
        self.seen = r.journal_seen as usize;
        let bad = self
            .columns
            .restore(world, self.liquid, &r.columns, &mut self.ledger);
        self.bodies.woken_at = r.woken.clone();
        let mut changed = Vec::new();
        self.settle_bodies(world, &mut changed);
        self.restore_bakes(r, &bad);
        self.find_broken(world);
        self.stats.bodies = self.bodies.list.len() as u32;
        self.publish_flow();
    }

    /// Whether the liquid's stray water dries.
    fn dries(&self) -> bool {
        self.fluids
            .of(self.liquid)
            .is_some_and(|f| f.params.dry_ms > 0)
    }

    /// The registered fluids.
    pub fn fluids(&self) -> &Fluids {
        &self.fluids
    }

    /// The registered fluids, to change their settings (taken from the
    /// next tick on).
    pub fn fluids_mut(&mut self) -> &mut Fluids {
        &mut self.fluids
    }

    /// What the last tick did.
    pub fn stats(&self) -> &CoreStats {
        &self.stats
    }

    /// Water created or destroyed outside transfers (water-math §9).
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    pub(crate) fn ledger_mut(&mut self) -> &mut Ledger {
        &mut self.ledger
    }

    /// Fill held outside the world's voxels (columns, streams in flight):
    /// with the still voxels, the ground stores and the ledger it makes
    /// the conserved total.
    pub fn fill(&self) -> i64 {
        self.bodies.fill() + self.column_fill() + self.stream_fill()
    }

    /// Fill the columns hold (moving water outside the world's voxels);
    /// while the step runs off the frame, what they held when it left.
    pub fn column_fill(&self) -> i64 {
        match self.away() {
            Some((c, _)) => c,
            None => self.columns.fill(),
        }
    }

    /// The level of the column span holding open voxel `v` (fill units
    /// above `y = 0`, `FILL` per voxel), if the columns hold it.
    pub fn column_level(&self, v: IVec3) -> Option<i64> {
        self.columns.level_at(v)
    }

    /// The materials' porous rates for soaking (empty: none; call before
    /// the first tick: built tiles keep theirs until rebuilt).
    pub fn set_porous(&mut self, porous: &[u16]) {
        self.join();
        self.columns.porous = porous.into();
    }

    /// The fill the columns and the stray bodies soaked into porous ground
    /// in the last tick: the simulation books it to the ledger's `soaked`
    /// and the absorbed-water budget.
    pub fn soaked(&self) -> i64 {
        self.columns.soaked + self.dry_soaked
    }

    /// The column spans that keep the columns awake (wet, not yet quiet
    /// for the snap): their count and up to `n` lines, the furthest from
    /// settling first (the harness's and the trace's report).
    pub fn loud_spans(&self, n: usize) -> (usize, Vec<String>) {
        match self.fluids.of(self.liquid) {
            Some(f) => self.columns.loud(&f.params, n),
            None => (0, Vec::new()),
        }
    }

    /// Whether global level 0 voxel `v` held moving water (a column or a
    /// stream) at the end of the last tick, settle or restore: what
    /// `SimView::is_moving` and the flow sampler read ([`CoreFlow`]).
    pub fn is_moving(&self, v: IVec3) -> bool {
        self.flow.is_moving(v)
    }

    /// Whether nothing moves: no awake tile, no stream, and no held water
    /// waiting to drain.
    pub fn is_at_rest(&self) -> bool {
        self.stats.awake_tiles == 0 && self.stats.streams == 0 && self.bodies.broken.is_empty()
    }

    /// A digest of the core's state (bodies, columns, streams), folded
    /// into the world's state hash; 0 while it holds nothing.
    pub fn digest(&self) -> u64 {
        let (b, c, s) = (
            self.bodies.digest(),
            self.columns.digest(),
            self.streams.digest(),
        );
        let h = if c == 0 {
            b
        } else {
            lithium_core::hash::mix64(b ^ c.rotate_left(17))
        };
        let h = if s == 0 {
            h
        } else {
            lithium_core::hash::mix64(h ^ s.rotate_left(41))
        };
        let h = match self.bakes.digest() {
            0 => h,
            k => lithium_core::hash::mix64(h ^ k.rotate_left(7)),
        };
        let mut h = match self.park.digest() {
            0 => h,
            k => lithium_core::hash::mix64(h ^ k.rotate_left(53)),
        };
        if !self.feeding.is_empty() {
            h = lithium_core::hash::mix64(h ^ 0xFEED_0855 ^ self.feed_stepped as u64);
            for v in &self.feeding {
                for c in [v.z, v.y, v.x] {
                    h = lithium_core::hash::mix64(h ^ c as u32 as u64);
                }
            }
        }
        h
    }

    /// The clock's water step that starts simulation tick `t` (the delay
    /// lines count water steps).
    fn first_step(&self, t: u64, steps_per_tick: u64) -> u64 {
        let sps = self
            .fluids
            .of(self.liquid)
            .map_or(30, |f| f.params.steps_per_second.max(1));
        let per = (lithium_core::clock::STEPS_PER_SECOND / sps).max(1) as u64;
        (t * steps_per_tick).div_ceil(per)
    }

    /// Water steps in simulation tick `t` of `steps_per_tick` clock steps:
    /// the clock steps of the tick that start a water step (30 a second, so
    /// 2, 1, 2, 1... at 20 ticks a second).
    pub fn water_steps(&self, t: u64, steps_per_tick: u64) -> u32 {
        let sps = self
            .fluids
            .of(self.liquid)
            .map_or(30, |f| f.params.steps_per_second.max(1));
        let per = (lithium_core::clock::STEPS_PER_SECOND / sps).max(1) as u64;
        ((t + 1) * steps_per_tick).div_ceil(per) as u32 - (t * steps_per_tick).div_ceil(per) as u32
    }

    /// Run simulation tick `t`: `journal` holds the level 0 writes since
    /// the last tick; the level 0 bricks the core wrote go to `changed`.
    ///
    /// The tick first completes the water step the last tick prepared
    /// (run on the pool since, off the frame, or now) and its
    /// hand-offs (landings into bodies, snaps, bakes), then takes this
    /// tick's writes and hand-offs (the journal, wakes, placed water,
    /// spills, sources) and prepares the next step from the state they
    /// leave. The water's operations run in the same order as when the
    /// step ran inside the tick; only the tick boundary moved.
    #[allow(clippy::too_many_arguments)] // the tick's borrowed context
    pub(crate) fn tick(
        &mut self,
        world: &mut World,
        state: &SimState,
        journal: &[BrickChange],
        pool: &rayon::ThreadPool,
        t: u64,
        steps_per_tick: u64,
        changed: &mut Vec<IVec3>,
    ) {
        // On the pool: the stages that run in parallel (the tiles'
        // builds) use its threads, never the global pool's. The step on
        // the pool is joined first, so no pool thread waits on it.
        self.join();
        pool.install(|| self.tick_on(world, state, journal, pool, t, steps_per_tick, changed));
    }

    /// [`WaterCore::tick`], on the pool.
    #[allow(clippy::too_many_arguments)] // the tick's borrowed context
    fn tick_on(
        &mut self,
        world: &mut World,
        state: &SimState,
        journal: &[BrickChange],
        pool: &rayon::ThreadPool,
        t: u64,
        steps_per_tick: u64,
        changed: &mut Vec<IVec3>,
    ) {
        let start = Instant::now();
        let mut t0 = start;
        self.columns.stats.snapped = 0;
        self.columns.stats.woken = 0;
        self.columns.stats.woken_voxels = 0;
        self.columns.splashes.clear();
        self.streams.traced = 0;
        if self.anchors[..] != state.anchors[..] {
            self.anchors = state.anchors.as_slice().into();
        }
        // 1. The last tick's step, and its hand-offs (a refresh there books
        //    this tick's writes first).
        let from = self.seen.min(journal.len());
        let ran = self.complete(world, changed, Some(pool), &journal[from..], 0);
        // Its parts are measured inside (`ran`).
        let _ = column::lap(&mut t0);
        let mut ms = StageMs {
            solve: ran.solve,
            copy: ran.copy,
            snap: ran.snap,
            ..StageMs::default()
        };
        // 2. This tick's writes: the journal and every write the world
        //    holds since it was taken (the rules' of this tick, the water's
        //    own of step 1), booked before a body reads the world (a rule
        //    froze a body's new top layer to ice before the water's tick, and
        //    the refresh met owned voxels that were not water; the next tick
        //    skips them), the stream-in, the wakes, placed water, spills and
        //    sources. Stray water dries: its writes are booked below.
        let pre = std::time::Instant::now();
        self.dry_stray(world, t, steps_per_tick, changed);
        let from = std::mem::take(&mut self.seen).min(journal.len());
        let first = self.first_step(t, steps_per_tick);
        let mut seen = std::mem::take(&mut self.pending);
        seen.clear();
        seen.extend_from_slice(&journal[from..]);
        seen.extend_from_slice(world.changes.entries());
        self.seen = world.changes.entries().len();
        self.thaw_changed(world, &seen);
        let reach = body::Reach {
            window: crate::state::window(world),
            anchors: &state.anchors,
        };
        // What step 1 booked already is skipped.
        let booked = self.early.take().map_or(0, |n| journal.len() - from + n);
        self.bodies.cost.pre_ms = pre.elapsed().as_secs_f32() * 1000.0;
        self.bodies
            .intake(world, self.liquid, reach, &seen[booked..], &mut self.ledger);
        self.pending = seen;
        ms.bodies = column::lap(&mut t0);
        let now = first;
        self.streams.now = now;
        // Impacts wake the body water they strike, in key order.
        let mut impulses = std::mem::take(&mut self.impulses);
        impulses.sort_by_key(Impulse::key);
        for i in &impulses {
            for dy in 0..2 {
                if let Some(id) = self.bodies.owner(i.at - IVec3::Y * dy) {
                    self.bodies.woken_at.push((id, i.at));
                    break;
                }
            }
        }
        self.wake(world, changed);
        ms.intake = column::lap(&mut t0);
        self.settle_bodies(world, changed);
        ms.bodies += column::lap(&mut t0);
        self.take_placed(world, changed, now);
        self.take_spills(world, now);
        ms.intake += column::lap(&mut t0);
        // The tiles over chunks that became due for the water are built
        // again; the columns and the streams' arcs see the world's writes
        // since the last tick and the core's of this one.
        self.columns.touch_loaded(world);
        self.columns.touch(
            self.pending
                .iter()
                .map(|e| e.brick)
                .chain(changed.iter().copied()),
        );
        if !self.streams.list.is_empty() {
            let bricks: std::collections::BTreeSet<(i32, i32, i32)> = self
                .pending
                .iter()
                .map(|e| e.brick)
                .chain(changed.iter().copied())
                .map(|b| (b.z, b.y, b.x))
                .collect();
            self.streams.touch(&bricks);
        }
        let (_, g) = self.fall_params();
        self.streams.retrace(world, self.liquid, now, g);
        // Seas list their outlets where the columns hold water.
        ms.intake += column::lap(&mut t0);
        if self.bodies.has_seas() {
            let tiles = self.columns.held_tiles();
            let written = self
                .pending
                .iter()
                .chain(world.changes.entries())
                .map(|e| e.brick)
                .chain(changed.iter().copied());
            self.bodies.sea_outlets(world, self.liquid, &tiles, written);
        }
        ms.sea = column::lap(&mut t0);
        ms.intake += ms.sea;
        // Moving water at the window's edge parks (`park.rs`).
        self.park_and_pour(world, now);
        ms.park = column::lap(&mut t0);
        ms.intake += ms.park;
        // 3. The next step, prepared from the state this tick leaves.
        let steps = self.water_steps(t, steps_per_tick);
        self.columns.clock_steps = steps_per_tick;
        self.columns.dries = self.dries();
        if let Some(fluid) = self.fluids.of(self.liquid) {
            let step = self.columns.prepare(
                world,
                self.liquid,
                &self.bodies,
                fluid,
                steps,
                now,
                &self.streams,
                &impulses,
                &self.anchors,
                &mut self.ledger,
            );
            self.step = Some(step);
        }
        // The preparation's parts are measured inside (`cm`).
        let _ = column::lap(&mut t0);
        let cm = self.columns.ms;
        ms = StageMs {
            rebuild: cm.rebuild,
            links: cm.links,
            layout: cm.layout,
            copy: ms.copy + cm.copy,
            upkeep: ran.upkeep,
            ..ms
        };
        self.canonical_feeds();
        // The bodies' partial top layers to the world's display levels.
        self.bodies.show_levels(world);
        let cs = self.columns.stats;
        self.stats = CoreStats {
            tick_ms: start.elapsed().as_secs_f32() * 1000.0,
            awake_tiles: cs.wet_tiles,
            bodies: self.bodies.list.len() as u32,
            streams: self.streams.flowing(),
            moving_fill: self.fill(),
            refreshed: self.bodies.refreshed,
            patched: self.bodies.patched,
            body_voxels: self.bodies.visited,
            traced: self.streams.traced,
            columns: cs,
            stages: ms,
            body: BodyStats {
                kept_mb: body::flood::kept_flood_bytes() as f32 / (1 << 20) as f32,
                mask_maps_mb: body::flood::kept_mask_map_bytes() as f32 / (1 << 20) as f32,
                ..self.bodies.cost
            },
        };
        // The flow stage is the snapshot alone (it also timed the step's
        // preparation, which `rebuild`, `links`, `layout` and `copy`
        // report).
        column::lap(&mut t0);
        self.publish_flow();
        self.stats.stages.flow = column::lap(&mut t0);
        self.stats.tick_ms = start.elapsed().as_secs_f32() * 1000.0;
        let s = &self.stats;
        log::debug!(
            "water tick {t}: {:.2} ms (bodies {:.2} intake {:.2} solve {:.2} snap {:.2} flow {:.2} park {:.2} sea {:.2} rebuild {:.2} links {:.2} layout {:.2} copy {:.2} upkeep {:.2}); {} bodies, {} refreshed ({} patched, {} voxels read), {} woken, {} snapped, {} awake tiles, {} wet spans, {} streams, {} arcs traced; parked {:.1} voxels (+{:.1} -{:.1}), ledger parked {:.1}; work {} held {} asleep {} in {} steps, {} substeps",
            s.tick_ms,
            s.stages.bodies,
            s.stages.intake,
            s.stages.solve,
            s.stages.snap,
            s.stages.flow,
            s.stages.park,
            s.stages.sea,
            s.stages.rebuild,
            s.stages.links,
            s.stages.layout,
            s.stages.copy,
            s.stages.upkeep,
            s.bodies,
            s.refreshed,
            s.patched,
            s.body_voxels,
            s.columns.woken,
            s.columns.snapped,
            s.awake_tiles,
            s.columns.wet_spans,
            s.streams,
            s.traced,
            self.park.parked() as f64 / crate::water::FILL as f64,
            self.park.parked_tick as f64 / crate::water::FILL as f64,
            self.park.poured_tick as f64 / crate::water::FILL as f64,
            self.ledger.parked as f64 / crate::water::FILL as f64,
            s.columns.work,
            s.columns.held,
            s.columns.asleep,
            s.columns.steps,
            s.columns.substeps
        );
        let b = &s.body;
        log::debug!(
            "water tick {t} bodies: pre {:.2} upkeep {:.2} leave {:.2} (window {:.2} let go {} bricks: owned {:.2} index {:.2} list {:.2} cols {:.2}) scan {:.2} (front {:.2} wet {:.2} read {:.2}: work {:.2}, slowest {:.2}, {} pool joins) book {:.2} join {:.2} discover {:.2} (flood {:.2} halo {:.2} sight {:.2} (walk {:.2} select {:.2}) skip {:.2} check {:.2} sea {:.2} (index {:.2} frontier {:.2}) stop {:.2} seed {:.2} held {:.2} reached {:.2} carry {:.2} held back {:.2} to refresh {:.2} to columns {:.2} forgot {:.2} merge {:.2} make {:.2}) refresh {:.2} relevel {:.2} ms; take-in {} chunks read, {} bricks ({} mixed); {} bricks flooded ({} read, {} mixed, reads {:.2} ms, {} pops, {} idle, {} passes, eligible {:.2} ms, out {:.2} ms, largest flood {}, map grown {}, queue grown {}, {:.0} MB kept, readers' caches {:.0} MB), {} joined; {} floods started again; {} first refresh steps ({} started again); {} loose bricks, {} held back",
            b.pre_ms,
            b.upkeep_ms,
            b.leave_ms,
            b.window_ms,
            b.let_go_bricks,
            b.let_go_owned_ms,
            b.let_go_index_ms,
            b.let_go_list_ms,
            b.let_go_cols_ms,
            b.scan_ms,
            b.front_ms,
            b.wet_ms,
            b.read_ms,
            b.call_ms,
            b.call_max_ms,
            b.pool_joins,
            b.book_ms,
            b.join_ms,
            b.discover_ms,
            b.flood_ms,
            b.halo_ms,
            b.sight_ms,
            b.order_walk_ms,
            b.order_select_ms,
            b.skip_ms,
            b.check_ms,
            b.sea_ms,
            b.sea_index_ms,
            b.sea_frontier_ms,
            b.stop_ms,
            b.seed_ms,
            b.held_ms,
            b.reached_ms,
            b.carry_ms,
            b.held_back_ms,
            b.to_refresh_ms,
            b.to_columns_ms,
            b.forgot_ms,
            b.merge_ms,
            b.make_ms,
            b.refresh_ms,
            b.relevel_ms,
            b.chunks_read,
            b.bricks_taken,
            b.bricks_mixed,
            b.bricks_flooded,
            b.flood_reads,
            b.flood_mixed,
            b.flood_read_ms,
            b.flood_pops,
            b.flood_idle,
            b.flood_passes,
            b.flood_eligible_ms,
            b.flood_out_ms,
            b.flood_size,
            b.map_grown,
            b.queue_grown,
            b.kept_mb,
            b.mask_maps_mb,
            b.bricks_joined,
            b.restarts,
            b.steps,
            b.step_restarts,
            b.loose_bricks,
            b.held_bricks
        );
    }

    /// Forget everything (the world was replaced by a load or reset).
    pub(crate) fn reset(&mut self) {
        self.join();
        self.step = None;
        self.ledger = Ledger::default();
        self.stats = CoreStats::default();
        self.bodies.clear();
        self.columns.clear();
        self.streams.clear();
        self.impulses.clear();
        self.seen = 0;
        self.bakes = bake::Bakes::default();
        self.park = park::Park::default();
        self.publish_flow();
    }
}
