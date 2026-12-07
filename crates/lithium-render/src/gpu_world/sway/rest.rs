//! Where the sway bookkeeping writes ([`SwaySink`]) and the pool of rest
//! copies: one slot per brick of levels 0 and 1 that holds a voxel of a
//! sway class, so the rewrite pass (`sway_rewrite.wgsl`) can
//! always rebuild a brick from the content it had before it was swayed.
//!
//! A rest copy holds only the brick's sway voxels (the others never move,
//! so the brick itself keeps them): a 4-bit palette index per voxel and a
//! palette of up to 15 materials, 272 bytes against the brick's 512. The
//! GPU packs it from the brick it was just sent (`pack` in
//! `sway_rewrite.wgsl`): the CPU only hands out the indices and queues
//! `(slot, index)` pairs, so no rest content is uploaded.

use lithium_core::World;
use lithium_core::sway::SWAY_LEVELS;

use super::{ChunkSwayMasks, SwayMasks};

/// No rest copy, owner or chunk (WGSL `SWAY_NONE` in `sway_rewrite.wgsl`).
pub(crate) const SWAY_NONE: u32 = u32::MAX;

/// Rest index of a brick that holds sway voxels but has no rest copy (the
/// pool is full): it is never rewritten and lends its neighbours nothing
/// (WGSL `SWAY_FROZEN`). The GPU's `pack` freezes a brick of more than
/// 15 sway materials by writing this index itself, so the CPU's runs of
/// rest indices never cover a slot with a rest copy it did not change.
pub(crate) const SWAY_FROZEN: u32 = u32::MAX - 1;

/// A signature byte no swayed brick has (every nibble -8; displacements
/// stay within 7), marking a brick to rewrite (WGSL `check`).
pub(crate) const SIG_DIRTY: u8 = 0x88;

/// Words per rest copy: 64 of 4-bit palette indices (voxel `i` in word
/// `i / 8`, bits `(i % 8) * 4`), then 4 of palette bytes (entry `p` in
/// byte `p`, the brick's sway materials in id order; entry 0 is no sway
/// voxel). WGSL twin: `rest` in
/// `sway_rewrite.wgsl`.
pub(crate) const REST_WORDS: usize = 68;

/// The sway class bits (`lut` per material) of the voxels of a brick.
pub(super) fn brick_class(voxels: &[u8; 512], lut: &[u8; 256]) -> u8 {
    let mut class = 0;
    for eight in voxels.as_chunks::<8>().0 {
        if eight.iter().any(|&m| m != 0) {
            class |= eight.iter().fold(0, |c, &m| c | lut[m as usize]);
        }
    }
    class
}

/// The GPU writes of the sway's bookkeeping (the upload's sink, or a CPU
/// model in tests). Every `first` is a pool slot (brick or chunk) or a
/// rest copy index.
pub(in crate::gpu_world) trait SwaySink {
    /// Receive masks of chunk slots `first..`.
    fn chunk_sway(&mut self, first: u32, data: &[ChunkSwayMasks]);
    /// Entries `first..` of the pack list (after its header): `(brick
    /// slot, rest index)` pairs the GPU packs rest copies for.
    fn sway_pack(&mut self, first: u32, data: &[[u32; 2]]);
    /// Rest copy index of brick slots `first..` ([`SWAY_NONE`]: none).
    fn sway_rest_index(&mut self, first: u32, data: &[u32]);
    /// Owner of brick slots `first..`: chunk slot `<< 9 |` index in the
    /// chunk ([`SWAY_NONE`]: none).
    fn sway_owner(&mut self, first: u32, data: &[u32]);
    /// Absolute chunk coordinate and level of chunk slots `first..`
    /// (level -1: none).
    fn sway_chunk(&mut self, first: u32, data: &[[i32; 4]]);
    /// Mark the signatures of brick slots `first..first + count` dirty
    /// ([`SIG_DIRTY`]): the next check rewrites them from rest content.
    /// Safe for any slot: a frozen brick keeps its content, a brick without
    /// sway voxels at rest drops what the sway wrote into it.
    fn sway_sig_dirty(&mut self, first: u32, count: u32);
}

/// The rest copy slots: an index per brick slot that holds a sway voxel,
/// up to a capacity (bricks past it are [`SWAY_FROZEN`], with one
/// warning).
#[derive(Debug, Default)]
pub(super) struct RestPool {
    pub(super) of_slot: Vec<u32>,
    free: Vec<u32>,
    next: u32,
    capacity: u32,
    warned: bool,
}

impl RestPool {
    /// A pool of `capacity` rest copies.
    pub(super) fn new(capacity: u32) -> Self {
        Self {
            capacity,
            ..Default::default()
        }
    }

    /// Forget every slot (a full upload).
    pub(super) fn clear(&mut self) {
        self.of_slot.clear();
        self.free.clear();
        self.next = 0;
    }

