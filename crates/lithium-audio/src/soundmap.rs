//! The sound map: per level 0 chunk, how many voxels of each sounding
//! kind it holds (`docs/systems/audio.md` "Sound map").
//!
//! A *slot* is a set of materials (a category's, or an internal one: the
//! surface water and dry ground voxels with open air above them). A
//! 256-entry table maps each material to its slots. Chunks are counted on
//! the engine's work pool when they stream in (the main thread only copies their
//! bricks), and patched brick by brick from the world's observer
//! ([`lithium_core::observe::Observer`]) when they change. The map covers
//! the chunks within [`SoundMap::radius_m`] of the listener; it is keyed
//! in column order (x, z, y) in a `BTreeMap`, so every pass over it is in
//! a fixed order and the aggregation's float sums are reproducible.

mod chunk;
mod slots;
mod worker;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use glam::{IVec3, UVec3, Vec3};
use lithium_core::World;
use lithium_core::consts::{BRICK_SIZE, CHUNK_BRICKS, CHUNK_SIZE, VOXELS_PER_METER, brick_index};
use lithium_core::journal::{BrickChange, ChangeSource};
use lithium_core::refs::{BrickRefKind, ChunkRef, ChunkRefKind};
use rayon::prelude::*;

pub use chunk::ChunkSound;
pub use slots::{BrickData, Slot, SlotKind, SlotTable, count_brick, flag_bit};
use worker::{ChunkCopy, Job, Worker, count_copy};

/// Most slots a map tracks.
pub const MAX_SLOTS: usize = 24;

/// Per-slot counts of one brick (at most 512 each).
pub type BrickCounts = [u16; MAX_SLOTS];

/// Chunk edge in metres.
pub const CHUNK_M: f32 = CHUNK_SIZE as f32 / VOXELS_PER_METER as f32;
/// Brick edge in metres.
pub const BRICK_M: f32 = BRICK_SIZE as f32 / VOXELS_PER_METER as f32;

/// Chunks the main thread hands the worker per frame at most.
const JOBS_PER_FRAME: usize = 24;

/// Map key: chunk (x, z, y), so a column's chunks are adjacent.
pub type ChunkKey = (i32, i32, i32);

/// The key of chunk `c`.
pub fn key_of(c: IVec3) -> ChunkKey {
    (c.x, c.z, c.y)
}

/// The chunk of key `k`.
pub fn chunk_of(k: ChunkKey) -> IVec3 {
    IVec3::new(k.0, k.2, k.1)
}

/// Per-chunk state of the scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Not in the map.
    Out,
    /// Copied to the worker; `dirty`: changed since.
    Pending { dirty: bool },
    /// Counted.
    In,
}

#[derive(Debug, Clone, Copy)]
struct Snap {
    coord: IVec3,
    cref: ChunkRef,
    state: State,
}

/// What the map did this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MapStats {
    /// Chunks in the map.
    pub chunks: usize,
    /// Chunks handed to the worker this frame.
    pub queued: usize,
    /// Chunks waiting on the worker.
    pub pending: usize,
    /// Bricks patched from brick changes this frame.
    pub patched: usize,
    /// The observer dropped changes (the map was rebuilt).
    pub rebuilt: bool,
}

/// A count change of a slot in one chunk (for events: ignition, burn-out).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotDelta {
    /// The slot.
    pub slot: usize,
    /// The chunk.
    pub chunk: IVec3,
    /// Count before and after.
    pub before: u32,
    /// Count after.
    pub after: u32,
    /// Centroid of the slot after (or before, when it fell to 0), metres
    /// in the engine's frame ([`crate::frame::AudioFrame`]).
    pub position: Vec3,
    /// Whether the simulation (not a command) made the change.
    pub by_simulation: bool,
}

