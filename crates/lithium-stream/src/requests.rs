//! The queue of required-but-unloaded chunks, nearest first.
//!
//! A request is one bit per window slot, so the queue holds no stale or
//! duplicate entries and re-keying it for a new camera costs nothing per
//! entry: the order is produced on demand by walking each level's window
//! in rings around the camera (`shell`), one `(ring, level)` group at a
//! time, exactly the order sorting every entry by [`priority`] gives.

mod shell;
#[cfg(test)]
mod tests;

use glam::{IVec3, Vec3};
use lithium_core::Level;
use lithium_core::consts::MAX_LEVELS;
use lithium_core::coords::chunk_size_m;

/// A chunk to generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    /// Sort key from [`priority`]; smaller is more urgent.
    pub key: u64,
    /// Level index.
    pub level: usize,
    /// Level-local chunk coordinate.
    pub coord: IVec3,
}

impl Request {
    /// The total order requests pop: [`priority`], then level, then `z,
    /// y, x` (exactly equal keys were in no particular order before).
    fn order(&self) -> (u64, usize, i32, i32, i32) {
        (
            self.key,
            self.level,
            self.coord.z,
            self.coord.y,
            self.coord.x,
        )
    }
}

/// Distance in metres from `camera` to the box of chunk `coord` at
/// `lod` (0 inside it): the distance field of [`priority`].
fn box_distance(camera: Vec3, lod: u8, coord: IVec3) -> f32 {
    let size = chunk_size_m(lod);
    let min = coord.as_vec3() * size;
    let max = min + size;
    (min - camera).max(camera - max).max(Vec3::ZERO).length()
}

/// Priority of chunk `coord` at `lod` for a camera at `camera` (metres);
/// smaller is more urgent.
///
/// Chunks are banded into *rings* by their distance to the camera in units
/// of their own level's chunk size, then ordered by ring, then by level
/// (finer first), then by exact distance. Every level therefore fills
/// outwards from the camera at the same pace in chunks, which means the
/// coarse levels cover ground (and the horizon) much faster per chunk,
/// and the coarse chunk under a region is always requested before the
/// finer chunks inside it, so the tracer's coarser-level fallback over
/// unloaded chunks has data to show.
pub fn priority(camera: Vec3, lod: u8, coord: IVec3) -> u64 {
    const _: () = assert!(MAX_LEVELS <= 8, "the level is a 3-bit field");
    let dist = box_distance(camera, lod, coord);
    let ring = (dist / chunk_size_m(lod)) as u64;
    (ring << 35) | ((lod as u64 & 7) << 32) | dist.to_bits() as u64
}

/// The ring field of a [`priority`] key.
fn ring_of(key: u64) -> u64 {
    key >> 35
}

/// The distance field of a [`priority`] key, in metres.
fn dist_of(key: u64) -> f32 {
    f32::from_bits(key as u32)
}

/// One level's requested slots.
#[derive(Debug)]
struct LevelBits {
    lod: u8,
    dims: IVec3,
    /// The window at the last re-key ([`RequestQueue::prepare`]).
    origin: IVec3,
    /// A bit per toroidal table slot ([`Level::slot_of`]).
    bits: Vec<u64>,
    /// Set bits per `(y, z)` row of slots: the ring walk skips empty rows.
    rows: Vec<u16>,
    /// A lower bound on the distance from the key camera of every chunk
    /// pushed since the last re-key (scratch for the bound in `prepare`).
    pushed_min: f32,
    /// No requested chunk is in a ring below this one, for the key
    /// camera; `u32::MAX` when nothing is requested.
    start_ring: u32,
    /// No window chunk is in a ring above this one.
    max_ring: u32,
    /// Position in [`RequestQueue::order`].
    rank: usize,
}

impl LevelBits {
    fn new(level: &Level) -> Self {
        let dims = level.dims.as_ivec3();
        Self {
            lod: level.lod,
            dims,
            origin: level.origin,
            bits: vec![0; level.table.len().div_ceil(64)],
            rows: vec![0; (dims.y * dims.z) as usize],
            pushed_min: f32::INFINITY,
            start_ring: u32::MAX,
            max_ring: 0,
            rank: 0,
        }
    }

    fn is_set(&self, slot: usize) -> bool {
        self.bits[slot / 64] & (1 << (slot % 64)) != 0
    }

