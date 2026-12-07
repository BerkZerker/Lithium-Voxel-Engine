//! The engine's work pool (ARCHITECTURE §3.1): one service every kind of
//! CPU work the engine does off the frame is submitted to, at a
//! [`Priority`].
//!
//! All off-frame CPU work shares this priority pool: the world's steps
//! (ticks, water, object physics), terrain streaming,
//! the presentation helpers (the flame list, the sound map's counts, GPU
//! buffer making) and background jobs (destroy plans, sample decoding)
//! all run here; only the main thread, the audio output callback and OS
//! or driver threads stay outside (ARCHITECTURE §3.1 lists them).
//!
//! **Classes and tiers.** Work is in one of six classes ([`Priority`]),
//! ordered by [`PoolConfig::classes`] (a provisional default, changed in
//! one place). The classes sit in two **tiers** of worker threads, each
//! a rayon pool sized for the machine: the *front* tier (the frame's
//! helpers and the world's steps) and the *back* tier (the water's step
//! between ticks, terrain, background), whose threads run below the
//! front's OS priority ([`PoolConfig::lower_back`]). Within a
//! tier, a free worker always starts the waiting unit of the highest
//! class first (first in first out within a class, so the streamer's
//! nearest-first order holds), and a worker that finished a unit of a
//! lower class while a higher one runs (beyond the class's floor), or
//! while a caller from outside the tier waits in an install, goes back
//! to the tier's rayon loop, so it helps the higher job's parallel loops
//! or takes the install before it takes more of its own. Between tiers the OS decides, by the tiers'
//! priorities. Why two tiers: a rayon thread waiting in a parallel loop
//! runs whatever its pool hands it, so a long background job in the same
//! pool could run inside the world's steps and hold them up; the world's
//! loops never see a back tier job.
//!
//! **Units.** A unit is a job that runs to the end once started (the
//! pool never preempts): a one-off job ([`WorkPool::spawn`], a [`Task`]
//! that can be waited on, taken when done, or run by its waiter if no
//! worker has started it), a request of a [`Lane`] (many small jobs that
//! share a handler and per-worker state, allocation free to submit), or
//! a blocking [`WorkPool::install`] for callers that wait anyway (tests,
//! tools, offscreen runs). Parallel loops inside a unit run on its tier
//! (rayon's `par_iter` on the current pool).
//!
//! **Determinism.** The pool decides only when a unit runs and on which
//! thread, never what it computes or the order its results are applied:
//! every system keeps its own merge in key order, so results are the same
//! at any thread count and any scheduling.

mod lane;
mod os;

pub(crate) use os::interactive_priority;
mod sched;
mod task;

#[cfg(test)]
mod tests;

use std::sync::{Arc, OnceLock};

pub use lane::Lane;
pub use task::{JobPanicked, Task};

use sched::TierShared;

/// What kind of work a unit is: decides which waiting unit a free worker
/// starts first (see the module docs; the order is
/// [`PoolConfig::classes`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Priority {
    /// Presentation the next frames take: the flame list, the sound map's
    /// chunk counts, GPU buffers made ahead. Short, and what the player
    /// sees and hears now.
    Frame,
    /// The parallel loops of a world step (object physics, `Session`)
    /// and the plans of destroy events, which the player waits for.
    Physics,
    /// The tick's rules (fire, lava, grass, heat) and the water's work
    /// inside the tick.
    Rules,
    /// The water core's step between ticks.
    Water,
    /// Terrain streaming: chunk generation, coarse levels, restores and
    /// derivations, nearest first.
    Terrain,
    /// Work that may wait: sample decoding, commits ahead of use; a
    /// game's jobs by default.
    Background,
}

/// Number of [`Priority`] classes.
pub const CLASSES: usize = 6;

impl Priority {
    /// Every class, in declaration order.
    pub const ALL: [Priority; CLASSES] = [
        Priority::Frame,
        Priority::Physics,
        Priority::Rules,
        Priority::Water,
        Priority::Terrain,
        Priority::Background,
    ];

    /// Index in [`Priority::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    /// The lowercase name (logs, settings).
    pub fn name(self) -> &'static str {
        match self {
            Priority::Frame => "frame",
            Priority::Physics => "physics",
            Priority::Rules => "rules",
            Priority::Water => "water",
            Priority::Terrain => "terrain",
            Priority::Background => "background",
        }
    }
}

/// Which set of worker threads a class runs on (module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    /// The frame's helpers and the world's steps: the OS priority of the
    /// thread that made the pool.
    Front,
    /// The water's step, terrain and background: below the front
    /// ([`PoolConfig::lower_back`]).
    Back,
}

