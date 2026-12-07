//! Lithium world streaming (ARCHITECTURE §8).
//!
//! A [`Streamer`] keeps every clipmap level of a [`lithium_core::World`]
//! filled around a moving camera. Each frame it recentres the windows
//! (evicting what left them), queues the chunks that became required in
//! distance order, generates them on the engine's work pool (a terrain
//! lane, nearest first; each worker with its own
//! [`lithium_gen::ChunkBuilder`]), and inserts the finished
//! chunks on the caller's thread within a per-frame budget. The caller's
//! thread never waits on generation.
//!
//! [`StreamerConfig`] holds the budgets (in-flight cap, inserts per frame,
//! chunks generated at once, pool-full back-off); [`StreamerStats`] reports what the
//! last update did for the overlay and benchmarks. Edited chunks that left
//! a window are restored from the world's edited store instead of being
//! regenerated.
//!
//! The streamer is its own crate (not a module of `lithium-app`) so it can
//! be tested headless and reused by tools; it depends only on `core` and
//! `gen`.

#![warn(missing_docs)]
#![warn(unreachable_pub)]

mod requests;
mod streamer;
mod workers;

use lithium_core::consts::MAX_LEVELS;

pub use requests::priority;
pub use streamer::Streamer;

/// Tuning knobs of a [`Streamer`].
#[derive(Debug, Clone, PartialEq)]
pub struct StreamerConfig {
    /// Chunks submitted to the workers and not yet inserted (or dropped).
    /// Bounds the memory held in generated-but-not-inserted chunks and
    /// the work wasted when the camera turns away. Submissions happen
    /// once per update, so this also caps throughput at `max_in_flight`
    /// chunks per frame: 96 limited a 50 m/s flight at ~100 fps to ~9.6k
    /// chunks/s and the initial fill took 15 s; 256 fills the default
    /// view in 2 s. 512 unit b: a 31-wide cube's slabs are 961 chunks, a
    /// 50 m/s flight needs about 22.5k chunks/s, and 256 at 60 fps gave
    /// 15.4k/s (the flight held 349k bricks against 460k with 512).
    pub max_in_flight: usize,
    /// Mixed chunks (the ones that allocate bricks) inserted per
    /// [`Streamer::update`]; the rest stay queued for later frames.
    pub max_inserts_per_frame: usize,
    /// Empty and uniform chunks inserted per update. They only write a
    /// table slot, so the cap is generous.
    pub max_trivial_inserts_per_frame: usize,
    /// Chunks generated at once at most, on the work pool's back tier
    /// (`lithium_core::work`); 0: as many as the tier has threads. The
    /// tier's OS priority is the pool's
    /// (`lithium_core::work::PoolConfig::lower_back`).
    pub worker_threads: usize,
}

impl Default for StreamerConfig {
    fn default() -> Self {
        Self {
            max_in_flight: 512,
            max_inserts_per_frame: 32,
            max_trivial_inserts_per_frame: 1024,
            worker_threads: 0,
        }
    }
}

/// What the streamer did in the last [`Streamer::update`], for the overlay
/// and benchmarks.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StreamerStats {
    /// Required chunks not yet submitted (including ones a full pool
    /// holds back). Requests are window slots, so this counts no
    /// chunk twice and none outside its window; it may include chunks
    /// loaded or still generating since (checked when popped).
    pub queued: usize,
    /// Chunks being generated on the workers.
    pub in_flight: usize,
    /// Generated chunks waiting for an insertion budget.
    pub ready: usize,
    /// Chunks inserted (all kinds).
    pub inserted_last_frame: usize,
    /// Mixed chunks inserted (the budgeted kind).
    pub inserted_mixed_last_frame: usize,
    /// Window slots that left a window (their chunks were freed).
    pub evicted_last_frame: usize,
    /// Whether the mixed insert budget was used up with chunks left over.
    pub insert_budget_hit: bool,
    /// Whether the brick or chunk pool is full: the farthest chunks stay
    /// unloaded until room appears.
    pub pool_full: bool,
    /// Main-thread time spent in the last update, in milliseconds.
    pub update_ms: f32,
    /// Per level: slots that are not `UNLOADED`.
    pub per_level_loaded: [u32; MAX_LEVELS],
    /// Per level: slots in the window.
    pub per_level_total: [u32; MAX_LEVELS],
    /// Number of valid entries in the per-level arrays.
    pub level_count: usize,
    /// Chunks generated since the streamer started.
    pub generated_total: u64,
    /// Chunks inserted since the streamer started.
    pub inserted_total: u64,
    /// Requests skipped by a worker because the chunk had left its window.
    pub cancelled_total: u64,
    /// Chunks sent back to the queue because a pool was full.
    pub pool_full_total: u64,
    /// Chunks evicted last frame to make room for nearer ones.
    pub evicted_for_room_last_frame: usize,
    /// Chunks evicted to make room since the streamer started.
    pub evicted_for_room_total: u64,
    /// Edited level 0 chunks restored from the world's edited store
    /// (generated, then patched with their deltas).
    pub restored_total: u64,
    /// Coarse chunks derived from the edited level 0 chunks under them.
    pub derived_total: u64,
    /// Derived coarse chunks generated again because the level 0 chunks
    /// under them changed while they were on a worker.
    pub derive_stale_total: u64,
}

impl StreamerStats {
    /// Whether every slot of every level is loaded.
    pub fn fully_loaded(&self) -> bool {
        (0..self.level_count).all(|i| self.per_level_loaded[i] == self.per_level_total[i])
    }
}

/// Everything most users of the crate need.
pub mod prelude {
    pub use crate::{Streamer, StreamerConfig, StreamerStats};
}
