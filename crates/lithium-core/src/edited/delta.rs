//! Level 0 chunk deltas: an edited level 0 chunk outside its window is
//! kept as its difference from the generator's chunk, whatever changed
//! it.
//!
//! A [`ChunkDelta`] names the bricks that differ from its base (the
//! touched mask, bit `x + y*8 + z*64`) and, in mask order, what each one
//! holds: empty, uniform, the voxels that differ from the base brick
//! (sparse), or all 512 materials (full, when more than
//! [`SPARSE_MAX`] differ or the base brick is not known). Restoring is
//! the base chunk with the touched bricks overwritten
//! ([`ChunkDelta::apply`]).

use std::mem::size_of;
use std::sync::Arc;

use crate::attr::StructurePage;
use crate::brick::{Brick, BrickMaterials};
use crate::consts::{BRICK_VOXELS, CHUNK_BRICK_COUNT};
use crate::packed::{ChunkKind, PackedChunk, SimRecord};
use crate::refs::{BrickRef, BrickRefKind};

mod saved;

/// Most differing voxels a brick is stored sparse with: past it the 64
/// byte mask and the values cost more than the 512 materials.
pub const SPARSE_MAX: usize = BRICK_VOXELS - 64;

/// What a delta is relative to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaBase {
    /// The generator's chunk (the world's [`crate::ChunkBase`]).
    Generated,
    /// An all-air chunk: every non-empty brick is in the delta. A world
    /// without a chunk base stores this way, and saves of formats before
    /// deltas load this way.
    Air,
}

/// One touched brick of a [`ChunkDelta`]: its content relative to the
/// base chunk's brick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaBrick {
    /// All air.
    Empty,
    /// Every voxel this material.
    Uniform(u8),
    /// The voxels that differ from the base brick: at this payload
    /// offset, their mask (8 little-endian `u64`, the occupancy layout),
    /// then one material per set bit in voxel order.
    Sparse(u32),
    /// All 512 materials at this payload offset.
    Full(u32),
}

/// One brick's content, borrowed: what the encoder compares.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Content<'a> {
    Empty,
    Uniform(u8),
    Mixed(&'a Brick),
}

impl Content<'_> {
    /// Brick `i` of a packed chunk.
    pub(crate) fn of_packed(p: &PackedChunk, i: usize) -> Content<'_> {
        match p.data.bricks[i].kind() {
            BrickRefKind::Empty => Content::Empty,
            BrickRefKind::Uniform(m) => Content::Uniform(m),
            BrickRefKind::Pool(j) => Content::Mixed(&p.mixed[j as usize]),
        }
    }

    fn material(&self, v: usize) -> u8 {
        match self {
            Content::Empty => 0,
            Content::Uniform(m) => *m,
            Content::Mixed(b) => b.voxels[v],
        }
    }

    /// Whether both hold the same voxels.
    pub(crate) fn same(&self, other: &Content<'_>) -> bool {
        match (self, other) {
            (Content::Empty, Content::Empty) => true,
            (Content::Uniform(a), Content::Uniform(b)) => a == b,
            (Content::Mixed(a), Content::Mixed(b)) => a.voxels == b.voxels,
            _ => (0..BRICK_VOXELS).all(|v| self.material(v) == other.material(v)),
        }
    }
}

/// The voxel part of a delta: the touched mask and, in mask order, each
/// touched brick's content against the base chunk's brick. A
/// [`ChunkDelta`] holds one; a coarse derivation's snapshot of a live
/// chunk is one on its own (`derive.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeltaVoxels {
    base: DeltaBase,
    touched: [u64; 8],
    bricks: Vec<DeltaBrick>,
    payload: Vec<u8>,
    /// Every touched brick was encoded against its known base brick (no
    /// brick kept whole because its base was not known): the delta is
    /// then the one the base chunk and the content give, whatever the
    /// chunk's history (saves write such deltas as they are).
    exact: bool,
}

/// An edited level 0 chunk kept as its difference from its base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkDelta {
    /// Shared, so a coarse derivation's snapshot takes it without a copy.
    voxels: Arc<DeltaVoxels>,
    /// [`crate::state_hash::packed_hash`] of the whole chunk: the state
    /// hash and [`crate::World::chunk_hash`] read it without restoring.
    hash: u64,
    /// `hash` was computed before a save's materials were renumbered on
    /// load: [`crate::World::resolve_stale_hashes`] recomputes it on the
    /// generator's chunk.
    hash_stale: bool,
    /// What the restored chunk is (streaming budgets by it).
    kind: ChunkKind,
    /// Mixed bricks of the restored chunk (the pool room it needs).
    mixed: u32,
    /// The chunk's structure pages (already only built bricks).
    pub structure: Vec<StructurePage>,
    /// The chunk's frozen simulation record, if any.
    pub sim: Option<Box<SimRecord>>,
}

