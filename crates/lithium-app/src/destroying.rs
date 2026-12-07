//! Running destroy events in the app (`destruction.md`, "One destruction
//! event"): every event is computed on the work pool over the copy its job
//! took and applies through the undo history at the first frame its result
//! is there, so one click, or one hold of a tool that swings again
//! (`ToolPreset::swing_s`), is one undo step. A frame waits a moment for an
//! event it has just sent (a dig's plan is back well within that, so it
//! applies in the frame that issued it); it never waits for a large one.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use glam::IVec3;
use lithium_core::destruct::{
    DestroyCommand, DestroyJob, DestroyPlan, DestroyReport, DestroyScratch,
};
use lithium_core::hash::{hash_u32, mix64};
use lithium_core::work::{Lane, Priority};
use lithium_core::{CommandError, World};

use crate::net::Authority;

/// How long the frame that sends an event waits for its plan: longer
/// than a tool's dig takes on the pool, a small share of a frame.
const APPLY_WAIT: Duration = Duration::from_micros(500);

/// An event waiting for its result.
struct Pending {
    command: DestroyCommand,
    plan: Option<DestroyPlan>,
    /// Its job is on the pool.
    in_flight: bool,
    /// Where the preview pulses (the origin voxel).
    origin: IVec3,
    /// When it was issued (the preview pulse).
    issued: Instant,
    /// Milliseconds copying the region.
    copy_ms: f32,
}

/// The last applied event, for the overlay.
#[derive(Debug, Clone)]
pub(crate) struct LastEvent {
    /// What it did.
    pub report: DestroyReport,
    /// The frame's milliseconds of the apply (undo snapshot, writes,
    /// propagation).
    pub apply_ms: f32,
    /// The frame's milliseconds copying the region.
    pub copy_ms: f32,
}

/// The worker: a lane on the engine's work pool (`Priority::Physics`:
/// the front tier, so a plan is not kept waiting by terrain generation;
/// one plan at a time, one scratch kept warm); plans come back through a
/// channel, in the order sent.
struct Worker {
    lane: Lane<DestroyJob>,
    plans: Receiver<DestroyPlan>,
}

impl Worker {
    fn spawn() -> Self {
        let (plan_tx, plans) = channel();
        let lane = lithium_core::work::engine().lane(
            Priority::Physics,
            1,
            lithium_core::destruct::MAX_PENDING_BLASTS,
            DestroyScratch::default,
            move |scratch: &mut DestroyScratch, job: DestroyJob| {
                // The receiver is gone only when the destroyer was dropped.
                let _ = plan_tx.send(job.run(scratch));
            },
        );
        Self { lane, plans }
    }
}

/// Pending destroy events, in issue order.
#[derive(Default)]
pub(crate) struct Destroyer {
    queue: VecDeque<Pending>,
    worker: Option<Worker>,
    serial: u64,
    /// The last applied event.
    pub last: Option<LastEvent>,
}

impl std::fmt::Debug for Destroyer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Destroyer")
            .field("pending", &self.queue.len())
            .finish_non_exhaustive()
    }
}

impl Destroyer {
    /// Events waiting.
    pub(crate) fn pending(&self) -> usize {
        self.queue.len()
    }

