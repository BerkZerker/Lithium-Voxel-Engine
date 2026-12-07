//! The GPU mirror of the CPU [`World`] (ARCHITECTURE §6).
//!
//! Buffers share pool indices with the CPU pools by construction, so an
//! upload is a byte copy of the dirty entries. Dirty indices are sorted,
//! merged into runs (small gaps are filled with the current CPU contents,
//! which is always correct), and written with one `write_buffer` per run,
//! within a per-frame byte budget. Bricks are uploaded before the chunks
//! that reference them, and while chunks are deferred the level tables
//! hide them behind `UNLOADED`, so the GPU never follows a reference to a
//! brick or chunk it has not received, nor to a recycled index whose
//! contents now belong to another chunk (see `upload.rs`).

use bytemuck::Zeroable;
use glam::DVec3;
use lithium_core::attr::{ATTR_NONE, ATTR_PAGE_WORDS};
use lithium_core::coords::chunk_size_m;
use lithium_core::sway::SwayParams;
use lithium_core::{ChunkData, ChunkRef, GpuMaterial, Level, World};

use crate::RenderError;

mod carried;
mod census;
mod layout;
mod object_grid;
mod objects;
mod slots;
mod sway;
mod uniform;
mod upload;

use layout::BASE_SKIPS;
pub use layout::LAYOUT_ENTRIES;
use slots::{MemoryWatch, Slots};

pub use object_grid::ObjectGridInfo;
pub use objects::{GpuObject, MAX_GPU_OBJECTS};
pub use sway::{ChunkSwayMasks, SwayBuffers};
pub use uniform::{INFINITE_DISTANCE, LevelInfo, WorldUniform};
pub use upload::WorldChanges;
use upload::{QueueSink, UploadState};

/// GPU level tables only: an `EMPTY` chunk whose Chebyshev distance `k`
/// (in chunks, over the window) to the nearest non-`EMPTY` chunk is at
/// least 2 is stored as `REF_EMPTY_FAR | k`, so the tracer can jump over
/// the cube of empty chunks around it (ARCHITECTURE §5, "Chebyshev
/// jumps"). WGSL twin: `REF_EMPTY_FAR` in `common.wgsl`. Pool
/// references are below `0x8000_0000` and uniform ones `0x8000_00xx`, so
/// the encoding is unambiguous.
pub const REF_EMPTY_FAR: u32 = 0xC000_0000;

/// The GPU table entry of `r` with chunk distance `k` (see
/// [`REF_EMPTY_FAR`]).
pub fn gpu_table_entry(r: ChunkRef, k: u8) -> u32 {
    if r == ChunkRef::EMPTY && k >= 2 {
        REF_EMPTY_FAR | k as u32
    } else {
        r.0
    }
}

/// The [`ChunkRef`] a GPU table entry stands for (the inverse of
/// [`gpu_table_entry`], dropping the distance).
pub fn chunk_ref_of_gpu_entry(e: u32) -> ChunkRef {
    if (REF_EMPTY_FAR..ChunkRef::UNLOADED.0).contains(&e) {
        ChunkRef::EMPTY
    } else {
        ChunkRef(e)
    }
}

/// Default per-frame upload budget (ARCHITECTURE §6.1).
pub const DEFAULT_UPLOAD_BUDGET: u64 = 64 << 20;

/// Default per-frame upload time budget, milliseconds.
pub const DEFAULT_UPLOAD_BUDGET_MS: f32 = 4.0;

/// Dirty indices at most this far apart are merged into one write.
const RUN_GAP: u32 = 8;

/// Slice size for the initial full upload.
const UPLOAD_ALL_SLICE: usize = 64 << 20;

/// What the last [`GpuWorld::upload_dirty`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UploadStats {
    /// Brick entries written (including gap fill).
    pub bricks: u32,
    /// Chunk entries written (including gap fill).
    pub chunks: u32,
    /// Level tables re-uploaded.
    pub tables: u32,
    /// Bytes written.
    pub bytes: u64,
    /// `write_buffer` calls.
    pub writes: u32,
    /// Brick indices deferred to later frames.
    pub pending_bricks: u32,
    /// Chunk indices deferred to later frames.
    pub pending_chunks: u32,
}