#[inline]
fn bit(mask: &[u64; 8], i: usize) -> bool {
    (mask[i >> 6] >> (i & 63)) & 1 != 0
}

/// Set brick `i` of `out` to `brick`, as empty, uniform or mixed (in place
/// of the brick's pool entry when it had one). `keep`: `out.materials`
/// is in step with `out.mixed` and stays so.
pub(crate) fn put_brick(out: &mut PackedChunk, i: usize, brick: &Brick, keep: bool) {
    if brick.is_empty() {
        out.data.set_brick(i, BrickRef::EMPTY);
    } else if let Some(m) = brick.is_uniform() {
        out.data.set_brick(i, BrickRef::uniform(m));
    } else if let BrickRefKind::Pool(j) = out.data.bricks[i].kind() {
        out.mixed[j as usize] = *brick;
        if keep {
            out.materials[j as usize] = BrickMaterials::of(&brick.voxels);
        }
    } else {
        out.mixed.push(*brick);
        if keep {
            out.materials.push(BrickMaterials::of(&brick.voxels));
        }
        out.data
            .set_brick(i, BrickRef::pool(out.mixed.len() as u32 - 1));
    }
}

impl DeltaVoxels {
    /// Encode the bricks `cur(i)` against `against`. `base(i)` says what
    /// brick `i` is relative to: `None` when it is untouched (it equals
    /// the base brick), `Some(None)` when it is touched and its base brick
    /// is not known, `Some(Some(b))` when the base brick is `b` (a brick
    /// equal to it is dropped).
    pub(crate) fn encode<'a, 'b>(
        cur: impl Fn(usize) -> Content<'a>,
        against: DeltaBase,
        base: impl Fn(usize) -> Option<Option<Content<'b>>>,
    ) -> DeltaVoxels {
        let mut d = DeltaVoxels {
            base: against,
            touched: [0; 8],
            bricks: Vec::new(),
            payload: Vec::new(),
            exact: true,
        };
        for i in 0..CHUNK_BRICK_COUNT {
            let Some(b) = base(i) else {
                continue;
            };
            let cur = cur(i);
            if b.is_some_and(|b| cur.same(&b)) {
                continue;
            }
            d.touched[i >> 6] |= 1 << (i & 63);
            d.exact &= b.is_some();
            let entry = match cur {
                Content::Empty => DeltaBrick::Empty,
                Content::Uniform(m) => DeltaBrick::Uniform(m),
                Content::Mixed(x) => d.push_mixed(x, b),
            };
            d.bricks.push(entry);
        }
        d.bricks.shrink_to_fit();
        d.payload.shrink_to_fit();
        d
    }

    fn push_mixed(&mut self, x: &Brick, base: Option<Content<'_>>) -> DeltaBrick {
        let at = self.payload.len() as u32;
        if let Some(b) = base {
            let mut mask = [0u64; 8];
            let mut n = 0;
            for v in 0..BRICK_VOXELS {
                if x.voxels[v] != b.material(v) {
                    mask[v >> 6] |= 1 << (v & 63);
                    n += 1;
                }
            }
            if n <= SPARSE_MAX {
                for w in mask {
                    self.payload.extend_from_slice(&w.to_le_bytes());
                }
                self.payload.extend(
                    (0..BRICK_VOXELS)
                        .filter(|&v| bit(&mask, v))
                        .map(|v| x.voxels[v]),
                );
                return DeltaBrick::Sparse(at);
            }
        }
        self.payload.extend_from_slice(&x.voxels);
        DeltaBrick::Full(at)
    }

