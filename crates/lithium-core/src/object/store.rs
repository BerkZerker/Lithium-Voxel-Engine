//! Objects in the world's pools: create, pack, look up and remove.

use glam::{DVec3, IVec3, Mat3, Vec3};

use super::grid::{in_grid, packed_chunks};
use super::{
    MAX_OBJECT_PARTS, MAX_OBJECTS, OBJECT_GRID, ObjectId, ObjectShape, ObjectState, VoxelObject,
    measure,
};
use crate::brick::Brick;
use crate::chunk::ChunkData;
use crate::consts::brick_index_v;
use crate::packed::{PackedChunk, PackedPart};
use crate::refs::{BrickRef, BrickRefKind, ChunkRef};
use crate::world::{World, WorldError};

impl World {
    /// Create an object from `packed` (pool refs local to `packed.mixed`)
    /// in `state`, with a fresh serial. Its bricks and brick table are
    /// allocated in the world's pools and marked dirty for the GPU mirror.
    /// Fails without leaking on pool exhaustion, with
    /// [`WorldError::TooManyObjects`] at [`MAX_OBJECTS`] and with
    /// [`WorldError::EmptyObject`] if `packed` holds no solid voxel.
    /// `packed.structure` becomes the object's structure pages (bytes on
    /// air voxels dropped, [`super::structure`]). Not a
    /// command: game code spawns with `CommandKind::Spawn`; this is for
    /// tests, tools and loading.
    pub fn add_object(
        &mut self,
        packed: &PackedChunk,
        state: ObjectState,
    ) -> Result<ObjectId, WorldError> {
        let serial = self.objects.allocate_serial();
        self.add_object_with_serial(packed, state, serial)
    }

    /// [`World::add_object`] under a given serial (the caller checked it
    /// is not in use).
    pub(crate) fn add_object_with_serial(
        &mut self,
        packed: &PackedChunk,
        state: ObjectState,
        serial: u64,
    ) -> Result<ObjectId, WorldError> {
        let shape = measure(packed, &self.materials).ok_or(WorldError::EmptyObject)?;
        self.add_object_measured(packed, shape, state, serial)
    }

    /// [`World::add_object_with_serial`] with the shape already measured.
    pub(crate) fn add_object_measured(
        &mut self,
        packed: &PackedChunk,
        shape: ObjectShape,
        state: ObjectState,
        serial: u64,
    ) -> Result<ObjectId, WorldError> {
        if self.objects.len() >= MAX_OBJECTS {
            return Err(WorldError::TooManyObjects);
        }
        let parts = packed.parts.len();
        if self.objects.part_count() + parts > MAX_OBJECT_PARTS
            || packed
                .parts
                .iter()
                .any(|p| p.offset == IVec3::ZERO || !in_grid(p.offset * OBJECT_GRID))
        {
            return Err(WorldError::TooManyObjects);
        }
        // Every chunk's table, or nothing.
        let mut tables: Vec<(IVec3, u32)> = Vec::with_capacity(1 + parts);
        for (offset, data, mixed) in packed_chunks(packed) {
            match self.alloc_object_table(data, mixed) {
                Ok(ci) => tables.push((offset, ci)),
                Err(e) => {
                    for &(_, ci) in &tables {
                        self.release_chunk(ChunkRef::pool(ci));
                    }
                    return Err(e);
                }
            }
        }
        let pages = super::structure::object_pages(packed);
        let leaves = crate::foliage::holds_leaves(self, packed, &pages);
        let mut o = VoxelObject::new(state, tables[0].1, shape, serial, pages);
        o.parts = tables.split_off(1);
        o.leaves = leaves;
        Ok(self.objects.insert(o))
    }

    /// One object chunk's table and bricks in the pools, marked dirty for
    /// the GPU mirror. Fails without leaking.
    fn alloc_object_table(&mut self, data: &ChunkData, mixed: &[Brick]) -> Result<u32, WorldError> {
        let mut data = *data;
        for i in 0..data.bricks.len() {
            match data.bricks[i].kind() {
                BrickRefKind::Pool(local) => match self.bricks.alloc_with(mixed[local as usize]) {
                    Ok(j) => data.bricks[i] = BrickRef::pool(j),
                    Err(e) => {
                        for r in &data.bricks[..i] {
                            if let BrickRefKind::Pool(j) = r.kind() {
                                self.bricks.free(j);
                            }
                        }
                        return Err(WorldError::BrickPoolFull(e));
                    }
                },
                BrickRefKind::Uniform(_) | BrickRefKind::Empty => {}
            }
        }
        let ci = match self.chunks.alloc_with(data) {
            Ok(ci) => ci,
            Err(e) => {
                for i in data.pool_bricks() {
                    self.bricks.free(i);
                }
                return Err(WorldError::ChunkPoolFull(e));
            }
        };
        for i in data.pool_bricks() {
            self.dirty.mark_brick(i);
        }
        self.dirty.mark_chunk(ci);
        Ok(ci)
    }

