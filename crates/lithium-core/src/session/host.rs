//! The simulation thread (ARCHITECTURE §4.5).
//!
//! In a window one thread steps the world by its own clock, so no step
//! waits for a frame and no frame for a step. The world and its session
//! are handed over, never shared: they lie on a shelf between their two
//! users. The frame takes them for its work on the world (commands,
//! streaming, picks, the GPU upload) and puts them back
//! ([`Host::take`], [`Host::lend`]); the thread takes them when a step
//! is due, runs the steps due ([`Session::update`]) and puts them back.
//! A frame that finds a long step still running is drawn without the
//! world rather than waiting for it; what such a frame needs of the
//! world's newest state (where the player stands) the thread publishes
//! after every run of steps, through the hook given to [`Host::start`].
//!
//! A step runs exactly as [`Session::step`] runs it anywhere else:
//! offscreen runs, replays, tests and servers step without a host.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::Session;
use super::slot::{SessionSlot, WorldSlot};
use crate::clock::STEP_SECONDS;
use crate::object::physics::PhysicsReport;
use crate::world::World;

/// The world's last step in real time: what the frames place the camera
/// and time their animations by between steps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    /// The world's clock step.
    pub step: u64,
    /// When real time reached that step.
    pub due: Instant,
}

impl Beat {
    /// Steps of real time `now` is past the beat (0 or more; past 1 the
    /// world is late or stands).
    pub fn ahead(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.due).as_secs_f64() / STEP_SECONDS as f64
    }
}

/// What the simulation thread did since the frames last asked
/// ([`Host::take_stats`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct HostStats {
    /// Steps run.
    pub steps: u32,
    /// Ticks run and their milliseconds (with the per-step work).
    pub ticks: (u32, f32),
    /// The longest a step started after it was due (ms): the frame held
    /// the world, or the steps before it ran long.
    pub late_ms: f32,
    /// The last physics report of a run of steps, if any ran.
    pub physics: Option<PhysicsReport>,
}

/// What lies between the frames and the simulation thread.
struct Shelf {
    /// The world and its session while neither side holds them.
    held: Option<(Box<World>, Box<Session>)>,
    quit: bool,
    beat: Option<Beat>,
    stats: HostStats,
}

struct Shared {
    shelf: Mutex<Shelf>,
    /// The shelf changed: the world came back, or the thread must stop.
    changed: Condvar,
    /// A frame is waiting for the world: the thread ends its run of
    /// steps after the one it is in and leaves the world on the shelf
    /// until the frame has taken it.
    waiting: AtomicBool,
}

impl Shared {
    fn shelf(&self) -> MutexGuard<'_, Shelf> {
        // The shelf is whole at every unlock, so a poisoned lock (a
        // panic elsewhere while it was held) is still good to read.
        self.shelf.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The simulation thread and the shelf it shares with the frames.
pub struct Host {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host").finish_non_exhaustive()
    }
}

impl Host {
    /// Start the simulation thread. It steps nothing until a world is
    /// lent ([`Host::lend`]). `after_steps` runs on the thread after
    /// every run of steps, before the world goes back on the shelf: the
    /// place to copy out what frames drawn without the world show (keep
    /// it short: the world waits).
    pub fn start(
        mut after_steps: impl FnMut(&World, &Session) + Send + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            shelf: Mutex::new(Shelf {
                held: None,
                quit: false,
                beat: None,
                stats: HostStats::default(),
            }),
            changed: Condvar::new(),
            waiting: AtomicBool::new(false),
        });
        let theirs = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("lithium-sim".into())
            .spawn(move || run(&theirs, &mut after_steps))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Put the world and its session on the shelf: the thread steps them
    /// when steps are due. No-op if they are away already.
    pub fn lend(&self, world: &mut WorldSlot, session: &mut SessionSlot) {
        let (Some(w), Some(s)) = (world.take(), session.take()) else {
            return;
        };
        self.shared.shelf().held = Some((w, s));
        self.shared.changed.notify_all();
    }

    /// Take the world and its session off the shelf, waiting up to
    /// `wait` for steps that are running (`None`: until they are done).
    /// Returns whether they are home now.
    pub fn take(
        &self,
        world: &mut WorldSlot,
        session: &mut SessionSlot,
        wait: Option<Duration>,
    ) -> bool {
        if world.is_home() {
            return true;
        }
        let deadline = wait.map(|w| Instant::now() + w);
        let mut shelf = self.shared.shelf();
        loop {
            if let Some((w, s)) = shelf.held.take() {
                world.put(w);
                session.put(s);
                self.shared.waiting.store(false, Ordering::Relaxed);
                // The thread may be waiting for this.
                self.shared.changed.notify_all();
                return true;
            }
            self.shared.waiting.store(true, Ordering::Relaxed);
            assert!(
                self.thread.as_ref().is_some_and(|t| !t.is_finished()),
                "the simulation thread stopped with the world"
            );
            // Wake at least every 50 ms to see a thread that died.
            let mut nap = Duration::from_millis(50);
            if let Some(d) = deadline {
                let left = d.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    self.shared.waiting.store(false, Ordering::Relaxed);
                    self.shared.changed.notify_all();
                    return false;
                }
                nap = nap.min(left);
            }
            shelf = self
                .shared
                .changed
                .wait_timeout(shelf, nap)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The world's last step in real time (`None` before the first run
    /// of steps).
    pub fn beat(&self) -> Option<Beat> {
        self.shared.shelf().beat
    }

    /// What the thread did since the last call.
    pub fn take_stats(&self) -> HostStats {
        std::mem::take(&mut self.shared.shelf().stats)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shared.shelf().quit = true;
        self.shared.changed.notify_all();
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            log::error!("the simulation thread panicked");
        }
    }
}

