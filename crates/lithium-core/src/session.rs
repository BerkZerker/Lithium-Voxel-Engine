//! The step loop of one machine's run of a world.
//!
//! A [`Session`] owns what advances a world through time: the
//! [`StepPacer`] that turns frame time into whole steps, and the object
//! physics. [`Session::step`] is the one place a step happens:
//!
//! 1. the loaded level 0 set this step acts on is noted, or a replay's
//!    recorded one applied ([`World::residency_step`]); a replaying
//!    session applies the logged commands due at this step (an
//!    authority's were applied as they were issued); with
//!    [`Session::hash_steps`] the [`World::state_hash`] is taken here, at
//!    the same point in both modes, so a recording and its replay can be
//!    compared step by step;
//! 2. the players ([`EntityStep`], if any) move, then physics moves the
//!    objects;
//! 3. the [`crate::clock::WorldClock`] advances;
//! 4. an authority turns what physics proposes (stamp a rested object,
//!    delete a fallen one) into commands ([`CommandKind::Stamp`],
//!    [`CommandKind::Despawn`]) applied at the new step. A replaying
//!    session skips this: those commands are in the log.
//!
//! Commands the player issues between frames apply at the current step
//! (`World::issue`), so a log replayed step by step meets every command
//! at the same point of the loop as the original run did.
//!
//! The tick simulation (`lithium-sim`) hooks in as a [`TickSystem`]: at
//! every step that starts one of its ticks it runs between the commands
//! and physics, in the authority and in a replay alike. Time-driven
//! updates ([`Session::update`]) run the steps real time has reached,
//! at most the pacer's cap at once; steps that could not run stay in the
//! pacer's backlog (simulated time is never dropped; past the backlog
//! cap the world runs slower than real time).
//!
//! A step always runs in place, on the thread that holds the world: the
//! players read the world at their step, and a slow tick, water step or
//! physics step slows the whole world, players included. In a window that
//! thread is the simulation's, not the frame's (`slot.rs`).

mod host;
mod slot;

use std::any::Any;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DVec3, Vec3};

pub use host::{Beat, Host, HostStats};
pub use slot::{SessionSlot, Slot, WorldSlot};

use crate::clock::{StepPacer, steps_from_seconds};
use crate::command::{Command, CommandError, CommandKind, FixedPose};
use crate::object::physics::{ObjectPhysics, PhysicsReport, PhysicsSettings, Proposal};
use crate::work::{Priority, WorkPool};
use crate::world::World;

/// Per-tick world work driven by the session's steps: the tick
/// simulation (`lithium_sim::Simulation`). Core knows only this trait, so
/// the dependency points from the simulation to core.
pub trait TickSystem: Any + Send {
    /// Whether a tick starts at clock step `step`.
    fn due(&self, step: u64) -> bool;
    /// Run the tick that starts at the world's current step; returns the
    /// milliseconds it took.
    fn tick(&mut self, world: &mut World) -> f32;
    /// Per-step work between ticks, run at every step right after the
    /// step's tick (if one started there) and before physics (no engine
    /// system uses it since the particle water went; a game's may). It
    /// must only depend on what the last tick prepared and on the world
    /// at this step, so a run and its replay agree. Returns milliseconds.
    fn step(&mut self, _world: &mut World) -> f32 {
        0.0
    }
}

/// Per-step work of the players (`lithium_entity::EntitySystem`): each
/// player's controller. Core knows only this trait, so the entity crate
/// depends on core and not the other way. It runs at every step after the
/// tick system and before physics, in the authority and in a replay
/// alike, so physics sees the pushes and weight the players put on
/// objects in that step.
pub trait EntityStep: Any + Send {
    /// The entities' work at one step: they read `world`, put what they
    /// push on objects in `pushes` and return the digest of their state
    /// ([`World::entity_hash`]).
    fn step(&mut self, world: &World, pushes: &mut Vec<Push>) -> u64;
}

/// What a player does to an object in a step, applied by the session at
/// that step before physics ([`World::apply_push`]); objects are named
/// by serial.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Push {
    /// An impulse: a push, the player's weight.
    Impulse {
        /// The object.
        serial: u64,
        /// N s, world axes.
        impulse: Vec3,
        /// Where, world metres.
        point: DVec3,
    },
    /// Carry it: drive it toward `target` this step
    /// ([`crate::object::carry`]).
    Hold {
        /// The object.
        serial: u64,
        /// Where its centre of mass is held, world metres.
        target: DVec3,
    },
    /// Let go of it with `velocity` (m/s; zero drops it at rest).
    Release {
        /// The object.
        serial: u64,
        /// Its velocity from now on, m/s.
        velocity: Vec3,
    },
}

