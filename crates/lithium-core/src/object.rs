//! Dynamic voxel objects (ARCHITECTURE §4.8): pieces of the world that
//! were cut out of it (or spawned) and move as rigid bodies.
//!
//! An object is a chunk's worth of level 0 voxels (64^3 voxels, 4 m) with
//! a rigid transform, or ([`grid`]) a grid of up to 4^3 such chunks (16
//! m). Its brick tables are ordinary [`crate::ChunkData`] in the world's
//! chunk pool and its mixed bricks live in the world's brick pool, so the
//! GPU mirror uploads them through the normal dirty path and the tracer
//! runs the same brick and voxel DDA on them as on world chunks
//! (`trace.wgsl`, `trace_objects`).
//!
//! Object space ("object voxels") is the grid of those chunks, one unit
//! per level 0 voxel. The transform maps it to world metres:
//! `world = position + rotation * ((p - com) / 16)`, where `com` is the
//! centre of mass in object voxels and `position` the world position of
//! the centre of mass.
//!
//! - [`ObjectSet`]: the objects of a world, with stable ids and a free list.
//! - `World::cut_to_object` / `World::stamp_object` (`object::cut`): move
//!   voxels from the world into an object and back.
//! - [`physics`]: fixed-step rigid-body motion against the level 0 voxels.
//! - [`carry`]: a player's hold on an object (driven toward a point in
//!   front of its eye), its throw and its drop.
//! - `World::trace_from_level` traces the world first, then the objects
//!   up to the world hit (`World::trace_objects`, `object::trace`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{DMat4, DQuat, DVec3, IVec3, Mat3, Mat4, Quat, Vec3};

use crate::brick::Brick;
use crate::consts::{BRICK_VOXELS, VOXELS_PER_METER, brick_coord};
use crate::materials::MaterialRegistry;
use crate::packed::PackedChunk;

pub use grid::{object_brick_key, packed_voxel};

pub mod buoyancy;
pub mod carry;
#[cfg(test)]
mod carry_tests;
pub mod cull;
mod cull_cache;
pub(crate) use cull_cache::ObjectCullCache;
pub mod cut;
pub mod drag;
pub mod far;
pub mod grid;
pub mod physics;
pub(crate) mod store;
pub mod structure;
mod trace;

#[cfg(test)]
mod cull_trace_tests;
#[cfg(test)]
mod physics_tests;
#[cfg(test)]
mod structure_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_large;

/// Most objects a world holds at once; creating more fails with
/// [`crate::WorldError::TooManyObjects`].
#[cfg(not(feature = "bench-objects"))]
pub const MAX_OBJECTS: usize = 4096;
/// Most objects a world holds at once, raised for the `brick_wall`
/// physics example (`bench-objects` feature, never on in the workspace).
#[cfg(feature = "bench-objects")]
pub const MAX_OBJECTS: usize = 16384;
/// Object grid edge in level 0 voxels (one chunk: 4 m).
pub const OBJECT_GRID: i32 = 64;
/// Most chunks an object spans per axis (objects larger than 4 m are a
/// grid of chunks; 4 chunks, 16 m).
pub const MAX_OBJECT_CHUNKS: i32 = 4;
/// Most level 0 voxels an object spans per axis (16 m).
pub const MAX_OBJECT_VOXELS: i32 = OBJECT_GRID * MAX_OBJECT_CHUNKS;
/// Most surface voxels the physics step tests against the world, per
/// chunk of the object (a 12 m log of three chunks keeps the sample
/// density of a 4 m one), up to [`MAX_LARGE_SURFACE_SAMPLES`].
pub const MAX_SURFACE_SAMPLES: usize = 256;
/// Most surface samples of any object.
pub const MAX_LARGE_SURFACE_SAMPLES: usize = 1024;
/// Most chunk tables the further chunks of all live objects hold at once
/// (an object's chunks past its first); reserved in the chunk pool next
/// to the [`MAX_OBJECTS`] first tables.
pub const MAX_OBJECT_PARTS: usize = 1024;
/// Level 0 voxels per cubic metre (mass is density over this).
const VOXELS_PER_M3: f64 = 4096.0;
/// Least density a voxel counts with (kg/m^3), so an object of
/// weightless materials still has a finite inertia.
const MIN_DENSITY: f64 = 1.0;