    /// See [`ChunkDelta::apply`].
    pub(crate) fn apply(&self, out: &mut PackedChunk) {
        let keep = out.materials.len() == out.mixed.len();
        if !keep {
            out.materials.clear();
        }
        for (i, &d) in self.touched_bricks().zip(&self.bricks) {
            let base = out.data.bricks[i];
            let brick = match d {
                DeltaBrick::Empty => {
                    out.data.set_brick(i, BrickRef::EMPTY);
                    continue;
                }
                DeltaBrick::Uniform(m) => {
                    out.data.set_brick(i, BrickRef::uniform(m));
                    continue;
                }
                DeltaBrick::Sparse(at) => {
                    let mut b = match base.kind() {
                        BrickRefKind::Empty => Brick::EMPTY,
                        BrickRefKind::Uniform(m) => Brick::filled(m),
                        BrickRefKind::Pool(j) => out.mixed[j as usize],
                    };
                    let at = at as usize;
                    let mut mask = [0u64; 8];
                    for (w, m) in mask.iter_mut().enumerate() {
                        let s = at + w * 8;
                        *m = u64::from_le_bytes(
                            self.payload[s..s + 8]
                                .try_into()
                                .expect("delta invariant: a sparse brick has its mask"),
                        );
                    }
                    let values = &self.payload[at + 64..];
                    for (k, v) in (0..BRICK_VOXELS).filter(|&v| bit(&mask, v)).enumerate() {
                        b.voxels[v] = values[k];
                    }
                    b.rebuild_occupancy();
                    b
                }
                DeltaBrick::Full(at) => {
                    let at = at as usize;
                    let mut b = Brick::EMPTY;
                    b.voxels
                        .copy_from_slice(&self.payload[at..at + BRICK_VOXELS]);
                    b.rebuild_occupancy();
                    b
                }
            };
            put_brick(out, i, &brick, keep);
        }
    }

    /// The touched brick indices, ascending.
    pub(crate) fn touched_bricks(&self) -> impl Iterator<Item = usize> + '_ {
        (0..CHUNK_BRICK_COUNT).filter(|&i| bit(&self.touched, i))
    }

    /// The touched mask.
    pub(crate) fn touched(&self) -> [u64; 8] {
        self.touched
    }

    /// What the delta is relative to.
    pub(crate) fn base(&self) -> DeltaBase {
        self.base
    }

    /// Heap and inline bytes of the entries and payload.
    pub(crate) fn bytes(&self) -> usize {
        size_of::<DeltaVoxels>() + self.bricks.len() * size_of::<DeltaBrick>() + self.payload.len()
    }
}

