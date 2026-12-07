//! The per-frame streaming loop (ARCHITECTURE §8).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DVec3, IVec3};
use lithium_core::work::WorkPool;
use lithium_core::{ChunkBase, ChunkKind, ChunkRef, PackedChunk, RecenterDelta, World};
use lithium_gen::{ChunkGenerator, GeneratedBase};

use crate::requests::{RequestQueue, priority};
use crate::workers::{Derived, Finished, Outcome, Workers};
use crate::{StreamerConfig, StreamerStats};

/// Windows past level 0 stepped per frame at most: when the camera
/// crosses a coarse chunk face every finer level steps too, and the frame
/// that stepped them all paid 5-8 ms of uploads. With two a frame, the
/// eighth level's window is at most three frames late.
const COARSE_STEPS_PER_FRAME: usize = 2;

mod insert;

/// Updates slower than this are logged at debug level with a breakdown.
const SLOW_UPDATE_MS: f32 = 2.0;

/// Times a derived coarse chunk is generated again because the level 0
/// chunks under it changed while it was on a worker, before the last
/// result is inserted anyway (live propagation then keeps it current
/// where its finer chunks are loaded). Only a simulation writing every
/// tick under a coarse chunk that is loading could make it stale each
/// time.
const MAX_STALE_DERIVES: u8 = 3;

/// A generated chunk waiting to be inserted (a level 0 chunk with a
/// stored delta is patched at insertion; a coarse chunk may have been
/// derived).
#[derive(Debug)]
struct Ready {
    level: usize,
    coord: IVec3,
    packed: Box<PackedChunk>,
    kind: ChunkKind,
    derived: Derived,
}

/// Keeps a world's level windows filled around the camera. Call
/// [`Streamer::update`] once per frame on the thread that owns the world.
pub struct Streamer {
    config: StreamerConfig,
    workers: Workers,
    /// The generator as the world's chunk base: edited level 0 chunks are
    /// stored against its chunks.
    base: Arc<dyn ChunkBase>,
    queue: RequestQueue,
    deltas: Vec<RecenterDelta>,
    /// Per level: frames its window has waited to step.
    step_waits: Vec<u32>,
    /// Per level: submitted and not yet inserted or dropped.
    pending: Vec<HashSet<IVec3>>,
    ready: VecDeque<Ready>,
    /// Derived coarse chunks found stale at insertion, and how often.
    stale: HashMap<(usize, IVec3), u8>,
    /// Loaded chunks holding pool bricks, by priority key, nearest first
    /// (the farthest at the end): eviction candidates when the pool nears
    /// its streaming limit. Rebuilt once per update when needed.
    evict_order: Vec<(u64, usize, IVec3)>,
    evict_fresh: bool,
    in_flight: usize,
    /// The in-flight cap at creation.
    channel_capacity: usize,
    needs_scan: bool,
    /// The pool is full (`streamer/insert.rs`).
    full: Option<insert::Full>,
    last_pool_log: Option<Instant>,
    stats: StreamerStats,
}

