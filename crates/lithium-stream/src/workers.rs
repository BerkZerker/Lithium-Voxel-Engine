//! Chunk generation on the engine's work pool: a lane of
//! [`Priority::Terrain`] requests.
//!
//! Requests go to the lane in the order the streamer pops them (nearest
//! first) and start in that order; results come back through a bounded
//! channel, both with the in-flight cap as capacity, so neither side
//! blocks and submitting a request allocates nothing (a spawned job per
//! chunk boxed a closure every time). Each worker of the lane keeps one
//! `ChunkBuilder` (256 KB) between requests, and packed chunks are
//! recycled through a free list so steady-state streaming does not
//! allocate brick vectors. A coarse chunk over edited level 0 chunks
//! comes with the inputs of its derivation: the worker generates the
//! chunks under it too and patches it.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};

use glam::IVec3;
use lithium_core::consts::MAX_LEVELS;
use lithium_core::work::{Lane, Priority, WorkPool};
use lithium_core::{ChunkKind, CoarseDerive, PackedChunk, World};
use lithium_gen::{ChunkBuilder, ChunkGenerator, generate_packed_into};

/// What a worker produced for one request.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// The chunk (boxed so the channel moves a pointer; boxes are
    /// recycled), and what kind it turned out to be.
    Generated(Box<PackedChunk>, ChunkKind, Derived),
    /// The chunk had left its level's window before generation started.
    Cancelled,
}

/// What a derivation read and changed (all zero for a plain chunk).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Derived {
    /// [`CoarseDerive::fingerprint`] of the inputs (0: none).
    pub fingerprint: u64,
    /// The bricks that differ from the generator's chunk.
    pub bricks: [u64; 8],
}

/// A finished request.
#[derive(Debug)]
pub(crate) struct Finished {
    pub level: usize,
    pub coord: IVec3,
    pub outcome: Outcome,
}

/// State the requests read: each level's current window (for
/// cancellation) and the packed-chunk free list.
struct Shared {
    /// Per level, the window origin chunk. Written by the streamer after
    /// every recentre, read by the requests with relaxed ordering: a torn
    /// read only makes one cancellation decision wrong, and the streamer
    /// re-validates every result before inserting it.
    origins: Vec<[AtomicI32; 3]>,
    /// Per level, the window size (`MAX_LEVELS` of them, 0 past the
    /// world's levels), written with the origins: a reshaped window
    /// ([`Workers::publish_windows`]).
    dims: Vec<[AtomicI32; 3]>,
    // The boxes themselves are what is recycled: results travel through
    // the channel as boxes, so reusing them keeps streaming allocation free.
    #[allow(clippy::vec_box)]
    recycled: Mutex<Vec<Box<PackedChunk>>>,
    max_recycled: usize,
}

impl Shared {
    fn in_window(&self, level: usize, c: IVec3) -> bool {
        let o = &self.origins[level];
        let origin = IVec3::new(
            o[0].load(Ordering::Relaxed),
            o[1].load(Ordering::Relaxed),
            o[2].load(Ordering::Relaxed),
        );
        let d = &self.dims[level];
        let dims = IVec3::new(
            d[0].load(Ordering::Relaxed),
            d[1].load(Ordering::Relaxed),
            d[2].load(Ordering::Relaxed),
        );
        let rel = c - origin;
        rel.cmpge(IVec3::ZERO).all() && rel.cmplt(dims).all()
    }

    fn take_packed(&self) -> Box<PackedChunk> {
        self.recycled
            .lock()
            .ok()
            .and_then(|mut v| v.pop())
            .unwrap_or_default()
    }
}

/// One chunk to generate, and derive when it comes with inputs.
#[derive(Debug)]
struct Request {
    level: usize,
    lod: u8,
    coord: IVec3,
    derive: Option<Box<CoarseDerive>>,
}

/// A worker's state, kept between requests: the 256 KB builder and the
/// chunks a derivation generates under the one it derives.
struct Scratch {
    builder: ChunkBuilder,
    under: Vec<PackedChunk>,
}

