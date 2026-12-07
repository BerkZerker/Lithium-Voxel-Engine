//! When the water core's work runs.
//!
//! **The water step off the frame.** A tick prepares the columns' water
//! step from the state it leaves (`Columns::prepare`: rebuilds, links,
//! the flat form, the arrays loaded); the step itself (`Columns::run`:
//! landings, the solver, the lips' pours, films, soak, the arrays back
//! into the tiles) touches only the core's own state, so it runs from
//! that boundary state on the pool between ticks ([`WaterCore::launch`],
//! after the tick's state hash) and the next tick joins it, or, when
//! off-frame steps are off (`LITHIUM_WATER_ASYNC=0`, tests), the next
//! tick runs it first. Either way the next tick then completes it
//! ([`WaterCore::complete`]: the body nodes' fill, the deferred pours,
//! landings into bodies, snaps, bakes) before it takes its own writes:
//! the same operations in the same order on the same state, so the bits
//! are the same either way and at any thread count. A settle (a save)
//! completes the step first, so a save holds no step in flight.

use std::sync::Arc;
use std::time::Instant;

use glam::IVec3;
use lithium_core::World;
use lithium_core::journal::BrickChange;
use lithium_core::work::{Priority, Task, WorkPool};

use super::WaterCore;
use super::column::{self, Columns, Step};
use super::fall::Streams;

/// What a step on the pool sends back: the columns and the streams it
/// took, and the step.
type Job = (Columns, Streams, Step);

/// A prepared step that left the tick (see the module docs).
#[derive(Debug)]
pub(super) enum Flight {
    /// Queued or running on the work pool ([`Priority::Water`]).
    Running(Task<Job>),
    /// Run and back: its results wait for [`WaterCore::complete`].
    Done(Box<Step>),
}

/// Wall milliseconds of the completed step's parts (measured, never
/// state).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Ran {
    pub(super) solve: f32,
    pub(super) copy: f32,
    pub(super) snap: f32,
    pub(super) upkeep: f32,
}

impl WaterCore {
    /// Run the prepared step on `work` (a [`Priority::Water`] unit, its
    /// parallel loops on the water's tier) while the world goes on
    /// (called by the simulation after the tick's state hash, when
    /// off-frame steps are on): the columns and streams go with it, empty
    /// stand-ins stay until [`WaterCore::join`] brings them back.
    pub(crate) fn launch(&mut self, work: &Arc<WorkPool>) {
        if self.flight.is_some() {
            return;
        }
        let Some(step) = self.step.take() else {
            return;
        };
        self.away = (self.columns.fill(), self.streams.fill());
        let mut cols = std::mem::take(&mut self.columns);
        let mut streams = std::mem::take(&mut self.streams);
        let w = Arc::clone(work);
        let task = work.spawn(Priority::Water, move || {
            // On the water's tier, also when the joining tick runs it
            // (then the tier serves it before more terrain starts).
            w.install(Priority::Water, || {
                cols.run(&step, Some(&w.rayon(Priority::Water)), &mut streams)
            });
            (cols, streams, step)
        });
        self.flight = Some(Flight::Running(task));
    }

    /// Wait for the step on the pool, if one runs (or run it here if no
    /// worker has started it), and take the columns and streams back
    /// (its results wait for the next tick).
    pub(crate) fn join(&mut self) {
        match self.flight.take() {
            Some(Flight::Running(task)) => {
                let (cols, streams, step) = task.wait();
                self.columns = cols;
                self.streams = streams;
                self.flight = Some(Flight::Done(Box::new(step)));
            }
            // Joined already: the step waits for its completion.
            other => self.flight = other,
        }
    }

