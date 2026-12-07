//! The world side of the edited store: packing a live chunk into a
//! [`PackedChunk`], putting one back, and stashing the edited chunks that
//! leave a window (level 0 as deltas, coarse ones dropped: they are
//! derived again when they load).

use super::*;

impl World {
    /// Copy the chunk at `(level, coord)` into a self-contained
    /// [`PackedChunk`] (its pool bricks copied into `mixed`, and at level
    /// 0 its structure pages). `None` if the chunk is not loaded.
    pub fn pack_chunk(&self, level: usize, coord: IVec3) -> Option<PackedChunk> {
        let l = self.levels.get(level)?;
        let r = if l.contains(coord) {
            l.chunk_ref(coord)
        } else {
            ChunkRef::UNLOADED
        };
        let mut out = PackedChunk::empty();
        match r.kind() {
            ChunkRefKind::Unloaded => return None,
            ChunkRefKind::Empty => {}
            ChunkRefKind::Uniform(m) => out.data = ChunkData::uniform_of(m),
            ChunkRefKind::Pool(ci) => out = self.pack_chunk_data(self.chunk_data(ci)),
        }
        if level == 0 {
            out.structure = self.structure_layer.chunk_pages(coord);
        }
        Some(out)
    }

    /// Copy a pool chunk's brick table and its pool bricks into a
    /// self-contained [`PackedChunk`].
    pub(crate) fn pack_chunk_data(&self, data: &ChunkData) -> PackedChunk {
        let mut out = PackedChunk {
            data: *data,
            mixed: Vec::new(),
            materials: Vec::new(),
            sim: None,
            parts: Vec::new(),
            structure: Vec::new(),
        };
        for (i, r) in data.bricks.iter().enumerate() {
            if let BrickRefKind::Pool(b) = r.kind() {
                let brick = *self.brick_data(b);
                if let Some(m) = brick.is_uniform() {
                    out.data.set_brick(i, BrickRef::uniform(m));
                } else {
                    out.mixed.push(brick);
                    out.data
                        .set_brick(i, BrickRef::pool(out.mixed.len() as u32 - 1));
                }
            }
        }
        out
    }

    /// Install `packed` at `(level, coord)` as an edited chunk: inserted if
    /// the chunk is in its window, otherwise
    /// kept in the edited store until the window reaches it. On error (pool exhaustion) the slot keeps its
    /// previous contents ([`World::insert_packed`]).
    pub fn put_chunk(
        &mut self,
        level: usize,
        coord: IVec3,
        packed: PackedChunk,
    ) -> Result<(), WorldError> {
        let l = self
            .levels
            .get(level)
            .ok_or(WorldError::NoSuchLevel(level))?;
        if l.contains(coord) {
            self.insert_packed(level, coord, &packed)?;
            self.edited.take_stored((level as u8, coord));
            self.edited.mark(level, coord);
            if level == 0 {
                // Installed whole: its bases are not known until it is
                // restored onto the generator's chunk.
                self.edited.touches.touch_all_unknown(coord);
            }
            if let Some(r) = packed.sim {
                self.edited.put_sim_record(coord, *r);
            }
        } else {
            self.edited.store(level, coord, packed);
        }
        Ok(())
    }

    /// Reinsert a stored edited chunk into its (unloaded or stale) slot.
    /// Returns `None` if nothing is stored for it. On error the chunk stays
    /// stored (e.g. retry after a pool-full back-off).
    pub fn restore_stored(
        &mut self,
        level: usize,
        coord: IVec3,
    ) -> Option<Result<ChunkKind, WorldError>> {
        self.restore_stored_with(level, coord, None)
    }

    /// Before `level`'s window moves to `new_origin`, pack the live edited
    /// chunks that will leave it into the store. Allocation free unless
    /// something leaves.
    pub(crate) fn stash_leaving(&mut self, level: usize, new_origin: IVec3) {
        let l = &self.levels[level];
        if new_origin == l.origin {
            return;
        }
        self.stash_outside(level, new_origin, l.dims);
    }

    /// Pack the live edited chunks of `level` outside the window at
    /// `origin` of `dims` into the store (a window about to move or
    /// change size).
    pub(crate) fn stash_outside(&mut self, level: usize, origin: IVec3, dims: glam::UVec3) {
        let l = &self.levels[level];
        if self.edited.live.is_empty() {
            return;
        }
        let moved = Level {
            lod: l.lod,
            dims,
            origin,
            table: Vec::new(),
            max_trace_distance: l.max_trace_distance,
            trace_margin: l.trace_margin,
        };
        let mut leaving = std::mem::take(&mut self.edited.scratch);
        leaving.clear();
        leaving.extend(
            self.edited
                .live()
                .filter(|&(li, c)| li as usize == level && !moved.contains(c))
                .map(|(_, c)| c),
        );
        for &c in &leaving {
            self.stash(level, c);
        }
        self.edited.scratch = leaving;
    }

    /// Move a live edited level 0 chunk into the store (before it is
    /// freed). A coarse chunk is dropped: it is derived again from level
    /// 0 when it loads.
    pub(crate) fn stash(&mut self, level: usize, coord: IVec3) {
        if !self.edited.is_live(level, coord) {
            return;
        }
        if level == 0 {
            // As its delta, with its frozen simulation record.
            self.stash_level0(coord);
        } else {
            self.edited.unmark(level, coord);
        }
    }

    /// Unload every chunk of every level, forget all edits (live and
    /// stored) and remove every object. Slots become `UNLOADED` and dirty;
    /// a streamer must be told to rescan (`Streamer::invalidate`).
    pub fn reset(&mut self) {
        for li in 0..self.levels.len() {
            for slot in 0..self.levels[li].table.len() {
                let r = std::mem::replace(&mut self.levels[li].table[slot], ChunkRef::UNLOADED);
                if r != ChunkRef::UNLOADED {
                    self.release_chunk(r);
                    self.dirty.mark_slot(li, slot);
                }
            }
        }
        self.edited.clear();
        self.attributes.drop_all();
        self.structure_layer.clear();
        self.wear.clear();
        self.placements.clear();
        self.water_levels.clear();
        self.changes.clear();
        self.clear_objects();
        self.foliage.clear();
    }
}