/// The simulation thread's loop.
fn run(shared: &Shared, after_steps: &mut dyn FnMut(&World, &Session)) {
    crate::work::interactive_priority();
    let step = Duration::from_secs_f64(STEP_SECONDS as f64);
    // When the steps were last brought up to real time, and when the
    // next one falls due.
    let mut last: Option<Instant> = None;
    let mut next_due = Instant::now();
    loop {
        let (mut world, mut session) = {
            let mut shelf = shared.shelf();
            loop {
                if shelf.quit {
                    return;
                }
                let wait = next_due.saturating_duration_since(Instant::now());
                let waiting = shared.waiting.load(Ordering::Relaxed);
                if shelf.held.is_some() && wait.is_zero() && !waiting {
                    break;
                }
                shelf = if shelf.held.is_some() && !waiting {
                    shared.changed.wait_timeout(shelf, wait)
                } else {
                    // A frame has the world or is about to take it: its
                    // take, its giving up and its return all wake us.
                    shared
                        .changed
                        .wait_timeout(shelf, Duration::from_millis(50))
                }
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            }
            match shelf.held.take() {
                Some(pair) => pair,
                None => continue,
            }
        };
        let now = Instant::now();
        // After a pause, a load or a new world the clock starts anew.
        let fresh = std::mem::take(&mut session.fresh_clock);
        let dt = match last {
            Some(l) if !fresh => now - l,
            _ => Duration::ZERO,
        };
        last = Some(now);
        let report =
            session.update_while(&mut world, dt, || !shared.waiting.load(Ordering::Relaxed));
        // Real time not yet stepped, in steps: under one unless a limit,
        // a waiting frame or the pacer's cap held steps back.
        let backlog = session.pacer.backlog_steps() as f64;
        let beat = Beat {
            step: world.clock.step,
            due: now.checked_sub(step.mul_f64(backlog)).unwrap_or(now),
        };
        // The next step is due when the backlog reaches a whole one. A
        // step held back for a frame or by the pacer's cap is due now;
        // one a limit holds is looked at again a step later.
        let to_next = if backlog < 1.0 {
            1.0 - backlog
        } else if session.may_start(world.clock.step) {
            0.0
        } else {
            1.0
        };
        next_due = now + step.mul_f64(to_next);
        let ticks = session.last_frame_ticks;
        if report.steps > 0 {
            after_steps(&world, &session);
        }
        let mut shelf = shared.shelf();
        shelf.beat = Some(beat);
        if report.steps > 0 {
            let s = &mut shelf.stats;
            s.steps += report.steps;
            s.ticks.0 += ticks.0;
            s.ticks.1 += ticks.1;
            // Its oldest step was due this long before `now`.
            let late = (report.steps - 1) as f64 + backlog;
            s.late_ms = s.late_ms.max((late * step.as_secs_f64() * 1000.0) as f32);
            s.physics = Some(report);
        }
        shelf.held = Some((world, session));
        drop(shelf);
        shared.changed.notify_all();
    }
}
