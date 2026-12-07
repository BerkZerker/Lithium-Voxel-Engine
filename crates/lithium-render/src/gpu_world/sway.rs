//! The foliage sway's state in the GPU mirror (`sway_rewrite.wgsl`,
//! `docs/systems/wind.md` §6).
//!
//! The rewrite pass makes the pool bricks of levels 0 and 1 show the
//! swayed voxels (`World::swayed_voxel`), so it needs, kept as the uploads
//! happen:
//!
//! - the **receive masks** (`chunk_sway`): per chunk slot, the bricks
//!   that may show a swayed voxel of each class, i.e. whose 3x3
//!   horizontal neighbourhood (across chunk borders) holds a voxel of the
//!   class; the displacement is under a brick, so no other brick can;
//! - a **rest copy** of every brick of levels 0 and 1 that holds a voxel
//!   of a sway class (its content before the rewrite moved them;
//!   [`rest::RestPool`]); a brick's level is known once its chunk was
//!   uploaded and placed by a table, so copies are assigned at the flush;
//! - each pool brick's **owner** (chunk slot and index) and each chunk
//!   slot's **position** (level, absolute chunk), so the pass finds a
//!   brick's place and neighbours from its slot;
//! - **signature resets**: a brick whose rest content was uploaded, or
//!   whose neighbours' changed, is rewritten on the next frame the sway
//!   moves it;
//! - **receiving bricks** ([`recv`]): a GPU-only slot past the CPU pool for
//!   every empty brick the receive masks name, so a voxel swayed into an
//!   empty brick is drawn.
//!
//! Inputs: a class byte per brick slot (scanned when the brick is
//! uploaded), per chunk slot the bricks holding each class, and the level
//! tables of levels 0 and 1 as the GPU got them, in window order (so a
//! table upload recomputes only the cells it changed and their
//! neighbours; a moved window recomputes the level). Conservative while
//! chunks stream: a slot's state may be a frame late.

use bytemuck::{Pod, Zeroable};
use glam::{IVec3, UVec3};
use lithium_core::materials::{FLAG_BLADE, FLAG_FLUTTER, FLAG_FLUTTER_B, FLAG_TREE};
use lithium_core::refs::BrickRefKind;
use lithium_core::sway::SWAY_LEVELS;
use lithium_core::{Brick, ChunkData, GpuMaterial, World};

use super::REF_EMPTY_FAR;
use super::census::known_ids;
use lithium_core::brick::BrickMaterials;

/// One chunk slot's receive masks (or class masks): bit `x + y*8 + z*64`
/// of `[z]` per class.
///
/// WGSL twin: `ChunkSway` in `world.wgsl` (128 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct ChunkSwayMasks {
    /// Blades, flowers, saplings ([`FLAG_BLADE`]).
    pub blade: [u64; 8],
    /// Trees ([`FLAG_TREE`]).
    pub tree: [u64; 8],
}

const _: () = assert!(size_of::<ChunkSwayMasks>() == 128);

impl ChunkSwayMasks {
    const ALL: Self = Self {
        blade: [u64::MAX; 8],
        tree: [u64::MAX; 8],
    };

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Per z, bit `x + y * 8`: the bricks of either class.
    fn any(&self) -> [u64; 8] {
        std::array::from_fn(|z| self.blade[z] | self.tree[z])
    }

    /// All bricks of the classes in `bits` (1 blade, 2 tree).
    fn full(bits: u8) -> Self {
        let mut m = Self::default();
        if bits & 1 != 0 {
            m.blade = Self::ALL.blade;
        }
        if bits & 2 != 0 {
            m.tree = Self::ALL.tree;
        }
        m
    }
}

mod buffers;
mod receive;
mod recv;
mod resets;
mod rest;
mod table;
mod writes;

pub use buffers::SwayBuffers;

use receive::receive;
use recv::RecvPool;
use rest::RestPool;
pub(super) use rest::{SIG_DIRTY, SWAY_NONE, SwaySink};

/// Brick slots (4-byte entries) and chunk slots a coalesced write may
/// bridge ([`rest::write_runs`]).
const GAP_SLOTS: u32 = 256;
const GAP_CHUNKS: u32 = 32;