/// The sound map (see the module docs).
pub struct SoundMap {
    table: Arc<SlotTable>,
    chunks: BTreeMap<ChunkKey, ChunkSound>,
    snap: Vec<Snap>,
    dims: UVec3,
    worker: Option<Worker>,
    spare: Vec<ChunkCopy>,
    /// Reach in metres.
    pub radius_m: f32,
    /// This frame's statistics.
    pub stats: MapStats,
    /// Slot changes from brick patches this frame (watched slots only).
    pub deltas: Vec<SlotDelta>,
    watched: u32,
    last_origin: IVec3,
    last_centre: Vec3,
    /// The frame's chunk ([`crate::frame::AudioFrame::chunk`]): chunk
    /// `c`'s corner is at `(c - frame_chunk) * CHUNK_M` in the frame.
    frame_chunk: IVec3,
    /// The patch's bricks (looked up only), the ones to recount and
    /// their counts, kept between frames.
    seen: HashSet<IVec3>,
    todo: Vec<(IVec3, ChangeSource)>,
    counts: Vec<BrickCounts>,
}

impl SoundMap {
    /// A map of `table`'s slots within `radius_m`; with `worker`, chunks
    /// are counted on the engine's work pool (`Priority::Frame`).
    pub fn new(table: SlotTable, radius_m: f32, worker: bool) -> Self {
        let table = Arc::new(table);
        Self {
            worker: if worker {
                Worker::start(table.clone())
            } else {
                None
            },
            table,
            chunks: BTreeMap::new(),
            snap: Vec::new(),
            dims: UVec3::ZERO,
            spare: Vec::new(),
            radius_m,
            stats: MapStats::default(),
            deltas: Vec::new(),
            watched: 0,
            last_origin: IVec3::MAX,
            frame_chunk: IVec3::ZERO,
            last_centre: Vec3::splat(f32::MAX),
            seen: HashSet::new(),
            todo: Vec::new(),
            counts: Vec::new(),
        }
    }

    /// The slots.
    pub fn table(&self) -> &SlotTable {
        &self.table
    }

    /// Report count changes of slot `s` in [`SoundMap::deltas`].
    pub fn watch(&mut self, s: usize) {
        if s < MAX_SLOTS {
            self.watched |= 1 << s;
        }
    }

    /// The counted chunks in key order.
    pub fn chunks(&self) -> impl Iterator<Item = (IVec3, &ChunkSound)> {
        self.chunks.iter().map(|(k, c)| (chunk_of(*k), c))
    }

    /// The counted chunks, keyed in column order.
    pub fn chunk_map(&self) -> &BTreeMap<ChunkKey, ChunkSound> {
        &self.chunks
    }

    /// Chunks waiting on the worker.
    pub fn pending(&self) -> usize {
        self.snap
            .iter()
            .filter(|s| matches!(s.state, State::Pending { .. }))
            .count()
    }

    /// Forget everything (a loaded world); the next update recounts.
    pub fn reset(&mut self) {
        self.chunks.clear();
        self.snap.clear();
        self.dims = UVec3::ZERO;
    }

    fn in_reach(&self, coord: IVec3, centre: Vec3) -> bool {
        let mid = ((coord - self.frame_chunk).as_vec3() + 0.5) * CHUNK_M;
        mid.distance(centre) <= self.radius_m + CHUNK_M * 0.87
    }

    /// Bring the map up to date: apply finished counts, patch `changes`
    /// (the observer's, in order; `overflowed` rebuilds everything), and
    /// queue the chunks within reach of `centre` (metres in `frame`)
    /// that streamed in or came into reach. With `wait`, block until
    /// every queued count is done (reports, tests).
    pub fn update(
        &mut self,
        world: &World,
        frame: crate::frame::AudioFrame,
        centre: Vec3,
        changes: &[BrickChange],
        overflowed: bool,
        wait: bool,
    ) {
        self.stats = MapStats::default();
        self.deltas.clear();
        if frame.chunk() != self.frame_chunk {
            // The listener's frame moved: look again at what is in reach.
            self.frame_chunk = frame.chunk();
            self.last_centre = Vec3::splat(f32::MAX);
        }
        let Some(level) = world.levels.first() else {
            return;
        };
        if overflowed {
            self.reset();
            self.stats.rebuilt = true;
        }
        if self.dims != level.dims {
            self.dims = level.dims;
            self.chunks.clear();
            self.snap = vec![
                Snap {
                    coord: IVec3::MAX,
                    cref: ChunkRef::UNLOADED,
                    state: State::Out,
                };
                level.table.len()
            ];
        }
        self.receive(false);
        self.patch_all(world, changes);
        let budget = if wait { usize::MAX } else { JOBS_PER_FRAME };
        self.scan(world, centre, budget);
        if wait {
            while self.pending() > 0 {
                if !self.receive(true) {
                    break;
                }
                self.scan(world, centre, budget);
            }
        }
        self.stats.chunks = self.chunks.len();
        self.stats.pending = self.pending();
    }

