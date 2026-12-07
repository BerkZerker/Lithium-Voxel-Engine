//! Hardware ray-query acceleration structures of the world (ARCHITECTURE §5
//! "Trace backends", traversal.md §10b).
//!
//! One bottom-level structure (BLAS) per non-empty pool chunk of every
//! level, one AABB per non-empty brick; one shared one-box BLAS per level
//! for uniform and unloaded chunks; one top-level structure (TLAS) with an
//! instance per such chunk of every level, masked by level (bit `l` for
//! level `l`). Hardware traversal has no LOD, so a secondary ray's LOD
//! stepping becomes a t interval per level that the shader clips each
//! candidate to (`trace_rq.wgsl`), and one query covers every level.
//! Instances carry their global cell number and level as custom data; the
//! cell's record names the chunk coordinate and its brick list, and the
//! shader reads the live level tables and pools, so a structure that is a
//! few frames stale can only miss what appeared since, never show what is
//! gone.
//!
//! Only what changed is rebuilt: the cells whose table reference or chunk
//! moved and the chunks the upload saw change ([`GpuWorld::take_changes`]),
//! within a per-frame budget of cells ([`Accel::budget`]); the TLAS is
//! rebuilt in every frame whose instances changed. Structures are pooled
//! by size class and rebuilt in place (no refit: a chunk's brick set
//! changes its primitive count).

mod bind;
mod build;
mod cells;
mod gather;

use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3};
use lithium_core::World;
use lithium_core::consts::MAX_LEVELS;
use lithium_core::coords::chunk_size_m;

use crate::gpu_world::{GpuWorld, WorldChanges};
use cells::{CLASSES, Cells};
use gather::{Aabb, brick_box, chunk_box};

/// Default [`Accel::budget`]: cells rebuilt per frame (~0.12 ms of GPU time
/// for 32 level 0 chunks; tuned via flight benchmarks).
pub const DEFAULT_BUILD_BUDGET: u32 = 64;

/// Frames within which a backlog of cell rebuilds drains at the latest
/// ([`Accel::update`] rebuilds more than the budget when it must).
const CATCH_UP_FRAMES: usize = 8;

/// The structures' origin follows the render origin once it is this far
/// away (metres), keeping the f32 instance transforms precise.
const REBASE_M: f64 = 4096.0;

/// [`RqRecord::prims`] of a whole-chunk box instance.
const NO_PRIMS: u32 = u32::MAX;

/// Instance custom data: the global cell number in the low bits, the
/// level above them (24 bits in all). WGSL twin: `RQ_LEVEL_SHIFT`.
const LEVEL_SHIFT: u32 = 21;

// Every level fits the custom data's level bits and the 8-bit instance
// mask (bit `l` for level `l`).
const _: () = assert!(MAX_LEVELS <= 1 << (24 - LEVEL_SHIFT) && MAX_LEVELS <= u8::BITS as usize);

/// Initial brick-list capacity (u32 entries, 16 MiB); doubled as needed.
const INITIAL_PRIMS: u32 = 1 << 22;

/// Bytes per AABB in the build input.
const AABB_STRIDE: u64 = wgpu::AABB_GEOMETRY_MIN_STRIDE;

/// Geometry flags of every structure (opaque: no any-hit shaders; the
/// candidate loop decides).
const GEOMETRY_FLAGS: wgpu::AccelerationStructureGeometryFlags =
    wgpu::AccelerationStructureGeometryFlags::OPAQUE;

/// What one instance stands for (indexed by global cell number, the
/// instance's custom data).
///
/// WGSL twin: `RqRecord` in `trace_rq.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq, Eq)]
pub struct RqRecord {
    /// Absolute chunk coordinate at the cell's level.
    pub chunk: [i32; 3],
    /// First entry of the chunk's brick list in the prims buffer
    /// (primitive `i` is brick `prims[first + i]`), or `NO_PRIMS` for a
    /// whole-chunk box.
    pub prims: u32,
}

const _: () = assert!(size_of::<RqRecord>() == 16);