/// Generate (and derive) one request.
fn handle(
    generator: &dyn ChunkGenerator,
    shared: &Shared,
    s: &mut Scratch,
    r: Request,
) -> Finished {
    let Request {
        level,
        lod,
        coord,
        derive,
    } = r;
    let outcome = if shared.in_window(level, coord) {
        let mut packed = shared.take_packed();
        let builder = &mut s.builder;
        let mut kind = generate_packed_into(generator, lod, coord, builder, &mut packed);
        let mut derived = Derived::default();
        if let Some(d) = derive {
            derived.fingerprint = d.fingerprint();
            derived.bricks = d.derive(
                &mut |lod, c, out| {
                    generate_packed_into(generator, lod, c, builder, out);
                },
                &mut s.under,
                &mut packed,
            );
            kind = packed.kind();
        }
        Outcome::Generated(packed, kind, derived)
    } else {
        Outcome::Cancelled
    };
    Finished {
        level,
        coord,
        outcome,
    }
}

/// The streamer's lane on the work pool and its result channel.
pub(crate) struct Workers {
    lane: Lane<Request>,
    rx: Receiver<Finished>,
    shared: Arc<Shared>,
}

impl Workers {
    /// Requests generated with `generator` on `work`'s terrain lane, at
    /// most `runners` at once (0: the tier's threads); at most
    /// `capacity` requests may be outstanding.
    pub(crate) fn new(
        generator: Arc<dyn ChunkGenerator>,
        work: &WorkPool,
        runners: usize,
        capacity: usize,
        world: &World,
    ) -> Self {
        let (tx, rx) = sync_channel(capacity.max(1));
        let zero = || std::array::from_fn(|_| AtomicI32::new(0));
        let shared = Arc::new(Shared {
            origins: (0..MAX_LEVELS).map(|_| zero()).collect(),
            dims: (0..MAX_LEVELS).map(|_| zero()).collect(),
            recycled: Mutex::new(Vec::with_capacity(capacity)),
            max_recycled: capacity,
        });
        let read = Arc::clone(&shared);
        let lane = work.lane(
            Priority::Terrain,
            runners,
            capacity.max(1),
            || Scratch {
                builder: ChunkBuilder::new(),
                under: Vec::new(),
            },
            move |s: &mut Scratch, r: Request| {
                let done = handle(generator.as_ref(), &read, s, r);
                // The receiver is gone only when the streamer was dropped.
                let _ = tx.send(done);
            },
        );
        let workers = Self { lane, rx, shared };
        workers.publish_windows(world);
        workers
    }

    /// Run at most `n` requests at once (0: the tier's threads).
    pub(crate) fn set_runners(&self, n: usize) {
        self.lane.set_runners(n);
    }

    /// Tell the requests where the windows are now and how large.
    pub(crate) fn publish_windows(&self, world: &World) {
        let put = |a: &[AtomicI32; 3], v: IVec3| {
            for (a, v) in a.iter().zip(v.to_array()) {
                a.store(v, Ordering::Relaxed);
            }
        };
        for (li, (o, d)) in self
            .shared
            .origins
            .iter()
            .zip(&self.shared.dims)
            .enumerate()
        {
            match world.levels.get(li) {
                Some(l) => {
                    put(o, l.origin);
                    put(d, l.dims.as_ivec3());
                }
                None => put(d, IVec3::ZERO),
            }
        }
    }

    /// Queue chunk `coord` of `level` (LOD `lod`) on the lane, derived
    /// from `derive` when given. Returns false (and queues nothing) if
    /// `capacity` requests already wait, which the caller's in-flight cap
    /// rules out. Allocation free.
    pub(crate) fn submit(
        &self,
        level: usize,
        lod: u8,
        coord: IVec3,
        derive: Option<Box<CoarseDerive>>,
    ) -> bool {
        self.lane
            .submit(Request {
                level,
                lod,
                coord,
                derive,
            })
            .is_ok()
    }

    /// A finished request, if one is waiting. Never blocks.
    pub(crate) fn try_recv(&self) -> Option<Finished> {
        self.rx.try_recv().ok()
    }

    /// Return a packed chunk's allocations to the requests.
    pub(crate) fn recycle(&self, packed: Box<PackedChunk>) {
        if let Ok(mut v) = self.shared.recycled.lock()
            && v.len() < self.shared.max_recycled
        {
            v.push(packed);
        }
    }
}