impl std::fmt::Debug for dyn EntityStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EntityStep")
    }
}

/// A recorded log being played back.
#[derive(Debug, Clone, Default)]
struct Replay {
    entries: Vec<(u64, Command)>,
    next: usize,
}

/// Advances a world step by step, as the authority or as a replay.
#[derive(Debug, Default)]
pub struct Session {
    /// Object physics.
    pub physics: ObjectPhysics,
    /// Frame time to steps.
    pub pacer: StepPacer,
    /// Replayed commands that failed (a diverged replay); 0 normally.
    pub replay_errors: u32,
    /// Of [`Session::replay_errors`], the commands refused because their
    /// terrain was not loaded here (logged at debug level only).
    pub replay_unloaded: u32,
    /// Take [`World::state_hash`] at the start of every step (after the
    /// commands due) and append `(step, hash)` to `step_hashes`
    /// (`--sim-checksum`; costs a pass over the edited chunks per step).
    pub hash_steps: bool,
    /// Hashes taken while `hash_steps` is set; the caller drains them.
    pub step_hashes: Vec<(u64, u64)>,
    /// The tick simulation, if any (`--no-sim` runs without one).
    pub ticks: Option<Box<dyn TickSystem>>,
    /// The players, if any ([`EntityStep`]).
    pub entities: Option<Box<dyn EntityStep>>,
    /// Ticks run by the last [`Session::update`] and their milliseconds
    /// (including the tick system's per-step work).
    pub last_frame_ticks: (u32, f32),
    /// The first step this session may not start (networking.md §6: a
    /// client waits for the server's frontier, either side stops at a
    /// checkpoint). Time-driven steps ([`Session::update`]) stop before
    /// it and keep their time in the pacer; `None` (single player) never
    /// stops.
    pub step_limit: Option<u64>,
    /// Set by [`Session::reset_pacing`], cleared by the simulation thread
    /// ([`Host`]): its next update starts from now, so the time of a
    /// pause or a load is not stepped.
    pub fresh_clock: bool,
    /// Milliseconds of per-step work ([`TickSystem::step`]) outside tick
    /// steps since the last update.
    step_ms: f32,
    replay: Option<Replay>,
    proposals: Vec<Proposal>,
    /// The work pool (the engine's unless [`Session::set_work`]).
    work: Option<Arc<WorkPool>>,
    pushes: Vec<Push>,
}

impl std::fmt::Debug for dyn TickSystem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TickSystem")
    }
}

impl Session {
    /// An authority session with physics `settings` and the default pacer.
    pub fn new(settings: PhysicsSettings) -> Self {
        Self {
            physics: ObjectPhysics::new(settings),
            ..Default::default()
        }
    }

    /// A session that replays `entries` (a [`crate::CommandLog`]'s, in
    /// order) instead of acting as the authority: each command applies
    /// at its recorded step, and physics proposals are ignored (their
    /// commands are in the log).
    pub fn replay(settings: PhysicsSettings, entries: Vec<(u64, Command)>) -> Self {
        Self {
            replay: Some(Replay { entries, next: 0 }),
            ..Self::new(settings)
        }
    }

    /// A replaying session (a client of a server, a `--replay`): it
    /// applies logged commands and issues no physics proposals.
    pub fn is_replay(&self) -> bool {
        self.replay.is_some()
    }

    /// Append `entries` to a replaying session's log (a client receiving
    /// the server's commands, networking.md §6). Their steps must not
    /// come before what was already appended or the world's step. No-op
    /// for an authority.
    pub fn push_replay(&mut self, entries: impl IntoIterator<Item = (u64, Command)>) {
        if let Some(r) = self.replay.as_mut() {
            r.entries.extend(entries);
        }
    }

    /// Commands appended to a replaying session and not applied yet.
    pub fn replay_pending(&self) -> usize {
        self.replay.as_ref().map_or(0, |r| r.entries.len() - r.next)
    }

    /// Whether [`Session::step_limit`] lets step `step` start.
    pub fn may_start(&self, step: u64) -> bool {
        self.step_limit.is_none_or(|l| step < l)
    }

    /// The work pool this session's world runs on: the engine's unless
    /// [`Session::set_work`] chose another.
    pub fn work(&self) -> &Arc<WorkPool> {
        self.work.as_ref().unwrap_or_else(|| crate::work::engine())
    }

