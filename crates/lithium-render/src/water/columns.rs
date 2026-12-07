//! The water columns (water.md "Waves"): per column of each level, its open
//! water's surface, the depth under it and how open the water is around it,
//! baked on the GPU (`water_columns.wgsl`) only for the chunk
//! columns the upload changed, so the wave maps ([`super::WaveMap`]) know
//! the depth everywhere out to the render distance without tracing for it.
//!
//! What is baked again: a chunk column whose level table entry the GPU
//! got a new chunk for (streaming, a window step; the upload's written
//! slot ranges diffed against the entries baked last), and one holding a
//! brick whose content changed (edits, the simulation; the renderer's
//! changed bricks). At most [`MAX_JOBS`] chunk columns a frame, nearest
//! the camera first; a changed brick waits while the upload still holds
//! bricks back, so its bake never reads the old ones.

use glam::IVec3;
use lithium_core::World;

use super::wave_map::WAVE_MAP_SIZE;
use crate::gpu_world::{GpuWorld, REF_EMPTY_FAR};
use crate::passes::build_compute_entry;
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the pass.
const SHADER: &str = "water_columns.wgsl";
/// Chunk columns baked a frame at most (each 4,096 columns).
pub const MAX_JOBS: usize = 64;
/// Frames a changed brick's bake waits for the upload at most.
const HOLD_FRAMES: u32 = 20;
/// The format: one `u32` a column (WGSL `columns_pack`).
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;

/// One chunk column to bake: level, absolute chunk x and z, unused (WGSL
/// `column_jobs`).
type Job = [i32; 4];

/// The columns, the pass and the queue of chunk columns to bake.
#[derive(Debug)]
pub struct WaterColumns {
    /// Every level's columns, a layer each (`WAVE_MAP_SIZE`², a column at
    /// its absolute coordinate mod the side).
    pub view: wgpu::TextureView,
    /// Per level and tile of 8 x 8 map texels, whether any of its columns
    /// has open water (the wave maps skip dry tiles; WGSL `wet_tiles`).
    pub wet_tiles: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    jobs_buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
    /// Each level's table entries as last baked.
    baked: Vec<Vec<u32>>,
    /// Chunk columns to bake (level, x, z), each once.
    queue: Vec<(u8, i32, i32)>,
    queued: std::collections::HashSet<(u8, i32, i32)>,
    /// Changed bricks' chunk columns waiting for the upload, and since
    /// how many frames.
    held: Vec<(u8, i32, i32)>,
    held_frames: u32,
    /// This frame's jobs.
    jobs: Vec<Job>,
    /// Levels baked (the texture's layers).
    levels: u32,
}

/// Whether table entry `e` is an `EMPTY` chunk (plain or with a distance).
fn empty(e: u32) -> bool {
    e == lithium_core::ChunkRef::EMPTY.0
        || (REF_EMPTY_FAR..lithium_core::ChunkRef::UNLOADED.0).contains(&e)
}