/// See the module docs.
#[derive(Debug, Default)]
pub(super) struct SwayMasks {
    /// Class bits per material (1 blade, 2 tree, 4 flutter, 8 opposite
    /// flutter).
    lut: Vec<u8>,
    any_material: bool,
    brick_class: Vec<u8>,
    /// Per brick slot: chunk slot `<< 9 |` index ([`SWAY_NONE`]: none).
    brick_owner: Vec<u32>,
    chunk_class: Vec<ChunkSwayMasks>,
    /// Per chunk slot: the level and absolute chunk coordinate a table
    /// last placed it at.
    chunk_pos: Vec<Option<(u8, IVec3)>>,
    receive: Vec<ChunkSwayMasks>,
    /// Levels 0 and 1: the GPU table in window order, its origin and dims.
    tables: [Vec<u32>; SWAY_LEVELS],
    origins: [Option<(IVec3, UVec3)>; SWAY_LEVELS],
    rest: RestPool,
    /// The receiving bricks' slots.
    recv: RecvPool,
    /// Per chunk slot: its brick occupancy as last uploaded.
    chunk_occ: Vec<[u64; 8]>,
    /// Chunk slots whose receiving bricks must be recomputed (repeats
    /// allowed, skipped by `recv_stamp`).
    recv_todo: Vec<u32>,
    /// Per chunk slot: the flush that last recomputed its receiving bricks.
    recv_stamp: Vec<u32>,
    /// Receiving slots that changed owner (scratch of the flush).
    recv_changed: Vec<u32>,
    /// Chunk slots whose class masks must be recomputed (a brick of theirs
    /// changed class).
    dirty_owner: Vec<u32>,
    /// Chunk slots whose class masks changed.
    changed_chunks: Vec<u32>,
    /// Window cells whose receive masks must be recomputed (repeats
    /// allowed: [`SwayMasks::flush_receive`] skips them by stamp).
    todo: Vec<(u8, IVec3)>,
    /// Per chunk slot: the flush that last recomputed its receive masks.
    receive_stamp: Vec<u32>,
    /// Per chunk slot: the stamp of the flush pass that last recomputed
    /// its class masks.
    owner_stamp: Vec<u32>,
    /// The current pass's stamp (never 0).
    stamp: u32,
    /// Chunk slots uploaded (their bricks' and neighbours' signatures are
    /// reset).
    uploaded_chunks: Vec<u32>,
    /// Window cells whose chunk or content changed, with the bricks (per
    /// z, bit `x + y * 8`) that held or hold sway voxels: the bricks of the
    /// cells around beside those draw from them, so their signatures are
    /// reset (a removed brick uploads nothing).
    borders: Vec<(u8, IVec3, [u64; 8])>,
    /// What to write: receive masks (chunk slots), rest indices, owners,
    /// positions (chunk slots), signature resets (brick slots).
    q_receive: Vec<u32>,
    /// The rest copies the GPU packs next: `(brick slot, rest index)`,
    /// each index once (its latest slot), the first `pack_sent` already
    /// written; `pack_at`: an index's position in it, `SWAY_NONE` if none;
    /// `pack_dirty`: positions overwritten since written.
    pack_list: Vec<[u32; 2]>,
    pack_at: Vec<u32>,
    pack_sent: usize,
    pack_dirty: Vec<u32>,
    /// The previous level table's storage, reused.
    table_scratch: Vec<u32>,
    /// Scratch of the writes (kept: no allocation per frame).
    mask_scratch: Vec<ChunkSwayMasks>,
    pos_scratch: Vec<[i32; 4]>,
    q_rest_index: Vec<u32>,
    q_owner: Vec<u32>,
    q_pos: Vec<u32>,
    q_sig: Vec<u32>,
    /// Sway-class brick slots uploaded: their neighbours' signatures are
    /// reset.
    q_neighbours: Vec<u32>,
    /// Brick slots whose rest copy must be (re)assigned or rewritten: sway
    /// bricks uploaded or given a new owner.
    q_rest_check: Vec<u32>,
    /// Chunk slots placed at a new level or position: their sway bricks'
    /// rest copies are reassigned.
    q_placed: Vec<u32>,
    /// Per brick slot: a pack of its rest copy was queued since its content
    /// was last uploaded. A placed chunk's bricks are packed only without
    /// one: a reused slot may have been rewritten under its old owner since
    /// its upload, so its content is no longer its rest content.
    packed: Vec<bool>,
    words: Vec<u32>,
    /// A bit per slot for sorting the queues ([`rest::sort_dedup`]; all
    /// zero between flushes).
    sort_bits: Vec<u64>,
    /// Chunk slots whose class masks are not empty.
    content: u32,
}

impl SwayMasks {
    /// State for a mirror with `rest_capacity` rest copies and
    /// `recv_capacity` receiving bricks from slot `recv_base` (the CPU
    /// brick pool's capacity) on.
    pub(super) fn new(rest_capacity: u32, recv_base: u32, recv_capacity: u32) -> Self {
        Self {
            rest: RestPool::new(rest_capacity),
            recv: RecvPool::new(recv_base, recv_capacity),
            ..Default::default()
        }
    }