    /// Apply finished counts; with `block`, wait for at least one.
    /// Returns false when the worker is gone.
    fn receive(&mut self, block: bool) -> bool {
        let Some(w) = &self.worker else {
            return false;
        };
        let mut got = Vec::new();
        if block {
            // Count what still waits here rather than wait for a worker.
            while w.lane.run_here() {}
            match w.done.recv() {
                Ok(d) => got.push(d),
                Err(_) => return false,
            }
        }
        while let Ok(d) = w.done.try_recv() {
            got.push(d);
        }
        for d in got {
            self.finish(d.key, d.cref, d.sound);
            self.spare.push(d.copy);
        }
        true
    }

    fn slot_index(&self, coord: IVec3) -> usize {
        let d = self.dims.as_ivec3();
        let w = coord.rem_euclid(d);
        (w.x + w.y * d.x + w.z * d.x * d.y) as usize
    }

    fn finish(&mut self, key: ChunkKey, cref: ChunkRef, sound: ChunkSound) {
        let coord = chunk_of(key);
        let i = self.slot_index(coord);
        let Some(s) = self.snap.get_mut(i) else {
            return;
        };
        if s.coord != coord || s.cref != cref {
            return;
        }
        match s.state {
            State::Pending { dirty: false } => {
                s.state = State::In;
                self.chunks.insert(
                    key,
                    ChunkSound {
                        cref: Some(cref),
                        ..sound
                    },
                );
            }
            // Changed while counting: count again.
            State::Pending { dirty: true } => s.state = State::Out,
            _ => {}
        }
    }

    /// Recount the bricks of `changes` and the ones below them: each
    /// brick once (a recount reads the world, which does not change
    /// meanwhile, so a second one finds the counts of the first), counted
    /// in parallel, applied in the order of the changes (a fire's 3,900
    /// changed bricks a tick took 3 ms on the main thread).
    fn patch_all(&mut self, world: &World, changes: &[BrickChange]) {
        let mut todo = std::mem::take(&mut self.todo);
        todo.clear();
        self.seen.clear();
        for change in changes {
            for b in [change.brick, change.brick - IVec3::Y] {
                if !self.seen.insert(b) {
                    continue;
                }
                let coord = b.div_euclid(IVec3::splat(CHUNK_BRICKS as i32));
                let i = self.slot_index(coord);
                let Some(s) = self.snap.get_mut(i) else {
                    continue;
                };
                if s.coord != coord {
                    continue;
                }
                match s.state {
                    State::Pending { .. } => s.state = State::Pending { dirty: true },
                    State::Out => {}
                    State::In => todo.push((b, change.source)),
                }
            }
        }
        let mut counts = std::mem::take(&mut self.counts);
        {
            let table = &*self.table;
            let count = |&(b, _): &(IVec3, ChangeSource)| {
                let mut c = [0u16; MAX_SLOTS];
                with_brick(world, b, |data| {
                    with_brick(world, b + IVec3::Y, |above| {
                        count_brick(table, data, above, &mut c);
                    });
                });
                c
            };
            // On the front tier while the pool is idle; else here (a
            // parallel loop would wait behind busy units, or for a core).
            let pool = lithium_core::work::engine();
            if pool.idle_everywhere() {
                pool.rayon(lithium_core::work::Priority::Frame)
                    .install(|| todo.par_iter().map(count).collect_into_vec(&mut counts));
            } else {
                counts.clear();
                counts.extend(todo.iter().map(count));
            }
        }
        for (&(b, source), c) in todo.iter().zip(&counts) {
            self.apply(b, c, source);
        }
        self.todo = todo;
        self.counts = counts;
    }

