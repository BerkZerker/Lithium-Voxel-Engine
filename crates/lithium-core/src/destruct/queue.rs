//! Dial's bucket queue over integer force labels (`destruction-math.md`
//! §8): one bucket per Q10 label, a two-level bitmap of non-empty
//! buckets, the largest label popped first. Buckets keep their capacity
//! between events, so a stream of events allocates nothing.

use super::fixed::MAX_FORCE_Q10;

const BUCKETS: usize = MAX_FORCE_Q10 as usize + 1;
const WORDS: usize = BUCKETS.div_ceil(64);
const SUMMARY: usize = WORDS.div_ceil(64);

/// Max-first bucket queue of `(voxel id, label)`; labels are at most
/// [`MAX_FORCE_Q10`].
#[derive(Debug)]
pub(crate) struct BucketQueue {
    buckets: Vec<Vec<u32>>,
    words: [u64; WORDS],
    summary: [u64; SUMMARY],
    len: usize,
}

impl Default for BucketQueue {
    fn default() -> Self {
        Self {
            buckets: vec![Vec::new(); BUCKETS],
            words: [0; WORDS],
            summary: [0; SUMMARY],
            len: 0,
        }
    }
}

impl BucketQueue {
    /// True when nothing waits.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Add `id` with label `f` (clamped to the largest label).
    #[inline]
    pub(crate) fn push(&mut self, id: u32, f: u32) {
        let b = (f as usize).min(BUCKETS - 1);
        self.buckets[b].push(id);
        self.words[b >> 6] |= 1 << (b & 63);
        self.summary[b >> 12] |= 1 << ((b >> 6) & 63);
        self.len += 1;
    }

    /// Remove an entry with the largest label (the last pushed of that
    /// label first).
    #[inline]
    pub(crate) fn pop(&mut self) -> Option<(u32, u32)> {
        let s = (0..SUMMARY).rev().find(|&s| self.summary[s] != 0)?;
        let w = s * 64 + 63 - self.summary[s].leading_zeros() as usize;
        let b = w * 64 + 63 - self.words[w].leading_zeros() as usize;
        let bucket = &mut self.buckets[b];
        let id = bucket.pop()?;
        if bucket.is_empty() {
            self.words[w] &= !(1 << (b & 63));
            if self.words[w] == 0 {
                self.summary[s] &= !(1 << (w & 63));
            }
        }
        self.len -= 1;
        Some((id, b as u32))
    }

    /// Drop every entry (keeping the buckets' capacity).
    pub(crate) fn clear(&mut self) {
        while self.len > 0 {
            let Some(s) = (0..SUMMARY).rev().find(|&s| self.summary[s] != 0) else {
                break;
            };
            let w = s * 64 + 63 - self.summary[s].leading_zeros() as usize;
            let b = w * 64 + 63 - self.words[w].leading_zeros() as usize;
            self.len -= self.buckets[b].len();
            self.buckets[b].clear();
            self.words[w] &= !(1 << (b & 63));
            if self.words[w] == 0 {
                self.summary[s] &= !(1 << (w & 63));
            }
        }
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pops_largest_first() {
        let mut q = BucketQueue::default();
        for (id, f) in [(1, 5), (2, 9000), (3, 5), (4, 0), (5, 16384), (6, 70)] {
            q.push(id, f);
        }
        let order: Vec<_> = std::iter::from_fn(|| q.pop()).collect();
        assert_eq!(
            order,
            vec![(5, 16384), (2, 9000), (6, 70), (3, 5), (1, 5), (4, 0)]
        );
        assert!(q.is_empty());
        q.push(7, 3);
        q.push(8, 4000);
        q.clear();
        assert_eq!(q.pop(), None);
    }
}