/// What the last [`Accel::update`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AccelStats {
    /// Cells rebuilt.
    pub cells: u32,
    /// Chunk BLASes built.
    pub blas_builds: u32,
    /// AABBs in those builds.
    pub aabbs: u32,
    /// TLASes rebuilt.
    pub tlas_builds: u32,
    /// Cells still waiting (budget exhausted).
    pub pending: u32,
    /// CPU milliseconds of the update (gathering, bookkeeping, writes).
    pub cpu_ms: f32,
    /// Chunk BLASes allocated in all size classes.
    pub structures: u32,
}

/// A pooled chunk structure and its brick list.
struct Block {
    blas: wgpu::Blas,
    /// First entry of its brick list in the prims buffer.
    prims: u32,
}

/// One chunk BLAS build of this frame.
#[derive(Debug, Clone, Copy)]
struct Build {
    class: u8,
    block: u32,
    /// First AABB in the frame's build input.
    first: u32,
}

/// Inclusive-exclusive dirty range of a CPU mirror.
#[derive(Debug, Clone, Copy, Default)]
struct Range {
    lo: u32,
    hi: u32,
}

impl Range {
    fn add(&mut self, lo: u32, hi: u32) {
        if self.lo >= self.hi {
            (self.lo, self.hi) = (lo, hi);
        } else {
            self.lo = self.lo.min(lo);
            self.hi = self.hi.max(hi);
        }
    }

    fn take(&mut self) -> Option<(u32, u32)> {
        let r = (self.lo < self.hi).then_some((self.lo, self.hi));
        *self = Self::default();
        r
    }
}

/// The world's acceleration structures and the ray-query world bind group
/// (group 0 of every ray-query pipeline: the world bindings of
/// `world.wgsl` plus `trace_rq.wgsl`'s).
pub struct Accel {
    cells: Cells,
    /// The TLAS: instance `g` is global cell `g`.
    tlas: wgpu::Tlas,
    /// Per world level, the one-box BLAS of a whole chunk.
    boxes: Vec<wgpu::Blas>,
    box_aabbs: wgpu::Buffer,
    box_size: wgpu::BlasAABBGeometrySizeDescriptor,
    boxes_built: bool,
    /// Pooled chunk structures per size class, and the free ones.
    pools: [Vec<Block>; CLASSES.len()],
    free: [Vec<u32>; CLASSES.len()],
    records: Vec<RqRecord>,
    records_buf: wgpu::Buffer,
    records_dirty: Range,
    prims: Vec<u32>,
    prims_buf: wgpu::Buffer,
    prims_dirty: Range,
    /// Brick-list entries handed out to blocks.
    prim_top: u32,
    /// This frame's build input, its buffer and builds.
    aabbs: Vec<Aabb>,
    aabb_buf: wgpu::Buffer,
    builds: Vec<Build>,
    build_sizes: Vec<wgpu::BlasAABBGeometrySizeDescriptor>,
    /// Whether the TLAS must be rebuilt.
    touched: bool,
    /// World position of the structures' origin.
    as_origin: DVec3,
    /// Rebuild every queued cell at the next update (first frame, a full
    /// upload).
    full: bool,
    changes: WorldChanges,
    batch: Vec<u32>,
    bricks: Vec<u32>,
    /// `(pool slot, packed box)` of the pool bricks of the last gathered
    /// chunk.
    pool_boxes: Vec<(u32, u32)>,
    /// Per brick pool slot: the global cell last built with it, and the
    /// packed tight box its AABB was built from (a dirty brick whose box
    /// changed rebuilds that cell).
    brick_cell: Vec<u32>,
    brick_boxes: Vec<u32>,
    /// Cells of dirty bricks whose box changed (scratch).
    box_cells: Vec<u32>,
    lods: Vec<u8>,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    /// Cells rebuilt per frame at most (outside a full build).
    pub budget: u32,
    stats: AccelStats,
}

impl std::fmt::Debug for Accel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Accel")
            .field("budget", &self.budget)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

