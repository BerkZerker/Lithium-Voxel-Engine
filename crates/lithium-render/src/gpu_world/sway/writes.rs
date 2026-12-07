//! The sway bookkeeping's writes: the pack list of the rest copies the GPU
//! builds, and every queued write through the [`SwaySink`], coalesced into
//! few runs.

use super::rest::SWAY_FROZEN;
use super::rest::{self, SwaySink};
use super::{GAP_CHUNKS, GAP_SLOTS, SWAY_NONE, SwayMasks};

impl SwayMasks {
    /// Queue the GPU packing of `slot`'s rest copy into `index`.
    pub(super) fn queue_pack(&mut self, slot: u32, index: u32) {
        if self.pack_at.len() <= index as usize {
            self.pack_at.resize(index as usize + 1, SWAY_NONE);
        }
        match self.pack_at[index as usize] {
            SWAY_NONE => {
                self.pack_at[index as usize] = self.pack_list.len() as u32;
                self.pack_list.push([slot, index]);
            }
            at => {
                self.pack_list[at as usize] = [slot, index];
                if (at as usize) < self.pack_sent {
                    self.pack_dirty.push(at);
                }
            }
        }
    }

    /// Write the pack list's new and changed entries.
    fn flush_packs(&mut self, sink: &mut impl SwaySink) {
        if self.pack_sent < self.pack_list.len() {
            sink.sway_pack(self.pack_sent as u32, &self.pack_list[self.pack_sent..]);
            self.pack_sent = self.pack_list.len();
        }
        let mut dirty = std::mem::take(&mut self.pack_dirty);
        dirty.sort_unstable();
        dirty.dedup();
        for &at in &dirty {
            sink.sway_pack(at, &self.pack_list[at as usize..at as usize + 1]);
        }
        dirty.clear();
        self.pack_dirty = dirty;
    }

    /// Rest copies queued for the GPU to pack (the pass's next `pack`).
    pub(in crate::gpu_world) fn packs(&self) -> u32 {
        self.pack_list.len() as u32
    }

    /// The GPU packed the queued rest copies.
    pub(in crate::gpu_world) fn packed(&mut self) {
        for &[_, index] in &self.pack_list {
            self.pack_at[index as usize] = SWAY_NONE;
        }
        self.pack_list.clear();
        self.pack_sent = 0;
        self.pack_dirty.clear();
    }

    /// Write the queued state through `sink`.
    pub(super) fn flush_writes(&mut self, sink: &mut impl SwaySink) {
        let mut words = std::mem::take(&mut self.words);
        for q in [
            &mut self.q_receive,
            &mut self.q_rest_index,
            &mut self.q_owner,
            &mut self.q_pos,
            &mut self.q_sig,
        ] {
            rest::sort_dedup(q, &mut self.sort_bits);
        }
        let mut masks = std::mem::take(&mut self.mask_scratch);
        rest::write_runs(
            &self.q_receive,
            GAP_CHUNKS,
            |_| true,
            &mut masks,
            |ci| self.receive.get(ci as usize).copied().unwrap_or_default(),
            |first, run| sink.chunk_sway(first, run),
        );
        self.mask_scratch = masks;
        self.flush_packs(sink);
        // Bridged only over slots without a rest copy: `pack` may have
        // frozen a slot with one (the only index the GPU writes), and a
        // slot without one holds what the CPU last wrote. Exact runs wrote
        // 100-400 a step frame in a flight, every slot alone a thousand.
        rest::write_runs(
            &self.q_rest_index,
            GAP_SLOTS,
            |slot| matches!(self.rest.get(slot), SWAY_NONE | SWAY_FROZEN),
            &mut words,
            |slot| self.rest.get(slot),
            |first, run| sink.sway_rest_index(first, run),
        );
        rest::write_runs(
            &self.q_owner,
            GAP_SLOTS,
            |_| true,
            &mut words,
            |slot| {
                self.recv.owner(slot).unwrap_or_else(|| {
                    self.brick_owner
                        .get(slot as usize)
                        .copied()
                        .unwrap_or(SWAY_NONE)
                })
            },
            |first, run| sink.sway_owner(first, run),
        );
        let mut pos = std::mem::take(&mut self.pos_scratch);
        rest::write_runs(
            &self.q_pos,
            GAP_CHUNKS,
            |_| true,
            &mut pos,
            |ci| match self.chunk_pos.get(ci as usize).copied().flatten() {
                Some((li, c)) => [c.x, c.y, c.z, li as i32],
                None => [0, 0, 0, -1],
            },
            |first, run| sink.sway_chunk(first, run),
        );
        self.pos_scratch = pos;
        // Marking a slot dirty that needs no rewrite only costs one (a
        // quarter of the gap: 16 bytes a slot).
        rest::spans(&self.q_sig, GAP_SLOTS / 4, |first, count| {
            sink.sway_sig_dirty(first, count)
        });
        for q in [
            &mut self.q_receive,
            &mut self.q_rest_index,
            &mut self.q_owner,
            &mut self.q_pos,
            &mut self.q_sig,
        ] {
            q.clear();
        }
        self.words = words;
    }
}
