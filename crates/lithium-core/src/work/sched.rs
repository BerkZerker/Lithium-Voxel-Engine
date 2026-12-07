//! One tier's scheduler: the waiting units per class and the tokens that
//! run them on the tier's rayon pool (see the parent module).
//!
//! A *token* is a rayon job that starts the best waiting unit, runs it,
//! and starts the next, until none waits; at most one token per worker
//! thread is out at a time. Picking: first a class below its floor whose
//! every higher class with waiting units already runs one (so a floor
//! never delays a higher class's first unit), else the highest class
//! with a unit that can start; first in first out within a class. After
//! a unit, a token whose class has a higher class running (and is not
//! under its floor), or while a caller outside the tier waits in an
//! install, ends and hands its worker back to rayon, so the worker helps
//! the higher unit's parallel loops or takes the install; the work it
//! leaves waits for a kick when they end (`TierShared::kick`, from the
//! guards and after every unit), since a token spawned from a worker goes
//! to that worker's own deque and would run before them.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use super::{CLASSES, PoolError, Priority};

static NEXT_TIER: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// The tier whose rayon pool runs this thread ([`TierShared::id`];
    /// 0: none).
    static TIER: Cell<u64> = const { Cell::new(0) };
}

/// A one-off job waiting to start ([`super::Task`]'s cell).
pub(super) trait TaskUnit: Send + Sync {
    /// Run the job if no one has (a waiter may have taken it).
    fn run(&self);
    /// Whether it still waits to start.
    fn queued(&self) -> bool;
}

/// A lane's side the scheduler sees ([`super::Lane`]).
pub(super) trait LaneUnit: Send + Sync {
    /// Requests waiting.
    fn len(&self) -> usize;
    /// Whether another runner may start (fewer than its limit run).
    fn can_start(&self) -> bool;
    /// Count a runner as started (under the scheduler's lock).
    fn reserve(&self);
    /// Run one waiting request (if another runner took the last, none)
    /// and count the runner as done.
    fn run_one(&self);
    /// Whether the scheduler lists it (changed under its lock only).
    fn listed(&self) -> &std::sync::atomic::AtomicBool;
}

enum Entry {
    Task(Arc<dyn TaskUnit>),
    Lane(Arc<dyn LaneUnit>),
}

/// What a token picked.
enum Picked {
    Task(Arc<dyn TaskUnit>),
    Lane(Arc<dyn LaneUnit>),
}

impl Picked {
    fn run(self) {
        match self {
            Picked::Task(t) => t.run(),
            Picked::Lane(l) => l.run_one(),
        }
    }
}

struct Queues {
    /// Per class ([`Priority::index`]), oldest first.
    entries: [VecDeque<Entry>; CLASSES],
    /// Tokens out (spawned and not finished).
    tokens: usize,
}

/// One tier: its threads and its waiting units.
pub(super) struct TierShared {
    /// Itself, for the tokens a guard's drop starts.
    me: Weak<TierShared>,
    /// Tells the tier's threads apart from others' ([`TIER`]).
    id: u64,
    rayon: Arc<rayon::ThreadPool>,
    pub(super) threads: usize,
    /// The tier's classes, highest first.
    ranked: Vec<Priority>,
    floors: [u32; CLASSES],
    /// Per class: units running and marks held.
    running: [AtomicU32; CLASSES],
    /// Callers outside the tier blocked in `WorkPool::install`: served
    /// before a token starts another unit.
    installs: AtomicU32,
    queues: Mutex<Queues>,
}

/// A unit of a class counted as running while it lives.
pub(super) struct Running<'a> {
    tier: &'a TierShared,
    p: Priority,
}

/// A caller outside the tier blocked in an install, while it lives.
pub(super) struct Install<'a> {
    tier: &'a TierShared,
}

impl Drop for Install<'_> {
    fn drop(&mut self) {
        self.tier.installs.fetch_sub(1, Ordering::Release);
        self.tier.kick();
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.tier.running[self.p.index()].fetch_sub(1, Ordering::Release);
        self.tier.kick();
    }
}