    /// Receiving slots ever handed out: the GPU's check covers the CPU
    /// pool's slots and this many more.
    pub(super) fn recv_high(&self) -> u32 {
        self.recv.high()
    }

    /// Receiving slots in use (the bench's report).
    pub(super) fn recv_in_use(&self) -> u32 {
        self.recv.in_use()
    }

    /// Wanted receiving bricks without a slot (the bench's report).
    pub(super) fn recv_short(&self) -> u32 {
        self.recv.short()
    }

    /// Take the palette's sway classes; returns whether they changed after
    /// bricks were counted (the caller rescans every brick).
    pub(super) fn set_palette(&mut self, palette: &[GpuMaterial]) -> bool {
        let lut: [u8; 256] = std::array::from_fn(|i| {
            palette.get(i).map_or(0, |m| {
                let tree = m.flags & FLAG_TREE != 0 && m.flags & FLAG_BLADE == 0;
                let b = m.flags & FLAG_FLUTTER_B != 0;
                ((m.flags & FLAG_BLADE != 0) as u8)
                    | (((m.flags & FLAG_TREE != 0) as u8) << 1)
                    | (((tree && m.flags & FLAG_FLUTTER != 0 && !b) as u8) << 2)
                    | (((tree && m.flags & FLAG_FLUTTER != 0 && b) as u8) << 3)
            })
        });
        if self.lut == lut {
            return false;
        }
        let counted = !self.lut.is_empty();
        self.any_material = lut.iter().any(|&c| c != 0);
        self.lut.clear();
        self.lut.extend_from_slice(&lut);
        counted
    }

    /// Forget every count (before a full upload; the caller then uploads
    /// everything, which rewrites every slot this state covers).
    pub(super) fn clear(&mut self) {
        let rest = std::mem::take(&mut self.rest);
        let recv = std::mem::take(&mut self.recv);
        *self = Self {
            lut: std::mem::take(&mut self.lut),
            any_material: self.any_material,
            rest,
            recv,
            ..Default::default()
        };
        self.rest.clear();
        // The GPU still names the receiving slots' last owners.
        self.recv.clear();
        let base = self.recv.base();
        self.q_owner.extend(base..base + self.recv.high());
    }

    /// Whether the mirror holds a voxel of a sway class.
    pub(super) fn has_content(&self) -> bool {
        self.content > 0
    }

    /// The blade, tree, flutter and opposite flutter materials as
    /// `WorldUniform::sway_blade`, `sway_tree`, `sway_flutter` and
    /// `sway_flutter_b` words.
    pub(super) fn class_masks(&self) -> [[u32; 8]; 4] {
        let mut m = [[0u32; 8]; 4];
        for (i, &c) in self.lut.iter().enumerate() {
            for (k, words) in m.iter_mut().enumerate() {
                words[i >> 5] |= (((c >> k) & 1) as u32) << (i & 31);
            }
        }
        m
    }

    /// The class LUT (256 entries once a palette was set).
    fn lut256(&self) -> &[u8; 256] {
        const NONE: [u8; 256] = [0; 256];
        self.lut.as_slice().try_into().unwrap_or(&NONE)
    }

    fn class_of(&self, m: u8) -> u8 {
        self.lut.get(m as usize).copied().unwrap_or(0)
    }

