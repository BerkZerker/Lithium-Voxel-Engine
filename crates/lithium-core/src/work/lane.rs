//! Lanes: many small requests of one kind, served at a priority by up to
//! a set number of workers at once, each with a state of its own kept
//! between requests (a chunk builder, a destroy plan's scratch).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::Priority;
use super::sched::{self, LaneUnit, TierShared};

type Handler<J> = Box<dyn Fn(J) + Send + Sync>;

struct LaneShared<J> {
    priority: Priority,
    runners: AtomicUsize,
    capacity: usize,
    queue: Mutex<VecDeque<J>>,
    running: AtomicUsize,
    listed: AtomicBool,
    closed: AtomicBool,
    run: Handler<J>,
}

impl<J> LaneShared<J> {
    fn lock(&self) -> MutexGuard<'_, VecDeque<J>> {
        // Handlers run outside the lock.
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<J: Send> LaneUnit for LaneShared<J> {
    fn len(&self) -> usize {
        self.lock().len()
    }

    fn can_start(&self) -> bool {
        self.running.load(Ordering::Acquire) < self.runners.load(Ordering::Acquire)
    }

    fn reserve(&self) {
        self.running.fetch_add(1, Ordering::AcqRel);
    }

    fn run_one(&self) {
        let job = self.lock().pop_front();
        if let Some(job) = job
            && catch_unwind(AssertUnwindSafe(|| (self.run)(job))).is_err()
        {
            log::error!("work pool: a {} request panicked", self.priority.name());
        }
        self.running.fetch_sub(1, Ordering::AcqRel);
    }

    fn listed(&self) -> &AtomicBool {
        &self.listed
    }
}

/// A queue of requests of type `J` served on the pool
/// ([`super::WorkPool::lane`]). Requests start in the order submitted;
/// results go wherever the handler sends them. Dropping the lane drops
/// the requests that have not started.
pub struct Lane<J> {
    shared: Arc<LaneShared<J>>,
    unit: Arc<dyn LaneUnit>,
    tier: Arc<TierShared>,
}

impl<J> std::fmt::Debug for Lane<J> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lane")
            .field("priority", &self.shared.priority)
            .field("runners", &self.shared.runners.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl<J: Send + 'static> Lane<J> {
    pub(super) fn new<S: Send + 'static>(
        tier: Arc<TierShared>,
        priority: Priority,
        runners: usize,
        capacity: usize,
        state: impl Fn() -> S + Send + Sync + 'static,
        handler: impl Fn(&mut S, J) + Send + Sync + 'static,
    ) -> Self {
        // Worker states: one per runner at most, made on first use.
        let states: Mutex<Vec<S>> = Mutex::new(Vec::with_capacity(runners));
        let run = move |job: J| {
            let mut s = states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop()
                .unwrap_or_else(&state);
            handler(&mut s, job);
            states.lock().unwrap_or_else(|e| e.into_inner()).push(s);
        };
        let shared = Arc::new(LaneShared {
            priority,
            runners: AtomicUsize::new(runners),
            capacity: capacity.max(1),
            queue: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
            running: AtomicUsize::new(0),
            listed: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            run: Box::new(run),
        });
        let unit: Arc<dyn LaneUnit> = shared.clone();
        Self { shared, unit, tier }
    }

    /// Serve at most `runners` requests at once from now on (0: the
    /// tier's threads); running ones finish.
    pub fn set_runners(&self, runners: usize) {
        let n = self.tier.runners(runners);
        if self.shared.runners.swap(n, Ordering::AcqRel) < n {
            self.tier.kick();
        }
    }

    /// Queue `job`; gives it back if `capacity` requests already wait.
    /// Allocation free once the queue has grown to its capacity.
    pub fn submit(&self, job: J) -> Result<(), J> {
        {
            let mut q = self.shared.lock();
            if q.len() >= self.shared.capacity || self.shared.closed.load(Ordering::Acquire) {
                return Err(job);
            }
            q.push_back(job);
        }
        sched::lane_waits(&self.tier, self.shared.priority, &self.unit);
        Ok(())
    }

    /// Run the oldest waiting request here, on the calling thread (a
    /// caller about to wait for the lane's results helps instead, so a
    /// busy pool cannot hold it up); false if none waits.
    pub fn run_here(&self) -> bool {
        let shared = &*self.shared;
        shared.reserve();
        let job = shared.lock().pop_front();
        let ran = job.is_some();
        if let Some(job) = job
            && catch_unwind(AssertUnwindSafe(|| (shared.run)(job))).is_err()
        {
            log::error!("work pool: a {} request panicked", shared.priority.name());
        }
        shared.running.fetch_sub(1, Ordering::AcqRel);
        ran
    }

    /// Requests waiting to start.
    pub fn waiting(&self) -> usize {
        self.shared.lock().len()
    }

    /// Requests being handled now.
    pub fn running(&self) -> usize {
        self.shared.running.load(Ordering::Acquire)
    }

    /// Whether nothing waits or runs.
    pub fn is_idle(&self) -> bool {
        self.waiting() == 0 && self.running() == 0
    }
}

impl<J> Drop for Lane<J> {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.lock().clear();
    }
}