    /// Set `slot`'s bit; true if it was clear.
    fn set(&mut self, slot: usize) -> bool {
        let (w, b) = (slot / 64, 1u64 << (slot % 64));
        if self.bits[w] & b != 0 {
            return false;
        }
        self.bits[w] |= b;
        self.rows[slot / self.dims.x as usize] += 1;
        true
    }

    /// Clear `slot`'s bit; true if it was set.
    fn unset(&mut self, slot: usize) -> bool {
        let (w, b) = (slot / 64, 1u64 << (slot % 64));
        if self.bits[w] & b == 0 {
            return false;
        }
        self.bits[w] &= !b;
        self.rows[slot / self.dims.x as usize] -= 1;
        true
    }

    /// [`Level::slot_of`] for this window's dims.
    fn slot_of(&self, c: IVec3) -> usize {
        let d = self.dims;
        let w = c.rem_euclid(d);
        (w.x + w.y * d.x + w.z * d.x * d.y) as usize
    }
}

/// Required chunks not yet submitted: a set of window slots per level.
///
/// They pop in [`priority`] order for the *key camera*, the camera of the
/// last [`RequestQueue::prepare`] that followed a [`RequestQueue::push`]
/// (pushes come with every window move, so the order lags the camera by
/// at most one level 0 chunk crossing). Popping walks the windows ring by
/// ring from a lower bound on each level's nearest request and sorts one
/// `(ring, level)` group at a time, so a re-key costs a bound per level
/// instead of a key per entry (re-keying the 120k-entry vector of the
/// 31-wide cubes took up to 1 ms of every frame a window moved).
#[derive(Debug)]
pub(crate) struct RequestQueue {
    levels: Vec<LevelBits>,
    /// Level indices by `(lod, index)`: the group order within a ring.
    order: Vec<usize>,
    /// Set bits over all levels.
    count: usize,
    /// The camera the order is computed for.
    camera: Vec3,
    /// Pushed since the last prepare.
    dirty: bool,
    /// The walk's cursor: every group before `(ring, order[next])` is
    /// popped or in `group`.
    ring: u32,
    next: usize,
    /// The current group, most urgent last.
    group: Vec<Request>,
}

impl RequestQueue {
    /// An empty queue for `levels` (whose count, lods and window sizes
    /// stay fixed for the queue's life).
    pub(crate) fn new(levels: &[Level]) -> Self {
        let mut order: Vec<usize> = (0..levels.len()).collect();
        order.sort_by_key(|&li| (levels[li].lod & 7, li));
        let mut bits: Vec<LevelBits> = levels.iter().map(LevelBits::new).collect();
        for (rank, &li) in order.iter().enumerate() {
            bits[li].rank = rank;
        }
        Self {
            levels: bits,
            order,
            count: 0,
            camera: Vec3::ZERO,
            dirty: false,
            ring: 0,
            next: 0,
            group: Vec::new(),
        }
    }

    /// Request chunk `coord` of level `li` (`levels` are the world's
    /// current windows); ordered at the next [`RequestQueue::prepare`].
    /// A chunk outside its window is ignored: it is required again when
    /// it re-enters (`RecenterDelta::required`).
    pub(crate) fn push(&mut self, levels: &[Level], li: usize, coord: IVec3) {
        // Any push re-keys at the next prepare, as the sorted queue did.
        self.dirty = true;
        if !levels[li].contains(coord) {
            return;
        }
        let b = &mut self.levels[li];
        // Also when the bit is set already: it may have been set for the
        // chunk that left this slot, which bounds nothing here.
        b.pushed_min = b.pushed_min.min(box_distance(self.camera, b.lod, coord));
        let slot = b.slot_of(coord);
        if b.set(slot) {
            self.count += 1;
        }
    }

    /// Requested chunks.
    pub(crate) fn len(&self) -> usize {
        self.count
    }

