//! Stashing and restoring edited level 0 chunks as deltas: a
//! stash encodes the touched bricks against their base copies; a restore
//! is the generator's chunk with the touched bricks overwritten.

use std::borrow::Cow;
use std::sync::Arc;

use glam::IVec3;

use super::delta::{ChunkDelta, Content, DeltaBase};
use super::stored::{BaseSource, ChunkBase, StoredChunk};
use super::zyx;
use crate::consts::CHUNK_BRICK_COUNT;
use crate::packed::{ChunkKind, PackedChunk};
use crate::world::{World, WorldError};

impl World {
    /// Store edited level 0 chunks against `base`, the generator's
    /// chunks (the streamer installs its generator). Without one, they
    /// are stored against air.
    pub fn set_chunk_base(&mut self, base: Arc<dyn ChunkBase>) {
        self.edited.base = BaseSource(Some(base));
        self.resolve_stale_hashes();
    }

    /// Recompute the content hashes a save loaded with renumbered
    /// materials left stale (a delta's hash covers the generator's
    /// voxels, so it needs the generator's chunk), one generation per
    /// such delta. Does nothing without a chunk base or stale hashes; the
    /// streamer calls it on every update, after installing its generator.
    pub fn resolve_stale_hashes(&mut self) {
        if !self.edited.stale_hashes {
            return;
        }
        let Some(base) = self.edited.base.0.clone() else {
            return;
        };
        let mut g = PackedChunk::empty();
        for (k, s) in self.edited.stored.iter_mut() {
            let StoredChunk::Delta(d) = s;
            // Only deltas against the generator go stale (`ChunkDelta::remap`).
            if d.hash_is_stale() {
                base.base_chunk(0, super::unord(k).1, &mut g);
                d.apply(&mut g);
                d.set_hash(crate::state_hash::packed_hash(&g));
            }
        }
        self.edited.stale_hashes = false;
    }

    /// Whether `base` is the world's chunk base.
    pub fn chunk_base_is(&self, base: &Arc<dyn ChunkBase>) -> bool {
        self.edited
            .base
            .0
            .as_ref()
            .is_some_and(|b| Arc::ptr_eq(b, base))
    }