    /// Complete the step the last tick prepared (joined from the pool, or
    /// run now on `pool`, `None`: where called) and its hand-offs: the
    /// body nodes' fill, the pours it left for a trace, landings into
    /// bodies, the streams' upkeep, snaps (the new bodies take their
    /// level and merge, so the world's water is complete), bakes, held
    /// water's broken intakes, the tiles' upkeep. The bricks written go
    /// to `changed`. `unbooked` (the taken journal's entries not booked
    /// yet) and the world's journal entries past its first `skip` are the
    /// writes since the last booking: a refresh here books them first
    /// ([`WaterCore::book_early`]).
    pub(super) fn complete(
        &mut self,
        world: &mut World,
        changed: &mut Vec<IVec3>,
        pool: Option<&rayon::ThreadPool>,
        unbooked: &[BrickChange],
        skip: usize,
    ) -> Ran {
        self.join();
        // The writes since the last booking that may change a solid are
        // noted before any rebuild here reads the tiles' kept solids.
        let entries = world.changes.entries();
        self.columns.note_writes(
            unbooked
                .iter()
                .chain(&entries[skip.min(entries.len())..])
                .filter(|e| !e.source.is_water())
                .map(|e| e.brick),
        );
        // The bricks written before the water's tick (the rules') are the
        // journal's: `thaw_changed` judges them (a rule turning ground
        // into ground thaws nothing). The bakes see the core's own.
        let own = changed.len();
        let step = match self.flight.take() {
            Some(Flight::Done(step)) => *step,
            Some(Flight::Running(_)) => unreachable!("joined above"),
            None => match self.step.take() {
                Some(step) => {
                    self.columns.run(&step, pool, &mut self.streams);
                    step
                }
                None => return Ran::default(),
            },
        };
        let cm = self.columns.ms;
        let mut t0 = Instant::now();
        self.columns.finish(&mut self.bodies, &mut self.ledger);
        if let Some(p) = self.fluids.of(self.liquid).map(|f| f.params) {
            self.columns
                .pour_deferred(world, self.liquid, &mut self.streams, &p);
        }
        self.land_into_bodies();
        self.streams.upkeep(step.steps);
        let next = step.first + step.steps as u64;
        self.canonical_feeds();
        let snapped = self.snap(world, changed, false);
        // Consume receipts once a look after a completed step judged them
        // (looks run every few ticks; the steps between keep theirs).
        // New arrivals during its hand-offs belong to the next one.
        self.feed_stepped |= step.steps > 0;
        if self.feed_stepped && self.columns.at_look() {
            self.feeding.clear();
            self.feed_stepped = false;
        }
        if snapped {
            self.book_early(world, unbooked, skip);
            self.settle_bodies(world, changed);
            self.take_placed(world, changed, next);
            self.take_spills(world, next);
        }
        self.bake_upkeep(&changed[own..], step.steps, next);
        self.find_broken(world);
        let snap = column::lap(&mut t0);
        self.columns.upkeep();
        Ran {
            solve: cm.solve,
            copy: cm.copy,
            snap,
            upkeep: self.columns.ms.upkeep,
        }
    }

    /// Book the writes since the last booking (`unbooked`, then the world's
    /// journal past `skip`) before the completion's refreshes read the
    /// world, when one is not the water's own (a refresh met a voxel a rule
    /// or the freeze-over had turned to ice and kept its fill as the
    /// body's, and the booking after it found the voxel no longer owned: a
    /// voxel of mass made). The tick, or the settle, then books only what
    /// came after (`early`).
    fn book_early(&mut self, world: &World, unbooked: &[BrickChange], skip: usize) {
        let entries = world.changes.entries();
        let skip = skip.min(entries.len());
        if self.early.is_some()
            || !unbooked
                .iter()
                .chain(&entries[skip..])
                .any(|e| !e.source.is_water())
        {
            return;
        }
        let mut list = std::mem::take(&mut self.early_list);
        list.clear();
        list.extend_from_slice(unbooked);
        list.extend_from_slice(&entries[skip..]);
        self.bodies
            .book(world, self.liquid, &list, &mut self.ledger);
        self.early = Some(entries.len());
        self.early_list = list;
    }

    /// While the step runs on the pool: the columns' and streams' fill
    /// when it left (readers between ticks; it conserves both until the
    /// next tick completes it).
    pub(super) fn away(&self) -> Option<(i64, i64)> {
        matches!(self.flight, Some(Flight::Running(_))).then_some(self.away)
    }

    /// Whether a prepared step waits to run or to be completed.
    pub(crate) fn step_pending(&self) -> bool {
        self.step.is_some() || self.flight.is_some()
    }
}