impl ChunkDelta {
    /// Encode `packed` (a whole chunk, materials, structure pages
    /// and record left out) against `against`; `base` as for
    /// [`DeltaVoxels::encode`].
    pub(crate) fn encode<'a>(
        packed: &PackedChunk,
        against: DeltaBase,
        base: impl Fn(usize) -> Option<Option<Content<'a>>>,
    ) -> ChunkDelta {
        ChunkDelta {
            voxels: Arc::new(DeltaVoxels::encode(
                |i| Content::of_packed(packed, i),
                against,
                base,
            )),
            hash: crate::state_hash::packed_hash(packed),
            hash_stale: false,
            kind: packed.kind(),
            mixed: packed.data.pool_bricks().count() as u32,
            structure: Vec::new(),
            sim: None,
        }
    }

    /// The voxel part (touched mask and brick contents).
    pub(crate) fn voxels(&self) -> &Arc<DeltaVoxels> {
        &self.voxels
    }

    /// Overwrite the touched bricks of `out` (the base chunk: the
    /// generator's for [`DeltaBase::Generated`], all air for
    /// [`DeltaBase::Air`]) with the delta's. Keeps `out.materials` in
    /// step when it was. Allocation free unless a brick that was not
    /// mixed in the base becomes mixed.
    pub fn apply(&self, out: &mut PackedChunk) {
        self.voxels.apply(out);
    }

    /// The touched brick indices, ascending.
    pub fn touched_bricks(&self) -> impl Iterator<Item = usize> + '_ {
        self.voxels.touched_bricks()
    }

    /// The touched mask (bit `x + y*8 + z*64` per brick).
    pub fn touched(&self) -> [u64; 8] {
        self.voxels.touched
    }

    /// The touched bricks' contents, in mask order.
    pub fn bricks(&self) -> &[DeltaBrick] {
        &self.voxels.bricks
    }

    /// What the delta is relative to.
    pub fn base(&self) -> DeltaBase {
        self.voxels.base
    }

    /// Content hash of the whole chunk ([`crate::state_hash::packed_hash`]).
    pub fn content_hash(&self) -> u64 {
        self.hash
    }

    /// What the restored chunk is.
    pub fn kind(&self) -> ChunkKind {
        self.kind
    }

    /// Mixed bricks of the restored chunk.
    pub fn mixed_count(&self) -> usize {
        self.mixed as usize
    }

    /// Whether every touched brick is encoded against its known base
    /// brick (see `DeltaVoxels::exact`).
    pub fn is_exact(&self) -> bool {
        self.voxels.exact
    }

    /// Whether the content hash waits to be recomputed (a save loaded
    /// with renumbered materials).
    pub fn hash_is_stale(&self) -> bool {
        self.hash_stale
    }

    /// Set the content hash (recomputed on the restored chunk).
    pub(crate) fn set_hash(&mut self, hash: u64) {
        self.hash = hash;
        self.hash_stale = false;
    }

    /// See [`DeltaVoxels::entry_bytes`].
    pub(crate) fn entry_bytes(&self, b: DeltaBrick) -> &[u8] {
        self.voxels.entry_bytes(b)
    }

    /// Material of voxel `v` (brick-local index) of brick `i` where the
    /// delta alone says it: `None` where it is the generator's.
    pub(crate) fn known_material(&self, i: usize, v: usize) -> Option<u8> {
        self.voxels.known_material(i, v)
    }

    /// Bytes the delta holds: itself, its brick entries and payload, and
    /// its structure pages.
    pub fn bytes(&self) -> usize {
        size_of::<ChunkDelta>() - size_of::<Arc<DeltaVoxels>>()
            + self.voxels.bytes()
            + self.structure.len() * (size_of::<StructurePage>() + BRICK_VOXELS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk_with(bricks: &[(usize, Brick)]) -> PackedChunk {
        let mut p = PackedChunk::uniform(3);
        for (i, b) in bricks {
            if b.is_empty() {
                p.data.set_brick(*i, BrickRef::EMPTY);
            } else if let Some(m) = b.is_uniform() {
                p.data.set_brick(*i, BrickRef::uniform(m));
            } else {
                p.mixed.push(*b);
                p.data
                    .set_brick(*i, BrickRef::pool(p.mixed.len() as u32 - 1));
            }
        }
        p
    }

    fn some_mixed(n: usize, m: u8) -> Brick {
        let mut b = Brick::filled(3);
        for v in 0..n {
            b.set_index(v * 7 % BRICK_VOXELS, m);
        }
        b
    }

    /// Every brick form round trips against a generated base, and bricks
    /// equal to their base are dropped.
    #[test]
    fn every_form_round_trips() {
        let base = chunk_with(&[(1, some_mixed(10, 5)), (2, some_mixed(20, 6))]);
        let cur = chunk_with(&[
            (0, Brick::EMPTY),
            (1, some_mixed(10, 5)),
            (2, some_mixed(30, 7)),
            (3, Brick::filled(9)),
            (4, some_mixed(500, 8)),
            (5, some_mixed(2, 4)),
        ]);
        let d = ChunkDelta::encode(&cur, DeltaBase::Generated, |i| {
            (i < 8).then(|| Some(Content::of_packed(&base, i)))
        });
        let kinds: Vec<_> = d
            .bricks()
            .iter()
            .map(|b| match b {
                DeltaBrick::Empty => 'e',
                DeltaBrick::Uniform(_) => 'u',
                DeltaBrick::Sparse(_) => 's',
                DeltaBrick::Full(_) => 'f',
            })
            .collect();
        assert_eq!(d.touched_bricks().collect::<Vec<_>>(), vec![0, 2, 3, 4, 5]);
        assert_eq!(kinds, vec!['e', 's', 'u', 'f', 's']);
        let mut out = base.clone();
        d.apply(&mut out);
        for i in 0..CHUNK_BRICK_COUNT {
            assert!(
                Content::of_packed(&out, i).same(&Content::of_packed(&cur, i)),
                "brick {i}"
            );
        }
        assert_eq!(crate::state_hash::packed_hash(&out), d.content_hash());
        assert_eq!(d.kind(), ChunkKind::Mixed);
    }

    /// Against air, every non-empty brick is kept and restores onto an
    /// empty chunk.
    #[test]
    fn air_deltas_restore_onto_air() {
        let cur = chunk_with(&[(0, Brick::EMPTY), (9, some_mixed(40, 2))]);
        let d = ChunkDelta::encode(&cur, DeltaBase::Air, |_| Some(Some(Content::Empty)));
        assert_eq!(d.touched_bricks().count(), CHUNK_BRICK_COUNT - 1);
        let mut out = PackedChunk::empty();
        d.apply(&mut out);
        assert_eq!(out, cur);
    }
}