fn blas_desc() -> wgpu::CreateBlasDescriptor<'static> {
    wgpu::CreateBlasDescriptor {
        label: Some("chunk"),
        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
    }
}

fn size(count: u32) -> wgpu::BlasAABBGeometrySizeDescriptor {
    wgpu::BlasAABBGeometrySizeDescriptor {
        primitive_count: count,
        flags: GEOMETRY_FLAGS,
    }
}

fn storage_buffer(device: &wgpu::Device, label: &str, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.max(16),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn aabb_buffer(device: &wgpu::Device, label: &str, aabbs: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (aabbs.max(1) * AABB_STRIDE).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT),
        usage: wgpu::BufferUsages::BLAS_INPUT | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Accel {
    /// Structures for `world` (built over the next [`Accel::update`]
    /// calls, the first one in full) and the ray-query world bind group
    /// over `gpu_world`'s buffers, which starts recording its changes.
    /// Needs a device with `EXPERIMENTAL_RAY_QUERY`.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        world: &World,
        gpu_world: &mut GpuWorld,
        render_origin: DVec3,
    ) -> Self {
        gpu_world.track_changes();
        let cells = Cells::new(world);
        assert!(
            cells.count() < 1 << LEVEL_SHIFT && world.levels.len() <= MAX_LEVELS,
            "cell numbers and levels fit the 24-bit instance custom data"
        );
        let tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("world"),
            max_instances: cells.count().max(1),
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        });
        let lods: Vec<u8> = world.levels.iter().map(|l| l.lod).collect();
        let box_size = size(1);
        let boxes = lods
            .iter()
            .map(|_| {
                device.create_blas(
                    &blas_desc(),
                    wgpu::BlasGeometrySizeDescriptors::AABBs {
                        descriptors: vec![box_size.clone()],
                    },
                )
            })
            .collect();
        let box_aabbs = aabb_buffer(device, "chunk boxes", lods.len() as u64);
        let box_data: Vec<Aabb> = lods.iter().map(|&l| chunk_box(l)).collect();
        queue.write_buffer(&box_aabbs, 0, bytemuck::cast_slice(&box_data));
        let n = cells.count();
        let records = vec![RqRecord::zeroed(); n as usize];
        let records_buf = storage_buffer(device, "rq records", n as u64 * 16);
        let prims = vec![0u32; INITIAL_PRIMS as usize];
        let prims_buf = storage_buffer(device, "rq prims", INITIAL_PRIMS as u64 * 4);
        let layout = Self::create_layout(device);
        let aabb_buf = aabb_buffer(device, "rq build input", 1 << 16);
        let a = Self {
            bind_group: Self::bind(device, &layout, gpu_world, &records_buf, &prims_buf, &tlas),
            cells,
            tlas,
            boxes,
            box_aabbs,
            box_size,
            boxes_built: false,
            pools: Default::default(),
            free: Default::default(),
            records,
            records_buf,
            records_dirty: Range::default(),
            prims,
            prims_buf,
            prims_dirty: Range::default(),
            prim_top: 0,
            aabbs: Vec::new(),
            aabb_buf,
            builds: Vec::new(),
            build_sizes: Vec::new(),
            touched: true,
            as_origin: render_origin,
            full: true,
            changes: WorldChanges::default(),
            batch: Vec::new(),
            bricks: Vec::new(),
            pool_boxes: Vec::new(),
            brick_cell: vec![u32::MAX; world.bricks.capacity() as usize],
            brick_boxes: vec![u32::MAX; world.bricks.capacity() as usize],
            box_cells: Vec::new(),
            lods,
            layout,
            budget: DEFAULT_BUILD_BUDGET,
            stats: AccelStats::default(),
        };
        a.write_offset(queue, gpu_world, render_origin);
        a
    }

    /// The ray-query world layout (group 0 of the ray-query pipelines).
    pub fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
    }

    /// The ray-query world bind group.
    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// What the last [`Accel::update`] did.
    pub fn stats(&self) -> AccelStats {
        self.stats
    }

    /// Bring the structures up to date with `world` (after
    /// [`GpuWorld::upload_dirty`] this frame): rebuild the changed cells
    /// within [`Accel::budget`], write the records, brick lists and build
    /// input. [`Accel::record`] then records the builds.
    pub fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        world: &World,
        gpu_world: &mut GpuWorld,
        render_origin: DVec3,
    ) {
        let start = Instant::now();
        gpu_world.take_changes(&mut self.changes);
        if self.changes.all {
            self.full = true;
        }
        if (render_origin - self.as_origin).abs().max_element() > REBASE_M {
            self.rebase(render_origin);
        }
        let coarsest = world.levels.len() - 1;
        for (li, l) in world.levels.iter().enumerate() {
            let changed = self.changes.levels.get(li).copied().unwrap_or(false);
            if self.full || changed || l.origin != self.cells.levels[li].origin {
                self.cells.diff_level(li, l, li == coarsest);
            }
        }
        self.cells.mark_chunks(&self.changes.chunks);
        // Bricks edited in place keep their slot and chunk: rebuild the
        // chunk only when a brick's box changed.
        self.box_cells.clear();
        for &pi in &self.changes.bricks {
            let Some(&g) = self.brick_cell.get(pi as usize) else {
                continue;
            };
            if g != u32::MAX && brick_box(&world.bricks, pi) != self.brick_boxes[pi as usize] {
                self.box_cells.push(g);
            }
        }
        self.box_cells.sort_unstable();
        self.cells.mark_cells(&self.box_cells);
        // A backlog (a world streaming in, a window jump) drains within
        // about CATCH_UP_FRAMES frames however small the budget.
        let max = if self.full {
            usize::MAX
        } else {
            (self.budget as usize).max(self.cells.pending() / CATCH_UP_FRAMES)
        };
        self.full = false;
        let mut batch = std::mem::take(&mut self.batch);
        self.cells.take(max, &mut batch);
        self.aabbs.clear();
        self.builds.clear();
        self.build_sizes.clear();
        for &g in &batch {
            self.rebuild_cell(device, world, g, coarsest);
        }
        let cells = batch.len() as u32;
        self.batch = batch;
        if self.prims.len() as u64 * 4 > self.prims_buf.size() {
            self.grow_prims(device, gpu_world);
        }
        self.write_offset(queue, gpu_world, render_origin);
        if let Some((lo, hi)) = self.records_dirty.take() {
            let data = &self.records[lo as usize..hi as usize];
            queue.write_buffer(
                &self.records_buf,
                lo as u64 * 16,
                bytemuck::cast_slice(data),
            );
        }
        if let Some((lo, hi)) = self.prims_dirty.take() {
            let data = &self.prims[lo as usize..hi as usize];
            queue.write_buffer(&self.prims_buf, lo as u64 * 4, bytemuck::cast_slice(data));
        }
        if !self.aabbs.is_empty() {
            let need = self.aabbs.len() as u64 * AABB_STRIDE;
            if need > self.aabb_buf.size() {
                let n = (self.aabbs.len() as u64).next_power_of_two();
                self.aabb_buf = aabb_buffer(device, "rq build input", n);
            }
            queue.write_buffer(&self.aabb_buf, 0, bytemuck::cast_slice(&self.aabbs));
        }
        self.stats = AccelStats {
            cells,
            blas_builds: self.builds.len() as u32,
            aabbs: self.aabbs.len() as u32,
            tlas_builds: u32::from(self.touched),
            pending: self.cells.pending() as u32,
            cpu_ms: start.elapsed().as_secs_f32() * 1000.0,
            structures: self.pools.iter().map(|p| p.len() as u32).sum(),
        };
    }

    /// Whether [`Accel::record`] has builds to record this frame.
    pub fn has_work(&self) -> bool {
        !self.builds.is_empty() || !self.boxes_built || self.touched
    }

    /// Record this frame's BLAS builds and the TLAS rebuilds of the levels
    /// whose instances changed.
    pub fn record(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !self.has_work() {
            return;
        }
        let mut entries: Vec<wgpu::BlasBuildEntry<'_>> =
            Vec::with_capacity(self.builds.len() + self.boxes.len());
        if !self.boxes_built {
            for (li, b) in self.boxes.iter().enumerate() {
                entries.push(wgpu::BlasBuildEntry {
                    blas: b,
                    geometry: wgpu::BlasGeometries::AabbGeometries(vec![wgpu::BlasAabbGeometry {
                        size: &self.box_size,
                        stride: AABB_STRIDE,
                        aabb_buffer: &self.box_aabbs,
                        primitive_offset: (li as u64 * AABB_STRIDE) as u32,
                    }]),
                });
            }
        }
        for (b, s) in self.builds.iter().zip(&self.build_sizes) {
            entries.push(wgpu::BlasBuildEntry {
                blas: &self.pools[b.class as usize][b.block as usize].blas,
                geometry: wgpu::BlasGeometries::AabbGeometries(vec![wgpu::BlasAabbGeometry {
                    size: s,
                    stride: AABB_STRIDE,
                    aabb_buffer: &self.aabb_buf,
                    primitive_offset: (b.first as u64 * AABB_STRIDE) as u32,
                }]),
            });
        }
        let tlas = self.touched.then_some(&self.tlas);
        encoder.build_acceleration_structures(entries.iter(), tlas);
        self.boxes_built = true;
        self.touched = false;
        self.builds.clear();
        self.build_sizes.clear();
    }

    /// Instance transform of chunk `coord` of a level of `lod`: a
    /// translation to its min corner relative to the structures' origin.
    fn transform(&self, coord: IVec3, lod: u8) -> [f32; 12] {
        let t = coord.as_dvec3() * chunk_size_m(lod) as f64 - self.as_origin;
        let t = t.as_vec3();
        [1.0, 0.0, 0.0, t.x, 0.0, 1.0, 0.0, t.y, 0.0, 0.0, 1.0, t.z]
    }

    /// Move the structures' origin to `origin`: every instance transform
    /// changes, no BLAS does.
    fn rebase(&mut self, origin: DVec3) {
        self.as_origin = origin;
        for li in 0..self.cells.levels.len() {
            let lod = self.lods[li];
            let first = self.cells.levels[li].first as usize;
            for slot in 0..self.cells.levels[li].cells.len() {
                let coord = self.cells.levels[li].cells[slot].coord;
                let t = self.transform(coord, lod);
                if let Some(inst) = self
                    .tlas
                    .get_mut_single(first + slot)
                    .and_then(|i| i.as_mut())
                {
                    inst.transform = t;
                    self.touched = true;
                }
            }
        }
    }

    /// The prims buffer outgrew its capacity: a larger one, written whole,
    /// and a new bind group.
    fn grow_prims(&mut self, device: &wgpu::Device, gpu_world: &GpuWorld) {
        let n = (self.prims.len() as u64).next_power_of_two();
        self.prims_buf = storage_buffer(device, "rq prims", n * 4);
        self.prims_dirty.add(0, self.prims.len() as u32);
        self.bind_world(device, gpu_world);
    }

    /// Bind `gpu_world`'s buffers and this structure's own (made, or
    /// the prims buffer replaced).
    pub fn bind_world(&mut self, device: &wgpu::Device, gpu_world: &GpuWorld) {
        self.bind_group = Self::bind(
            device,
            &self.layout,
            gpu_world,
            &self.records_buf,
            &self.prims_buf,
            &self.tlas,
        );
    }

    /// The render origin relative to the structures, for the tracers
    /// (`WorldUniform::rq_offset`).
    fn write_offset(&self, queue: &wgpu::Queue, gpu_world: &mut GpuWorld, render_origin: DVec3) {
        let offset = (render_origin - self.as_origin).as_vec3().to_array();
        gpu_world.set_rq_offset(queue, offset);
    }
}
