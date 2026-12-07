//! Coarse chunks derived from level 0, never stored.
//!
//! A coarse chunk is a pure function of the generator and the edited
//! level 0 chunks under it. Every level 0 brick that differs from the
//! generator's (a touched brick of a live chunk, a brick of a stored
//! delta) makes the coarse brick above it a candidate; a candidate is
//! the any-rule downsample of its 8 children at the level below
//! ([`crate::lod`]), kept where it differs from the generator's brick at
//! its own level, and only bricks kept that way make the brick above
//! them a candidate in turn. That is live propagation's rule
//! ([`World::propagate_changed`]: rebuild above changed bricks, continue
//! from those that changed) written as a function of the state rather
//! than its history, so a coarse chunk derived on load equals the one
//! live propagation built with everything loaded, whatever order chunks
//! streamed in. (They part only where a brick was written back to its
//! generated content: live propagation keeps the downsample of it, the
//! derivation the generator's brick.)
//!
//! The main thread takes a snapshot of the inputs ([`World::coarse_derive`]:
//! the deltas, live chunks encoded the same way, and a fingerprint); a
//! stream worker generates and patches ([`CoarseDerive::derive`]); at
//! insertion the fingerprint is compared again
//! ([`World::coarse_fingerprint`]), and the derived bricks propagate into
//! the coarser chunks already loaded ([`World::insert_derived`]).
//!
//! Main-thread cost: the snapshot shares the stored deltas (`Arc`, no
//! copy) and hashes the inputs in the same pass; the inputs are found
//! with one range per z slab; and the upward rebuild at insertion is
//! skipped when the coarser chunk above still holds its own derivation
//! from the same inputs (it would rewrite nothing).

use std::sync::Arc;

use glam::IVec3;

use super::delta::{Content, DeltaBase, DeltaVoxels, put_brick};
use super::stored::StoredChunk;
use super::touch::LiveTouch;
use super::{EditedChunks, ord, unord};
use crate::brick::Brick;
use crate::consts::{brick_coord, brick_index_v};
use crate::hash::StableHasher;
use crate::lod::{downsample_contents, octant};
use crate::packed::{ChunkKind, PackedChunk};
use crate::refs::{BrickRefKind, ChunkRef};
use crate::world::{World, WorldError};

/// Set bits of a brick mask, ascending.
fn bits(mask: &[u64; 8]) -> impl Iterator<Item = usize> + '_ {
    mask.iter().enumerate().flat_map(|(w, &word)| {
        let mut rest = word;
        std::iter::from_fn(move || {
            (rest != 0).then(|| {
                let b = rest.trailing_zeros() as usize;
                rest &= rest - 1;
                w * 64 + b
            })
        })
    })
}

#[inline]
fn set(mask: &mut [u64; 8], i: usize) {
    mask[i >> 6] |= 1 << (i & 63);
}

/// What the derivation of one coarse chunk reads, taken on the main
/// thread so a stream worker can derive it ([`World::coarse_derive`]).
#[derive(Debug, Clone)]
pub struct CoarseDerive {
    level: usize,
    coord: IVec3,
    /// The edited level 0 chunks under the coarse chunk and their
    /// changed bricks (against the generator's chunk, or air); stored
    /// deltas shared, not copied.
    edits: Vec<(IVec3, Arc<DeltaVoxels>)>,
    /// Bit per material that flows (the liquid rule of the downsample).
    flows: [u64; 4],
    fingerprint: u64,
}

impl CoarseDerive {
    /// The coarse chunk's level.
    pub fn level(&self) -> usize {
        self.level
    }

    /// The coarse chunk's coordinate.
    pub fn coord(&self) -> IVec3 {
        self.coord
    }

    /// [`World::coarse_fingerprint`] when the snapshot was taken: the
    /// inputs are still current at insertion if it is unchanged.
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    /// Edited level 0 chunks the derivation reads (each costs a
    /// generation, as does each intermediate chunk above them).
    pub fn level0_count(&self) -> usize {
        self.edits.len()
    }

    /// Turn `target`, the generator's chunk at the coarse chunk, into
    /// the derived chunk. `generate(lod, coord, out)` makes the
    /// generator's chunk (level index = lod); `scratch` holds reusable
    /// chunks. Returns the bricks of `target` that differ from the
    /// generator's (bit `x + y*8 + z*64`).
    pub fn derive(
        &self,
        generate: &mut dyn FnMut(u8, IVec3, &mut PackedChunk),
        scratch: &mut Vec<PackedChunk>,
        target: &mut PackedChunk,
    ) -> [u64; 8] {
        let all: Vec<usize> = (0..self.edits.len()).collect();
        self.patch(self.level, self.coord, &all, generate, scratch, target)
    }

