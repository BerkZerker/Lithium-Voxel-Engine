//! One-off units and their results ([`Task`]).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use super::Priority;
use super::sched::TaskUnit;

type Job<R> = Box<dyn FnOnce() -> R + Send>;

enum State<R> {
    /// Waiting for a worker (or its waiter).
    Queued(Job<R>),
    Running,
    Done(R),
    /// Its job panicked (the panic was logged).
    Panicked,
    /// The result was taken.
    Taken,
}

struct Cell<R> {
    state: Mutex<State<R>>,
    done: Condvar,
    priority: Priority,
}

impl<R> Cell<R> {
    fn lock(&self) -> MutexGuard<'_, State<R>> {
        // Jobs run outside the lock, so it is never poisoned by one.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take the job if it still waits to start.
    fn claim(&self) -> Option<Job<R>> {
        let mut s = self.lock();
        match std::mem::replace(&mut *s, State::Running) {
            State::Queued(f) => Some(f),
            other => {
                *s = other;
                None
            }
        }
    }

    fn finish(&self, f: Job<R>) {
        let state = match catch_unwind(AssertUnwindSafe(f)) {
            Ok(r) => State::Done(r),
            Err(_) => {
                log::error!("work pool: a {} job panicked", self.priority.name());
                State::Panicked
            }
        };
        *self.lock() = state;
        self.done.notify_all();
    }
}

impl<R: Send> TaskUnit for Cell<R> {
    fn run(&self) {
        if let Some(f) = self.claim() {
            self.finish(f);
        }
    }

    fn queued(&self) -> bool {
        matches!(*self.lock(), State::Queued(_))
    }
}

/// The result of a unit queued with [`super::WorkPool::spawn`]. Dropping
/// it does not cancel the job.
pub struct Task<R> {
    cell: Arc<Cell<R>>,
}

impl<R> std::fmt::Debug for Task<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Task")
            .field("priority", &self.cell.priority)
            .field("finished", &self.is_finished())
            .finish()
    }
}

/// A task and the unit the scheduler queues for it.
pub(super) fn make<R: Send + 'static>(
    priority: Priority,
    f: impl FnOnce() -> R + Send + 'static,
) -> (Task<R>, Arc<dyn TaskUnit>) {
    let cell = Arc::new(Cell {
        state: Mutex::new(State::Queued(Box::new(f))),
        done: Condvar::new(),
        priority,
    });
    let unit: Arc<dyn TaskUnit> = cell.clone();
    (Task { cell }, unit)
}

impl<R> Task<R> {
    /// Whether the job ended (its result waits, or it panicked).
    pub fn is_finished(&self) -> bool {
        matches!(*self.cell.lock(), State::Done(_) | State::Panicked)
    }

    /// Whether no worker has started it yet.
    pub fn is_queued(&self) -> bool {
        matches!(*self.cell.lock(), State::Queued(_))
    }

    /// The result, if the job is done; never blocks. `None` again after
    /// it was taken.
    ///
    /// # Panics
    /// If the job panicked.
    pub fn try_take(&mut self) -> Option<R> {
        let mut s = self.cell.lock();
        match std::mem::replace(&mut *s, State::Taken) {
            State::Done(r) => Some(r),
            State::Panicked => panic!("a {} job panicked", self.cell.priority.name()),
            other => {
                *s = other;
                None
            }
        }
    }

    /// The result: run here, on the calling thread, if no worker has
    /// started the job, else once the worker is done. A waiter never
    /// waits for a job to start, so a busy pool cannot hold it up and a
    /// job that waits on another (the world's tick on the water's step)
    /// cannot deadlock a one-thread pool.
    ///
    /// # Panics
    /// If the job panicked, or its result was taken.
    pub fn wait(self) -> R {
        let p = self.cell.priority;
        self.join()
            .unwrap_or_else(|_| panic!("a {} job panicked", p.name()))
    }

    /// [`Task::wait`], with a job that panicked (logged) as an error.
    ///
    /// # Panics
    /// If its result was taken.
    pub fn join(self) -> Result<R, JobPanicked> {
        if let Some(f) = self.cell.claim() {
            self.cell.finish(f);
        }
        let mut s = self.cell.lock();
        loop {
            match std::mem::replace(&mut *s, State::Taken) {
                State::Done(r) => return Ok(r),
                State::Panicked => return Err(JobPanicked),
                State::Taken => panic!("a task's result was taken twice"),
                other => {
                    *s = other;
                    s = self.cell.done.wait(s).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
}

/// A pool job panicked (the panic was logged where it happened).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a work pool job panicked")]
pub struct JobPanicked;
