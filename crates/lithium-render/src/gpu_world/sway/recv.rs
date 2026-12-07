//! Receiving bricks: GPU-only pool slots for the empty bricks a swayed
//! voxel can move into.
//!
//! The rewrite pass can only write bricks that have storage, and an empty
//! brick has none, so a blade swaying into one (a tall blade rising into
//! the brick layer above the short grass, a tip over a step) was cut at
//! the brick's face. Every empty brick of a placed level 0 or 1 pool chunk
//! that its receive masks name (a sway voxel lies in its 3x3 horizontal
//! neighbourhood) gets a slot of a spare range past the CPU pool's
//! capacity, `base..base + capacity`. The CPU only hands out the slots and
//! their owners (chunk slot `<< 9 |` brick index, as the pool bricks'):
//! the GPU links a receiving brick into its chunk (the brick reference and
//! occupancy bit, and grows the chunk's brick box) when a rewrite leaves
//! voxels in it and unlinks it when one leaves none, so with the sway off
//! or nothing moved in the mirror's chunks are the CPU's, byte for byte
//! (`sway_rewrite.wgsl`, `link`). Nothing of this reaches the world: the
//! CPU rule (`World::swayed_voxel`) treats every empty brick of a pool
//! chunk as able to show swayed voxels, which is what the slots draw.

use super::{ChunkSwayMasks, SWAY_NONE, SwayMasks};
use lithium_core::sway::SWAY_LEVELS;

/// The receiving slots: who owns each, and each chunk slot's.
#[derive(Debug, Default)]
pub(super) struct RecvPool {
    /// The first receiving slot (the CPU brick pool's capacity).
    base: u32,
    capacity: u32,
    /// Slots handed out so far (relative to `base`; freed ones are in
    /// `free`).
    next: u32,
    free: Vec<u32>,
    /// Per receiving slot (relative): its owner, [`SWAY_NONE`] if free.
    owner: Vec<u32>,
    /// Per chunk slot: its receiving slots (absolute), in no order.
    of_chunk: Vec<Vec<u32>>,
    /// Per chunk slot: the wanted bricks it got no slot for.
    short_of: Vec<u32>,
    /// Their sum over the chunk slots.
    short: u32,
}

impl RecvPool {
    /// `capacity` receiving slots from slot `base` on.
    pub(super) fn new(base: u32, capacity: u32) -> Self {
        Self {
            base,
            capacity,
            ..Default::default()
        }
    }

    /// The first receiving slot.
    pub(super) fn base(&self) -> u32 {
        self.base
    }

    /// Slots past [`RecvPool::base`] ever handed out: the GPU checks
    /// `base..base + high()`.
    pub(super) fn high(&self) -> u32 {
        self.next
    }

    /// Slots in use.
    pub(super) fn in_use(&self) -> u32 {
        self.next - self.free.len() as u32
    }

    /// Wanted bricks without a slot (the pool ran out): foliage swaying
    /// into them is cut at their faces.
    pub(super) fn short(&self) -> u32 {
        self.short
    }

    /// Forget every owner (a full upload, which rewrites every chunk);
    /// every slot handed out becomes free, so the caller writes their
    /// owners as [`SWAY_NONE`].
    pub(super) fn clear(&mut self) {
        self.free.clear();
        self.free.extend((0..self.next).rev());
        self.owner.fill(SWAY_NONE);
        for v in &mut self.of_chunk {
            v.clear();
        }
        self.short_of.fill(0);
        self.short = 0;
    }

    /// The owner of absolute slot `slot`, if it is a receiving slot.
    pub(super) fn owner(&self, slot: u32) -> Option<u32> {
        let i = slot.checked_sub(self.base)?;
        Some(self.owner.get(i as usize).copied().unwrap_or(SWAY_NONE))
    }

    /// The chunk slots short of receiving slots.
    pub(super) fn short_chunks(&self) -> impl Iterator<Item = u32> {
        let any = self.short > 0;
        let of = if any { &self.short_of[..] } else { &[] };
        of.iter()
            .enumerate()
            .filter(|&(_, &s)| s > 0)
            .map(|(ci, _)| ci as u32)
    }

    /// The receiving slots of chunk slot `ci`.
    pub(super) fn of_chunk(&self, ci: u32) -> &[u32] {
        self.of_chunk.get(ci as usize).map_or(&[], |v| v.as_slice())
    }

    /// The receiving slot of brick `bi` of chunk slot `ci`, if any.
    pub(super) fn at(&self, ci: u32, bi: u32) -> Option<u32> {
        let owner = ci << 9 | bi;
        self.of_chunk(ci)
            .iter()
            .copied()
            .find(|&s| self.owner(s) == Some(owner))
    }

