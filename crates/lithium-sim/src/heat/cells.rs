//! The heat field's cells with their digest kept as they change: the
//! wrapping sum of a mix of each cell and its key, so the state hash
//! reads it in one step and no order is folded in (heat-math §8).

use std::collections::BTreeMap;
use std::ops::Deref;

use lithium_core::hash::mix64;

use super::HeatCell;

/// The cells by packed brick key, read through `Deref`; every write goes
/// through a method here so the sum stays the sum of the cells held.
#[derive(Debug, Default)]
pub(super) struct Cells {
    map: BTreeMap<u64, HeatCell>,
    sum: u64,
}

/// One cell's share of the digest.
fn mix(k: u64, c: &HeatCell) -> u64 {
    let h = mix64(k ^ 0x4EA7_0000_0000_0000);
    let h = mix64(h ^ (c.t as u32 as u64 | (c.last as u64) << 32));
    mix64(
        h ^ (c.wake as u32 as u64
            | ((c.weight as u64) << 48 | (c.src as u64) << 40 | (c.flags as u64) << 32)),
    )
}

impl Deref for Cells {
    type Target = BTreeMap<u64, HeatCell>;

    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl Cells {
    /// Put cell `c` at `k`.
    pub(super) fn insert(&mut self, k: u64, c: HeatCell) {
        self.sum = self.sum.wrapping_add(mix(k, &c));
        if let Some(old) = self.map.insert(k, c) {
            self.sum = self.sum.wrapping_sub(mix(k, &old));
        }
    }

    /// Take the cell at `k` out.
    pub(super) fn remove(&mut self, k: u64) -> Option<HeatCell> {
        let old = self.map.remove(&k)?;
        self.sum = self.sum.wrapping_sub(mix(k, &old));
        Some(old)
    }

    /// Change the cell at `k` with `f`, if there is one.
    pub(super) fn update<R>(&mut self, k: u64, f: impl FnOnce(&mut HeatCell) -> R) -> Option<R> {
        let c = self.map.get_mut(&k)?;
        let before = mix(k, c);
        let r = f(c);
        self.sum = self.sum.wrapping_sub(before).wrapping_add(mix(k, c));
        Some(r)
    }

    /// Forget every cell.
    pub(super) fn clear(&mut self) {
        self.map.clear();
        self.sum = 0;
    }

    /// The digest: 0 while empty, else odd.
    pub(super) fn digest(&self) -> u64 {
        if self.map.is_empty() {
            0
        } else {
            mix64(self.sum ^ self.map.len() as u64) | 1
        }
    }

    /// The sum from scratch (tests).
    #[cfg(test)]
    pub(super) fn recount(&self) -> u64 {
        self.map
            .iter()
            .fold(0u64, |s, (k, c)| s.wrapping_add(mix(*k, c)))
    }

    /// The kept sum (tests).
    #[cfg(test)]
    pub(super) fn sum(&self) -> u64 {
        self.sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(t: i32) -> HeatCell {
        HeatCell {
            t,
            last: 7,
            wake: super::super::NO_WAKE,
            weight: 3,
            src: 1,
            flags: 0,
        }
    }

    #[test]
    fn the_kept_sum_is_the_sum_of_the_cells_held() {
        let mut a = Cells::default();
        for k in 0..64u64 {
            a.insert(k * 977, cell(k as i32));
        }
        for k in (0..64u64).step_by(3) {
            a.remove(k * 977);
        }
        for k in (1..64u64).step_by(5) {
            a.update(k * 977, |c| c.t += 11);
        }
        a.insert(977, cell(-4));
        assert_eq!(a.sum(), a.recount());
        // The same cells reached in another order: the same digest.
        let mut b = Cells::default();
        for (k, c) in a.iter().rev() {
            b.insert(*k, *c);
        }
        assert_eq!(a.digest(), b.digest());
        b.update(977, |c| c.last += 1);
        assert_ne!(a.digest(), b.digest());
        b.clear();
        assert_eq!((b.digest(), b.sum()), (0, 0));
    }
}
