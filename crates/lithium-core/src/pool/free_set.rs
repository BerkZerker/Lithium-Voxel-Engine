//! The free slots of a [`super::Pool`]: a bit set with a summary level,
//! so the lowest free slot is found in a few word scans.

/// Free slot indices below a pool's high-water mark, lowest first.
///
/// One bit per slot plus one summary bit per 64-slot word that has a free
/// slot. Popping the lowest scans summary words from the lowest one that
/// can be non-zero (`hint`); inserting is two bit sets. The min-heap this
/// replaces paid a sift per allocation and per free, and kept a second
/// `live` vector beside it.
#[derive(Debug, Clone, Default)]
pub(super) struct FreeSet {
    words: Vec<u64>,
    summary: Vec<u64>,
    /// No summary word below this index is non-zero.
    hint: usize,
    count: u32,
}

impl FreeSet {
    /// An empty set sized for slots `0..capacity` (it grows past that if
    /// asked).
    pub(super) fn with_capacity(capacity: u32) -> Self {
        let words = (capacity as usize).div_ceil(64);
        Self {
            words: vec![0; words],
            summary: vec![0; words.div_ceil(64)],
            hint: 0,
            count: 0,
        }
    }

    /// Whether slot `i` is free.
    #[inline]
    pub(super) fn contains(&self, i: u32) -> bool {
        self.words
            .get((i >> 6) as usize)
            .is_some_and(|w| w >> (i & 63) & 1 != 0)
    }

    /// Add slot `i`; it must not be in the set.
    #[inline]
    pub(super) fn insert(&mut self, i: u32) {
        let w = (i >> 6) as usize;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
            self.summary.resize((w >> 6) + 1, 0);
        }
        debug_assert!(!self.contains(i), "free set invariant: {i} is free");
        self.words[w] |= 1 << (i & 63);
        self.summary[w >> 6] |= 1 << (w & 63);
        self.hint = self.hint.min(w >> 6);
        self.count += 1;
    }

    /// Remove and return the lowest free slot.
    #[inline]
    pub(super) fn pop_lowest(&mut self) -> Option<u32> {
        if self.count == 0 {
            return None;
        }
        let mut s = self.hint;
        while self.summary[s] == 0 {
            s += 1;
        }
        self.hint = s;
        let w = s * 64 + self.summary[s].trailing_zeros() as usize;
        let bit = self.words[w].trailing_zeros();
        self.words[w] &= self.words[w] - 1;
        if self.words[w] == 0 {
            self.summary[s] &= !(1 << (w & 63));
        }
        self.count -= 1;
        Some((w * 64) as u32 + bit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    #[test]
    fn pops_in_the_order_of_a_min_heap() {
        let mut set = FreeSet::with_capacity(10_000);
        let mut heap = BinaryHeap::new();
        let mut x = 0x2545_f491_4f6c_dd1du64;
        for step in 0..200_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let i = (x % 12_000) as u32;
            if step % 3 == 0 || set.contains(i) {
                assert_eq!(set.pop_lowest(), heap.pop().map(|Reverse(v)| v));
            } else {
                set.insert(i);
                heap.push(Reverse(i));
            }
            assert_eq!(set.count as usize, heap.len());
        }
        while let Some(Reverse(v)) = heap.pop() {
            assert_eq!(set.pop_lowest(), Some(v));
        }
        assert_eq!(set.pop_lowest(), None);
    }
}