/// The [`upload::QueueSink`] over `$gw`'s buffers (a macro: it borrows
/// the fields, so `$gw.upload` stays free).
macro_rules! queue_sink {
    ($gw:expr, $queue:expr) => {
        QueueSink {
            queue: $queue,
            bricks: &$gw.bricks,
            chunks: &$gw.chunks,
            level_tables: &$gw.level_tables,
            materials: &$gw.materials,
            attr_index: &$gw.attr_index,
            attr_pages: &$gw.attr_pages,
            chunk_boxes: &$gw.chunk_boxes,
            sway: &$gw.sway,
        }
    };
}

/// GPU buffers mirroring a [`World`], plus their bind group (group 0 in
/// every world-tracing shader, see `world.wgsl`).
pub struct GpuWorld {
    /// `Brick` array: the pool's slots, then the sway's receiving bricks
    /// (GPU-only). One buffer of a fixed size, the pool's capacity.
    pub bricks: wgpu::Buffer,
    /// `ChunkData` array, `chunk_capacity` entries.
    pub chunks: wgpu::Buffer,
    /// All levels' `ChunkRef` tables, concatenated.
    pub level_tables: wgpu::Buffer,
    /// [`WorldUniform`].
    pub levels: wgpu::Buffer,
    /// 256 `GpuMaterial`s.
    pub materials: wgpu::Buffer,
    /// Attribute page index per brick pool slot (`ATTR_NONE`: no page),
    /// rewritten with every uploaded brick run.
    pub attr_index: wgpu::Buffer,
    /// Attribute pages ([`ATTR_PAGE_WORDS`] `u32`s each, every layer of
    /// one level 0 brick), `World::attributes.page_capacity()` of them.
    pub attr_pages: wgpu::Buffer,
    /// [`GpuObject`]s, [`MAX_GPU_OBJECTS`] entries.
    pub objects: wgpu::Buffer,
    /// Tight brick box per chunk pool slot
    /// ([`lithium_core::raycast::bounds::pack_brick_box`]), written with
    /// every uploaded chunk run (ARCHITECTURE §5, §6.1).
    pub chunk_boxes: wgpu::Buffer,
    /// The foliage sway's buffers.
    pub sway: SwayBuffers,
    base_layout: wgpu::BindGroupLayout,
    base_bind_group: wgpu::BindGroup,
    object_mirror: objects::ObjectMirror,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    /// The brick slots the buffers hold.
    slots: Slots,
    memory: MemoryWatch,
    chunk_capacity: u32,
    /// Chunks of the levels' traced boxes together (the light pages'
    /// directory keys, `lpage_table_entry`).
    traced_slots: u32,
    /// What the GPU has received and still owes (pending lists, the
    /// origins and top rows the GPU tables were written with).
    upload: UploadState,
    uniform: WorldUniform,
    /// Bytes per frame [`GpuWorld::upload_dirty`] may write.
    pub budget_bytes: u64,
    /// Milliseconds per frame [`GpuWorld::upload_dirty`] may spend writing
    /// pool entries (0: no limit); what is left waits for the next frame,
    /// like the rest of the byte budget. Caps the main-thread spikes of a
    /// fast flight.
    pub budget_ms: f32,
    /// ReSTIR DI's light reach in level 0 chunks, sent to the shaders so
    /// a bounce drops exactly the emission the light list covers
    /// (`Renderer::set_light_reach`).
    pub light_reach: glam::UVec3,
    last: UploadStats,
}

impl std::fmt::Debug for GpuWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuWorld")
            .field("slots", &self.slots)
            .field("chunk_capacity", &self.chunk_capacity)
            .field("last", &self.last)
            .finish_non_exhaustive()
    }
}