    /// Origins of the waiting events and seconds since each was issued
    /// (for the pulsing preview).
    pub(crate) fn pending_origins(&self) -> impl Iterator<Item = (IVec3, f32)> + '_ {
        self.queue
            .iter()
            .map(|p| (p.origin, p.issued.elapsed().as_secs_f32()))
    }

    /// A fresh event seed (the authority's choice: a hash of the step
    /// and a counter, never wall clock).
    pub(crate) fn next_seed(&mut self, world: &World) -> u32 {
        self.serial += 1;
        hash_u32(mix64(world.clock.step ^ (self.serial << 40)) as u32)
    }

    /// Queue `command`; it applies at the first frame its result is ready.
    pub(crate) fn issue(&mut self, command: DestroyCommand) {
        self.queue.push_back(Pending {
            command,
            plan: None,
            in_flight: false,
            origin: command.origin,
            issued: Instant::now(),
            copy_ms: 0.0,
        });
    }

    /// The plans that are back, waiting up to `wait` for the first.
    fn collect(&mut self, wait: Duration) {
        let Some(w) = &self.worker else {
            return;
        };
        let mut next = w.plans.recv_timeout(wait).ok();
        while let Some(plan) = next {
            if let Some(p) = self
                .queue
                .iter_mut()
                .find(|p| p.in_flight && p.command == plan.command)
            {
                p.in_flight = false;
                p.plan = Some(plan);
            }
            next = w.plans.try_recv().ok();
        }
    }

    /// Once per frame with the world: send, collect and apply events, in
    /// issue order. Returns an error message for an event that was
    /// refused (it is dropped).
    pub(crate) fn update(&mut self, world: &mut World, history: &mut Authority) -> Option<String> {
        let mut message = None;
        self.collect(Duration::ZERO);
        while let Some(head) = self.queue.front_mut() {
            if head.plan.is_none() && !head.in_flight {
                let t = Instant::now();
                let job = match world.destroy_job(&head.command) {
                    Ok(j) => j,
                    Err(e) => {
                        message = Some(refusal(e));
                        self.queue.pop_front();
                        continue;
                    }
                };
                head.copy_ms = t.elapsed().as_secs_f32() * 1000.0;
                let w = self.worker.get_or_insert_with(Worker::spawn);
                if w.lane.submit(job).is_err() {
                    // The lane is full: sent at a later frame.
                    break;
                }
                head.in_flight = true;
                self.collect(APPLY_WAIT);
                continue;
            }
            let Some(plan) = head.plan.take() else {
                break;
            };
            let copy_ms = head.copy_ms;
            self.queue.pop_front();
            let t = Instant::now();
            // The history plans again in place if the world changed
            // under the copy.
            match history.destroy(world, plan) {
                Ok(report) => {
                    let apply_ms = t.elapsed().as_secs_f32() * 1000.0;
                    log::debug!(
                        "destroy: {} broken, {} damaged, {} interior bricks, copy {copy_ms:.2} ms, fill {:.2} ms, apply {apply_ms:.2} ms",
                        report.broken,
                        report.damaged,
                        report.interior_bricks,
                        report.compute_ms,
                    );
                    self.last = Some(LastEvent {
                        report,
                        apply_ms,
                        copy_ms,
                    });
                }
                Err(e) => message = Some(refusal(e)),
            }
        }
        message
    }

    /// Forget every waiting event (a load replaced the world).
    pub(crate) fn clear(&mut self) {
        self.queue.clear();
    }
}

fn refusal(e: CommandError) -> String {
    match e {
        CommandError::Unloaded => "break skipped: terrain not loaded there yet".into(),
        e => format!("break failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use glam::{DVec3, Vec3};
    use lithium_core::destruct::MAX_DEBRIS_OBJECTS;
    use lithium_core::testutil::mat::STONE;
    use lithium_core::testutil::tools::bore;
    use lithium_core::{LevelConfig, PackedChunk, WorldConfig};

    use super::*;

    /// A one-level world of stone below y = 0.
    fn ground() -> World {
        let config = WorldConfig::from_levels(vec![LevelConfig {
            dims: glam::UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]);
        let mut w = lithium_core::testutil::world(config);
        w.recenter_all(DVec3::ZERO, &mut Vec::new());
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
        w
    }

    /// Frames with the world until nothing is pending.
    fn drain(d: &mut Destroyer, w: &mut World, h: &mut Authority) {
        let started = Instant::now();
        while d.pending() > 0 {
            assert_eq!(d.update(w, h), None);
            assert!(started.elapsed() < Duration::from_secs(20), "never applied");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Every event takes the one path (the pool, then the history): events
    /// apply in the order issued, each an undo step, and an event whose
    /// region changed under its copy still breaks what the command breaks
    /// in the world as it is.
    #[test]
    fn events_apply_in_order_each_as_one_undo_step() {
        let mut w = ground();
        let mut h = Authority::default();
        let mut d = Destroyer::default();
        let tool = bore();
        let dig = |w: &mut World, d: &mut Destroyer, x: i32| {
            let origin = IVec3::new(x, -1, 0);
            let seed = d.next_seed(w);
            let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
            let cmd = tool
                .command(origin, Vec3::NEG_Y, tool.force, seed)
                .with_serial(serial);
            d.issue(cmd);
            origin
        };
        let a = dig(&mut w, &mut d, 0);
        let b = dig(&mut w, &mut d, 40);
        assert_eq!(d.pending(), 2);
        drain(&mut d, &mut w, &mut h);
        assert_eq!(w.get_voxel(0, a), 0);
        assert_eq!(w.get_voxel(0, b), 0);
        assert_eq!(h.local().undo_depth(), 2);
        // The second is the last applied, and the first to be undone.
        assert!(d.last.as_ref().is_some_and(|l| l.report.broken > 0));
        assert!(h.undo(&mut w).unwrap());
        assert_eq!(w.get_voxel(0, b), STONE);
        assert_eq!(w.get_voxel(0, a), 0);
        // The world changes after the event's copy was taken and before
        // its plan applies: the history plans it again.
        let c = dig(&mut w, &mut d, 80);
        w.set_voxel(0, c + IVec3::X, 0).unwrap();
        drain(&mut d, &mut w, &mut h);
        assert_eq!(w.get_voxel(0, c), 0);
        assert_eq!(h.local().undo_depth(), 2);
    }
}