    /// Run on `work` instead of the engine's pool (tests at a set thread
    /// count; results never depend on it).
    pub fn set_work(&mut self, work: Arc<WorkPool>) {
        self.work = Some(work);
    }

    /// `dt` of real time passed: run as many steps as the pacer allows
    /// (see the module docs).
    pub fn update(&mut self, world: &mut World, dt: Duration) -> PhysicsReport {
        self.update_while(world, dt, || true)
    }

    /// [`Session::update`] that stops before a step when `go_on` says no
    /// (asked before every step but the first; the steps not run stay in
    /// the pacer): the simulation thread hands the world to a frame that
    /// waits for it between steps, not after a whole run.
    pub fn update_while(
        &mut self,
        world: &mut World,
        dt: Duration,
        mut go_on: impl FnMut() -> bool,
    ) -> PhysicsReport {
        let steps = self.pacer.steps_for(dt);
        let start = Instant::now();
        let mut report = PhysicsReport::default();
        let (mut ticks, mut tick_ms) = (0u32, 0.0f32);
        for i in 0..steps {
            // Waiting for the frontier or at a checkpoint, or asked to
            // stop here.
            if !self.may_start(world.clock.step) || (i > 0 && !go_on()) {
                self.pacer.give_back(steps - i);
                break;
            }
            if let Some(ms) = self.step(world, &mut report) {
                ticks += 1;
                tick_ms += ms;
            }
            tick_ms += std::mem::take(&mut self.step_ms);
        }
        self.last_frame_ticks = (ticks, tick_ms);
        report.awake = world.objects.iter().filter(|(_, o)| !o.sleeping).count() as u32;
        report.ms = start.elapsed().as_secs_f32() * 1000.0;
        report
    }

    /// Forget the pacer's backlog (after a pause, a load or a new world).
    pub fn reset_pacing(&mut self) {
        self.pacer.reset();
        self.fresh_clock = true;
    }

    /// The tick system as its concrete type (`lithium_sim::Simulation`).
    pub fn ticks_as<T: TickSystem>(&self) -> Option<&T> {
        let t: &dyn Any = self.ticks.as_deref()?;
        t.downcast_ref()
    }

    /// [`Session::ticks_as`], mutable.
    pub fn ticks_as_mut<T: TickSystem>(&mut self) -> Option<&mut T> {
        let t: &mut dyn Any = self.ticks.as_deref_mut()?;
        t.downcast_mut()
    }

    /// The entity system as its concrete type
    /// (`lithium_entity::EntitySystem`).
    pub fn entities_as<T: EntityStep>(&self) -> Option<&T> {
        let t: &dyn Any = self.entities.as_deref()?;
        t.downcast_ref()
    }

    /// [`Session::entities_as`], mutable.
    pub fn entities_as_mut<T: EntityStep>(&mut self) -> Option<&mut T> {
        let t: &mut dyn Any = self.entities.as_deref_mut()?;
        t.downcast_mut()
    }

    /// Run `steps` steps now (offscreen demos, tests).
    pub fn advance(&mut self, world: &mut World, steps: u32) -> PhysicsReport {
        let start = Instant::now();
        let mut report = PhysicsReport::default();
        for _ in 0..steps {
            self.step(world, &mut report);
        }
        report.awake = world.objects.iter().filter(|(_, o)| !o.sleeping).count() as u32;
        report.ms = start.elapsed().as_secs_f32() * 1000.0;
        report
    }

    /// Run `seconds` of simulation at the fixed step.
    pub fn simulate(&mut self, world: &mut World, seconds: f32) -> PhysicsReport {
        self.advance(world, steps_from_seconds(seconds))
    }

    /// One step (see the module docs for the order). Returns the
    /// milliseconds of the simulation tick it ran, if one started here.
    pub fn step(&mut self, world: &mut World, report: &mut PhysicsReport) -> Option<f32> {
        let due = self.step_head(world);
        let tick_ms = match &mut self.ticks {
            Some(t) if due => Some(t.tick(world)),
            _ => None,
        };
        self.step_tail(world, report, tick_ms)
    }

    /// The start of a step, before its tick: the commands due and the
    /// step hash. Returns whether a tick starts at this step.
    fn step_head(&mut self, world: &mut World) -> bool {
        if !world.registration_closed() {
            world.close_registration();
        }
        // The loaded set this step acts on: recorded, or the replayed
        // track's.
        world.residency_step();
        self.apply_due(world);
        let step = world.clock.step;
        if self.hash_steps {
            self.step_hashes.push((step, world.state_hash()));
        }
        self.ticks.as_ref().is_some_and(|t| t.due(step))
    }