    fn flows(&self, m: u8) -> bool {
        (self.flows[(m >> 6) as usize] >> (m & 63)) & 1 != 0
    }

    /// Patch `out` (the generator's chunk `c` at level `k >= 1`) from
    /// the edits `idx` under it; the derived bricks.
    fn patch(
        &self,
        k: usize,
        c: IVec3,
        idx: &[usize],
        generate: &mut dyn FnMut(u8, IVec3, &mut PackedChunk),
        scratch: &mut Vec<PackedChunk>,
        out: &mut PackedChunk,
    ) -> [u64; 8] {
        let keep = out.materials.len() == out.mixed.len();
        if !keep {
            out.materials.clear();
        }
        let flows = |m: u8| self.flows(m);
        let mut derived = [0u64; 8];
        let mut sub = Vec::with_capacity(idx.len());
        for o in 0..8u32 {
            let off = octant(o);
            let cc = c * 2 + off.as_ivec3();
            sub.clear();
            sub.extend(
                idx.iter()
                    .copied()
                    .filter(|&i| self.edits[i].0 >> (k as i32 - 1) == cc),
            );
            let Some(&first) = sub.first() else {
                continue;
            };
            let mut child = scratch.pop().unwrap_or_default();
            let changed = if k == 1 {
                self.level0(first, generate, scratch, &mut child)
            } else {
                generate((k - 1) as u8, cc, &mut child);
                self.patch(k - 1, cc, &sub, generate, scratch, &mut child)
            };
            // The bricks above the child's changed ones; their 8 children
            // all lie in this child chunk.
            let mut candidates = [0u64; 8];
            for i in bits(&changed) {
                set(&mut candidates, brick_index_v(off * 4 + brick_coord(i) / 2));
            }
            for p in bits(&candidates) {
                let first_kid = (brick_coord(p) - off * 4) * 2;
                let kids: [Content<'_>; 8] = std::array::from_fn(|s| {
                    Content::of_packed(&child, brick_index_v(first_kid + octant(s as u32)))
                });
                let mut b = Brick::EMPTY;
                let r = downsample_contents(&kids, &flows, &mut b);
                let new = match r.kind() {
                    BrickRefKind::Empty => Content::Empty,
                    BrickRefKind::Uniform(m) => Content::Uniform(m),
                    BrickRefKind::Pool(_) => Content::Mixed(&b),
                };
                if new.same(&Content::of_packed(out, p)) {
                    continue;
                }
                if let BrickRefKind::Uniform(m) = r.kind() {
                    b = Brick::filled(m);
                }
                put_brick(out, p, &b, keep);
                set(&mut derived, p);
            }
            scratch.push(child);
        }
        derived
    }

    /// The content of edited level 0 chunk `edits[i]` into `out`; its
    /// bricks that differ from the generator's.
    fn level0(
        &self,
        i: usize,
        generate: &mut dyn FnMut(u8, IVec3, &mut PackedChunk),
        scratch: &mut Vec<PackedChunk>,
        out: &mut PackedChunk,
    ) -> [u64; 8] {
        let (c, v) = &self.edits[i];
        let mut g = scratch.pop().unwrap_or_default();
        generate(0, *c, &mut g);
        out.clear();
        let candidates = match v.base() {
            DeltaBase::Generated => {
                out.data = g.data;
                out.mixed.clone_from(&g.mixed);
                out.materials.clone_from(&g.materials);
                v.touched()
            }
            DeltaBase::Air => [u64::MAX; 8],
        };
        v.apply(out);
        let mut changed = [0u64; 8];
        for b in bits(&candidates) {
            if !Content::of_packed(out, b).same(&Content::of_packed(&g, b)) {
                set(&mut changed, b);
            }
        }
        scratch.push(g);
        changed
    }
}

impl EditedChunks {
    /// Coarse chunk `(level, coord)` now holds its derivation from the
    /// inputs `fingerprint` names.
    fn remember_derived(&mut self, level: usize, coord: IVec3, fingerprint: u64) {
        self.derived.insert(ord((level as u8, coord)), fingerprint);
    }

