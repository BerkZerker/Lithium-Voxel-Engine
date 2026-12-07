//! The store funnel: every brick write of every level goes through
//! [`World::store_brick_with`] (edits, the simulation, the water's
//! write-back, physics stamps). It keeps the bookkeeping in one place
//! (the edited mark, touched bricks, the journal, structure bytes) and
//! then writes the brick into the level's window.

use glam::IVec3;

use super::{World, WorldError};
use crate::brick::Brick;
use crate::chunk::ChunkData;
use crate::edited::Content;
use crate::refs::{BrickRef, BrickRefKind, ChunkRef, ChunkRefKind};

/// What a store's writer already knows of its change.
#[derive(Clone, Copy)]
pub(super) enum Known<'a> {
    /// Nothing: the store compares and diffs.
    Nothing,
    /// The voxels that changed (non-zero) and the brick before the write
    /// (a read-modify-write, [`World::edit_brick`]).
    Diffed([u64; 8], &'a Brick),
}

impl World {
    /// The window slot a write into chunk `coord` at `level` goes to
    /// (also when unloaded: the write treats it as air).
    pub(super) fn write_target(&self, level: usize, coord: IVec3) -> Result<usize, WorldError> {
        self.slot_checked(level, coord)
    }

    /// Store `b` as brick index `brick` of chunk `coord`, choosing the
    /// cheapest representation and keeping pools and dirty sets consistent.
    /// A uniform chunk is first materialised into a `ChunkData` of 512
    /// uniform brick refs; a chunk whose bricks all become the same uniform
    /// ref collapses back into a uniform `ChunkRef`.
    pub fn store_brick(
        &mut self,
        level: usize,
        coord: IVec3,
        brick: usize,
        b: &Brick,
    ) -> Result<(), WorldError> {
        self.store_brick_with(level, coord, brick, b, Known::Nothing)
    }

    pub(super) fn store_brick_with(
        &mut self,
        level: usize,
        coord: IVec3,
        brick: usize,
        b: &Brick,
        known: Known,
    ) -> Result<(), WorldError> {
        let slot = self.write_target(level, coord)?;
        let new_kind = if b.is_empty() {
            BrickRefKind::Empty
        } else if let Some(m) = b.is_uniform() {
            BrickRefKind::Uniform(m)
        } else {
            BrickRefKind::Pool(0)
        };

        let cref = self.levels[level].table[slot];
        // Writes that change nothing return before marking anything, so
        // only real changes make a chunk edited.
        let unchanged = matches!(known, Known::Nothing)
            && match (cref.kind(), new_kind) {
                (ChunkRefKind::Uniform(m), BrickRefKind::Uniform(n)) => m == n,
                (ChunkRefKind::Empty | ChunkRefKind::Unloaded, BrickRefKind::Empty) => true,
                (ChunkRefKind::Pool(ci), _) => {
                    let old = self.chunk_data(ci).bricks[brick];
                    match (old.kind(), new_kind) {
                        (BrickRefKind::Pool(i), BrickRefKind::Pool(_)) => self.brick_data(i) == b,
                        (a, n) => a == n,
                    }
                }
                _ => false,
            };
        if unchanged {
            return Ok(());
        }
        if level == 0 {
            self.changed_chunks.note(coord);
        }
        self.edited.forget_derived(level, coord);
        if level == 0 && !self.edited.touches.is_touched(coord, brick) {
            // The brick's first real change since its chunk was generated
            // or restored: keep what it held, the generator's content
            // (the base its delta is stored against).
            if cref == ChunkRef::UNLOADED {
                self.edited.touches.touch_all_unknown(coord);
            } else {
                let before = match self.brick_ref(level, coord, brick).kind() {
                    BrickRefKind::Empty => Content::Empty,
                    BrickRefKind::Uniform(m) => Content::Uniform(m),
                    // Field by field (not `brick_data`): the touch table
                    // is borrowed mutably beside it.
                    BrickRefKind::Pool(i) => Content::Mixed(self.bricks.get(i)),
                };
                self.edited.touches.touch(coord, brick, before);
            }
        }
        if level == 0
            && !self.placements.is_empty()
            && self.changes.source() == crate::journal::ChangeSource::Command
        {
            // A command wrote into a placement's storage brick: its record
            // is checked after the command (`crate::place::records`).
            self.placements.note_store(Self::brick_key(coord, brick));
        }
        if level == 0 && (self.changes.is_enabled() || self.observe.is_enabled()) {
            let water = self.materials.first_liquid();
            let (changed, water_before) = match known {
                Known::Diffed(c, old) => (c, crate::journal::water_mask(old, &c, water)),
                Known::Nothing => {
                    let old = self.expand_brick(self.brick_ref(level, coord, brick));
                    let changed = crate::journal::diff_mask(&old, b);
                    (changed, crate::journal::water_mask(&old, &changed, water))
                }
            };
            self.journal_record(coord, brick, changed, water_before);
        }
        if level == 0
            && self.materials.has_attached()
            && crate::fixture::Fixtures::records(self.changes.source())
        {
            let removes = match known {
                Known::Diffed(c, old) => {
                    crate::fixture::removes_ground(&self.materials, old, &c, b)
                }
                Known::Nothing => {
                    let old = self.expand_brick(self.brick_ref(level, coord, brick));
                    let c = crate::journal::diff_mask(&old, b);
                    crate::fixture::removes_ground(&self.materials, &old, &c, b)
                }
            };
            if removes {
                self.fixtures.mark(Self::brick_key(coord, brick));
            }
        }
        // The structure bytes follow the rewrite (`attr/structure.rs`),
        // read against the brick before it is overwritten.
        // (A diffed write's rewrite looks for the page itself.)
        let structured = level == 0
            && !self.structure_layer.is_empty()
            && (matches!(known, Known::Diffed(..))
                || self
                    .structure_layer
                    .page(Self::brick_key(coord, brick))
                    .is_some());
        let expanded;
        let before = match known {
            _ if !structured => None,
            Known::Diffed(_, old) => Some(old),
            Known::Nothing => {
                expanded = self.expand_brick(self.brick_ref(level, coord, brick));
                Some(&expanded)
            }
        };
        // So does the wear (`crate::destruct::wear`): a voxel that is no
        // longer its own material or a stage of it loses its wear.
        let worn = level == 0
            && !self.wear.is_empty()
            && self.wear.page(Self::brick_key(coord, brick)).is_some();
        let worn_before = match known {
            _ if !worn => None,
            Known::Diffed(_, old) => Some(*old),
            Known::Nothing => Some(self.expand_brick(self.brick_ref(level, coord, brick))),
        };
        // A changed brick: the light store and the radiance cache forget
        // what they keep for it.
        self.dirty.note_changed_brick(
            level,
            coord * crate::consts::CHUNK_BRICKS as i32
                + crate::consts::brick_coord(brick).as_ivec3(),
        );
        self.store_window_brick(level, slot, coord, brick, b, new_kind)?;
        if let Some(before) = before {
            self.structure_layer
                .follow_rewrite(Self::brick_key(coord, brick), before, b);
        }
        if let Some(before) = worn_before {
            self.wear
                .follow_rewrite(Self::brick_key(coord, brick), &before, b);
        }
        self.edited.mark(level, coord);
        Ok(())
    }