    /// Set brick `b`'s counts to `c` (a change from `source`), noting the
    /// watched slots that changed.
    fn apply(&mut self, b: IVec3, c: &BrickCounts, source: ChangeSource) {
        let coord = b.div_euclid(IVec3::splat(CHUNK_BRICKS as i32));
        let Some(cs) = self.chunks.get_mut(&key_of(coord)) else {
            return;
        };
        let local = (b - coord * CHUNK_BRICKS as i32).as_uvec3();
        let index = brick_index(local.x, local.y, local.z) as u16;
        let before = cs.counts;
        cs.set_brick(index, c);
        self.stats.patched += 1;
        let mut changed = self.watched & (cs.nonzero | before_mask(&before));
        while changed != 0 {
            let slot = changed.trailing_zeros() as usize;
            changed &= changed - 1;
            if before[slot] != cs.counts[slot] {
                let rel = coord - self.frame_chunk;
                let position = if cs.counts[slot] > 0 {
                    cs.centroid(slot, rel)
                } else {
                    (rel.as_vec3() + 0.5) * CHUNK_M
                };
                self.deltas.push(SlotDelta {
                    slot,
                    chunk: coord,
                    before: before[slot],
                    after: cs.counts[slot],
                    position,
                    by_simulation: source != ChangeSource::Command,
                });
            }
        }
    }