const VPM: f32 = VOXELS_PER_METER as f32;

/// Identifies an object in its [`ObjectSet`]. Ids of removed objects are
/// reused; [`VoxelObject::serial`] tells reused ids apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId(pub u32);

/// The movable state of an object: what saves, undo and physics carry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectState {
    /// World position of the centre of mass, metres.
    pub position: DVec3,
    /// Rotation (object space to world space).
    pub rotation: Quat,
    /// Linear velocity, m/s.
    pub velocity: Vec3,
    /// Angular velocity (world axes), rad/s.
    pub angular_velocity: Vec3,
    /// The level 0 world voxel that object voxel `(0, 0, 0)` was cut from.
    /// Hits report object voxels offset by it, so per-voxel colour
    /// variation keeps the pattern the voxels had in the world.
    pub voxel_origin: IVec3,
}

impl ObjectState {
    /// At rest at `position` with no rotation.
    pub fn at(position: DVec3, voxel_origin: IVec3) -> Self {
        Self {
            position,
            rotation: Quat::IDENTITY,
            velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            voxel_origin,
        }
    }

    /// Object-to-world transform of an object with centre of mass `com`
    /// (object voxels) in this state, for positions relative to `origin`
    /// (metres). Computed in `f64`, rounded once.
    pub fn local_to_world_matrix(&self, com: Vec3, origin: DVec3) -> Mat4 {
        (DMat4::from_translation(self.position - origin)
            * DMat4::from_quat(dquat(self.rotation))
            * DMat4::from_scale(DVec3::splat(1.0 / VPM as f64))
            * DMat4::from_translation(-com.as_dvec3()))
        .as_mat4()
    }

    /// The inverse of [`ObjectState::local_to_world_matrix`].
    pub fn world_to_local_matrix(&self, com: Vec3, origin: DVec3) -> Mat4 {
        (DMat4::from_translation(com.as_dvec3())
            * DMat4::from_scale(DVec3::splat(VPM as f64))
            * DMat4::from_quat(dquat(self.rotation).inverse())
            * DMat4::from_translation(origin - self.position))
        .as_mat4()
    }
}

/// What an object's voxels are, measured once when it is created.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectShape {
    /// Solid voxels.
    pub voxel_count: u32,
    /// Min corner of the solid voxels (object voxels, inclusive).
    pub local_min: IVec3,
    /// Max corner of the solid voxels (object voxels, exclusive).
    pub local_max: IVec3,
    /// Centre of mass (object voxels), weighted by material density.
    pub com: Vec3,
    /// Mass in kg: the sum of each voxel's material density
    /// ([`crate::destruct::MaterialPhysics::density`]) over 4096 voxels
    /// per cubic metre.
    pub mass: f32,
    /// Surface voxel centres relative to `com`, in metres (object axes):
    /// at most [`MAX_SURFACE_SAMPLES`], chosen by stride.
    pub samples: Vec<Vec3>,
    /// The buoyancy lattice ([`buoyancy::float_lattice`]).
    pub float: Vec<buoyancy::FloatCell>,
    /// The material, when the solid voxels fill their bounds with one
    /// material (a masonry brick, a plank): physics then tests points
    /// against the box exactly instead of looking voxels up.
    pub box_material: Option<u8>,
}