    /// Give chunk slot `ci` receiving slots for exactly the bricks of
    /// `want` (bit `x + y*8 + z*64` of `[z]`), while slots last; every
    /// slot whose owner changed is pushed to `changed`.
    pub(super) fn set(&mut self, ci: u32, want: &[u64; 8], changed: &mut Vec<u32>) {
        if self.of_chunk.len() <= ci as usize {
            self.of_chunk.resize_with(ci as usize + 1, Vec::new);
            self.short_of.resize(ci as usize + 1, 0);
        }
        let mut have = [0u64; 8];
        let mut slots = std::mem::take(&mut self.of_chunk[ci as usize]);
        slots.retain(|&s| {
            let i = (s - self.base) as usize;
            let bi = (self.owner[i] & 511) as usize;
            if want[bi >> 6] >> (bi & 63) & 1 != 0 {
                have[bi >> 6] |= 1 << (bi & 63);
                return true;
            }
            self.owner[i] = SWAY_NONE;
            self.free.push(i as u32);
            changed.push(s);
            false
        });
        for (z, (&w, &h)) in want.iter().zip(&have).enumerate() {
            let mut add = w & !h;
            while add != 0 {
                let bi = z as u32 * 64 + add.trailing_zeros();
                add &= add - 1;
                let Some(i) = self.take() else {
                    break;
                };
                if self.owner.len() <= i as usize {
                    self.owner.resize(i as usize + 1, SWAY_NONE);
                }
                self.owner[i as usize] = ci << 9 | bi;
                slots.push(self.base + i);
                changed.push(self.base + i);
            }
        }
        let wanted: u32 = want.iter().map(|w| w.count_ones()).sum();
        let short = wanted - slots.len() as u32;
        self.short = self.short - self.short_of[ci as usize] + short;
        self.short_of[ci as usize] = short;
        self.of_chunk[ci as usize] = slots;
    }

    /// A free slot (relative), or `None` with one warning when all are in
    /// use.
    fn take(&mut self) -> Option<u32> {
        if let Some(i) = self.free.pop() {
            return Some(i);
        }
        if self.next < self.capacity {
            self.next += 1;
            return Some(self.next - 1);
        }
        None
    }
}

impl SwayMasks {
    /// The bricks of chunk slot `ci` that need a receiving slot: the empty
    /// bricks (in the chunk as the GPU got it) its receive masks name,
    /// while a level 0 or 1 table places it.
    fn recv_want(&self, ci: u32) -> [u64; 8] {
        let placed = match self.chunk_pos.get(ci as usize).copied().flatten() {
            Some((li, c)) => (li as usize) < SWAY_LEVELS && self.entry(li as usize, c) == Some(ci),
            None => false,
        };
        let r = self.receive.get(ci as usize).copied().unwrap_or_default();
        let occ = self.chunk_occ.get(ci as usize).copied().unwrap_or([0; 8]);
        if !placed || r == ChunkSwayMasks::default() {
            return [0; 8];
        }
        std::array::from_fn(|z| (r.blade[z] | r.tree[z]) & !occ[z])
    }

    /// Recompute the receiving slots of the queued chunk slots; queue the
    /// owner writes and signature resets of the slots that changed hands.
    pub(super) fn flush_recv(&mut self) {
        let mut todo = std::mem::take(&mut self.recv_todo);
        let stamp = self.next_stamp();
        let mut changed = std::mem::take(&mut self.recv_changed);
        for &ci in &todo {
            self.grow_chunks(ci as usize);
            if std::mem::replace(&mut self.recv_stamp[ci as usize], stamp) == stamp {
                continue;
            }
            let want = self.recv_want(ci);
            self.recv.set(ci, &want, &mut changed);
        }
        // A new owner's slot is rewritten from scratch (its last owner's
        // content and links are dropped on the GPU); a freed slot is
        // unlinked by the check.
        self.q_owner.extend_from_slice(&changed);
        self.q_sig.extend_from_slice(&changed);
        changed.clear();
        self.recv_changed = changed;
        todo.clear();
        self.recv_todo = todo;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiving_slots_follow_the_wanted_bricks_and_are_capped() {
        let mut p = RecvPool::new(1000, 3);
        let mut changed = Vec::new();
        let mut want = [0u64; 8];
        want[0] = 0b101;
        want[7] = 1 << 63;
        p.set(4, &want, &mut changed);
        assert_eq!(changed, [1000, 1001, 1002]);
        assert_eq!(p.at(4, 0), Some(1000));
        assert_eq!(p.at(4, 2), Some(1001));
        assert_eq!(p.at(4, 511), Some(1002));
        assert_eq!(p.owner(1002), Some(4 << 9 | 511));
        assert_eq!(p.owner(999), None, "a CPU pool slot");
        // Full: a fourth brick gets none.
        changed.clear();
        p.set(5, &[1, 0, 0, 0, 0, 0, 0, 0], &mut changed);
        assert!(changed.is_empty() && p.of_chunk(5).is_empty());
        assert_eq!(p.short(), 1, "the brick left without a slot");
        // Dropping a brick frees its slot for the next one.
        changed.clear();
        want[0] = 0b100;
        p.set(4, &want, &mut changed);
        assert_eq!(changed, [1000]);
        assert_eq!(p.owner(1000), Some(SWAY_NONE));
        changed.clear();
        p.set(5, &[1, 0, 0, 0, 0, 0, 0, 0], &mut changed);
        assert_eq!(changed, [1000]);
        assert_eq!(p.at(5, 0), Some(1000));
        assert_eq!(p.short(), 0);
        assert_eq!((p.in_use(), p.high()), (3, 3));
        p.clear();
        assert_eq!((p.in_use(), p.high()), (0, 3));
        assert!(p.of_chunk(4).is_empty() && p.at(5, 0).is_none());
    }
}
