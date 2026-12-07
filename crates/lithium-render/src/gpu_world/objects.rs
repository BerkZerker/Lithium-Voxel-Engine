//! The GPU list of dynamic objects (ARCHITECTURE §4.8, §6.1): one
//! [`GpuObject`] per traced object, rewritten every frame the world has
//! objects. Their brick tables and bricks are ordinary pool entries,
//! uploaded by the dirty path like world chunks.

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, Mat4};
use lithium_core::{ObjectId, ObjectState, VoxelObject, World};

use super::GpuWorld;
use super::object_grid::ObjectGrid;

/// Most objects the GPU traces (the object grid finds the few a ray can
/// meet); with more, the nearest to the camera are traced and the rest
/// skipped (logged once).
pub const MAX_GPU_OBJECTS: usize = 4096;

/// One traced object.
///
/// WGSL twin: `GpuObject` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct GpuObject {
    /// World (metres relative to the render origin) to object voxels.
    pub world_to_local: [[f32; 4]; 4],
    /// Object voxels to world (relative to the render origin).
    pub local_to_world: [[f32; 4]; 4],
    /// Last frame's object-to-world transform, relative to the *current*
    /// render origin (motion vectors).
    pub prev_local_to_world: [[f32; 4]; 4],
    /// Min corner of the solid voxels, object voxels.
    pub aabb_min: [f32; 3],
    /// Chunk pool index of the object's brick table.
    pub chunk: u32,
    /// Max corner of the solid voxels, object voxels.
    pub aabb_max: [f32; 3],
    /// Padding.
    pub _pad0: u32,
    /// World-space bounds, min corner (relative to the render origin,
    /// padded: a cull only).
    pub world_min: [f32; 3],
    /// Padding.
    pub _pad1: u32,
    /// World-space bounds, max corner.
    pub world_max: [f32; 3],
    /// Padding.
    pub _pad2: u32,
    /// Added to hit voxels (`ObjectState::voxel_origin`).
    pub voxel_origin: [i32; 3],
    /// Padding.
    pub _pad3: u32,
}

const _: () = assert!(size_of::<GpuObject>() == 272);

/// Size of the `objects` buffer.
pub(crate) const OBJECT_BUFFER_BYTES: u64 = (MAX_GPU_OBJECTS * size_of::<GpuObject>()) as u64;

/// CPU-side state of the object list.
#[derive(Debug)]
pub(crate) struct ObjectMirror {
    /// Most objects traced: [`MAX_GPU_OBJECTS`] (a test lowers it to
    /// reach the over-cap path below `MAX_OBJECTS`).
    cap: usize,
    /// Objects in the buffer (the shaders' `object_count`).
    pub(crate) count: u32,
    /// Ids traced this frame, in buffer order.
    pub(crate) order: Vec<ObjectId>,
    /// (distance, id) scratch for choosing the nearest when over the cap.
    nearest: Vec<(f64, ObjectId)>,
    pub(super) staging: Vec<GpuObject>,
    /// The cells of the traced objects' boxes.
    pub(crate) grid: ObjectGrid,
    /// Last frame's pose per object serial, for every object in the
    /// world (traced or not), sorted by serial.
    prev: Vec<(u64, ObjectState)>,
    next_prev: Vec<(u64, ObjectState)>,
    warned: bool,
    /// The carried object and how far from its world pose it is drawn
    /// (serial, metres; [`GpuWorld::set_carried`], presentation only).
    pub(super) carried: Option<(u64, DVec3)>,
    /// Its entries in `staging` and the shift they were built with.
    pub(super) carried_entries: Vec<usize>,
    pub(super) carried_applied: DVec3,
}

impl Default for ObjectMirror {
    fn default() -> Self {
        Self {
            cap: MAX_GPU_OBJECTS,
            count: 0,
            order: Vec::new(),
            nearest: Vec::new(),
            staging: Vec::new(),
            grid: ObjectGrid::default(),
            prev: Vec::new(),
            next_prev: Vec::new(),
            warned: false,
            carried: None,
            carried_entries: Vec::new(),
            carried_applied: DVec3::ZERO,
        }
    }
}