/// A dynamic voxel object.
#[derive(Debug, Clone)]
pub struct VoxelObject {
    /// Position, rotation and velocities.
    pub state: ObjectState,
    /// The object's stable name: assigned by the authority
    /// ([`crate::World::allocate_object_serial`]) and carried by the
    /// commands that create it, so every machine agrees on it. Ids are
    /// slots and are reused; a serial names one object (one recreated by
    /// undo keeps its serial). Commands, logs and the GPU mirror's
    /// previous transforms use it.
    pub serial: u64,
    /// Chunk pool index of the object's brick table (its chunk at offset
    /// zero).
    pub chunk: u32,
    /// Its further chunks ([`grid`]): chunk offset and chunk pool index,
    /// sorted by offset `(z, y, x)`; empty for an object of one chunk.
    pub parts: Vec<(IVec3, u32)>,
    /// Voxel count, bounds, centre of mass and surface samples.
    pub shape: ObjectShape,
    /// Mass in kg.
    pub mass: f32,
    /// Inverse of the diagonal inertia tensor in object axes (a box the
    /// size of the bounds), 1 / (kg m^2).
    pub inv_inertia: Vec3,
    /// At rest: not integrated until the ground under it changes.
    pub sleeping: bool,
    /// Steps the object has been slow while touching the ground.
    pub still_steps: u32,
    /// Steps asleep (an object at rest long enough is stamped back into
    /// the world, [`physics::PhysicsSettings::stamp_after`]).
    pub rest_steps: u32,
    /// The structure bytes of its voxels ([`structure`]): pages keyed by
    /// object brick index, in brick order, only where a byte is non-zero.
    /// CPU only; the GPU mirror never reads them.
    pub structure: Vec<crate::attr::StructurePage>,
    /// Holds generated foliage (a material with a foliage reach, without
    /// the built bit): it sheds it where it strikes something
    /// (`CommandKind::Shed`). Derived from the voxels whenever the object
    /// is added, so never saved.
    pub leaves: bool,
}

impl VoxelObject {
    /// Build the object record for `shape` with structure pages
    /// `structure` (no pool work).
    pub(crate) fn new(
        state: ObjectState,
        chunk: u32,
        shape: ObjectShape,
        serial: u64,
        structure: Vec<crate::attr::StructurePage>,
    ) -> Self {
        let mass = shape.mass;
        let size =
            ((shape.local_max - shape.local_min).as_vec3() / VPM).max(Vec3::splat(1.0 / VPM));
        let sq = size * size;
        let inertia = Vec3::new(sq.y + sq.z, sq.x + sq.z, sq.x + sq.y) * (mass / 12.0);
        Self {
            state,
            serial,
            chunk,
            parts: Vec::new(),
            mass,
            inv_inertia: inertia.recip(),
            shape,
            sleeping: false,
            still_steps: 0,
            rest_steps: 0,
            structure,
            leaves: false,
        }
    }

    /// World point (metres) of object-space point `p` (object voxels).
    pub fn local_to_world(&self, p: Vec3) -> DVec3 {
        self.local_to_world_at(&self.state, p)
    }

    /// [`VoxelObject::local_to_world`] with the object in pose `s`.
    fn local_to_world_at(&self, s: &ObjectState, p: Vec3) -> DVec3 {
        s.position + (s.rotation * ((p - self.shape.com) / VPM)).as_dvec3()
    }

    /// Object-space point (object voxels) of world point `w` (metres).
    pub fn world_to_local(&self, w: DVec3) -> Vec3 {
        let s = &self.state;
        s.rotation.inverse() * ((w - s.position).as_vec3() * VPM) + self.shape.com
    }

    /// The object-to-world transform for positions relative to `origin`
    /// (metres), computed in `f64` and rounded once.
    pub fn local_to_world_matrix(&self, origin: DVec3) -> Mat4 {
        self.state.local_to_world_matrix(self.shape.com, origin)
    }

    /// The world-to-object transform for positions relative to `origin`:
    /// what both tracers transform rays with.
    pub fn world_to_local_matrix(&self, origin: DVec3) -> Mat4 {
        self.state.world_to_local_matrix(self.shape.com, origin)
    }

    /// World-space box (metres, relative to `origin`) containing the
    /// object's solid voxels, padded against rounding: a cull for tracers.
    pub fn world_bounds(&self, origin: DVec3) -> (Vec3, Vec3) {
        self.world_bounds_at(&self.state, origin)
    }

    /// [`VoxelObject::world_bounds`] with the object in pose `s` (the
    /// presented pose, for the tracers' cull).
    pub fn world_bounds_at(&self, s: &ObjectState, origin: DVec3) -> (Vec3, Vec3) {
        let (lo, hi) = (
            self.shape.local_min.as_vec3(),
            self.shape.local_max.as_vec3(),
        );
        self.box_bounds_at(s, origin, lo, hi)
    }

