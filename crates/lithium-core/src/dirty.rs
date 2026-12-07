//! What the GPU mirror must re-upload (§4.5).

use glam::IVec3;

/// Changed bricks kept for [`DirtyTracker::take_changed_bricks`] before
/// the list is dropped and reported as overflowed (a consumer then treats
/// everything as changed).
pub const MAX_CHANGED_BRICKS: usize = 1 << 16;

/// A set of pool indices: a bitset for membership and a list for
/// iteration, so inserting is a bit test and clearing costs the members
/// (the water's write-back marks thousands of bricks a tick).
#[derive(Debug, Clone, Default)]
pub struct IndexSet {
    bits: Vec<u64>,
    list: Vec<u32>,
}

impl IndexSet {
    /// Add `i` (no-op if present).
    #[inline]
    pub fn insert(&mut self, i: u32) {
        let w = (i >> 6) as usize;
        if w >= self.bits.len() {
            self.bits.resize(w + 1, 0);
        }
        let bit = 1u64 << (i & 63);
        if self.bits[w] & bit == 0 {
            self.bits[w] |= bit;
            self.list.push(i);
        }
    }

    /// Whether `i` is in the set.
    pub fn contains(&self, i: &u32) -> bool {
        self.bits
            .get((*i >> 6) as usize)
            .is_some_and(|w| w >> (*i & 63) & 1 != 0)
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Members, in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &u32> {
        self.list.iter()
    }

    /// Remove every member, keeping allocations.
    pub fn clear(&mut self) {
        for &i in &self.list {
            self.bits[(i >> 6) as usize] = 0;
        }
        self.list.clear();
    }
}

/// Dirty sets for bricks, chunks and level table slots. Producers (edits,
/// generation, eviction) mark; the GPU mirror reads and then clears.
#[derive(Debug, Clone, Default)]
pub struct DirtyTracker {
    /// Brick pool indices whose contents changed.
    pub bricks: IndexSet,
    /// Chunk pool indices whose contents changed.
    pub chunks: IndexSet,
    /// Per level, a bitset over table slots whose `ChunkRef` changed.
    slots: Vec<Vec<u64>>,
    /// Per level, whether any bit in `slots` is set.
    level_dirty: Vec<bool>,
    /// Content changes by coordinate (level, global brick coordinate),
    /// recorded only while `record_changed` is on: what a renderer cache
    /// keyed by coordinate must forget (radiance cache). Streaming is not
    /// a change.
    changed: Vec<(u8, IVec3)>,
    record_changed: bool,
    changed_overflow: bool,
}

impl DirtyTracker {
    /// A tracker for levels with the given table sizes.
    pub fn new(level_slot_counts: &[usize]) -> Self {
        Self {
            bricks: IndexSet::default(),
            chunks: IndexSet::default(),
            slots: level_slot_counts
                .iter()
                .map(|&n| vec![0; n.div_ceil(64)])
                .collect(),
            level_dirty: vec![false; level_slot_counts.len()],
            changed: Vec::new(),
            record_changed: false,
            changed_overflow: false,
        }
    }

    /// Start or stop recording changed brick coordinates (off by default,
    /// so a world nobody asks pays nothing).
    pub fn record_changed_bricks(&mut self, on: bool) {
        self.record_changed = on;
        if !on {
            self.changed.clear();
            self.changed_overflow = false;
        }
    }

    /// Note that brick `brick` (global brick coordinate) of `level`
    /// changed content (called by `World::store_brick`).
    #[inline]
    pub fn note_changed_brick(&mut self, level: usize, brick: IVec3) {
        if !self.record_changed {
            return;
        }
        if self.changed.len() >= MAX_CHANGED_BRICKS {
            self.changed.clear();
            self.changed_overflow = true;
        }
        if !self.changed_overflow {
            self.changed.push((level as u8, brick));
        }
    }