impl TierShared {
    pub(super) fn new(
        name: &'static str,
        threads: usize,
        lowered: bool,
        ranked: Vec<Priority>,
        floors: [u32; CLASSES],
    ) -> Result<Arc<Self>, PoolError> {
        let id = NEXT_TIER.fetch_add(1, Ordering::Relaxed);
        let rayon = build_pool(id, name, threads, lowered)?;
        Ok(Arc::new_cyclic(|me| Self {
            me: me.clone(),
            id,
            rayon: Arc::new(rayon),
            threads,
            ranked,
            floors,
            running: Default::default(),
            installs: AtomicU32::new(0),
            queues: Mutex::new(Queues {
                entries: Default::default(),
                tokens: 0,
            }),
        }))
    }

    /// A lane's runner limit for `runners` asked (0: every thread).
    pub(super) fn runners(&self, runners: usize) -> usize {
        if runners == 0 {
            self.threads
        } else {
            runners.min(self.threads.max(1)).max(1)
        }
    }

    /// The tier's rayon pool.
    pub(super) fn pool(&self) -> &Arc<rayon::ThreadPool> {
        &self.rayon
    }

    /// Whether the calling thread is one of the tier's.
    pub(super) fn on_tier(&self) -> bool {
        TIER.with(Cell::get) == self.id
    }

    /// Start tokens for waiting units while the tier has free ones
    /// (after a unit, an install or a mark ends: tokens that stood aside
    /// for it left the work queued).
    pub(super) fn kick(&self) {
        let Some(me) = self.me.upgrade() else {
            return;
        };
        loop {
            let spawn = {
                let mut q = self.lock();
                let waiting = self.ranked.iter().any(|&c| Self::startable(&mut q, c));
                waiting && self.want_token(&mut q)
            };
            if !spawn {
                return;
            }
            spawn_token(&me);
        }
    }

    /// After a unit of `p`: whether its token stands aside (ends, the
    /// work left queued for [`TierShared::kick`]) so its worker serves a
    /// caller blocked in an install, or helps a higher class's running
    /// unit with its parallel loops, unless `p` is under its floor on a
    /// tier of more than one thread.
    fn stand_aside(&self, p: Priority) -> bool {
        let pressed = self.installs.load(Ordering::Acquire) > 0 || self.higher_running(p);
        // A floor keeps units going beside the higher work; a one-thread
        // tier has no beside.
        let floored = self.threads > 1 && self.running(p) < self.floors[p.index()];
        pressed && !floored
    }

    fn lock(&self) -> MutexGuard<'_, Queues> {
        // A panic never happens under this lock (units run outside it).
        self.queues.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Count a unit of `p` as running until the guard drops.
    pub(super) fn mark(&self, p: Priority) -> Running<'_> {
        self.running[p.index()].fetch_add(1, Ordering::AcqRel);
        Running { tier: self, p }
    }

    /// Count a caller outside the tier as blocked in an install until
    /// the guard drops.
    pub(super) fn waiting_install(&self) -> Install<'_> {
        self.installs.fetch_add(1, Ordering::AcqRel);
        Install { tier: self }
    }

    pub(super) fn running(&self, p: Priority) -> u32 {
        self.running[p.index()].load(Ordering::Acquire)
    }

    pub(super) fn waiting(&self, p: Priority) -> usize {
        let q = self.lock();
        q.entries[p.index()]
            .iter()
            .map(|e| match e {
                Entry::Task(t) => t.queued() as usize,
                Entry::Lane(l) => l.len(),
            })
            .sum()
    }

    /// Whether a class ranked above `p` in this tier runs a unit.
    fn higher_running(&self, p: Priority) -> bool {
        self.ranked
            .iter()
            .take_while(|&&c| c != p)
            .any(|&c| self.running(c) > 0)
    }

    /// Whether class `c` has a unit that can start (drops spent entries).
    fn startable(q: &mut Queues, c: Priority) -> bool {
        let list = &mut q.entries[c.index()];
        let mut i = 0;
        while i < list.len() {
            match &list[i] {
                Entry::Task(t) if t.queued() => return true,
                Entry::Task(_) => {
                    list.remove(i);
                }
                Entry::Lane(l) if l.len() == 0 => {
                    l.listed().store(false, Ordering::Release);
                    list.remove(i);
                }
                Entry::Lane(l) if l.can_start() => return true,
                Entry::Lane(_) => i += 1,
            }
        }
        false
    }

    /// Take the first unit of class `c` that can start
    /// ([`TierShared::startable`] said there is one).
    fn take(q: &mut Queues, c: Priority) -> Option<Picked> {
        let list = &mut q.entries[c.index()];
        let i = list.iter().position(|e| match e {
            Entry::Task(t) => t.queued(),
            Entry::Lane(l) => l.len() > 0 && l.can_start(),
        })?;
        match &list[i] {
            Entry::Task(_) => match list.remove(i) {
                Some(Entry::Task(t)) => Some(Picked::Task(t)),
                _ => None,
            },
            Entry::Lane(l) => {
                l.reserve();
                Some(Picked::Lane(Arc::clone(l)))
            }
        }
    }

    /// The unit a free worker starts now (module docs), counted as
    /// running; `None` (and the token gone) when none can start.
    fn pick(&self, q: &mut Queues) -> Option<(Priority, Picked)> {
        let mut waiting = [false; CLASSES];
        for &c in &self.ranked {
            waiting[c.index()] = Self::startable(q, c);
        }
        let floored = self.ranked.iter().enumerate().find(|&(i, &c)| {
            waiting[c.index()]
                && self.running(c) < self.floors[c.index()]
                && self.ranked[..i]
                    .iter()
                    .all(|&h| !waiting[h.index()] || self.running(h) > 0)
        });
        let best = floored
            .map(|(_, &c)| c)
            .or_else(|| self.ranked.iter().copied().find(|c| waiting[c.index()]));
        if let Some(c) = best
            && let Some(unit) = Self::take(q, c)
        {
            self.running[c.index()].fetch_add(1, Ordering::AcqRel);
            return Some((c, unit));
        }
        q.tokens -= 1;
        None
    }

    /// With `q` locked: count a token out if the tier has a free one.
    fn want_token(&self, q: &mut Queues) -> bool {
        if q.tokens < self.threads {
            q.tokens += 1;
            true
        } else {
            false
        }
    }
}