    /// The rest of a step after its tick (which took `tick_ms`, if one
    /// ran): the per-step work, the players, physics, the clock and the
    /// proposals. Returns the tick's milliseconds with the per-step work.
    fn step_tail(
        &mut self,
        world: &mut World,
        report: &mut PhysicsReport,
        mut tick_ms: Option<f32>,
    ) -> Option<f32> {
        if let Some(t) = &mut self.ticks {
            let ms = t.step(world);
            if let Some(m) = tick_ms.as_mut() {
                *m += ms;
            } else if ms > 0.0 {
                self.step_ms += ms;
            }
        }
        // The sea at this step, for the swimmers and the floats.
        world.prepare_waves();
        self.step_entities(world);
        let objects = Instant::now();
        if world.objects.is_empty() || rayon::current_thread_index().is_some() {
            // Nothing to spread, or on a pool already (the work pool's
            // front tier; a test's pool of a set size).
            self.physics.step(world);
        } else {
            // Its parallel loops on the work pool; the caller waits.
            let work = Arc::clone(self.work());
            let physics = &mut self.physics;
            work.install(Priority::Physics, || physics.step(world));
        }
        report.objects_ms += objects.elapsed().as_secs_f32() * 1000.0;
        world.clock.advance();
        report.steps += 1;
        if self.replay.is_some() {
            return tick_ms;
        }
        self.physics.proposals(world, &mut self.proposals);
        let mut stamps_left = self.physics.settings.stamps_per_step;
        for &p in &self.proposals {
            // 0: a despawn, 1: a stamp, 2: a shed.
            let (kind, what) = match p {
                Proposal::Despawn(id) => {
                    let Some(o) = world.objects.get(id) else {
                        continue;
                    };
                    (CommandKind::Despawn { serial: o.serial }, 0)
                }
                Proposal::Shed(id) => {
                    let Some(o) = world.objects.get(id) else {
                        continue;
                    };
                    (CommandKind::Shed { serial: o.serial }, 2)
                }
                Proposal::Stamp(id) => {
                    let Some(o) = world.objects.get(id) else {
                        continue;
                    };
                    if stamps_left == 0 {
                        continue;
                    }
                    let pose = FixedPose::new(o.state.position, o.state.rotation);
                    (
                        CommandKind::Stamp {
                            serial: o.serial,
                            pose,
                        },
                        1,
                    )
                }
            };
            match world.issue(kind) {
                Ok(_) if what == 1 => {
                    report.stamped += 1;
                    stamps_left -= 1;
                }
                Ok(_) if what == 2 => report.shed += 1,
                Ok(_) => report.removed += 1,
                // Over ground that is not loaded: stays, proposed again.
                Err(CommandError::Unloaded) => {}
                Err(e) => log::warn!("object proposal {p:?}: {e}"),
            }
        }
        tick_ms
    }

    /// The players' step at the world's current step: its pushes applied,
    /// its digest in the world.
    fn step_entities(&mut self, world: &mut World) {
        let Some(e) = &mut self.entities else {
            return;
        };
        self.pushes.clear();
        let hash = e.step(world, &mut self.pushes);
        // The carried objects of this step (presentation) come from its
        // holds.
        world.carried.clear();
        let gravity = self.physics.settings.gravity;
        for p in &self.pushes {
            world.apply_push(p, gravity);
        }
        world.entity_hash = hash;
    }

    /// Replaying: apply the logged commands due at the world's current
    /// step (call once more after the last step to flush commands issued
    /// after it). No-op for an authority.
    pub fn apply_due(&mut self, world: &mut World) {
        let Some(r) = self.replay.as_mut() else {
            return;
        };
        while let Some((tick, cmd)) = r.entries.get(r.next) {
            if *tick > world.clock.step {
                break;
            }
            match world.apply_command(cmd, *tick) {
                Ok(_) => {}
                // A client of a server holds only its own window: a
                // command on terrain it has not loaded is expected there
                // and repaired by the chunk checks (networking.md §11).
                Err(CommandError::Unloaded) => {
                    log::debug!("replay: command {} at step {tick}: unloaded", r.next);
                    self.replay_errors += 1;
                    self.replay_unloaded += 1;
                }
                Err(e) => {
                    log::warn!("replay: command {} at step {tick}: {e}", r.next);
                    self.replay_errors += 1;
                }
            }
            r.next += 1;
        }
    }
}

#[cfg(test)]
mod tests;
