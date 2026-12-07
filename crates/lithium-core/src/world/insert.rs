//! Installing chunks in the level tables: packed inserts (streaming,
//! restores) and the pool memory they fill.

use glam::IVec3;

use super::{World, WorldError};
use crate::brick::BrickMaterials;
use crate::packed::{ChunkKind, PackedChunk};
use crate::pool::PoolFull;
use crate::refs::{BrickRef, BrickRefKind, ChunkRef};

impl World {
    /// Free a chunk reference's bricks and the chunk itself.
    pub(crate) fn release_chunk(&mut self, r: ChunkRef) {
        if let Some(ci) = r.index() {
            let data = *self.chunks.get(ci);
            for i in data.pool_bricks() {
                self.bricks.free(i);
            }
            self.chunks.free(ci);
        }
    }

    /// Put `new` in `level`'s table slot `slot` (chunk `coord`), free the
    /// previous occupant and mark the slot for upload.
    fn install(&mut self, level: usize, slot: usize, coord: IVec3, new: ChunkRef) {
        let old = std::mem::replace(&mut self.levels[level].table[slot], new);
        self.release_chunk(old);
        self.dirty.mark_slot(level, slot);
        if level == 0 {
            // Replaced whole: the old bricks' attributes no longer apply.
            self.attributes.drop_chunk(coord);
            self.water_levels.drop_chunk(coord);
            self.structure_layer.drop_chunk(coord);
            self.wear.drop_chunk(coord);
            // Loaded wear waiting for this chunk (a save or a join).
            self.unpark_wear(coord);
        } else {
            self.edited.forget_derived(level, coord);
        }
    }

    /// Allocate the mixed bricks of `packed` and install it at `coord`.
    /// The new bricks are allocated before the previous occupant is freed,
    /// so on pool exhaustion nothing is leaked and the slot keeps its
    /// previous contents (an edited chunk is never lost to a full pool).
    ///
    /// `packed` must be well formed: every pool ref of `packed.data`
    /// indexes `packed.mixed`. The generators, `pack_chunk` and the save
    /// loader (which validates files) guarantee it; a malformed chunk is a
    /// programming error and panics.
    ///
    /// The pools are checked for room first, so a failed insert allocates
    /// nothing; an empty or uniform chunk only writes its table slot.
    pub fn insert_packed(
        &mut self,
        level: usize,
        coord: IVec3,
        packed: &PackedChunk,
    ) -> Result<ChunkKind, WorldError> {
        let slot = self.slot_checked(level, coord)?;
        let kind = packed.kind();
        let new = match kind {
            ChunkKind::Empty => ChunkRef::EMPTY,
            ChunkKind::Uniform(m) => ChunkRef::uniform(m),
            ChunkKind::Mixed => ChunkRef::pool(self.alloc_packed(packed)?),
        };
        self.install(level, slot, coord, new);
        if level == 0 {
            // A stashed or saved chunk brings its structure pages back.
            self.structure_layer.install_chunk(coord, &packed.structure);
        }
        Ok(kind)
    }

    /// Allocate a mixed `packed`'s bricks (in brick order, each marked for
    /// upload) and its chunk; the chunk's pool index.
    fn alloc_packed(&mut self, packed: &PackedChunk) -> Result<u32, WorldError> {
        let mut data = packed.data;
        let need = data.pool_bricks().count();
        if !self.bricks.has_room(need) {
            return Err(WorldError::BrickPoolFull(PoolFull {
                capacity: self.bricks.capacity(),
            }));
        }
        if !self.chunks.has_room(1) {
            return Err(WorldError::ChunkPoolFull(PoolFull {
                capacity: self.chunks.capacity(),
            }));
        }
        for r in &mut data.bricks {
            if let BrickRefKind::Pool(local) = r.kind() {
                let mats = packed.materials.get(local as usize);
                let mats = mats.copied().unwrap_or(BrickMaterials::UNKNOWN);
                let j = self
                    .bricks
                    .alloc_with_materials(packed.mixed[local as usize], mats)
                    .expect("pool invariant: room was checked");
                *r = BrickRef::pool(j);
                self.dirty.mark_brick(j);
            }
        }
        let ci = self
            .chunks
            .alloc_with(data)
            .expect("pool invariant: room was checked");
        self.dirty.mark_chunk(ci);
        Ok(ci)
    }

    /// Commit the brick pool's memory now, so filling it (streaming,
    /// edits, the simulation) takes no page faults on the frame thread
    /// (0.19 µs a brick). Contents are unchanged; the app calls it once
    /// while loading (the pool has one size and is paid for up front).
    /// The chunk pool is left to fault: 32 chunk inserts touch about 16
    /// pages, and committing it would cost another 139 MB at the default
    /// windows.
    pub fn commit_brick_pool(&mut self) {
        self.bricks.commit();
    }
}