    /// The rest copy of brick `slot`: [`SWAY_NONE`] if it has none,
    /// [`SWAY_FROZEN`] if it needs one it could not get.
    pub(super) fn get(&self, slot: u32) -> u32 {
        self.of_slot
            .get(slot as usize)
            .copied()
            .unwrap_or(SWAY_NONE)
    }

    /// Give `slot` a rest copy if it has none ([`SWAY_FROZEN`] if the
    /// pool is full); returns whether its index changed.
    pub(super) fn take(&mut self, slot: u32) -> bool {
        if self.of_slot.len() <= slot as usize {
            self.of_slot.resize(slot as usize + 1, SWAY_NONE);
        }
        if self.of_slot[slot as usize] < SWAY_FROZEN {
            return false;
        }
        let was = self.of_slot[slot as usize];
        let index = match self.free.pop() {
            Some(i) => i,
            None if self.next < self.capacity => {
                self.next += 1;
                self.next - 1
            }
            None => {
                if !std::mem::replace(&mut self.warned, true) {
                    log::warn!(
                        "sway: the {} rest copies are in use; further foliage bricks do not sway",
                        self.capacity
                    );
                }
                SWAY_FROZEN
            }
        };
        self.of_slot[slot as usize] = index;
        index != was
    }

    /// Mark `slot` [`SWAY_FROZEN`] (it holds sway voxels but is not
    /// swayed: of a coarser level, or not placed yet), releasing a copy;
    /// returns whether its index changed.
    pub(super) fn mark_frozen(&mut self, slot: u32) -> bool {
        if self.of_slot.len() <= slot as usize {
            self.of_slot.resize(slot as usize + 1, SWAY_NONE);
        }
        match std::mem::replace(&mut self.of_slot[slot as usize], SWAY_FROZEN) {
            SWAY_FROZEN => false,
            SWAY_NONE => true,
            index => {
                self.free.push(index);
                true
            }
        }
    }

    /// Release `slot`'s rest copy (or frozen mark); returns whether it had
    /// one.
    pub(super) fn release(&mut self, slot: u32) -> bool {
        match self.of_slot.get_mut(slot as usize) {
            Some(i) if *i == SWAY_FROZEN => {
                *i = SWAY_NONE;
                true
            }
            Some(i) if *i != SWAY_NONE => {
                self.free.push(std::mem::replace(i, SWAY_NONE));
                true
            }
            _ => false,
        }
    }
}

/// Write `slots` (sorted, deduplicated) as runs of `value(slot)` through
/// `write(first, run)`, reusing `scratch`. Slots up to `gap` apart share a
/// run if every slot between may be written (`bridge`), with its own
/// current `value` (a write per run costs far more than the bytes:
/// streaming queues thousands of scattered slots a frame).
pub(super) fn write_runs<T: Copy>(
    slots: &[u32],
    gap: u32,
    bridge: impl Fn(u32) -> bool,
    scratch: &mut Vec<T>,
    value: impl Fn(u32) -> T,
    mut write: impl FnMut(u32, &[T]),
) {
    let mut i = 0;
    while i < slots.len() {
        let first = slots[i];
        let mut j = i + 1;
        while j < slots.len()
            && slots[j] - slots[j - 1] <= gap
            && (slots[j - 1] + 1..slots[j]).all(&bridge)
        {
            j += 1;
        }
        scratch.clear();
        scratch.extend((first..=slots[j - 1]).map(&value));
        write(first, scratch);
        i = j;
    }
}

/// Sort `q` and drop repeats (what `sort_unstable` then `dedup` give),
/// through the bit set `bits` (all zero before and after) when the list is
/// long: a flight queues some 24,000 signature resets a frame, which a
/// comparison sort took 0.2-0.3 ms for.
pub(super) fn sort_dedup(q: &mut Vec<u32>, bits: &mut Vec<u64>) {
    if q.len() < 512 {
        q.sort_unstable();
        q.dedup();
        return;
    }
    let (mut lo, mut hi) = (usize::MAX, 0);
    for &v in q.iter() {
        let w = v as usize / 64;
        if bits.len() <= w {
            bits.resize(w + 1, 0);
        }
        bits[w] |= 1 << (v % 64);
        (lo, hi) = (lo.min(w), hi.max(w));
    }
    q.clear();
    for (w, word) in bits[lo..=hi].iter_mut().enumerate() {
        let mut b = std::mem::take(word);
        while b != 0 {
            q.push(((lo + w) * 64) as u32 + b.trailing_zeros());
            b &= b - 1;
        }
    }
}

