//! [`CommandKind::Restore`](super::CommandKind::Restore): writing
//! recorded values back (undo and redo as forward commands).
//! The write is checked first so that it either happens
//! whole or not at all.

use glam::IVec3;

use super::{BrickPatch, BrickValue, ChunkPatch, CommandError, FixedState, ObjectRecord, Restore};
use crate::consts::CHUNK_BRICK_COUNT;
use crate::object::MAX_OBJECTS;
use crate::pool::PoolFull;
use crate::refs::{BrickRefKind, ChunkRef};
use crate::world::{World, WorldError};

/// Whether chunk `c` of `level` is in its window and loaded.
pub(crate) fn loaded(world: &World, level: usize, c: IVec3) -> bool {
    let l = &world.levels[level];
    l.contains(c) && l.chunk_ref(c) != ChunkRef::UNLOADED
}

/// The current value of brick `brick` of chunk `chunk` at `level`.
pub(crate) fn brick_value(world: &World, level: usize, chunk: IVec3, brick: u16) -> BrickValue {
    match world.brick_ref(level, chunk, brick as usize).kind() {
        BrickRefKind::Empty => BrickValue::Empty,
        BrickRefKind::Uniform(m) => BrickValue::Uniform(m),
        BrickRefKind::Pool(i) => BrickValue::Mixed(Box::new(*world.brick_data(i))),
    }
}

/// The current state of brick `brick` of chunk `chunk` at `level` as a
/// patch that writes it back: its value and, at level 0, its structure
/// page and its wear.
pub(crate) fn brick_patch(world: &World, level: usize, chunk: IVec3, brick: u16) -> BrickPatch {
    let key = World::brick_key(chunk, brick as usize);
    let structure = (level == 0)
        .then(|| world.structure_layer.page(key).map(|p| Box::new(*p)))
        .flatten();
    let wear = if level == 0 {
        world.wear.brick_entries(key)
    } else {
        Vec::new()
    };
    BrickPatch {
        level: level as u8,
        chunk,
        brick,
        value: brick_value(world, level, chunk, brick),
        structure,
        wear,
    }
}

impl World {
    /// The restore that would undo writing `r` now: the current values
    /// of the bricks and chunks `r` writes (bricks of unloaded chunks are
    /// skipped, as the write skips them), the objects it removes (as
    /// records) and the serials it creates. Reads only.
    pub fn restore_inverse(&self, r: &Restore) -> Restore {
        let mut inv = Restore::default();
        for b in &r.bricks {
            if loaded(self, b.level as usize, b.chunk) {
                inv.bricks
                    .push(brick_patch(self, b.level as usize, b.chunk, b.brick));
            }
        }
        for c in &r.chunks {
            inv.chunks.push(ChunkPatch {
                level: c.level,
                coord: c.coord,
                packed: self.pack_chunk(c.level as usize, c.coord),
            });
        }
        for &serial in &r.remove {
            if let Some((packed, state)) = self.pack_object_by_serial(serial) {
                inv.create.push(ObjectRecord {
                    serial,
                    packed,
                    state: FixedState::from_state(&state),
                });
            }
        }
        inv.remove = r.create.iter().map(|o| o.serial).collect();
        inv.placements = self.placement_inverse(&r.placements);
        inv.foliage = self.foliage_patches(r.foliage.iter().map(|p| p.serial));
        inv
    }