pub(super) fn cols(m: Mat4) -> [[f32; 4]; 4] {
    m.to_cols_array_2d()
}

/// Object `o` drawn in pose `now`, last frame's pose `prev`.
fn gpu_object(o: &VoxelObject, now: &ObjectState, prev: &ObjectState, origin: DVec3) -> GpuObject {
    let (wmin, wmax) = o.world_bounds_at(now, origin);
    let com = o.shape.com;
    GpuObject {
        world_to_local: cols(now.world_to_local_matrix(com, origin)),
        local_to_world: cols(now.local_to_world_matrix(com, origin)),
        prev_local_to_world: cols(prev.local_to_world_matrix(com, origin)),
        aabb_min: o.shape.local_min.as_vec3().to_array(),
        chunk: o.chunk,
        aabb_max: o.shape.local_max.as_vec3().to_array(),
        world_min: wmin.to_array(),
        world_max: wmax.to_array(),
        voxel_origin: o.state.voxel_origin.to_array(),
        ..Zeroable::zeroed()
    }
}

/// The chunk at `offset` (pool index `chunk`) of an object larger than one
/// chunk as its own entry: the object's transform moved by the chunk's
/// place in its grid (the centre of mass in the chunk's voxels), its part
/// of the solid bounds; `None` when the bounds miss it.
fn gpu_part(
    o: &VoxelObject,
    now: &ObjectState,
    prev: &ObjectState,
    origin: DVec3,
    (offset, chunk): (IVec3, u32),
) -> Option<GpuObject> {
    let (lo, hi) = o.chunk_bounds(offset)?;
    let (wmin, wmax) = o.chunk_world_bounds_at(now, origin, offset)?;
    let shift = offset * lithium_core::object::OBJECT_GRID;
    let com = o.shape.com - shift.as_vec3();
    Some(GpuObject {
        world_to_local: cols(now.world_to_local_matrix(com, origin)),
        local_to_world: cols(now.local_to_world_matrix(com, origin)),
        prev_local_to_world: cols(prev.local_to_world_matrix(com, origin)),
        aabb_min: lo.to_array(),
        chunk,
        aabb_max: hi.to_array(),
        world_min: wmin.to_array(),
        world_max: wmax.to_array(),
        voxel_origin: (o.state.voxel_origin + shift).to_array(),
        ..Zeroable::zeroed()
    })
}

impl ObjectMirror {
    /// The pose `o` is drawn in: its own, or for the carried object its
    /// own moved by the carried shift.
    fn drawn(&self, o: &VoxelObject) -> ObjectState {
        let mut s = o.state;
        if let Some((_, shift)) = self.carried.filter(|c| c.0 == o.serial) {
            s.position += shift;
        }
        s
    }

