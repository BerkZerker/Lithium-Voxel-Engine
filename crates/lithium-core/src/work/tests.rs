//! The work pool: results, waiting, priorities, lanes.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;

/// A unit of `p` that blocks its worker until the returned sender is
/// dropped or sent to.
fn block(pool: &WorkPool, p: Priority) -> (Task<()>, std::sync::mpsc::Sender<()>) {
    let (tx, rx) = channel::<()>();
    let task = pool.spawn(p, move || {
        let _ = rx.recv();
    });
    // Until it runs (so it holds the worker).
    while task.is_queued() {
        std::thread::sleep(Duration::from_millis(1));
    }
    (task, tx)
}

/// A pool of `threads` whose back tier keeps the front's priority, not
/// `SCHED_IDLE`: for tests that wait on it in wall time, which an idle
/// tier does not promise in a test binary running many tests on a busy
/// machine.
fn level_pool(threads: usize) -> WorkPool {
    WorkPool::new(PoolConfig {
        lower_back: false,
        ..PoolConfig::with_threads(threads)
    })
    .unwrap()
}

/// A tier is idle while nothing of any of its classes runs or waits,
/// whichever class asks; the other tier's work does not count.
#[test]
fn a_tier_is_idle_while_none_of_its_classes_runs_or_waits() {
    let pool = level_pool(1);
    let settled = |p: Priority, want: bool| {
        for _ in 0..1000 {
            if pool.idle(p) == want {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("{p:?} never became idle = {want}");
    };
    settled(Priority::Frame, true);
    let (held, tx) = block(&pool, Priority::Rules);
    assert!(!pool.idle(Priority::Frame) && !pool.idle(Priority::Physics));
    assert!(pool.idle(Priority::Terrain), "the back tier is free");
    // A unit waiting behind the held worker keeps the tier busy too.
    let queued = pool.spawn(Priority::Frame, || ());
    drop(tx);
    held.wait();
    queued.wait();
    settled(Priority::Frame, true);
    assert!(pool.idle_everywhere());
    let (held, tx) = block(&pool, Priority::Background);
    assert!(!pool.idle(Priority::Water) && pool.idle(Priority::Frame));
    assert!(!pool.idle_everywhere(), "the back tier's work counts there");
    drop(tx);
    held.wait();
}

#[test]
fn a_task_returns_its_result() {
    let pool = WorkPool::with_threads(2).unwrap();
    let t = pool.spawn(Priority::Background, || 6 * 7);
    assert_eq!(t.wait(), 42);
    let mut t = pool.spawn(Priority::Frame, || "done");
    while !t.is_finished() {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(t.try_take(), Some("done"));
    assert_eq!(t.try_take(), None);
}

#[test]
fn a_waiter_runs_a_job_no_worker_started() {
    // One worker, held: the waiter runs the queued job itself.
    let pool = WorkPool::with_threads(1).unwrap();
    let (held, release) = block(&pool, Priority::Water);
    let t = pool.spawn(Priority::Water, || std::thread::current().id());
    assert!(t.is_queued());
    assert_eq!(t.wait(), std::thread::current().id());
    drop(release);
    held.wait();
}

#[test]
fn a_job_that_waits_on_another_does_not_deadlock_one_thread() {
    // The world's tick waits on the water's step, both on one-thread tiers.
    let pool = Arc::new(WorkPool::with_threads(1).unwrap());
    let p = Arc::clone(&pool);
    let outer = pool.spawn(Priority::Physics, move || {
        let inner = p.spawn(Priority::Water, || 5);
        let inner2 = p.spawn(Priority::Physics, || 6);
        inner.wait() + inner2.wait()
    });
    assert_eq!(outer.wait(), 11);
}

/// Wait until every task ended, without running any here (a waiter
/// would run a queued one itself and change the order under test).
fn settle<R>(tasks: &[Task<R>]) {
    while !tasks.iter().all(|t| t.is_finished()) {
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_free_worker_starts_the_highest_class_first() {
    let pool = WorkPool::with_threads(1).unwrap();
    let order = Arc::new(Mutex::new(Vec::new()));
    let (held, release) = block(&pool, Priority::Terrain);
    let mut tasks = Vec::new();
    for p in [Priority::Terrain, Priority::Water, Priority::Terrain] {
        let o = Arc::clone(&order);
        tasks.push(pool.spawn(p, move || o.lock().unwrap().push(p)));
    }
    drop(release);
    tasks.push(held);
    settle(&tasks);
    // The water's step first, then terrain in submission order.
    assert_eq!(
        *order.lock().unwrap(),
        [Priority::Water, Priority::Terrain, Priority::Terrain]
    );
}

#[test]
fn a_floor_lets_background_past_running_terrain_but_not_past_waiting_water() {
    let order = Arc::new(Mutex::new(Vec::new()));
    let push = |pool: &WorkPool, p: Priority| {
        let o = Arc::clone(&order);
        pool.spawn(p, move || o.lock().unwrap().push(p))
    };
    // Water waits and none runs: it goes before background's floor.
    let pool = WorkPool::with_threads(1).unwrap();
    let (held, release) = block(&pool, Priority::Water);
    let tasks = [
        push(&pool, Priority::Background),
        push(&pool, Priority::Water),
        held,
    ];
    drop(release);
    settle(&tasks);
    assert_eq!(
        *order.lock().unwrap(),
        [Priority::Water, Priority::Background]
    );
    order.lock().unwrap().clear();
    // Two workers on terrain; one comes free while terrain still runs on
    // the other and more waits: background takes its floor first.
    let pool = WorkPool::with_threads(2).unwrap();
    let (a, release_a) = block(&pool, Priority::Terrain);
    let (b, release_b) = block(&pool, Priority::Terrain);
    let t = push(&pool, Priority::Terrain);
    let g = push(&pool, Priority::Background);
    drop(release_a);
    settle(&[a, g]);
    drop(release_b);
    settle(&[b, t]);
    assert_eq!(
        *order.lock().unwrap(),
        [Priority::Background, Priority::Terrain]
    );
}

#[test]
fn a_lane_serves_every_request_with_per_worker_state() {
    for threads in [1, 4] {
        let pool = WorkPool::with_threads(threads).unwrap();
        let made = Arc::new(AtomicU32::new(0));
        let sum = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = channel();
        let lane = {
            let made = Arc::clone(&made);
            let sum = Arc::clone(&sum);
            let tx = Mutex::new(tx);
            pool.lane(
                Priority::Terrain,
                0,
                1000,
                move || {
                    made.fetch_add(1, Ordering::Relaxed);
                    Vec::<usize>::with_capacity(16)
                },
                move |scratch: &mut Vec<usize>, j: usize| {
                    scratch.clear();
                    scratch.push(j);
                    sum.fetch_add(scratch[0], Ordering::Relaxed);
                    let _ = tx.lock().unwrap().send(j);
                },
            )
        };
        for j in 0..1000 {
            lane.submit(j).unwrap();
        }
        let mut got: Vec<usize> = (0..1000).map(|_| rx.recv().unwrap()).collect();
        got.sort_unstable();
        assert_eq!(got, (0..1000).collect::<Vec<_>>());
        assert_eq!(sum.load(Ordering::Relaxed), 999 * 1000 / 2);
        let made = made.load(Ordering::Relaxed) as usize;
        assert!((1..=threads).contains(&made), "{made} states");
    }
}

#[test]
fn a_one_runner_lane_starts_requests_in_order() {
    let pool = WorkPool::with_threads(4).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let lane = {
        let s = Arc::clone(&seen);
        pool.lane(
            Priority::Background,
            1,
            64,
            || (),
            move |_, j: u32| s.lock().unwrap().push(j),
        )
    };
    for j in 0..64 {
        lane.submit(j).unwrap();
    }
    // Full, unless the runner already took a request and 99 filled its
    // place.
    assert!(lane.submit(99).is_err() || lane.waiting() <= 64);
    while !lane.is_idle() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen[..64], (0..64).collect::<Vec<_>>()[..]);
}

#[test]
fn install_runs_on_the_tier_and_counts_as_running() {
    let pool = Arc::new(WorkPool::with_threads(2).unwrap());
    let p = Arc::clone(&pool);
    let n = pool.install(Priority::Rules, move || {
        assert_eq!(p.running(Priority::Rules), 1);
        rayon::current_num_threads()
    });
    assert_eq!(n, 2);
    assert_eq!(pool.running(Priority::Rules), 0);
}

#[test]
fn a_panicking_job_is_reported_to_its_waiter() {
    let pool = WorkPool::with_threads(1).unwrap();
    let t = pool.spawn(Priority::Background, || -> u32 { panic!("on purpose") });
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.wait()));
    assert!(r.is_err());
    // The pool goes on.
    assert_eq!(pool.spawn(Priority::Background, || 1).wait(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn the_back_tier_runs_idle_below_the_front_unless_kept_level() {
    // SAFETY: plain queries of the calling thread.
    let policy = || unsafe { libc::sched_getscheduler(0) };
    let nice = || unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
    let here = nice();
    let idle = WorkPool::with_threads(1).unwrap();
    assert_eq!(idle.install(Priority::Terrain, policy), libc::SCHED_IDLE);
    assert_eq!(idle.install(Priority::Rules, policy), libc::SCHED_OTHER);
    assert_eq!(idle.install(Priority::Rules, nice), here);
    let level = level_pool(1);
    assert_eq!(level.install(Priority::Terrain, policy), libc::SCHED_OTHER);
    assert_eq!(level.install(Priority::Terrain, nice), here);
}

#[test]
fn a_lane_takes_a_new_runner_limit_live() {
    let pool = level_pool(4);
    let (tx, rx) = std::sync::mpsc::channel();
    let gate = std::sync::Arc::new(std::sync::Barrier::new(3));
    let g = std::sync::Arc::clone(&gate);
    let running = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let r = std::sync::Arc::clone(&running);
    let lane = pool.lane(
        Priority::Terrain,
        1,
        8,
        || (),
        move |_: &mut (), _: u32| {
            r.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            g.wait();
            let _ = tx.send(());
        },
    );
    lane.set_runners(2);
    lane.submit(0).unwrap();
    lane.submit(1).unwrap();
    // Two run at once: both reach the gate with this thread.
    gate.wait();
    rx.recv().unwrap();
    rx.recv().unwrap();
    assert_eq!(running.load(std::sync::atomic::Ordering::Acquire), 2);
}

#[test]
fn a_config_must_name_every_class_once() {
    let mut c = PoolConfig::with_threads(1);
    c.classes[1] = c.classes[0];
    assert!(matches!(WorkPool::new(c), Err(PoolError::Classes)));
}

#[test]
fn a_caller_blocked_in_an_install_goes_before_a_long_lane() {
    // One back worker, a terrain lane of 100 requests of 5 ms: the tick
    // waiting on the water's step is served after the request running,
    // not after the lane. Checked by the requests left, not wall time.
    let pool = WorkPool::with_threads(1).unwrap();
    let lane = pool.lane(
        Priority::Terrain,
        0,
        128,
        || (),
        |_, _: u32| std::thread::sleep(Duration::from_millis(5)),
    );
    for j in 0..100 {
        lane.submit(j).unwrap();
    }
    while lane.running() == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(pool.install(Priority::Water, || 7), 7);
    let left = lane.waiting();
    assert!(left > 50, "the install waited behind the lane: {left} left");
}