    /// Bricks `first..` were uploaded with `data` (their rest content),
    /// whose materials are `mats` (scanned where unknown). `chunks` is the
    /// CPU chunk pool: a slot whose recorded owner no longer references it
    /// was handed to another brick, and loses its owner until its new
    /// chunk is uploaded (bricks go up before their chunks, often frames
    /// before under the budget; meanwhile the rewrite would sway the new
    /// brick as the old one's place and overwrite it for good: trees
    /// vanished at coarse levels after a fast flight).
    pub(super) fn bricks(
        &mut self,
        first: u32,
        data: &[Brick],
        mats: &[BrickMaterials],
        chunks: &[ChunkData],
    ) {
        let end = first as usize + data.len();
        if self.brick_class.len() < end {
            self.brick_class.resize(end, 0);
            self.brick_owner.resize(end, SWAY_NONE);
            self.packed.resize(end, false);
        }
        for (i, (b, mats)) in data.iter().zip(mats).enumerate() {
            let slot = first + i as u32;
            let class = if !self.any_material {
                0
            } else if let Some(ids) = known_ids(b, mats) {
                let lut = self.lut256();
                let class = ids.iter().fold(0, |c, &m| c | lut[m as usize]);
                debug_assert_eq!(
                    class,
                    rest::brick_class(&b.voxels, lut),
                    "sway class of ids"
                );
                class
            } else {
                rest::brick_class(&b.voxels, self.lut256())
            };
            let owner = self.brick_owner[slot as usize];
            if owner != SWAY_NONE {
                let still = chunks
                    .get((owner >> 9) as usize)
                    .and_then(|c| c.bricks.get((owner & 511) as usize))
                    .is_some_and(|r| matches!(r.kind(), BrickRefKind::Pool(b) if b == slot));
                if !still {
                    self.brick_owner[slot as usize] = SWAY_NONE;
                    self.q_owner.push(slot);
                    self.dirty_owner.push(owner >> 9);
                }
            }
            let old = std::mem::replace(&mut self.brick_class[slot as usize], class);
            self.packed[slot as usize] = false;
            if class != old && self.brick_owner[slot as usize] != SWAY_NONE {
                self.dirty_owner.push(self.brick_owner[slot as usize] >> 9);
            }
            if class != 0 {
                // Frozen (kept as it is) until a level 0-1 copy is packed
                // from this content. A copy the slot still had belongs to
                // the content before (a reused slot: another brick's rest
                // voxels, written into this one by its next rewrite: trees
                // vanished at coarse levels after a fast flight).
                if self.rest.mark_frozen(slot) {
                    self.q_rest_index.push(slot);
                }
                self.q_rest_check.push(slot);
            } else if self.rest.release(slot) {
                self.q_rest_index.push(slot);
            }
            self.q_sig.push(slot);
            if class != 0 || old != 0 {
                self.q_neighbours.push(slot);
            }
        }
    }

    /// The class masks of chunk `c` from its brick references.
    fn chunk_masks(&self, c: &ChunkData) -> ChunkSwayMasks {
        let mut m = ChunkSwayMasks::default();
        if !self.any_material {
            return m;
        }
        for (i, r) in c.bricks.iter().enumerate() {
            let class = match r.kind() {
                BrickRefKind::Pool(b) => self.brick_class.get(b as usize).copied().unwrap_or(0),
                BrickRefKind::Uniform(mat) => self.class_of(mat),
                BrickRefKind::Empty => 0,
            };
            if class & 1 != 0 {
                m.blade[i >> 6] |= 1 << (i & 63);
            }
            if class & 2 != 0 {
                m.tree[i >> 6] |= 1 << (i & 63);
            }
        }
        m
    }

    fn grow_chunks(&mut self, ci: usize) {
        if self.chunk_class.len() <= ci {
            self.chunk_class.resize(ci + 1, ChunkSwayMasks::default());
            self.chunk_pos.resize(ci + 1, None);
            self.receive.resize(ci + 1, ChunkSwayMasks::default());
            self.receive_stamp.resize(ci + 1, 0);
            self.owner_stamp.resize(ci + 1, 0);
            self.recv_stamp.resize(ci + 1, 0);
            self.chunk_occ.resize(ci + 1, [0; 8]);
        }
    }

    fn set_chunk_class(&mut self, ci: usize, m: ChunkSwayMasks) {
        self.grow_chunks(ci);
        let old = std::mem::replace(&mut self.chunk_class[ci], m);
        if old != m {
            self.content = self.content + (!m.is_empty()) as u32 - (!old.is_empty()) as u32;
            self.changed_chunks.push(ci as u32);
        }
    }

    /// Chunks `first..` were uploaded with `data`.
    pub(super) fn chunks(&mut self, first: u32, data: &[ChunkData]) {
        for (i, c) in data.iter().enumerate() {
            let ci = first as usize + i;
            for (bi, r) in c.bricks.iter().enumerate() {
                if let BrickRefKind::Pool(b) = r.kind()
                    && (b as usize) < self.brick_owner.len()
                {
                    let owner = (ci as u32) << 9 | bi as u32;
                    if std::mem::replace(&mut self.brick_owner[b as usize], owner) != owner {
                        self.q_owner.push(b);
                        if self.brick_class[b as usize] != 0 {
                            self.q_rest_check.push(b);
                        }
                    }
                }
            }
            let m = self.chunk_masks(c);
            self.grow_chunks(ci);
            if let Some((li, cell)) = self.chunk_pos[ci]
                && self.entry(li as usize, cell) == Some(ci as u32)
            {
                let (old, new) = (self.chunk_class[ci].any(), m.any());
                self.borders
                    .push((li, cell, std::array::from_fn(|z| old[z] | new[z])));
            }
            self.set_chunk_class(ci, m);
            self.chunk_occ[ci] = c.brick_occupancy;
            self.recv_todo.push(ci as u32);
            self.uploaded_chunks.push(ci as u32);
        }
    }