    /// Write `r` (see [`Restore`]). Refused with
    /// [`CommandError::Unloaded`] while a level 0 chunk it writes is not
    /// loaded; coarse bricks whose chunk left its window are skipped (the
    /// edited store keeps whatever they were).
    pub(crate) fn apply_restore(&mut self, r: &Restore) -> Result<(), CommandError> {
        if !r
            .bricks
            .iter()
            .all(|b| b.level != 0 || loaded(self, 0, b.chunk))
        {
            return Err(CommandError::Unloaded);
        }
        self.restore_preflight(r)?;
        let released = self.undo_displacements(&r.placements);
        let mut dried: Option<(IVec3, IVec3)> = None;
        for level in 0..self.levels.len() {
            for b in r.bricks.iter().filter(|b| b.level as usize == level) {
                if loaded(self, level, b.chunk) {
                    let mut brick = b.value.brick();
                    let key = World::brick_key(b.chunk, b.brick as usize);
                    if level == 0
                        && !released.is_empty()
                        && self.keep_fluids(&released, key, &mut brick)
                    {
                        dried =
                            Some(dried.map_or((key, key), |(lo, hi)| (lo.min(key), hi.max(key))));
                    }
                    self.store_brick(level, b.chunk, b.brick as usize, &brick)?;
                    if level == 0 {
                        self.restore_structure_page(key, b.structure.as_deref());
                        self.wear.set_brick(key, &b.wear);
                    }
                }
            }
            for c in r.chunks.iter().filter(|c| c.level as usize == level) {
                match &c.packed {
                    Some(p) => self.put_chunk(level, c.coord, p.clone())?,
                    // Unloaded before the recorded edit: derived from
                    // level 0 when it loaded, so derive it again from the
                    // restored level 0 if it is loaded now; without a
                    // chunk base the edit's propagation rebuilt it whole,
                    // so rebuild it again from the restored finer level.
                    None if level > 0 && self.edited.has_chunk_base() => {
                        if loaded(self, level, c.coord) {
                            self.derive_coarse_now(level, c.coord)?;
                        }
                    }
                    None if level > 0 => {
                        self.downsample_region(level - 1, c.coord * 2, c.coord * 2 + 1)?;
                    }
                    None => {}
                }
            }
        }
        for &serial in &r.remove {
            self.delete_object(serial);
        }
        for o in &r.create {
            self.add_object_with_serial(&o.packed, o.state.to_state(), o.serial)?;
        }
        // The coarse patches hold the water written as air above.
        if let Some((lo, hi)) = dried {
            self.propagate_bricks(lo, hi)?;
        }
        for p in &r.placements {
            self.put_placement(p);
        }
        self.put_foliage(&r.foliage);
        Ok(())
    }

    /// Check before [`World::apply_restore`] mutates anything that it
    /// cannot fail part way: serials, the object cap, and room in both
    /// pools for the most the restore can allocate (frees along the way
    /// are not counted, so this is conservative near a full pool).
    fn restore_preflight(&self, r: &Restore) -> Result<(), CommandError> {
        // Only live objects hold slots; parked ones are removed too.
        let removed: Vec<u64> = r
            .remove
            .iter()
            .copied()
            .filter(|&s| self.objects.find(s).is_some())
            .collect();
        for o in &r.create {
            if self.has_object(o.serial) && !r.remove.contains(&o.serial) {
                return Err(CommandError::SerialInUse(o.serial));
            }
        }
        if self.objects.len() - removed.len() + r.create.len() > MAX_OBJECTS {
            return Err(WorldError::TooManyObjects.into());
        }
        let mut chunks: Vec<(u8, IVec3)> = Vec::new();
        let mut bricks = 0usize;
        for b in &r.bricks {
            if loaded(self, b.level as usize, b.chunk) {
                bricks += matches!(b.value, BrickValue::Mixed(_)) as usize;
                chunks.push((b.level, b.chunk));
            }
        }
        chunks.sort_unstable_by_key(|&(l, c)| (l, c.x, c.y, c.z));
        chunks.dedup();
        let chunk_count = chunks.len() + r.chunks.len() + r.create.len();
        for c in &r.chunks {
            // A rebuild from the finer level can make every brick mixed.
            bricks += c
                .packed
                .as_ref()
                .map_or(CHUNK_BRICK_COUNT, |p| p.mixed.len());
        }
        bricks += r.create.iter().map(|o| o.packed.mixed.len()).sum::<usize>();
        let free = |used: u32, capacity: u32| (capacity - used.min(capacity)) as usize;
        if bricks > free(self.bricks.used(), self.bricks.capacity()) {
            return Err(WorldError::BrickPoolFull(PoolFull {
                capacity: self.bricks.capacity(),
            })
            .into());
        }
        if chunk_count > free(self.chunks.used(), self.chunks.capacity()) {
            return Err(WorldError::ChunkPoolFull(PoolFull {
                capacity: self.chunks.capacity(),
            })
            .into());
        }
        Ok(())
    }
}