/// How a [`WorkPool`] is built (a machine setting: results never depend
/// on it).
#[derive(Debug, Clone, PartialEq)]
pub struct PoolConfig {
    /// Worker threads of the front tier (0: available parallelism less
    /// two, at least one).
    pub front_threads: usize,
    /// Worker threads of the back tier (0: available parallelism less
    /// two, at least one).
    pub back_threads: usize,
    /// Whether the back tier's threads run below the front's OS priority
    /// (default true): Linux `SCHED_IDLE` (nice +10 where that is
    /// refused), macOS QoS utility, elsewhere the default. False keeps
    /// them at the front's: tests that wait on the back tier in wall
    /// time, which an idle tier does not promise on a busy machine.
    pub lower_back: bool,
    /// Every class with its tier, highest priority first (provisional
    /// default: frame, physics, rules on the front; water, terrain,
    /// background on the back). Each class appears once.
    pub classes: [(Priority, Tier); CLASSES],
    /// Per class ([`Priority::index`]): while fewer than this many of its
    /// units run, a waiting one starts before those of higher classes
    /// that already run one (a floor never delays a higher class's first
    /// unit), so a class that is always busy cannot starve it, and that
    /// many keep going while a higher class runs on the tier. Default:
    /// terrain and background keep one each (streaming through a long
    /// water step; a destroy plan during a long flight's streaming).
    pub floors: [u32; CLASSES],
}

impl Default for PoolConfig {
    fn default() -> Self {
        let mut floors = [0; CLASSES];
        floors[Priority::Terrain.index()] = 1;
        floors[Priority::Background.index()] = 1;
        Self {
            front_threads: 0,
            back_threads: 0,
            lower_back: true,
            classes: [
                (Priority::Frame, Tier::Front),
                (Priority::Physics, Tier::Front),
                (Priority::Rules, Tier::Front),
                (Priority::Water, Tier::Back),
                (Priority::Terrain, Tier::Back),
                (Priority::Background, Tier::Back),
            ],
            floors,
        }
    }
}

impl PoolConfig {
    /// The default classes with `threads` workers in each tier (tests and
    /// tools: `--sim-threads`).
    pub fn with_threads(threads: usize) -> Self {
        Self {
            front_threads: threads,
            back_threads: threads,
            ..Self::default()
        }
    }

    /// The thread count `n` resolves to on this machine.
    pub fn resolve(n: usize) -> usize {
        if n > 0 {
            return n;
        }
        std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .saturating_sub(2)
            .max(1)
    }

    /// The tier of `p`.
    pub fn tier(&self, p: Priority) -> Tier {
        self.classes
            .iter()
            .find(|(c, _)| *c == p)
            .map_or(Tier::Back, |(_, t)| *t)
    }

    /// The classes of `tier`, highest first.
    fn ranked(&self, tier: Tier) -> Vec<Priority> {
        self.classes
            .iter()
            .filter(|(_, t)| *t == tier)
            .map(|(c, _)| *c)
            .collect()
    }

    fn valid(&self) -> bool {
        Priority::ALL
            .iter()
            .all(|p| self.classes.iter().filter(|(c, _)| c == p).count() == 1)
    }
}

/// Why a pool could not be made.
#[derive(Debug, thiserror::Error)]
pub enum PoolError {
    /// A tier's threads could not start.
    #[error("work pool threads: {0}")]
    Threads(#[from] rayon::ThreadPoolBuildError),
    /// [`PoolConfig::classes`] does not name every class once.
    #[error("the work pool's classes must name every priority once")]
    Classes,
    /// [`configure`] was called after the engine pool was made.
    #[error("the engine's work pool is already running")]
    Started,
}

/// The engine's work pool (see the module docs). Cheap to share as an
/// `Arc`; dropping the last one lets its threads exit once their units
/// are done.
pub struct WorkPool {
    config: PoolConfig,
    front: Arc<TierShared>,
    back: Arc<TierShared>,
}

impl std::fmt::Debug for WorkPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkPool")
            .field("front_threads", &self.front.threads)
            .field("back_threads", &self.back.threads)
            .finish_non_exhaustive()
    }
}

impl WorkPool {
    /// A pool built as `config` says.
    pub fn new(config: PoolConfig) -> Result<Self, PoolError> {
        if !config.valid() {
            return Err(PoolError::Classes);
        }
        let front = TierShared::new(
            "lithium-work",
            PoolConfig::resolve(config.front_threads),
            false,
            config.ranked(Tier::Front),
            config.floors,
        )?;
        let back = TierShared::new(
            "lithium-back",
            PoolConfig::resolve(config.back_threads),
            config.lower_back,
            config.ranked(Tier::Back),
            config.floors,
        )?;
        log::info!(
            "work pool: {} front and {} back threads (back {})",
            front.threads,
            back.threads,
            if config.lower_back {
                "below the front"
            } else {
                "at the front's priority"
            }
        );
        Ok(Self {
            config,
            front,
            back,
        })
    }

    /// A pool of the default classes with `threads` workers per tier.
    pub fn with_threads(threads: usize) -> Result<Self, PoolError> {
        Self::new(PoolConfig::with_threads(threads))
    }