impl WaterColumns {
    fn pipeline(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::ComputePipeline, ShaderError> {
        build_compute_entry(
            device,
            loader,
            SHADER,
            "bake",
            &[Some(world), Some(frame), Some(layout)],
            &[],
        )
    }

    /// The texture for `levels` levels, the pass and an empty queue.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        levels: u32,
    ) -> Result<Self, ShaderError> {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water columns"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline = Self::pipeline(device, loader, world, frame, &layout)?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("water columns"),
            size: wgpu::Extent3d {
                width: WAVE_MAP_SIZE,
                height: WAVE_MAP_SIZE,
                depth_or_array_layers: levels,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let jobs_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water column jobs"),
            size: (MAX_JOBS * std::mem::size_of::<Job>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tiles = WAVE_MAP_SIZE / 8;
        let wet_tiles = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water column wet tiles"),
            size: u64::from(levels * tiles * tiles) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water columns"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: jobs_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wet_tiles.as_entire_binding(),
                },
            ],
        });
        Ok(Self {
            view,
            wet_tiles,
            layout,
            pipeline,
            jobs_buffer,
            group,
            baked: Vec::new(),
            queue: Vec::new(),
            queued: Default::default(),
            held: Vec::new(),
            held_frames: 0,
            jobs: Vec::with_capacity(MAX_JOBS),
            levels,
        })
    }

    /// Recompile; on error the old pipeline stays.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        self.pipeline = Self::pipeline(device, loader, world, frame, &self.layout)?;
        Ok(())
    }

    fn push(&mut self, key: (u8, i32, i32)) {
        if self.queued.insert(key) {
            self.queue.push(key);
        }
    }

    /// Queue the chunk columns of level `li`'s table `slots` whose entries
    /// differ from those baked.
    fn diff(
        &mut self,
        li: usize,
        level: &lithium_core::Level,
        table: &[u32],
        slots: std::ops::Range<usize>,
    ) {
        let d = level.dims.as_ivec3();
        for slot in slots {
            let (old, new) = (self.baked[li][slot], table[slot]);
            if old == new || (empty(old) && empty(new)) {
                continue;
            }
            self.baked[li][slot] = new;
            let s = slot as i32;
            let cell = IVec3::new(s % d.x, (s / d.x) % d.y, s / (d.x * d.y));
            let c = level.origin + (cell - level.origin).rem_euclid(d);
            if level.in_trace_box(c) {
                self.push((li as u8, c.x, c.z));
            }
        }
    }

    /// Queue the chunk columns this frame's upload changed: the table
    /// entries it wrote that differ from those baked (`EMPTY` to `EMPTY`
    /// with another distance is no change), and the chunk columns of
    /// `changed` bricks (level, brick coordinate; `complete` false: the
    /// list overflowed, every column again).
    pub fn note_changes(
        &mut self,
        gpu: &GpuWorld,
        world: &World,
        changed: &[(u8, IVec3)],
        complete: bool,
    ) {
        let levels = world.levels.len().min(self.levels as usize);
        self.baked.resize_with(levels, Vec::new);
        for (li, level) in world.levels.iter().take(levels).enumerate() {
            // A level not baked yet (or resized): all of its table.
            let table = gpu.gpu_table(li);
            if self.baked[li].len() != table.len() {
                self.baked[li] = vec![u32::MAX - 2; table.len()];
                self.diff(li, level, table, 0..table.len());
            }
        }
        for &(li, ref range) in gpu.table_writes() {
            if li < levels {
                self.diff(li, &world.levels[li], gpu.gpu_table(li), range.clone());
            }
        }
        if !complete {
            for (li, level) in world.levels.iter().take(levels).enumerate() {
                let (o, d) = (level.trace_origin(), level.trace_dims().as_ivec3());
                for z in 0..d.z {
                    for x in 0..d.x {
                        self.push((li as u8, o.x + x, o.z + z));
                    }
                }
            }
        }
        for &(li, b) in changed {
            if (li as usize) < levels {
                self.held.push((li, b.x >> 3, b.z >> 3));
            }
        }
        if self.held.is_empty() {
            return;
        }
        let up = gpu.last_upload();
        if up.pending_bricks == 0 && up.pending_chunks == 0 || self.held_frames >= HOLD_FRAMES {
            let mut held = std::mem::take(&mut self.held);
            for k in held.drain(..) {
                self.push(k);
            }
            self.held = held;
            self.held_frames = 0;
        } else {
            self.held_frames += 1;
        }
    }

    /// Pick this frame's jobs, nearest the camera (`camera_chunks`: its
    /// chunk at each level) first, and send them; returns how many.
    pub fn prepare(&mut self, queue: &wgpu::Queue, camera_chunks: &[IVec3]) -> u32 {
        self.jobs.clear();
        if self.queue.is_empty() {
            return 0;
        }
        let ring = |k: &(u8, i32, i32)| {
            let c = camera_chunks.get(k.0 as usize).copied().unwrap_or_default();
            ((k.1 - c.x).abs().max((k.2 - c.z).abs()), k.0)
        };
        if self.queue.len() > MAX_JOBS {
            self.queue
                .sort_unstable_by_key(|k| std::cmp::Reverse(ring(k)));
        }
        while self.jobs.len() < MAX_JOBS
            && let Some(k) = self.queue.pop()
        {
            self.queued.remove(&k);
            self.jobs.push([k.0 as i32, k.1, k.2, 0]);
        }
        queue.write_buffer(&self.jobs_buffer, 0, bytemuck::cast_slice(&self.jobs));
        self.jobs.len() as u32
    }

    /// Forget what was baked (a new world): every column is baked again
    /// as its table is uploaded.
    pub fn reset(&mut self) {
        self.baked.clear();
        self.queue.clear();
        self.queued.clear();
        self.held.clear();
    }

    /// Record this frame's jobs (after [`WaterColumns::prepare`]).
    pub fn record(&self, pass: &mut wgpu::ComputePass<'_>) {
        if self.jobs.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(2, &self.group, &[]);
        pass.dispatch_workgroups(8, 8, self.jobs.len() as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_entries_with_other_distances_are_no_change() {
        assert!(empty(lithium_core::ChunkRef::EMPTY.0));
        assert!(empty(REF_EMPTY_FAR | 3));
        assert!(!empty(lithium_core::ChunkRef::UNLOADED.0));
        assert!(!empty(17));
    }
}