    /// The pool work of a store into window slot `slot` (chunk `coord`):
    /// allocate, overwrite or free the brick, materialise
    /// or collapse the chunk, mark what the GPU mirror re-uploads.
    fn store_window_brick(
        &mut self,
        level: usize,
        slot: usize,
        coord: IVec3,
        brick: usize,
        b: &Brick,
        new_kind: BrickRefKind,
    ) -> Result<(), WorldError> {
        let (ci, chunk_is_new) = match self.levels[level].table[slot].kind() {
            ChunkRefKind::Pool(ci) => (ci, false),
            ChunkRefKind::Uniform(m) => {
                let ci = self
                    .chunks
                    .alloc_with(ChunkData::uniform_of(m))
                    .map_err(WorldError::ChunkPoolFull)?;
                (ci, true)
            }
            ChunkRefKind::Empty | ChunkRefKind::Unloaded => {
                let ci = self
                    .chunks
                    .alloc_with(ChunkData::EMPTY)
                    .map_err(WorldError::ChunkPoolFull)?;
                (ci, true)
            }
        };

        let old = self.chunks.get(ci).bricks[brick];
        let new_ref = match (old.kind(), new_kind) {
            (BrickRefKind::Pool(i), BrickRefKind::Pool(_)) => {
                *self.bricks.get_mut(i) = *b;
                self.dirty.mark_brick(i);
                old
            }
            (_, BrickRefKind::Pool(_)) => match self.bricks.alloc_with(*b) {
                Ok(j) => {
                    self.dirty.mark_brick(j);
                    if level == 0 {
                        // The brick's attribute page follows it to the new
                        // slot (pages are keyed by coordinate, §4.7).
                        self.attributes.moved(Self::brick_key(coord, brick), j);
                    }
                    BrickRef::pool(j)
                }
                Err(e) => {
                    if chunk_is_new {
                        self.chunks.free(ci);
                    }
                    return Err(WorldError::BrickPoolFull(e));
                }
            },
            (_, BrickRefKind::Uniform(m)) => BrickRef::uniform(m),
            (_, BrickRefKind::Empty) => BrickRef::EMPTY,
        };
        if let BrickRefKind::Pool(i) = old.kind()
            && new_ref != old
        {
            self.bricks.free(i);
        }
        if level == 0 && new_ref == BrickRef::EMPTY {
            self.attributes.drop_brick(Self::brick_key(coord, brick));
        }

        let chunk = self.chunks.get_mut(ci);
        if new_ref != old {
            chunk.set_brick(brick, new_ref);
            self.dirty.mark_chunk(ci);
        }
        let collapsed = if chunk.is_empty() {
            Some(ChunkRef::EMPTY)
        } else if let BrickRefKind::Uniform(_) = new_ref.kind() {
            chunk.uniform().map(ChunkRef::uniform)
        } else {
            None
        };
        if let Some(r) = collapsed {
            self.chunks.free(ci);
            self.levels[level].table[slot] = r;
            self.dirty.mark_slot(level, slot);
        } else if chunk_is_new {
            self.levels[level].table[slot] = ChunkRef::pool(ci);
            self.dirty.mark_slot(level, slot);
        }
        Ok(())
    }
}