    /// Choose this frame's traced objects and fill `staging`: objects
    /// whose brick table is in `pending` (sorted chunk indices not yet
    /// uploaded) are left out; with more than [`MAX_GPU_OBJECTS`], the
    /// nearest to `camera` are kept. Every object's transform is
    /// remembered for the next frame's motion vectors, traced or not, so
    /// an object that comes back into the traced set keeps its motion.
    pub(crate) fn build(&mut self, world: &World, pending: &[u32], origin: DVec3, camera: DVec3) {
        self.order.clear();
        self.staging.clear();
        self.next_prev.clear();
        self.carried_entries.clear();
        if world.objects.is_empty() {
            self.count = 0;
            self.prev.clear();
            self.grid.build(std::iter::empty());
            return;
        }
        self.nearest.clear();
        let mut entries = 0;
        for (id, o) in world.objects.iter() {
            self.next_prev.push((o.serial, self.drawn(o)));
            if o.chunks()
                .all(|(_, ci)| pending.binary_search(&ci).is_err())
            {
                self.nearest
                    .push((o.state.position.distance_squared(camera), id));
                entries += 1 + o.parts.len();
            }
        }
        self.next_prev.sort_unstable_by_key(|p| p.0);
        if entries > self.cap {
            if !self.warned {
                log::warn!(
                    "{} objects: only the nearest {} are traced",
                    self.nearest.len(),
                    self.cap
                );
                self.warned = true;
            }
            self.nearest
                .sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            // Every entry of an object (one per chunk) counts.
            let mut kept = 0;
            let mut n = 0;
            for &(_, id) in &self.nearest {
                let e = world.objects.get(id).map_or(1, |o| 1 + o.parts.len());
                if kept + e > self.cap {
                    break;
                }
                kept += e;
                n += 1;
            }
            self.nearest.truncate(n);
        } else {
            self.warned = false;
        }
        for &(_, id) in &self.nearest {
            let Some(o) = world.objects.get(id) else {
                continue;
            };
            let now = self.drawn(o);
            let prev = match self.prev.binary_search_by_key(&o.serial, |p| p.0) {
                Ok(i) => self.prev[i].1,
                Err(_) => now,
            };
            let first = self.staging.len();
            if o.parts.is_empty() {
                self.staging.push(gpu_object(o, &now, &prev, origin));
                self.order.push(id);
            } else {
                for part in o.chunks() {
                    if let Some(g) = gpu_part(o, &now, &prev, origin, part) {
                        self.staging.push(g);
                        self.order.push(id);
                    }
                }
            }
            if let Some((_, shift)) = self.carried.filter(|c| c.0 == o.serial) {
                self.carried_entries.extend(first..self.staging.len());
                self.carried_applied = shift;
            }
        }
        std::mem::swap(&mut self.prev, &mut self.next_prev);
        self.count = self.staging.len() as u32;
        self.grid.build(
            self.staging
                .iter()
                .map(|o| (o.world_min.into(), o.world_max.into())),
        );
    }
}

impl GpuWorld {
    /// Write this frame's object list (call after
    /// [`GpuWorld::upload_dirty`], before [`GpuWorld::update_levels`],
    /// which publishes the count); see `ObjectMirror::build` for which
    /// objects are traced. Writes nothing when there are no objects.
    pub fn update_objects(
        &mut self,
        queue: &wgpu::Queue,
        world: &World,
        render_origin: DVec3,
        camera: DVec3,
    ) {
        let m = &mut self.object_mirror;
        m.build(world, &self.upload.pending_chunks, render_origin, camera);
        self.write_object_list(queue);
    }

    /// Write the object list and its grid as the mirror holds them.
    pub(super) fn write_object_list(&self, queue: &wgpu::Queue) {
        let m = &self.object_mirror;
        if !m.staging.is_empty() {
            queue.write_buffer(&self.objects, 0, bytemuck::cast_slice(&m.staging));
            let mut at = u64::from(self.chunk_capacity) * 4;
            for words in m.grid.words() {
                queue.write_buffer(&self.chunk_boxes, at, bytemuck::cast_slice(words));
                at += words.len() as u64 * 4;
            }
        }
    }

    /// The render-relative world bounds of the objects traced this frame.
    pub fn object_bounds(&self) -> impl Iterator<Item = (glam::Vec3, glam::Vec3)> + '_ {
        self.object_mirror
            .staging
            .iter()
            .map(|o| (o.world_min.into(), o.world_max.into()))
    }

    /// Objects traced this frame (the shaders' `object_count`).
    pub fn object_count(&self) -> u32 {
        self.object_mirror.count
    }

    /// The ids traced this frame in buffer order: a GPU hit's `object`
    /// index maps to `traced_objects()[index]`.
    pub fn traced_objects(&self) -> &[ObjectId] {
        &self.object_mirror.order
    }
}

#[cfg(test)]
mod tests {
    use glam::{DVec3, IVec3, UVec3};
    use lithium_core::object::solid_sphere;
    use lithium_core::testutil::mat::STONE;
    use lithium_core::{LevelConfig, ObjectState, WorldConfig};

    use super::*;