impl std::fmt::Debug for Streamer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Streamer")
            .field("config", &self.config)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl Streamer {
    /// A streamer for `world` generating with `generator`. Nothing is
    /// requested until the first [`Streamer::update`], which queues every
    /// unloaded slot of every window. Generation runs on the engine's
    /// work pool ([`lithium_core::work::engine`], the terrain class).
    /// Dropping it drops the requests that have not started; the ones
    /// running end on their own.
    pub fn new(
        generator: Arc<dyn ChunkGenerator>,
        world: &World,
        config: StreamerConfig,
    ) -> std::io::Result<Self> {
        Ok(Self::on(
            generator,
            world,
            config,
            lithium_core::work::engine(),
        ))
    }

    /// [`Streamer::new`] on `work`.
    pub fn on(
        generator: Arc<dyn ChunkGenerator>,
        world: &World,
        config: StreamerConfig,
        work: &WorkPool,
    ) -> Self {
        let base: Arc<dyn ChunkBase> = Arc::new(GeneratedBase::new(generator.clone()));
        let workers = Workers::new(
            generator,
            work,
            config.worker_threads,
            config.max_in_flight,
            world,
        );
        log::info!(
            "streamer: terrain on the work pool, {} at once (0: every back tier thread), {} in flight, {} mixed inserts per frame",
            config.worker_threads,
            config.max_in_flight,
            config.max_inserts_per_frame
        );
        let levels = world.levels.len();
        Self {
            workers,
            base,
            queue: RequestQueue::new(&world.levels),
            deltas: Vec::with_capacity(levels),
            step_waits: Vec::with_capacity(levels),
            pending: (0..levels)
                .map(|_| HashSet::with_capacity(config.max_in_flight))
                .collect(),
            ready: VecDeque::with_capacity(config.max_in_flight),
            stale: HashMap::new(),
            evict_order: Vec::new(),
            evict_fresh: false,
            in_flight: 0,
            channel_capacity: config.max_in_flight,
            needs_scan: true,
            full: None,
            last_pool_log: None,
            stats: StreamerStats::default(),
            config,
        }
    }

    /// Generate at most `n` chunks at once from now on (0: as many as the
    /// work pool's back tier has threads; the machine settings' Apply).
    pub fn set_worker_threads(&mut self, n: usize) {
        self.config.worker_threads = n;
        self.workers.set_runners(n);
    }

    /// The configuration.
    pub fn config(&self) -> &StreamerConfig {
        &self.config
    }

    /// What the last update did.
    pub fn stats(&self) -> &StreamerStats {
        &self.stats
    }

    /// Whether nothing is queued, generating or waiting.
    pub fn is_idle(&self) -> bool {
        self.queue.is_empty() && self.in_flight == 0 && self.ready.is_empty() && !self.needs_scan
    }

    /// Whether updates can change nothing more while the camera stays
    /// where it is: idle, or the pool is full with nothing generating or
    /// waiting (what is queued does not fit). Unlike
    /// [`Streamer::is_idle`] this is reached with a pool too small for
    /// the windows.
    pub fn is_settled(&self) -> bool {
        self.is_idle()
            || (self.full.is_some()
                && self.in_flight == 0
                && self.ready.is_empty()
                && !self.needs_scan)
    }

    /// Re-queue every unloaded slot at the next update (after something
    /// other than the streamer unloaded chunks, e.g. a world reset).
    pub fn invalidate(&mut self) {
        self.needs_scan = true;
    }

    /// One frame of streaming for a camera at `camera` (metres): recentre
    /// and evict, collect finished chunks, insert within the budget, and
    /// submit the most urgent missing chunks. Never waits for a worker.
    pub fn update(&mut self, world: &mut World, camera: DVec3) -> &StreamerStats {
        let start = Instant::now();
        if !world.chunk_base_is(&self.base) {
            // The world is this generator's: its edited level 0 chunks
            // are stored against these chunks from now on.
            world.set_chunk_base(self.base.clone());
        }
        // A save loaded with renumbered materials: its deltas' hashes
        // need this generator's chunks (a no-op otherwise).
        world.resolve_stale_hashes();
        // 1. Recentre the windows (the coarser ones a few a frame);
        //    recentring frees what left them and marks the slots dirty.
        //    Newly required chunks are queued.
        world.recenter_staggered(
            camera,
            &mut self.deltas,
            &mut self.step_waits,
            COARSE_STEPS_PER_FRAME,
        );
        let cam = camera.as_vec3();
        let mut evicted = 0;
        let mut moved = false;
        for (li, d) in self.deltas.iter().enumerate() {
            evicted += d.invalidated.len();
            moved |= !d.is_empty();
            for &c in &d.required {
                self.queue.push(&world.levels, li, c);
            }
        }
        if moved {
            self.workers.publish_windows(world);
        }
        if std::mem::take(&mut self.needs_scan) {
            self.queue.clear();
            self.scan(world);
        }
        self.recheck_full(world, cam);
        self.evict_fresh = false;

        let t_recenter = start.elapsed();
        // 2. Collect finished work.
        while let Some(f) = self.workers.try_recv() {
            self.receive(world, f);
        }

        let t_receive = start.elapsed();
        // 3. Insert within the budget.
        let (inserted, mixed, budget_hit) = self.insert_ready(world, cam);
        evicted += self.stats.evicted_for_room_last_frame;

        let t_insert = start.elapsed();
        // 4. Submit the most urgent missing chunks.
        let cap = self.config.max_in_flight.min(self.channel_capacity);
        self.queue.prepare(cam, &world.levels);
        while self.in_flight + self.ready.len() < cap {
            let Some(r) = self.queue.pop() else {
                break;
            };
            let level = &world.levels[r.level];
            if !level.contains(r.coord)
                || level.chunk_ref(r.coord) != ChunkRef::UNLOADED
                || self.pending[r.level].contains(&r.coord)
            {
                continue;
            }
            if self.held_back(priority(cam, level.lod, r.coord)) {
                // A full pool: this one and everything farther waits.
                self.queue.push(&world.levels, r.level, r.coord);
                break;
            }
            self.pending[r.level].insert(r.coord);
            // A level 0 delta is generated as any chunk and patched at
            // insertion; a coarse chunk over edited level 0 chunks is
            // derived on the worker.
            let derive = world.coarse_derive(r.level, r.coord).map(Box::new);
            if !self.workers.submit(r.level, level.lod, r.coord, derive) {
                // Cannot happen under the in-flight caps; retry later.
                self.pending[r.level].remove(&r.coord);
                self.queue.push(&world.levels, r.level, r.coord);
                break;
            }
            self.in_flight += 1;
        }

        let t_submit = start.elapsed();
        // 5. Statistics.
        let s = &mut self.stats;
        s.queued = self.queue.len();
        s.in_flight = self.in_flight;
        s.ready = self.ready.len();
        s.inserted_last_frame = inserted;
        s.inserted_mixed_last_frame = mixed;
        s.evicted_last_frame = evicted;
        s.insert_budget_hit = budget_hit;
        s.pool_full = self.full.is_some();
        s.inserted_total += inserted as u64;
        s.level_count = world.levels.len().min(s.per_level_total.len());
        for (i, l) in world.levels.iter().take(s.level_count).enumerate() {
            s.per_level_total[i] = l.table.len() as u32;
            s.per_level_loaded[i] =
                l.table.iter().filter(|r| **r != ChunkRef::UNLOADED).count() as u32;
        }
        s.update_ms = start.elapsed().as_secs_f32() * 1000.0;
        if s.update_ms > SLOW_UPDATE_MS {
            let ms = |d: Duration| d.as_secs_f64() * 1000.0;
            log::debug!(
                "streamer: slow update {:.2} ms: recentre {:.2}, receive {:.2}, insert {:.2} ({} chunks, {} mixed), submit {:.2} (queue {})",
                s.update_ms,
                ms(t_recenter),
                ms(t_receive - t_recenter),
                ms(t_insert - t_receive),
                inserted,
                mixed,
                ms(t_submit - t_insert),
                s.queued
            );
        }
        &self.stats
    }

    /// Run updates with unlimited insert budgets until every window is
    /// loaded (or `timeout` passes, or a full pool lets nothing more
    /// load, [`Streamer::is_settled`]). For offscreen rendering and
    /// tools; blocks the caller.
    /// Returns whether the world is fully streamed in.
    pub fn drain(&mut self, world: &mut World, camera: DVec3, timeout: Duration) -> bool {
        let saved = (
            self.config.max_inserts_per_frame,
            self.config.max_trivial_inserts_per_frame,
        );
        self.config.max_inserts_per_frame = usize::MAX;
        self.config.max_trivial_inserts_per_frame = usize::MAX;
        let start = Instant::now();
        let done = loop {
            self.update(world, camera);
            if self.is_idle() {
                break true;
            }
            // A full pool is permanent while the camera stands still.
            if self.is_settled() || start.elapsed() > timeout {
                break false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        (
            self.config.max_inserts_per_frame,
            self.config.max_trivial_inserts_per_frame,
        ) = saved;
        if !done {
            log::warn!(
                "streamer: drain stopped after {:.1} s with {} queued, {} in flight, {} ready{}",
                start.elapsed().as_secs_f64(),
                self.queue.len(),
                self.in_flight,
                self.ready.len(),
                if self.full.is_some() {
                    ", the pool full"
                } else {
                    ""
                }
            );
        }
        done
    }

    /// Queue the unloaded, unrequested slots of every window (level by
    /// level, each window in `window_coords` order).
    fn scan(&mut self, world: &World) {
        for (li, level) in world.levels.iter().enumerate() {
            for c in level.window_coords() {
                if level.chunk_ref(c) == ChunkRef::UNLOADED && !self.pending[li].contains(&c) {
                    self.queue.push(&world.levels, li, c);
                }
            }
        }
    }

    /// Handle one finished request.
    fn receive(&mut self, world: &mut World, f: Finished) {
        self.in_flight -= 1;
        match f.outcome {
            Outcome::Generated(packed, kind, derived) => {
                self.stats.generated_total += 1;
                self.ready.push_back(Ready {
                    level: f.level,
                    coord: f.coord,
                    packed,
                    kind,
                    derived,
                });
            }
            Outcome::Cancelled => {
                self.stats.cancelled_total += 1;
                self.pending[f.level].remove(&f.coord);
                // It may have come back into the window since the worker
                // looked; its queue entry was dropped while it was pending.
                if let Some(level) = world.levels.get(f.level)
                    && level.contains(f.coord)
                    && level.chunk_ref(f.coord) == ChunkRef::UNLOADED
                {
                    self.queue.push(&world.levels, f.level, f.coord);
                }
            }
        }
    }

    /// Return a generated chunk's box to the workers' free list.
    fn recycle(&self, packed: Box<PackedChunk>) {
        self.workers.recycle(packed);
    }
}