    /// The chunks of the object ([`grid`]): offset and chunk pool index,
    /// offset zero first.
    pub fn chunks(&self) -> impl Iterator<Item = (IVec3, u32)> + '_ {
        std::iter::once((IVec3::ZERO, self.chunk)).chain(self.parts.iter().copied())
    }

    /// The solid bounds of the object's chunk at `offset` in that chunk's
    /// own voxels (`[0, 64]`), `None` when they miss it.
    pub fn chunk_bounds(&self, offset: IVec3) -> Option<(Vec3, Vec3)> {
        let shift = (offset * OBJECT_GRID).as_vec3();
        let lo = (self.shape.local_min.as_vec3() - shift).max(Vec3::ZERO);
        let hi = (self.shape.local_max.as_vec3() - shift).min(Vec3::splat(OBJECT_GRID as f32));
        lo.cmplt(hi).all().then_some((lo, hi))
    }

    /// [`VoxelObject::world_bounds_at`] of the object's chunk at
    /// `offset` only (the GPU's cull box of that chunk's entry).
    pub fn chunk_world_bounds_at(
        &self,
        s: &ObjectState,
        origin: DVec3,
        offset: IVec3,
    ) -> Option<(Vec3, Vec3)> {
        let shift = (offset * OBJECT_GRID).as_vec3();
        let (lo, hi) = self.chunk_bounds(offset)?;
        Some(self.box_bounds_at(s, origin, lo + shift, hi + shift))
    }

    /// World box (relative to `origin`, padded) of the object-space box
    /// `[lo, hi]` in pose `s`.
    fn box_bounds_at(&self, s: &ObjectState, origin: DVec3, lo: Vec3, hi: Vec3) -> (Vec3, Vec3) {
        let mut min = DVec3::splat(f64::INFINITY);
        let mut max = DVec3::splat(f64::NEG_INFINITY);
        for i in 0..8 {
            let c = Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            );
            let w = self.local_to_world_at(s, c) - origin;
            min = min.min(w);
            max = max.max(w);
        }
        let pad = 1e-3 + 1e-6 * max.abs().max(min.abs()).max_element();
        ((min - pad).as_vec3(), (max + pad).as_vec3())
    }

    /// Rotation as a matrix.
    pub fn rotation_matrix(&self) -> Mat3 {
        Mat3::from_quat(self.state.rotation)
    }
}

fn dquat(q: Quat) -> DQuat {
    DQuat::from_xyzw(q.x as f64, q.y as f64, q.z as f64, q.w as f64).normalize()
}

/// The objects of a world, indexed by [`ObjectId`] (slot index).
#[derive(Debug, Clone, Default)]
pub struct ObjectSet {
    slots: Vec<Option<VoxelObject>>,
    free: Vec<u32>,
    /// Slot of every live serial (commands find objects by serial, and a
    /// blast or a rubble field's stamps look up thousands).
    by_serial: BTreeMap<u64, u32>,
    serials: crate::serial::SerialCounter,
    len: usize,
    /// Further chunks of the live objects ([`MAX_OBJECT_PARTS`]).
    parts: usize,
    /// Changes whenever an object may have changed ([`ObjectSet::generation`]).
    generation: u64,
}

/// Source of [`ObjectSet::generation`] values, shared by every set so that
/// two sets with different contents never share one (a set assigned in
/// place of another included).
static GENERATIONS: AtomicU64 = AtomicU64::new(1);

impl ObjectSet {
    /// Live objects.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True when there are no objects.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Further chunks the live objects hold (at most
    /// [`MAX_OBJECT_PARTS`]).
    pub fn part_count(&self) -> usize {
        self.parts
    }

    /// The object `id`, if it exists.
    pub fn get(&self, id: ObjectId) -> Option<&VoxelObject> {
        self.slots.get(id.0 as usize).and_then(Option::as_ref)
    }

    /// The object `id`, mutable (e.g. to set its velocity).
    pub fn get_mut(&mut self, id: ObjectId) -> Option<&mut VoxelObject> {
        self.touch();
        self.slots.get_mut(id.0 as usize).and_then(Option::as_mut)
    }

    /// A value that changes whenever an object may have been added,
    /// removed or changed (every [`ObjectSet::get_mut`]); equal values mean
    /// equal contents (a clone keeps its original's value until either
    /// changes). Not state: never saved or hashed. Caches built from the
    /// objects (the CPU tracer's broad phase) key on it.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn touch(&mut self) {
        self.generation = GENERATIONS.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether `id` exists and is still the object with `serial`.
    pub fn is_current(&self, id: ObjectId, serial: u64) -> bool {
        self.get(id).is_some_and(|o| o.serial == serial)
    }