    /// Coarse chunk `(level, coord)` was written, replaced or unloaded:
    /// it no longer holds a known derivation. A no-op for level 0.
    pub(crate) fn forget_derived(&mut self, level: usize, coord: IVec3) {
        if level > 0 && !self.derived.is_empty() {
            self.derived.remove(&ord((level as u8, coord)));
        }
    }

    /// The fingerprint coarse chunk `(level, coord)` was derived from, if
    /// it still holds that derivation.
    fn derived_with(&self, level: usize, coord: IVec3) -> Option<u64> {
        self.derived.get(&ord((level as u8, coord))).copied()
    }
}

/// Where an edited level 0 chunk under a coarse chunk is.
enum Under<'a> {
    Live(&'a LiveTouch),
    Stored(&'a StoredChunk),
}

impl World {
    /// Brick `i` of loaded level 0 chunk `c`.
    pub(crate) fn content0(&self, c: IVec3, i: usize) -> Content<'_> {
        match self.brick_ref(0, c, i).kind() {
            BrickRefKind::Empty => Content::Empty,
            BrickRefKind::Uniform(m) => Content::Uniform(m),
            BrickRefKind::Pool(j) => Content::Mixed(self.brick_data(j)),
        }
    }

    /// Call `f` for every edited level 0 chunk under coarse chunk
    /// `(level, coord)` that has changed bricks: live ones with a touch,
    /// stored ones. Slab by slab in z (one range per slab, not per row:
    /// a level 5 chunk has 1024 rows); live before stored in a slab.
    fn level0_under(&self, level: usize, coord: IVec3, mut f: impl FnMut(IVec3, Under<'_>)) {
        if !self.edited.has_edits_under(level, coord) {
            return;
        }
        let lo = coord << level as i32;
        let hi = lo + IVec3::splat((1 << level) - 1);
        let inside = |c: IVec3| c.x >= lo.x && c.x <= hi.x;
        for z in lo.z..=hi.z {
            let slab = (0u8, z, lo.y, lo.x)..=(0u8, z, hi.y, hi.x);
            for k in self.edited.live.range(slab.clone()) {
                let c = unord(k).1;
                if inside(c)
                    && let Some(t) = self.edited.touches.get(c)
                {
                    f(c, Under::Live(t));
                }
            }
            for (k, s) in self.edited.stored.range(slab) {
                let c = unord(k).1;
                if inside(c) {
                    f(c, Under::Stored(s));
                }
            }
        }
    }

    /// Add edited level 0 chunk `c` to a fingerprint.
    fn fingerprint_one(&self, h: &mut StableHasher, c: IVec3, u: &Under<'_>) {
        for v in c.to_array() {
            h.write_i64(v as i64);
        }
        match u {
            Under::Stored(s) => h.write_u64(s.content_hash()),
            Under::Live(t) => {
                for w in t.mask {
                    h.write_u64(w);
                }
                for i in bits(&t.mask) {
                    match self.content0(c, i) {
                        Content::Empty => h.write_u32(0),
                        Content::Uniform(m) => h.write_u32(1 + m as u32),
                        Content::Mixed(b) => {
                            h.write_u32(0x100);
                            h.write_bytes(&b.voxels);
                        }
                    }
                }
            }
        }
    }

    /// A fingerprint of everything a derivation of coarse chunk `(level,
    /// coord)` reads from level 0: 0 when nothing (the generator's chunk
    /// is the answer). Equal fingerprints mean a derivation is current.
    pub fn coarse_fingerprint(&self, level: usize, coord: IVec3) -> u64 {
        let mut h: Option<StableHasher> = None;
        self.level0_under(level, coord, |c, u| {
            self.fingerprint_one(h.get_or_insert_with(StableHasher::new), c, &u);
        });
        h.map_or(0, |h| h.finish().max(1))
    }

    /// The inputs to derive coarse chunk `(level, coord)` (level 1 and
    /// up), or `None` when no edited level 0 chunk lies under it (the
    /// generator's chunk is the coarse chunk). Allocates the snapshot:
    /// call it for chunks being streamed in, not per frame.
    pub fn coarse_derive(&self, level: usize, coord: IVec3) -> Option<CoarseDerive> {
        if level == 0 || !self.edited.has_edits_under(level, coord) {
            return None;
        }
        debug_assert!(
            self.levels
                .iter()
                .enumerate()
                .all(|(i, l)| l.lod as usize == i),
            "derive invariant: level i has lod i"
        );
        let mut edits = Vec::new();
        // The fingerprint in the same pass, as `coarse_fingerprint`.
        let mut h = StableHasher::new();
        self.level0_under(level, coord, |c, u| {
            self.fingerprint_one(&mut h, c, &u);
            let v = match u {
                Under::Stored(StoredChunk::Delta(d)) => Arc::clone(d.voxels()),
                Under::Live(t) => Arc::new(DeltaVoxels::encode(
                    |i| self.content0(c, i),
                    DeltaBase::Generated,
                    |i| t.has(i).then(|| self.edited.touches.content(t.base[i])),
                )),
            };
            edits.push((c, v));
        });
        if edits.is_empty() {
            return None;
        }
        let mut flows = [0u64; 4];
        for m in 1..=u8::MAX {
            if self.materials.flows(m) {
                flows[(m >> 6) as usize] |= 1 << (m & 63);
            }
        }
        Some(CoarseDerive {
            level,
            coord,
            edits,
            flows,
            fingerprint: h.finish().max(1),
        })
    }

    /// Insert `packed`, a coarse chunk derived at `(level, coord)` from
    /// the inputs `fingerprint` names ([`CoarseDerive::fingerprint`], 0
    /// for none), whose bricks `derived` differ from the generator's, and
    /// rebuild the bricks above those in the coarser chunks already
    /// loaded (by live propagation's rule), which may have been built
    /// without them while this chunk was missing. The rebuild is skipped
    /// when it would write nothing: the chunk above holds its own
    /// derivation from the inputs under it now, and `fingerprint` is
    /// current too (that derivation made each brick above this chunk's
    /// derived bricks from the same bricks by the same rule).
    pub fn insert_derived(
        &mut self,
        level: usize,
        coord: IVec3,
        packed: &PackedChunk,
        derived: [u64; 8],
        fingerprint: u64,
    ) -> Result<ChunkKind, WorldError> {
        let kind = self.insert_packed(level, coord, packed)?;
        self.edited.remember_derived(level, coord, fingerprint);
        if derived != [0; 8] && level + 1 < self.levels.len() {
            if self.parent_holds_derivation(level, coord, fingerprint) {
                self.edited.rebuilds_skipped += 1;
                return Ok(kind);
            }
            let first = coord * 8;
            let mut changed = bits(&derived)
                .map(|i| first + brick_coord(i).as_ivec3())
                .collect();
            self.propagate_changed_from(level, &mut changed)?;
        }
        Ok(kind)
    }

    /// Whether the chunk above coarse chunk `(level, coord)` is loaded and
    /// holds its derivation from the inputs under it now, and
    /// `fingerprint` (what this chunk was derived from) is current.
    fn parent_holds_derivation(&self, level: usize, coord: IVec3, fingerprint: u64) -> bool {
        let (pl, p) = (level + 1, coord >> 1);
        let Some(fp) = self.edited.derived_with(pl, p) else {
            return false;
        };
        self.chunk_ref(pl, p) != ChunkRef::UNLOADED
            && fp == self.coarse_fingerprint(pl, p)
            && fingerprint == self.coarse_fingerprint(level, coord)
    }

    /// Upward rebuilds [`World::insert_derived`] skipped since the world
    /// was made, because the chunk above already held them.
    pub fn derived_rebuilds_skipped(&self) -> u64 {
        self.edited.rebuilds_skipped
    }

    /// Generate and derive coarse chunk `(level, coord)` now, on this
    /// thread, with the world's chunk base, and insert it in place of
    /// what its slot holds (an undo restored the level 0 it was derived
    /// from; tests stream this way). Returns whether it is in its window.
    /// Fails without a chunk base, or on a full pool (the slot is then
    /// unchanged).
    pub fn derive_coarse_now(&mut self, level: usize, coord: IVec3) -> Result<bool, WorldError> {
        let Some(base) = self.edited.base.0.clone() else {
            return Err(WorldError::NoChunkBase(coord));
        };
        let l = self
            .levels
            .get(level)
            .ok_or(WorldError::NoSuchLevel(level))?;
        if level == 0 || !l.contains(coord) {
            return Ok(false);
        }
        let mut out = PackedChunk::empty();
        base.base_chunk(level as u8, coord, &mut out);
        let (derived, fingerprint) = match self.coarse_derive(level, coord) {
            Some(d) => (
                d.derive(
                    &mut |lod, c, o| base.base_chunk(lod, c, o),
                    &mut Vec::new(),
                    &mut out,
                ),
                d.fingerprint(),
            ),
            None => ([0; 8], 0),
        };
        self.insert_derived(level, coord, &out, derived, fingerprint)?;
        Ok(true)
    }
}