    /// Move the changed bricks recorded since the last call into `out`
    /// (cleared first; swaps buffers, so no allocation in steady state),
    /// in the order they changed, possibly with repeats. Returns false
    /// when more than [`MAX_CHANGED_BRICKS`] changed: the list is then
    /// empty and everything must be treated as changed.
    pub fn take_changed_bricks(&mut self, out: &mut Vec<(u8, IVec3)>) -> bool {
        out.clear();
        std::mem::swap(&mut self.changed, out);
        !std::mem::take(&mut self.changed_overflow)
    }

    /// Mark brick `index` for upload.
    #[inline]
    pub fn mark_brick(&mut self, index: u32) {
        self.bricks.insert(index);
    }

    /// Mark chunk `index` for upload.
    #[inline]
    pub fn mark_chunk(&mut self, index: u32) {
        self.chunks.insert(index);
    }

    /// Mark table slot `slot` of `level` for upload.
    #[inline]
    pub fn mark_slot(&mut self, level: usize, slot: usize) {
        self.slots[level][slot >> 6] |= 1 << (slot & 63);
        self.level_dirty[level] = true;
    }

    /// Whether any slot of `level` is dirty.
    pub fn level_dirty(&self, level: usize) -> bool {
        self.level_dirty[level]
    }

    /// The dirty slot bits of `level` (bit `slot % 64` of word
    /// `slot / 64`).
    pub fn level_slots(&self, level: usize) -> &[u64] {
        &self.slots[level]
    }

    /// Whether slot `slot` of `level` is dirty.
    pub fn slot_dirty(&self, level: usize, slot: usize) -> bool {
        (self.slots[level][slot >> 6] >> (slot & 63)) & 1 != 0
    }

    /// True if nothing needs uploading.
    pub fn is_clean(&self) -> bool {
        self.bricks.is_empty() && self.chunks.is_empty() && !self.level_dirty.iter().any(|&d| d)
    }

    /// Write the dirty brick indices into `out`, sorted (for merging runs).
    pub fn sorted_bricks(&self, out: &mut Vec<u32>) {
        out.clear();
        out.extend(self.bricks.iter().copied());
        out.sort_unstable();
    }

    /// Write the dirty chunk indices into `out`, sorted.
    pub fn sorted_chunks(&self, out: &mut Vec<u32>) {
        out.clear();
        out.extend(self.chunks.iter().copied());
        out.sort_unstable();
    }

    /// Clear everything, keeping allocations.
    pub fn clear(&mut self) {
        self.bricks.clear();
        self.chunks.clear();
        for s in &mut self.slots {
            s.fill(0);
        }
        self.level_dirty.fill(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_and_clear() {
        let mut d = DirtyTracker::new(&[100, 10]);
        assert!(d.is_clean());
        d.mark_slot(0, 70);
        d.mark_brick(5);
        d.mark_brick(2);
        assert!(d.slot_dirty(0, 70) && !d.slot_dirty(0, 6));
        assert!(d.level_dirty(0) && !d.level_dirty(1));
        let mut v = Vec::new();
        d.sorted_bricks(&mut v);
        assert_eq!(v, vec![2, 5]);
        d.clear();
        assert!(d.is_clean());
    }

    #[test]
    fn changed_bricks_are_recorded_only_when_asked() {
        let mut d = DirtyTracker::new(&[8]);
        let mut out = vec![(9, IVec3::ONE)];
        d.note_changed_brick(0, IVec3::new(1, 2, 3));
        assert!(d.take_changed_bricks(&mut out) && out.is_empty());
        d.record_changed_bricks(true);
        d.note_changed_brick(1, IVec3::new(-4, 0, 7));
        assert!(d.take_changed_bricks(&mut out));
        assert_eq!(out, vec![(1, IVec3::new(-4, 0, 7))]);
        for i in 0..=MAX_CHANGED_BRICKS {
            d.note_changed_brick(0, IVec3::splat(i as i32));
        }
        assert!(!d.take_changed_bricks(&mut out) && out.is_empty());
        assert!(
            d.take_changed_bricks(&mut out),
            "the overflow is reported once"
        );
    }
}