    #[test]
    fn objects_outside_the_traced_set_keep_their_previous_transform() {
        // One object more than the tracer's 64-object cap; the farthest is
        // left out, moves, then comes back into the
        // traced set.
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::new(2, 1, 2),
            max_trace_distance: f32::INFINITY,
        }]));
        let ball = solid_sphere(0.25, STONE);
        let mut far = None;
        let cap = 64;
        for i in 0..=cap {
            let pos = DVec3::new(i as f64, 0.0, 0.0);
            far = Some(
                w.add_object(&ball, ObjectState::at(pos, IVec3::ZERO))
                    .unwrap(),
            );
        }
        let far = far.unwrap();
        let mut m = ObjectMirror {
            cap,
            ..ObjectMirror::default()
        };
        let origin = DVec3::ZERO;
        m.build(&w, &[], origin, DVec3::ZERO);
        assert_eq!(m.count as usize, cap);
        assert!(!m.order.contains(&far));

        // It moves while untraced; then the camera moves next to it.
        let before = w.objects.get(far).unwrap().state;
        w.objects.get_mut(far).unwrap().state.position.y += 1.0;
        m.build(&w, &[], origin, DVec3::ZERO);
        w.objects.get_mut(far).unwrap().state.position.y += 1.0;
        let camera = DVec3::new(cap as f64 + 10.0, 0.0, 0.0);
        m.build(&w, &[], origin, camera);
        let i = m.order.iter().position(|&id| id == far).unwrap();
        let g = &m.staging[i];
        assert_ne!(
            g.prev_local_to_world, g.local_to_world,
            "motion is not zero on return"
        );
        let o = w.objects.get(far).unwrap();
        let mut last = before;
        last.position.y += 1.0;
        let expected = last.local_to_world_matrix(o.shape.com, origin);
        assert_eq!(g.prev_local_to_world, expected.to_cols_array_2d());
    }

    /// An object larger than one chunk is one entry per chunk, each posed
    /// so its voxels land where the object's do.
    #[test]
    fn a_large_object_is_an_entry_per_chunk() {
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::new(2, 1, 2),
            max_trace_distance: f32::INFINITY,
        }]));
        // A 10 m beam: chunks at x = 0, 1 and 2.
        let mut packed =
            lithium_core::object::pack_dense(|v| if v.y < 4 && v.z < 4 { STONE } else { 0 });
        for x in 1..3 {
            let mut part = lithium_core::PackedPart {
                offset: IVec3::new(x, 0, 0),
                ..Default::default()
            };
            let mut p = lithium_core::object::pack_dense(|v| {
                if v.y < 4 && v.z < 4 && (x < 2 || v.x < 32) {
                    STONE
                } else {
                    0
                }
            });
            part.data = p.data;
            part.mixed = std::mem::take(&mut p.mixed);
            packed.parts.push(part);
        }
        let id = w
            .add_object(
                &packed,
                ObjectState::at(DVec3::new(1.0, 2.0, 3.0), IVec3::ZERO),
            )
            .unwrap();
        let mut m = ObjectMirror::default();
        m.build(&w, &[], DVec3::ZERO, DVec3::ZERO);
        assert_eq!(m.count, 3);
        assert_eq!(m.order, [id, id, id]);
        let o = w.objects.get(id).unwrap();
        for (i, (offset, chunk)) in o.chunks().enumerate() {
            let g = &m.staging[i];
            assert_eq!(g.chunk, chunk);
            // A voxel centre of this chunk goes to the same world point.
            let local = glam::Vec3::new(1.5, 0.5, 0.5);
            let shift = (offset * 64).as_vec3();
            let world = o.local_to_world(local + shift);
            let via = Mat4::from_cols_array_2d(&g.local_to_world).transform_point3(local);
            assert!((world.as_vec3() - via).length() < 1e-4, "chunk {i}");
            assert_eq!(g.voxel_origin, (offset * 64).to_array());
        }
        assert_eq!(m.staging[2].aabb_max[0], 32.0, "the last chunk's bounds");
    }
}