    /// Live objects in id order.
    pub fn iter(&self) -> impl Iterator<Item = (ObjectId, &VoxelObject)> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, o)| o.as_ref().map(|o| (ObjectId(i as u32), o)))
    }

    /// Ids of the live objects, in id order.
    pub fn ids(&self) -> Vec<ObjectId> {
        self.iter().map(|(id, _)| id).collect()
    }

    /// A serial no object of this set has had (the authority's counter).
    pub fn allocate_serial(&mut self) -> u64 {
        self.serials.allocate(1)
    }

    /// A fresh serial of the applied range: for an object a command makes
    /// while it applies ([`crate::serial`]).
    pub(crate) fn allocate_applied_serial(&mut self) -> u64 {
        self.serials.allocate_applied()
    }

    /// The serial [`ObjectSet::allocate_serial`] hands out next (saves
    /// keep it).
    pub fn next_serial(&self) -> u64 {
        self.serials.next()
    }

    /// The serial a command applying next takes ([`crate::serial`]).
    pub fn applied_serial(&self) -> u64 {
        self.serials.applied()
    }

    /// Make the authority's counter hand out at least `next` from now on.
    pub fn reserve_serials(&mut self, next: u64) {
        self.serials.reserve(next);
    }

    /// Move the counter of `serial`'s range past it (an object loaded or
    /// parked under it).
    pub(crate) fn note_serial(&mut self, serial: u64) {
        self.serials.note(serial);
    }

    /// Set both counters (loading a save into an emptied world).
    pub fn set_serials(&mut self, next: u64, applied: u64) {
        self.serials.set(next, applied);
    }

    /// The live object with `serial`, if any. An object's serial must
    /// not change while it is in the set (the index is by serial).
    pub fn find(&self, serial: u64) -> Option<ObjectId> {
        let id = ObjectId(*self.by_serial.get(&serial)?);
        debug_assert!(self.is_current(id, serial), "serial index out of date");
        Some(id)
    }

    /// Store `o` (with its serial already set) under a new id. The serial
    /// counter moves past `o.serial`.
    pub(crate) fn insert(&mut self, o: VoxelObject) -> ObjectId {
        self.serials.note(o.serial);
        self.touch();
        self.len += 1;
        self.parts += o.parts.len();
        let serial = o.serial;
        let id = match self.free.pop() {
            Some(i) => {
                self.slots[i as usize] = Some(o);
                ObjectId(i)
            }
            None => {
                self.slots.push(Some(o));
                ObjectId(self.slots.len() as u32 - 1)
            }
        };
        self.by_serial.insert(serial, id.0);
        id
    }

    /// Remove `id` from the set (the caller frees its pool entries).
    pub(crate) fn remove(&mut self, id: ObjectId) -> Option<VoxelObject> {
        let o = self.slots.get_mut(id.0 as usize)?.take()?;
        self.touch();
        self.by_serial.remove(&o.serial);
        self.len -= 1;
        self.parts -= o.parts.len();
        self.free.push(id.0);
        Some(o)
    }
}

/// Measure `packed` as an object: count, bounds, mass and centre of mass
/// from the materials' densities, and surface samples. `None` if it holds
/// no solid voxel.
pub fn measure(packed: &PackedChunk, materials: &MaterialRegistry) -> Option<ObjectShape> {
    measure_with(packed, |m| materials.physics(m).density as f64)
}