impl GpuWorld {
    /// Allocate every buffer for `world`'s windows and pools, once: the
    /// brick slots are the brick pool's capacity. Contents are undefined
    /// until [`GpuWorld::upload_all`]. Fails if the pool does not fit one
    /// storage binding of this device.
    pub fn new(
        device: &wgpu::Device,
        limits: &wgpu::Limits,
        world: &World,
    ) -> Result<Self, RenderError> {
        let chunk_capacity = world.chunks.capacity().max(1);
        let max_binding = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let slots = Slots::for_pool(
            world.bricks.capacity().max(1),
            slots::binding_slots(max_binding),
        );
        let gpu_bricks = slots.total();
        let upload = UploadState::with_slots(world, slots);
        let table_slots = upload.table_slots();
        let traced_slots = world
            .levels
            .iter()
            .map(|l| l.trace_dims().element_product())
            .sum();
        let buffer = |name: &'static str,
                      size: u64,
                      usage: wgpu::BufferUsages|
         -> Result<wgpu::Buffer, RenderError> {
            if size > max_binding {
                return Err(RenderError::BufferTooLarge {
                    name,
                    size,
                    limit: max_binding,
                });
            }
            Ok(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(name),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }))
        };
        let storage = wgpu::BufferUsages::STORAGE;
        // COPY_SRC: tests read the swayed pool back.
        let bricks = buffer(
            "bricks",
            gpu_bricks as u64 * size_of::<lithium_core::Brick>() as u64,
            storage | wgpu::BufferUsages::COPY_SRC,
        )?;
        let chunks = buffer(
            "chunks",
            chunk_capacity as u64 * size_of::<ChunkData>() as u64,
            // COPY_SRC: tests read the sway's links back.
            storage | wgpu::BufferUsages::COPY_SRC,
        )?;
        let level_tables = buffer("level_tables", table_slots.max(1) as u64 * 4, storage)?;
        let levels = buffer(
            "levels",
            size_of::<WorldUniform>() as u64,
            wgpu::BufferUsages::UNIFORM,
        )?;
        let materials = buffer("materials", 256 * size_of::<GpuMaterial>() as u64, storage)?;
        let attr_index = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("attr_index"),
            size: gpu_bricks as u64 * 4,
            usage: storage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: true,
        });
        match attr_index.slice(..).get_mapped_range_mut() {
            Ok(mut view) => view.slice(..).fill(0xFF),
            Err(e) => log::error!("attr_index init: {e}"),
        }
        debug_assert_eq!(
            ATTR_NONE, 0xFFFF_FFFF,
            "attr_index is filled with 0xFF bytes"
        );
        attr_index.unmap();
        let attr_pages = buffer(
            "attr_pages",
            world.attributes.page_capacity().max(1) as u64 * (ATTR_PAGE_WORDS * 4) as u64,
            storage,
        )?;
        let objects = buffer("objects", objects::OBJECT_BUFFER_BYTES, storage)?;
        // The object grid's cells live after the chunk slots' boxes: one
        // binding fewer against Metal's budget.
        let chunk_boxes = buffer(
            "chunk_boxes",
            chunk_capacity as u64 * 4 + object_grid::OBJECT_GRID_BYTES,
            storage | wgpu::BufferUsages::COPY_SRC,
        )?;
        let sway = SwayBuffers::new(device, world, slots, max_binding)?;

        log::info!(
            "GPU world: bricks {} MB ({} entries + {} receiving), chunks {} MB ({} entries), tables {} KB",
            bricks.size() >> 20,
            slots.bricks,
            slots.receivers,
            chunks.size() >> 20,
            chunk_capacity,
            level_tables.size() >> 10
        );

        let layout = Self::create_layout(device);
        let all = Self::layout_entries();
        let base_entries: Vec<_> = all
            .iter()
            .filter(|e| !BASE_SKIPS.contains(&e.binding))
            .copied()
            .collect();
        let base_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world base"),
            entries: &base_entries,
        });
        let entries = |base: bool| -> Vec<wgpu::BindGroupEntry<'_>> {
            [
                (0, &bricks),
                (1, &chunks),
                (2, &level_tables),
                (3, &levels),
                (4, &materials),
                (5, &attr_index),
                (6, &objects),
                (7, &attr_pages),
                (8, &chunk_boxes),
                (14, &sway.field),
                (15, &sway.field_prev),
                (16, &sway.uniform),
            ]
            .iter()
            .filter(|(binding, _)| !(base && BASE_SKIPS.contains(binding)))
            .map(|&(binding, b)| wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            })
            .collect()
        };
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world"),
            layout: &layout,
            entries: &entries(false),
        });
        let base_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world base"),
            layout: &base_layout,
            entries: &entries(true),
        });
        Ok(Self {
            bricks,
            chunks,
            level_tables,
            levels,
            materials,
            attr_index,
            attr_pages,
            objects,
            chunk_boxes,
            sway,
            base_layout,
            base_bind_group,
            object_mirror: Default::default(),
            layout,
            bind_group,
            slots,
            memory: MemoryWatch::default(),
            chunk_capacity,
            traced_slots,
            upload,
            uniform: WorldUniform::zeroed(),
            budget_bytes: DEFAULT_UPLOAD_BUDGET,
            budget_ms: DEFAULT_UPLOAD_BUDGET_MS,
            light_reach: crate::lights::LIGHT_REACH_CHUNKS,
            last: UploadStats::default(),
        })
    }

    /// Directory keys of the light pages: the chunks of every level's
    /// traced box (the level table entries without a simulation margin;
    /// `lpage_table_entry`). The directory has one word per brick of each.
    pub fn table_capacity(&self) -> u32 {
        self.traced_slots
    }

    /// The bind group layout (group 0).
    pub fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
    }

    /// The bind group (group 0).
    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// The render origin for `world`: the level 0 traced box's min corner
    /// in metres (the window's without a simulation margin). Shaders see
    /// positions relative to it.
    pub fn render_origin(world: &World) -> DVec3 {
        // The traced box's corner: a simulation margin moves no
        // render-relative coordinate.
        world.levels.first().map_or(DVec3::ZERO, |l| {
            l.trace_origin().as_dvec3() * chunk_size_m(l.lod) as f64
        })
    }

    /// Draw liquids `clarity` times as clear (their absorption and
    /// scattering divided by it on the GPU's palette; `look.toml`
    /// `[water] clarity`): the palette goes again at the next upload when
    /// it changes.
    pub fn set_liquid_clarity(&mut self, clarity: f32) {
        self.upload.liquid_clarity = clarity;
    }

    /// What the last [`GpuWorld::upload_dirty`] did.
    pub fn last_upload(&self) -> UploadStats {
        self.last
    }

    /// The level table slot ranges (level, slots) the last upload wrote
    /// (the water columns diff them, [`GpuWorld::gpu_table`]).
    pub fn table_writes(&self) -> &[(usize, std::ops::Range<usize>)] {
        &self.upload.table_writes
    }

    /// Level `li`'s table as the GPU has it (masked, with distances), in
    /// slot order.
    pub fn gpu_table(&self, li: usize) -> &[u32] {
        self.upload.gpu_tables.get(li).map_or(&[], |t| t.as_slice())
    }

    /// Upload everything (initial sync or after a reload) and clear the
    /// world's dirty sets.
    pub fn upload_all(&mut self, queue: &wgpu::Queue, world: &mut World) {
        let mut sink = queue_sink!(self, queue);
        let bytes = self.upload.upload_all(&mut sink, world);
        log::info!("GPU world: full upload of {} MB", bytes >> 20);
    }

    /// Upload what changed since the last call (pool entries, level
    /// tables, the palette when [`World::palette_generation`] moved),
    /// within [`GpuWorld::budget_bytes`]; the rest is deferred. Clears the
    /// world's dirty sets (deferred work is remembered here).
    pub fn upload_dirty(&mut self, queue: &wgpu::Queue, world: &mut World) -> UploadStats {
        let mut sink = queue_sink!(self, queue);
        self.upload.time_budget = (self.budget_ms > 0.0)
            .then(|| std::time::Duration::from_secs_f32(self.budget_ms / 1000.0));
        let stats = self.upload.upload(&mut sink, world, self.budget_bytes);
        self.check_memory(world);
        self.last = stats;
        stats
    }

    /// Start recording the changes the uploads see, for
    /// [`GpuWorld::take_changes`] (the ray-query structures). Off by
    /// default, so a renderer without them pays nothing.
    pub fn track_changes(&mut self) {
        self.upload.changes.get_or_insert_with(Default::default);
    }

    /// Swap the changes recorded since the last call into `out` (cleared
    /// first); nothing unless [`GpuWorld::track_changes`] was called.
    pub fn take_changes(&mut self, out: &mut WorldChanges) {
        out.clear();
        if let Some(c) = &mut self.upload.changes {
            std::mem::swap(c, out);
        }
    }

    /// Whether the mirror holds translucent voxels (counted as the uploads
    /// happen, conservative for freed slots): the renderer binds the
    /// `TRACE_TRANSLUCENT` pipeline variants only then.
    pub fn has_translucent(&self) -> bool {
        self.upload.census.any()
    }

    /// Brick slots the census counts as holding a translucent voxel.
    pub fn translucent_bricks(&self) -> u32 {
        self.upload.census.brick_count()
    }

    /// Whether the uploaded palette has a material that lets sunlight
    /// through: the renderer builds the lighting pipelines with
    /// `TRANSMISSION` only then.
    pub fn has_transmission(&self) -> bool {
        self.upload.palette_transmits
    }

    /// Give opaque tree leaves (`foliage` and `tree`) that set no
    /// `transmission` of their own this one (`look.toml` `[foliage]
    /// tree_transmission`): the next upload sends the palette again when it
    /// changed.
    pub fn set_tree_transmission(&mut self, transmission: f32) {
        self.upload.tree_transmission = transmission;
    }

    /// Whether the mirror holds a voxel of a sway class: the renderer runs
    /// the sway passes only then (and while the sway is drawn).
    pub fn has_sway(&self) -> bool {
        self.upload.sway.has_content()
    }

    /// The window origins (chunks) of levels 0 and 1 as the tracers see
    /// them this frame: the sway field is indexed relative to them.
    pub fn sway_origins(&self) -> [[i32; 3]; 2] {
        [
            self.uniform.levels[0].origin_chunk,
            self.uniform.levels[1].origin_chunk,
        ]
    }

    /// Rest copies of foliage bricks the sway pass must pack from the
    /// bricks just uploaded (its `pack` step, recorded whenever this is
    /// not zero; `passes::sway`).
    pub fn sway_packs(&self) -> u32 {
        self.upload.sway.packs()
    }

    /// The sway pass recorded the packing of [`GpuWorld::sway_packs`].
    pub fn sway_packed(&mut self) {
        self.upload.sway.packed();
    }

    /// Set this frame's sway inputs (`u_sway`; written when they change).
    pub fn set_sway(&mut self, queue: &wgpu::Queue, params: &SwayParams) {
        self.sway.set_params(queue, params);
    }

    /// Group 0 without the sway's fields (14, 15): the layout of the sway
    /// field pass, which writes the field.
    pub fn base_layout(&self) -> &wgpu::BindGroupLayout {
        &self.base_layout
    }

    /// The bind group of [`GpuWorld::base_layout`].
    pub fn base_bind_group(&self) -> &wgpu::BindGroup {
        &self.base_bind_group
    }
}

/// One past the highest absolute chunk row of `level`'s window that holds
/// a chunk which is not `EMPTY` (`UNLOADED` counts: the tracer falls back
/// to a coarser level there), or `None` if every chunk is empty. Scans the
/// table from the top row down; called only when a table is uploaded.
fn solid_top_row(level: &Level) -> Option<i32> {
    let d = level.dims.as_ivec3();
    let (row, plane) = (d.x as usize, (d.x * d.y) as usize);
    (level.origin.y..level.origin.y + d.y).rev().find_map(|y| {
        let sy = y.rem_euclid(d.y) as usize;
        let solid = (0..d.z as usize).any(|z| {
            let start = sy * row + z * plane;
            level.table[start..start + row]
                .iter()
                .any(|r| *r != ChunkRef::EMPTY)
        });
        solid.then_some(y + 1)
    })
}

#[cfg(test)]
mod tests;