/// The runs of `slots` (sorted, deduplicated) with gaps up to `gap`
/// bridged, as `(first, count)`.
pub(super) fn spans(slots: &[u32], gap: u32, mut f: impl FnMut(u32, u32)) {
    let mut i = 0;
    while i < slots.len() {
        let mut j = i + 1;
        while j < slots.len() && slots[j] - slots[j - 1] <= gap {
            j += 1;
        }
        f(slots[i], slots[j - 1] - slots[i] + 1);
        i = j;
    }
}

impl SwayMasks {
    /// The level of brick slot `slot`'s chunk, if placed.
    fn level_of(&self, slot: u32) -> Option<usize> {
        let owner = *self.brick_owner.get(slot as usize)?;
        if owner == SWAY_NONE {
            return None;
        }
        let (li, _) = (*self.chunk_pos.get((owner >> 9) as usize)?)?;
        Some(li as usize)
    }

    /// Assign or release the rest copies of the checked bricks (and of the
    /// sway bricks of newly placed chunks): only levels 0 and 1 sway. A
    /// brick whose chunk is not placed yet is checked again when it is.
    pub(super) fn flush_rest(&mut self, world: &World) {
        let mut check = std::mem::take(&mut self.q_rest_check);
        for &ci in &self.q_placed {
            if ci < world.chunks.len() && world.chunks.is_live(ci) {
                check.extend(
                    world
                        .chunks
                        .get(ci)
                        .pool_bricks()
                        .filter(|&b| self.brick_class.get(b as usize).is_some_and(|&c| c != 0)),
                );
            }
        }
        self.q_placed.clear();
        check.sort_unstable();
        check.dedup();
        for &slot in &check {
            match self.level_of(slot) {
                Some(li) if li < SWAY_LEVELS => {
                    let taken = self.rest.take(slot);
                    if taken {
                        // Its neighbours read it from now on.
                        self.q_rest_index.push(slot);
                        self.q_neighbours.push(slot);
                        self.q_sig.push(slot);
                    }
                    // A copy packed since the last upload stays: the brick
                    // may since have been rewritten (under its old owner,
                    // before its new chunk arrived), so its content is no
                    // longer its rest content.
                    let index = self.rest.get(slot);
                    let packed = self.packed.get_mut(slot as usize);
                    if index < SWAY_FROZEN && (taken || packed.as_deref() != Some(&true)) {
                        if let Some(p) = packed {
                            *p = true;
                        }
                        self.queue_pack(slot, index);
                    }
                }
                Some(_) if self.rest.mark_frozen(slot) => self.q_rest_index.push(slot),
                Some(_) => {}
                None => {}
            }
        }
        check.clear();
        self.q_rest_check = check;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_set_sort_matches_a_sort() {
        let mut bits = Vec::new();
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        for n in [0usize, 3, 511, 512, 3000, 40_000] {
            let q: Vec<u32> = (0..n)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x % if n > 1000 { 900_000 } else { 70 }) as u32
                })
                .collect();
            let mut want = q.clone();
            want.sort_unstable();
            want.dedup();
            let mut got = q;
            sort_dedup(&mut got, &mut bits);
            assert_eq!(got, want, "{n} entries");
            assert!(bits.iter().all(|&b| b == 0), "the bit set is left clear");
        }
    }

    #[test]
    fn rest_slots_are_reused_and_capped() {
        let mut p = RestPool::new(2);
        assert!(p.take(5) && p.take(9));
        assert!(!p.take(5), "already has one");
        assert!(p.take(7), "full: frozen");
        assert_eq!(p.get(7), SWAY_FROZEN);
        assert!(!p.take(7), "still full");
        assert!(p.release(5) && !p.release(5));
        assert!(p.mark_frozen(2) && !p.mark_frozen(2));
        assert_eq!(p.get(2), SWAY_FROZEN);
        assert!(p.take(7));
        assert_eq!(p.get(7), 0, "the freed slot");
        assert_eq!(p.get(9), 1);
    }

    #[test]
    fn brick_classes_come_from_the_lut() {
        let lut: [u8; 256] = std::array::from_fn(|m| match m {
            10 => 1,
            11 => 2,
            _ => 0,
        });
        let mut v = [0u8; 512];
        assert_eq!(brick_class(&v, &lut), 0);
        v[3] = 7;
        v[200] = 10;
        assert_eq!(brick_class(&v, &lut), 1);
        v[511] = 11;
        assert_eq!(brick_class(&v, &lut), 3);
    }

    #[test]
    fn runs_bridge_only_writable_gaps() {
        let mut scratch = Vec::new();
        let mut runs = Vec::new();
        write_runs(
            &[1, 5, 9, 10, 300],
            8,
            |s| s != 7,
            &mut scratch,
            |s| s,
            |first, run: &[u32]| runs.push((first, run.to_vec())),
        );
        assert_eq!(
            runs,
            vec![(1, vec![1, 2, 3, 4, 5]), (9, vec![9, 10]), (300, vec![300])]
        );
    }
}