    /// The GPU table entry of level `li` at absolute chunk `c`, if in the
    /// window.
    fn entry(&self, li: usize, c: IVec3) -> Option<u32> {
        let (o, d) = self.origins.get(li).copied().flatten()?;
        let r = c - o;
        let d = d.as_ivec3();
        if r.cmplt(IVec3::ZERO).any() || r.cmpge(d).any() {
            return None;
        }
        self.tables[li]
            .get((r.x + r.y * d.x + r.z * d.x * d.y) as usize)
            .copied()
    }

    /// The class masks a table entry stands for.
    fn entry_class(&self, e: Option<u32>) -> ChunkSwayMasks {
        match e {
            Some(e) if e & 0x8000_0000 == 0 => self
                .chunk_class
                .get(e as usize)
                .copied()
                .unwrap_or_default(),
            Some(e) if e < REF_EMPTY_FAR => ChunkSwayMasks::full(self.class_of((e & 0xFF) as u8)),
            _ => ChunkSwayMasks::default(),
        }
    }

    /// The pool chunk slot at level `li`'s absolute chunk `c`, if any.
    fn pool_chunk(&self, li: usize, c: IVec3) -> Option<u32> {
        self.entry(li, c).filter(|e| e & 0x8000_0000 == 0)
    }

    /// Recompute what changed and write it through `sink`.
    pub(super) fn flush(&mut self, world: &World, sink: &mut impl SwaySink) {
        let owners = std::mem::take(&mut self.dirty_owner);
        // One entry per brick whose class changed: a chunk's masks are
        // recomputed once, the first time it comes up.
        let stamp = self.next_stamp();
        for &ci in &owners {
            if ci < world.chunks.len() && world.chunks.is_live(ci) {
                self.grow_chunks(ci as usize);
                if std::mem::replace(&mut self.owner_stamp[ci as usize], stamp) == stamp {
                    continue;
                }
                let m = self.chunk_masks(world.chunks.get(ci));
                self.set_chunk_class(ci as usize, m);
            }
        }
        self.dirty_owner = owners;
        self.dirty_owner.clear();
        let changed = std::mem::take(&mut self.changed_chunks);
        for &ci in &changed {
            if let Some(Some((li, c))) = self.chunk_pos.get(ci as usize).copied()
                && self.entry(li as usize, c) == Some(ci)
            {
                self.push_around(li, c);
            }
        }
        self.changed_chunks = changed;
        self.changed_chunks.clear();
        self.flush_rest(world);
        self.flush_receive();
        self.flush_recv();
        self.flush_resets(world);
        self.flush_writes(sink);
    }

    /// A stamp no slot of `receive_stamp` or `owner_stamp` holds yet.
    fn next_stamp(&mut self) -> u32 {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.receive_stamp.fill(0);
            self.owner_stamp.fill(0);
            self.stamp = 1;
        }
        self.stamp
    }

    /// Recompute the queued cells' receive masks; queue the changed ones.
    fn flush_receive(&mut self) {
        let mut todo = std::mem::take(&mut self.todo);
        // A cell is queued up to nine times (once per changed neighbour):
        // each pool chunk is recomputed once, the first time it comes up
        // (the result does not depend on the order; no sort).
        let stamp = self.next_stamp();
        for &(li, c) in &todo {
            let li = li as usize;
            let Some(ci) = self.pool_chunk(li, c) else {
                continue;
            };
            self.grow_chunks(ci as usize);
            if std::mem::replace(&mut self.receive_stamp[ci as usize], stamp) == stamp {
                continue;
            }
            let n: [[ChunkSwayMasks; 3]; 3] = std::array::from_fn(|z| {
                std::array::from_fn(|x| {
                    let o = IVec3::new(x as i32 - 1, 0, z as i32 - 1);
                    self.entry_class(self.entry(li, c + o))
                })
            });
            let blade = receive(std::array::from_fn(|z| {
                std::array::from_fn(|x| &n[z][x].blade)
            }));
            let tree = receive(std::array::from_fn(|z| {
                std::array::from_fn(|x| &n[z][x].tree)
            }));
            let r = ChunkSwayMasks { blade, tree };
            if self.receive[ci as usize] != r {
                self.receive[ci as usize] = r;
                self.q_receive.push(ci);
                // What the chunk's bricks may show changed: rewrite them.
                self.uploaded_chunks.push(ci);
                self.recv_todo.push(ci);
            }
        }
        todo.clear();
        self.todo = todo;
    }
}

#[cfg(test)]
mod tests;