    /// How it was built.
    pub fn config(&self) -> &PoolConfig {
        &self.config
    }

    fn tier(&self, p: Priority) -> &Arc<TierShared> {
        match self.config.tier(p) {
            Tier::Front => &self.front,
            Tier::Back => &self.back,
        }
    }

    /// Worker threads of the tier `p` runs on.
    pub fn threads(&self, p: Priority) -> usize {
        self.tier(p).threads
    }

    /// The rayon pool of the tier `p` runs on, for a unit's parallel
    /// loops started outside the pool's threads (inside a unit, rayon's
    /// `par_iter` already runs on its tier).
    pub fn rayon(&self, p: Priority) -> Arc<rayon::ThreadPool> {
        Arc::clone(self.tier(p).pool())
    }

    /// Run `f` on `p`'s tier and wait for it: inline when called from
    /// that tier's threads, else as a job the caller blocks on (tests,
    /// tools, offscreen runs, a job of the other tier; never from the
    /// frame in play), which the tier takes before it starts more queued
    /// units. While it runs it counts as a running unit of `p`.
    pub fn install<R: Send>(&self, p: Priority, f: impl FnOnce() -> R + Send) -> R {
        let tier = self.tier(p);
        let _running = tier.mark(p);
        // A caller from outside the tier is served before more queued
        // units start (a tick waiting on the water's step, a loader).
        if tier.on_tier() {
            return f();
        }
        let _waiting = tier.waiting_install();
        tier.pool().install(f)
    }

    /// Queue `f` as a unit of `p`; the returned [`Task`] takes its result.
    /// One allocation per call (the job and its result's cell).
    pub fn spawn<R: Send + 'static>(
        &self,
        p: Priority,
        f: impl FnOnce() -> R + Send + 'static,
    ) -> Task<R> {
        let (task, unit) = task::make(p, f);
        sched::submit_task(self.tier(p), p, unit);
        task
    }

    /// A lane of `p`: requests of type `J` handled by `handler` with a
    /// per-worker state made by `state` (kept between requests), at most
    /// `runners` at once (0: the tier's threads), at most `capacity`
    /// waiting. Submitting allocates nothing once its queue has grown.
    pub fn lane<S, J>(
        &self,
        p: Priority,
        runners: usize,
        capacity: usize,
        state: impl Fn() -> S + Send + Sync + 'static,
        handler: impl Fn(&mut S, J) + Send + Sync + 'static,
    ) -> Lane<J>
    where
        S: Send + 'static,
        J: Send + 'static,
    {
        let tier = self.tier(p);
        Lane::new(
            Arc::clone(tier),
            p,
            tier.runners(runners),
            capacity,
            state,
            handler,
        )
    }

    /// Units of `p` waiting to start (tests, the overlay).
    pub fn waiting(&self, p: Priority) -> usize {
        self.tier(p).waiting(p)
    }

    /// Units of `p` running now (tests, the overlay).
    pub fn running(&self, p: Priority) -> u32 {
        self.tier(p).running(p)
    }

    /// Whether no unit of any class runs or waits on `p`'s tier, so a
    /// parallel loop started there from outside ([`WorkPool::rayon`])
    /// gets its workers at once. The frame asks before it starts one and
    /// runs the loop itself when the tier is busy: behind a flame list, a
    /// chunk count or a flight it waited up to 13 ms.
    pub fn idle(&self, p: Priority) -> bool {
        let tier = self.config.tier(p);
        let shared = self.tier(p);
        Priority::ALL
            .iter()
            .filter(|&&c| self.config.tier(c) == tier)
            .all(|&c| shared.running(c) == 0 && shared.waiting(c) == 0)
    }

    /// Whether both tiers are idle ([`WorkPool::idle`]). The frame asks
    /// before a parallel loop of its own: while it waits for the loop its
    /// core goes to the busy back tier, and in a windowed fire's first
    /// seconds (streaming) it then waited 3-15 ms for a core again.
    pub fn idle_everywhere(&self) -> bool {
        self.idle(Priority::Frame) && self.idle(Priority::Background)
    }
}

static ENGINE: OnceLock<Arc<WorkPool>> = OnceLock::new();

/// Build the engine's pool with `config` (the app does at startup, from
/// the machine settings); fails once it exists.
pub fn configure(config: PoolConfig) -> Result<(), PoolError> {
    let pool = Arc::new(WorkPool::new(config)?);
    ENGINE.set(pool).map_err(|_| PoolError::Started)
}

/// The engine's pool: the one [`configure`] made, or one of the default
/// config made on first use.
pub fn engine() -> &'static Arc<WorkPool> {
    ENGINE.get_or_init(|| {
        Arc::new(
            WorkPool::new(PoolConfig::default())
                .or_else(|e| {
                    log::warn!("work pool: {e}; one thread per tier");
                    WorkPool::with_threads(1)
                })
                .expect("the engine's work pool starts at least one thread per tier"),
        )
    })
}