    /// True if nothing is requested.
    pub(crate) fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// If something was pushed since the last call: make `camera` the key
    /// camera and restart the walk from a lower bound on each level's
    /// nearest request. `levels` are the windows the pushes were made
    /// against. Allocation free; `O(levels + group)`.
    pub(crate) fn prepare(&mut self, camera: Vec3, levels: &[Level]) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        assert_eq!(
            levels.len(),
            self.levels.len(),
            "a request queue serves one world's level layout"
        );
        // 1. Bound the distance from the old key camera of every request
        //    not yet popped: pushed since, in the current group, or in a
        //    ring the walk has not reached (`pushed_min` holds the bound).
        for b in &mut self.levels {
            if b.start_ring != u32::MAX {
                let r_next = b
                    .start_ring
                    .max(self.ring.saturating_add((b.rank < self.next) as u32));
                b.pushed_min = b.pushed_min.min(r_next as f32 * chunk_size_m(b.lod));
            }
        }
        for r in &self.group {
            let b = &mut self.levels[r.level];
            b.pushed_min = b.pushed_min.min(dist_of(r.key));
        }
        // 2. Move it to the new camera: the box distance changes by at most
        //    the camera's move; the margin covers the keys' f32 rounding.
        let delta = (camera - self.camera).length();
        self.camera = camera;
        let mut first = u32::MAX;
        for (b, level) in self.levels.iter_mut().zip(levels) {
            debug_assert!(
                b.lod == level.lod && b.dims == level.dims.as_ivec3(),
                "a request queue serves one world's level layout"
            );
            b.origin = level.origin;
            b.max_ring = shell::max_ring(camera, b);
            let bound = std::mem::replace(&mut b.pushed_min, f32::INFINITY);
            b.start_ring = if bound.is_infinite() {
                u32::MAX
            } else {
                let lo = bound - delta - (1e-4 * (bound + delta) + 1e-3);
                if lo > 0.0 {
                    ((lo / chunk_size_m(b.lod)) as u32).min(b.max_ring + 1)
                } else {
                    0
                }
            };
            first = first.min(b.start_ring);
        }
        self.group.clear();
        self.ring = if first == u32::MAX { 0 } else { first };
        self.next = 0;
    }

    /// The most urgent request (call [`RequestQueue::prepare`] after
    /// pushing).
    pub(crate) fn pop(&mut self) -> Option<Request> {
        debug_assert!(!self.dirty, "prepare after push");
        loop {
            if let Some(r) = self.group.pop() {
                let b = &mut self.levels[r.level];
                let slot = b.slot_of(r.coord);
                if b.unset(slot) {
                    self.count -= 1;
                }
                return Some(r);
            }
            if self.count == 0 {
                return None;
            }
            if !self.fill_group() {
                // Unreachable while the bounds hold: walk every ring again.
                debug_assert!(false, "the request walk missed {} chunks", self.count);
                log::warn!(
                    "streamer: the request walk missed {} chunks; walking again",
                    self.count
                );
                for b in &mut self.levels {
                    b.start_ring = 0;
                }
                (self.ring, self.next) = (0, 0);
                if !self.fill_group() {
                    return None;
                }
            }
        }
    }

    /// Walk to the next non-empty `(ring, lod)` group and sort it into
    /// `group`, most urgent last. False when every ring was walked.
    fn fill_group(&mut self) -> bool {
        loop {
            if self.next == self.order.len() {
                self.ring += 1;
                self.next = 0;
            }
            if self.next == 0 {
                // Skip the rings below every level's start.
                let (mut lo, mut hi) = (u32::MAX, 0);
                for b in &self.levels {
                    if b.start_ring <= b.max_ring {
                        lo = lo.min(b.start_ring);
                        hi = hi.max(b.max_ring);
                    }
                }
                self.ring = self.ring.max(lo);
                if lo == u32::MAX || self.ring > hi {
                    return false;
                }
            }
            let class = self.levels[self.order[self.next]].lod & 7;
            while let Some(&li) = self.order.get(self.next) {
                let b = &self.levels[li];
                if b.lod & 7 != class {
                    break;
                }
                if (b.start_ring..=b.max_ring).contains(&self.ring) {
                    shell::collect(self.camera, li, b, self.ring, &mut self.group);
                }
                self.next += 1;
            }
            if !self.group.is_empty() {
                self.group
                    .sort_unstable_by_key(|r| std::cmp::Reverse(r.order()));
                return true;
            }
        }
    }

    /// Forget everything, keeping the allocations.
    pub(crate) fn clear(&mut self) {
        for b in &mut self.levels {
            b.bits.fill(0);
            b.rows.fill(0);
            b.pushed_min = f32::INFINITY;
            b.start_ring = u32::MAX;
        }
        self.count = 0;
        self.group.clear();
        (self.ring, self.next) = (0, 0);
    }
}