    /// Queue new and changed chunks within reach; drop what left it.
    fn scan(&mut self, world: &World, centre: Vec3, budget: usize) {
        let level = &world.levels[0];
        let moved = centre.distance(self.last_centre) > 1.0 || level.origin != self.last_origin;
        if moved {
            self.last_centre = centre;
            self.last_origin = level.origin;
            let (dims, snap) = (self.dims.as_ivec3(), &self.snap);
            let radius = self.radius_m + CHUNK_M * 0.87;
            let fc = self.frame_chunk;
            self.chunks.retain(|k, _| {
                let c = chunk_of(*k);
                let w = c.rem_euclid(dims);
                let i = (w.x + w.y * dims.x + w.z * dims.x * dims.y) as usize;
                snap.get(i).is_some_and(|s| s.coord == c)
                    && (((c - fc).as_vec3() + 0.5) * CHUNK_M).distance(centre) <= radius
            });
        }
        let r_chunks = (self.radius_m / CHUNK_M).ceil() as i32 + 1;
        let mid = (centre / CHUNK_M).floor().as_ivec3() + self.frame_chunk;
        let lo = (mid - r_chunks).max(level.origin);
        let hi = (mid + r_chunks + 1).min(level.max_chunk());
        let mut queued = 0;
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let coord = IVec3::new(x, y, z);
                    let i = self.slot_index(coord);
                    let cref = level.table[i];
                    let reach = self.in_reach(coord, centre);
                    let s = self.snap[i];
                    let same = s.coord == coord && s.cref == cref;
                    if !reach || matches!(cref.kind(), ChunkRefKind::Unloaded) {
                        if s.state != State::Out || !same {
                            if s.state == State::In {
                                self.chunks.remove(&key_of(s.coord));
                            }
                            self.snap[i] = Snap {
                                coord,
                                cref,
                                state: State::Out,
                            };
                        }
                        continue;
                    }
                    if same && s.state != State::Out {
                        continue;
                    }
                    if s.state == State::In && s.coord != coord {
                        self.chunks.remove(&key_of(s.coord));
                    }
                    let work = matches!(
                        cref.kind(),
                        ChunkRefKind::Pool(_) | ChunkRefKind::Uniform(_)
                    );
                    if queued >= budget && work {
                        // Next frame.
                        self.snap[i] = Snap {
                            coord,
                            cref,
                            state: State::Out,
                        };
                        continue;
                    }
                    self.count_chunk(world, coord, cref, i);
                    if work {
                        queued += 1;
                    }
                }
            }
        }
        self.stats.queued = queued;
    }

    fn count_chunk(&mut self, world: &World, coord: IVec3, cref: ChunkRef, i: usize) {
        let key = key_of(coord);
        match cref.kind() {
            ChunkRefKind::Pool(_) => {
                let mut copy = self.spare.pop().unwrap_or_default();
                copy.take(world, coord, cref);
                self.snap[i] = Snap {
                    coord,
                    cref,
                    state: State::Pending { dirty: false },
                };
                let job = Job { key, cref, copy };
                match self.worker.as_ref() {
                    Some(w) => {
                        if let Err(job) = w.lane.submit(job) {
                            let sound = count_copy(&self.table, &job.copy);
                            self.spare.push(job.copy);
                            self.finish(key, cref, sound);
                        }
                    }
                    None => {
                        let sound = count_copy(&self.table, &job.copy);
                        self.spare.push(job.copy);
                        self.finish(key, cref, sound);
                    }
                }
            }
            ChunkRefKind::Uniform(m) => {
                let sound = self.count_uniform(world, coord, m);
                self.snap[i] = Snap {
                    coord,
                    cref,
                    state: State::In,
                };
                if sound.nonzero != 0 {
                    self.chunks.insert(
                        key,
                        ChunkSound {
                            cref: Some(cref),
                            ..sound
                        },
                    );
                }
            }
            ChunkRefKind::Empty | ChunkRefKind::Unloaded => {
                self.snap[i] = Snap {
                    coord,
                    cref,
                    state: State::In,
                };
            }
        }
    }

    fn count_uniform(&self, world: &World, coord: IVec3, m: u8) -> ChunkSound {
        let mut sound = ChunkSound::default();
        let mut c = [0u16; MAX_SLOTS];
        let mut top = [0u16; MAX_SLOTS];
        count_brick(
            &self.table,
            BrickData::Uniform(m),
            BrickData::Uniform(m),
            &mut c,
        );
        let interior = c.iter().any(|&n| n > 0);
        // Under a closed uniform chunk nothing is a surface.
        let closed_above = match world.chunk_ref(0, coord + IVec3::Y).kind() {
            ChunkRefKind::Uniform(a) => !self.table.open[a as usize],
            _ => false,
        };
        if !interior && closed_above {
            return sound;
        }
        for z in 0..CHUNK_BRICKS {
            for x in 0..CHUNK_BRICKS {
                if interior {
                    for y in 0..CHUNK_BRICKS - 1 {
                        sound.set_brick(brick_index(x, y, z) as u16, &c);
                    }
                }
                // The top row may be a surface.
                let y = CHUNK_BRICKS - 1;
                let gb = coord * CHUNK_BRICKS as i32 + IVec3::new(x as i32, y as i32, z as i32);
                with_brick(world, gb + IVec3::Y, |above| {
                    count_brick(&self.table, BrickData::Uniform(m), above, &mut top);
                });
                sound.set_brick(brick_index(x, y, z) as u16, &top);
            }
        }
        sound
    }
}

fn before_mask(c: &[u32; MAX_SLOTS]) -> u32 {
    c.iter()
        .enumerate()
        .fold(0, |m, (s, &n)| if n > 0 { m | 1 << s } else { m })
}

/// Call `f` with level 0 brick `gb` (global brick coordinate) as counting
/// data.
pub fn with_brick<R>(world: &World, gb: IVec3, f: impl FnOnce(BrickData<'_>) -> R) -> R {
    let coord = gb.div_euclid(IVec3::splat(CHUNK_BRICKS as i32));
    let local = (gb - coord * CHUNK_BRICKS as i32).as_uvec3();
    let r = world.brick_ref(0, coord, brick_index(local.x, local.y, local.z));
    match r.kind() {
        BrickRefKind::Empty => f(BrickData::Empty),
        BrickRefKind::Uniform(m) => f(BrickData::Uniform(m)),
        BrickRefKind::Pool(i) => f(BrickData::Voxels(&world.brick_data(i).voxels)),
    }
}