/// [`measure`] with each material's density in kg/m^3 from `density` (a
/// destroy job measures its debris off the main thread from its own
/// tables).
pub fn measure_with(packed: &PackedChunk, density: impl Fn(u8) -> f64) -> Option<ObjectShape> {
    let mut count = 0u64;
    // Exact in f64: densities are f32 and coordinates small, so an object
    // of one material gets the same centre as an unweighted mean.
    let mut sum = glam::DVec3::ZERO;
    let mut weight = 0.0f64;
    let mut lo = IVec3::splat(i32::MAX);
    let mut hi = IVec3::splat(i32::MIN);
    let mut surface = Vec::new();
    // The one material of every solid voxel so far (`None` once two
    // differ).
    let mut only: Option<Option<u8>> = None;
    for (bi, r, offset) in grid::packed_chunks(packed).flat_map(|(o, data, _)| {
        data.bricks
            .iter()
            .enumerate()
            .map(move |(bi, r)| (bi, *r, o))
    }) {
        if r.is_empty() {
            continue;
        }
        let base = offset * OBJECT_GRID + (brick_coord(bi) * 8).as_ivec3();
        for i in 0..BRICK_VOXELS {
            let v = base + brick_coord(i).as_ivec3();
            let m = packed_voxel(packed, v);
            if m == 0 {
                continue;
            }
            let density = density(m).max(MIN_DENSITY);
            only = match only {
                None => Some(Some(m)),
                Some(Some(o)) if o == m => Some(Some(m)),
                _ => Some(None),
            };
            count += 1;
            weight += density;
            sum += (v.as_dvec3() + 0.5) * density;
            lo = lo.min(v);
            hi = hi.max(v);
            let exposed = [
                IVec3::X,
                IVec3::NEG_X,
                IVec3::Y,
                IVec3::NEG_Y,
                IVec3::Z,
                IVec3::NEG_Z,
            ]
            .iter()
            .any(|&d| packed_voxel(packed, v + d) == 0);
            if exposed {
                surface.push(v);
            }
        }
    }
    if count == 0 {
        return None;
    }
    let com = (sum / weight).as_vec3();
    let cap = (MAX_SURFACE_SAMPLES * (1 + packed.parts.len())).min(MAX_LARGE_SURFACE_SAMPLES);
    let stride = surface.len().div_ceil(cap).max(1);
    let samples = surface
        .iter()
        .step_by(stride)
        .map(|v| (v.as_vec3() + 0.5 - com) / VPM)
        .collect();
    let solid = grid::packed_chunks(packed)
        .flat_map(|(o, data, _)| {
            data.bricks
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.is_empty())
                .map(move |(bi, _)| o * OBJECT_GRID + (brick_coord(bi) * 8).as_ivec3())
        })
        .flat_map(|base| (0..BRICK_VOXELS).map(move |i| base + brick_coord(i).as_ivec3()))
        .filter(|&v| packed_voxel(packed, v) != 0);
    let float = buoyancy::float_lattice(solid, lo, hi + 1, com);
    let volume = (hi + 1 - lo).as_i64vec3().element_product();
    let box_material = only.flatten().filter(|_| volume == count as i64);
    Some(ObjectShape {
        voxel_count: count as u32,
        local_min: lo,
        local_max: hi + 1,
        com,
        mass: (weight / VOXELS_PER_M3) as f32,
        samples,
        float,
        box_material,
    })
}

/// A solid ball of `material` with radius `radius_m` metres, centred in
/// the object grid (voxel centres within the radius are solid): what the
/// app throws. The radius is clamped to fit the grid.
pub fn solid_sphere(radius_m: f32, material: u8) -> PackedChunk {
    let r = (radius_m * VPM).min(OBJECT_GRID as f32 / 2.0);
    let c = Vec3::splat(OBJECT_GRID as f32 / 2.0);
    pack_dense(|v| {
        if (v.as_vec3() + 0.5).distance_squared(c) <= r * r {
            material
        } else {
            0
        }
    })
}

/// Build a [`PackedChunk`] (empty, uniform and mixed bricks) from a
/// function of the object voxel.
pub fn pack_dense(f: impl Fn(IVec3) -> u8) -> PackedChunk {
    let mut out = PackedChunk::empty();
    let mut b = Brick::EMPTY;
    for bi in 0..512 {
        let base = (brick_coord(bi) * 8).as_ivec3();
        b.fill(0);
        for i in 0..BRICK_VOXELS {
            b.set_index(i, f(base + brick_coord(i).as_ivec3()));
        }
        push_brick(&mut out, bi, &b);
    }
    out
}

/// Store `b` as brick `bi` of `out`: empty, uniform or a new mixed brick.
pub(crate) fn push_brick(out: &mut PackedChunk, bi: usize, b: &Brick) {
    grid::push_brick_to(&mut out.data, &mut out.mixed, bi, b);
}