    /// Edited level 0 chunk `coord` (live or stored) as a save writes it,
    /// with its structure pages and without its record (records are saved
    /// apart): its delta against the generator's chunk in the one form
    /// the content gives, whatever the chunk's history. Live chunks and
    /// stored deltas whose bases are all known encode without generating;
    /// a chunk with a brick of unknown base (written while unloaded,
    /// installed whole, or loaded from a format before 27) is generated
    /// once and encoded against it. A world without a chunk base writes
    /// deltas against air (its stored deltas as they are). `None` if the
    /// chunk is neither loaded nor stored.
    pub(crate) fn save_delta(&self, coord: IVec3) -> Option<Cow<'_, ChunkDelta>> {
        let base = self.edited.base.0.as_ref();
        if let Some(mut p) = self.pack_chunk(0, coord) {
            let structure = std::mem::take(&mut p.structure);
            let touches = &self.edited.touches;
            let touch = touches.get(coord);
            let unknown = touch.is_some_and(|t| {
                (0..CHUNK_BRICK_COUNT).any(|i| t.has(i) && touches.content(t.base[i]).is_none())
            });
            let mut d = match base {
                None => ChunkDelta::encode(&p, DeltaBase::Air, |_| Some(Some(Content::Empty))),
                Some(b) if unknown => {
                    let mut g = PackedChunk::empty();
                    b.base_chunk(0, coord, &mut g);
                    ChunkDelta::encode(&p, DeltaBase::Generated, |i| {
                        Some(Some(Content::of_packed(&g, i)))
                    })
                }
                Some(_) => ChunkDelta::encode(&p, DeltaBase::Generated, |i| {
                    touch
                        .filter(|t| t.has(i))
                        .map(|t| touches.content(t.base[i]))
                }),
            };
            d.structure = structure;
            return Some(Cow::Owned(d));
        }
        let StoredChunk::Delta(d) = self.edited.stored_chunk(0, coord)?;
        let canonical = d.base() == DeltaBase::Generated && d.is_exact() && !d.hash_is_stale();
        let Some(b) = base.filter(|_| !canonical) else {
            // Without a chunk base, a stale hash (a save loaded with
            // renumbered materials into a world that never streamed) is
            // written as it is.
            return Some(Cow::Borrowed(d));
        };
        let mut g = PackedChunk::empty();
        b.base_chunk(0, coord, &mut g);
        let mut content = match d.base() {
            DeltaBase::Generated => g.clone(),
            DeltaBase::Air => PackedChunk::empty(),
        };
        d.apply(&mut content);
        let mut e = ChunkDelta::encode(&content, DeltaBase::Generated, |i| {
            Some(Some(Content::of_packed(&g, i)))
        });
        e.structure = d.structure.clone();
        Some(Cow::Owned(e))
    }

    /// Move live edited level 0 chunk `coord` into the store as its
    /// delta (with its structure pages and frozen record).
    pub(crate) fn stash_level0(&mut self, coord: IVec3) {
        let touch = self.edited.touches.take(coord);
        let Some(mut p) = self.pack_chunk(0, coord) else {
            // Unloaded: nothing to keep (cannot happen for an edited
            // chunk unless it was evicted without stashing).
            if let Some(t) = touch {
                self.edited.touches.release(t);
            }
            self.edited.unmark(0, coord);
            return;
        };
        let structure = std::mem::take(&mut p.structure);
        let mut d = if self.edited.base.0.is_some() {
            let touches = &self.edited.touches;
            ChunkDelta::encode(&p, DeltaBase::Generated, |i| {
                touch
                    .as_ref()
                    .filter(|t| t.has(i))
                    .map(|t| touches.content(t.base[i]))
            })
        } else {
            ChunkDelta::encode(&p, DeltaBase::Air, |_| Some(Some(Content::Empty)))
        };
        if let Some(t) = touch {
            self.edited.touches.release(t);
        }
        d.structure = structure;
        d.sim = self.edited.sim.remove(&zyx(coord)).map(Box::new);
        self.edited.store_entry(0, coord, StoredChunk::Delta(d));
    }

    /// Reinsert the stored edited chunk `(level, coord)` into its
    /// (unloaded or stale) slot, `generated` being the generator's chunk
    /// at `coord` when the caller has one (a stream worker made it; it is
    /// patched in place). Without it, a level 0 delta against the
    /// generator is generated here with the world's chunk base. Returns
    /// `None` if nothing is stored (always at a coarse level: coarse
    /// chunks are derived). On error the chunk stays stored.
    pub fn restore_stored_with(
        &mut self,
        level: usize,
        coord: IVec3,
        generated: Option<&mut PackedChunk>,
    ) -> Option<Result<ChunkKind, WorldError>> {
        if level != 0 {
            return None;
        }
        let StoredChunk::Delta(mut delta) = self.edited.take_stored((0, coord))?;
        let mut local = PackedChunk::empty();
        let generated = match (generated, &self.edited.base.0) {
            (Some(g), _) => Some(g),
            (None, Some(b)) => {
                b.base_chunk(0, coord, &mut local);
                Some(&mut local)
            }
            (None, None) => None,
        };
        match self.restore_delta(coord, &mut delta, generated) {
            Ok(kind) => {
                self.edited.mark(0, coord);
                if let Some(r) = delta.sim.take() {
                    // Back in the window: the simulation finds it among
                    // the frozen records and catches it up.
                    self.edited.put_sim_record(coord, *r);
                }
                Some(Ok(kind))
            }
            Err(e) => {
                self.edited.store_entry(0, coord, StoredChunk::Delta(delta));
                Some(Err(e))
            }
        }
    }

    /// Insert `d` at level 0 chunk `coord` onto its base and record the
    /// touched bricks and their bases (from `generated`; unknown without
    /// it). `d.structure` is moved into the world on success.
    fn restore_delta(
        &mut self,
        coord: IVec3,
        d: &mut ChunkDelta,
        generated: Option<&mut PackedChunk>,
    ) -> Result<ChunkKind, WorldError> {
        let touches = &mut self.edited.touches;
        let mut touch = touches.new_touch();
        let mut air = PackedChunk::empty();
        let content: &mut PackedChunk = match (d.base(), generated) {
            (DeltaBase::Generated, None) => {
                touches.release(touch);
                return Err(WorldError::NoChunkBase(coord));
            }
            (DeltaBase::Generated, Some(g)) => {
                for i in d.touched_bricks() {
                    let b = touches.copy_of(Content::of_packed(g, i));
                    touch.set(i, b);
                }
                d.apply(g);
                // A brick written back to its base is not touched.
                for i in d.touched_bricks() {
                    let equal = touches
                        .content(touch.base[i])
                        .is_some_and(|b| b.same(&Content::of_packed(g, i)));
                    if equal {
                        touches.free_base(touch.base[i]);
                        touch.unset(i);
                    }
                }
                g
            }
            (DeltaBase::Air, generated) => {
                d.apply(&mut air);
                match generated {
                    Some(g) => {
                        for i in 0..CHUNK_BRICK_COUNT {
                            let base = Content::of_packed(g, i);
                            if !Content::of_packed(&air, i).same(&base) {
                                let b = touches.copy_of(base);
                                touch.set(i, b);
                            }
                        }
                    }
                    None => touch.mask = [u64::MAX; 8],
                }
                &mut air
            }
        };
        debug_assert!(
            d.hash_is_stale() || crate::state_hash::packed_hash(content) == d.content_hash(),
            "delta invariant: a restored chunk has the content it was stashed with"
        );
        content.structure = std::mem::take(&mut d.structure);
        match self.insert_packed(0, coord, content) {
            Ok(kind) => {
                content.structure.clear();
                self.edited.touches.insert(coord, touch);
                Ok(kind)
            }
            Err(e) => {
                d.structure = std::mem::take(&mut content.structure);
                self.edited.touches.release(touch);
                Err(e)
            }
        }
    }

    /// The content of the stored chunk `(level, coord)`, restored off the
    /// world (size reports and tests). `None` if nothing is stored for
    /// it.
    pub fn stored_packed(
        &self,
        level: usize,
        coord: IVec3,
    ) -> Option<Result<PackedChunk, WorldError>> {
        let StoredChunk::Delta(d) = self.edited.stored_chunk(level, coord)?;
        let mut out = PackedChunk::empty();
        if d.base() == DeltaBase::Generated {
            match &self.edited.base.0 {
                Some(b) => b.base_chunk(0, coord, &mut out),
                None => return Some(Err(WorldError::NoChunkBase(coord))),
            }
        }
        d.apply(&mut out);
        out.materials.clear();
        out.structure = d.structure.clone();
        out.sim = d.sim.clone();
        Some(Ok(out))
    }

    /// The touched mask of live edited level 0 chunk `coord` (bricks a
    /// real change reached since it was generated or restored).
    pub fn touched_mask(&self, coord: IVec3) -> Option<[u64; 8]> {
        self.edited.touches.mask(coord)
    }
}