    /// Copy object `id`'s voxels and structure pages into a
    /// self-contained [`PackedChunk`] plus its state (what parking, saves
    /// and undo keep).
    pub fn pack_object(&self, id: ObjectId) -> Option<(PackedChunk, ObjectState)> {
        let o = self.objects.get(id)?;
        let mut packed = self.pack_chunk_data(self.chunks.get(o.chunk));
        for &(offset, ci) in &o.parts {
            let p = self.pack_chunk_data(self.chunks.get(ci));
            if !p.data.is_empty() {
                packed.parts.push(PackedPart {
                    offset,
                    data: p.data,
                    mixed: p.mixed,
                });
            }
        }
        packed.structure = o.structure.clone();
        Some((packed, o.state))
    }

    /// Remove object `id`, freeing its pool entries. Returns its voxels
    /// and state.
    pub fn remove_object(&mut self, id: ObjectId) -> Option<(PackedChunk, ObjectState)> {
        let packed = self.pack_object(id)?;
        let o = self.objects.remove(id)?;
        self.release_chunk(ChunkRef::pool(o.chunk));
        for &(_, ci) in &o.parts {
            self.release_chunk(ChunkRef::pool(ci));
        }
        Some(packed)
    }

    /// Remove every object, live and parked, and the contact warm
    /// starts.
    pub fn clear_objects(&mut self) {
        self.far_objects.clear();
        self.contact_warm.clear();
        for id in self.objects.ids() {
            if let Some(o) = self.objects.remove(id) {
                self.release_chunk(ChunkRef::pool(o.chunk));
                for &(_, ci) in &o.parts {
                    self.release_chunk(ChunkRef::pool(ci));
                }
            }
        }
    }

    /// Material of object voxel `v` of object `id` (air outside the grid
    /// or for a missing object).
    pub fn object_voxel(&self, id: ObjectId, v: IVec3) -> u8 {
        let Some(o) = self.objects.get(id) else {
            return 0;
        };
        if !in_grid(v) {
            return 0;
        }
        let c = v >> 6i32;
        let ci = if c == IVec3::ZERO {
            o.chunk
        } else {
            match o.parts.iter().find(|p| p.0 == c) {
                Some(p) => p.1,
                None => return 0,
            }
        };
        let data = self.chunks.get(ci);
        let v = v & (OBJECT_GRID - 1);
        match data.bricks[brick_index_v((v >> 3i32).as_uvec3())].kind() {
            BrickRefKind::Empty => 0,
            BrickRefKind::Uniform(m) => m,
            BrickRefKind::Pool(i) => {
                let l = (v & 7).as_uvec3();
                self.bricks.get(i).get(l.x, l.y, l.z)
            }
        }
    }

    /// Apply impulse `impulse` (N s, world axes) at world point `at` to
    /// the object with serial `serial` and wake it: the push a player, an
    /// explosion or a script gives. Not a command: object motion is
    /// synchronised as state, not replayed. Returns whether the object
    /// exists.
    pub fn apply_impulse(&mut self, serial: u64, impulse: Vec3, at: DVec3) -> bool {
        let Some(id) = self.objects.find(serial) else {
            return false;
        };
        let Some(o) = self.objects.get_mut(id) else {
            return false;
        };
        let rot = Mat3::from_quat(o.state.rotation);
        let inv_i = rot * Mat3::from_diagonal(o.inv_inertia) * rot.transpose();
        let r = (at - o.state.position).as_vec3();
        o.state.velocity += impulse / o.mass;
        o.state.angular_velocity += inv_i * r.cross(impulse);
        o.sleeping = false;
        o.still_steps = 0;
        o.rest_steps = 0;
        true
    }
}