/// A rayon pool of `threads` threads for tier `id`, each below the
/// calling thread's OS priority when `lowered`.
fn build_pool(
    id: u64,
    name: &'static str,
    threads: usize,
    lowered: bool,
) -> Result<rayon::ThreadPool, rayon::ThreadPoolBuildError> {
    // One warning a tier, not one a thread, if the OS refuses.
    let warned = AtomicBool::new(false);
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(move |i| format!("{name}-{i}"))
        .start_handler(move |_| {
            TIER.with(|t| t.set(id));
            if lowered {
                super::os::lower_priority(&warned);
            }
        })
        .build()
}

fn spawn_token(tier: &Arc<TierShared>) {
    let t = Arc::clone(tier);
    tier.pool().spawn(move || token(t));
}

/// A token's life (module docs).
fn token(tier: Arc<TierShared>) {
    loop {
        let picked = {
            let mut q = tier.lock();
            tier.pick(&mut q)
        };
        let Some((p, unit)) = picked else {
            return;
        };
        unit.run();
        tier.running[p.index()].fetch_sub(1, Ordering::AcqRel);
        // Free workers take the units waiting (a unit of a higher class
        // that ended may have left lower work standing).
        tier.kick();
        if tier.stand_aside(p) {
            // Hand the worker back to rayon: it steals the higher unit's
            // parallel work or takes the install; the work waits for a
            // kick when they end (a token spawned here would run first).
            tier.lock().tokens -= 1;
            return;
        }
    }
}

/// Queue a one-off unit of `p`.
pub(super) fn submit_task(tier: &Arc<TierShared>, p: Priority, unit: Arc<dyn TaskUnit>) {
    let spawn = {
        let mut q = tier.lock();
        q.entries[p.index()].push_back(Entry::Task(unit));
        tier.want_token(&mut q)
    };
    if spawn {
        spawn_token(tier);
    }
}

/// A lane of `p` has a new request: list it if it was not, and start a
/// token if the tier has a free one.
pub(super) fn lane_waits(tier: &Arc<TierShared>, p: Priority, lane: &Arc<dyn LaneUnit>) {
    let spawn = {
        let mut q = tier.lock();
        if !lane.listed().swap(true, Ordering::AcqRel) {
            q.entries[p.index()].push_back(Entry::Lane(Arc::clone(lane)));
        }
        tier.want_token(&mut q)
    };
    if spawn {
        spawn_token(tier);
    }
}
