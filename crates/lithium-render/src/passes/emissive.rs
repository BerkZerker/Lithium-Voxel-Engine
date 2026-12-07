//! ReSTIR DI for emissive voxels (`emissive.wgsl`), timed pass
//! "emissive" after the lighting pass: presampled light subsets, per-pixel
//! resampling with temporal reuse, one shadow ray per pixel. Its output
//! texture (`GBuffer::emissive`) is added to the direct light by the
//! temporal pass. Entry `cache_emissive` gives the radiance cache's queued
//! samples one light of the list each ([`EmissivePass::record_cache`]). The
//! light list comes from [`crate::lights::LightList`]; the GPU buffers and
//! reservoirs are made the first time lights exist, and the pass is skipped
//! (an empty timed pass, the same frame bytes) while there are none.

use bytemuck::{Pod, Zeroable};

use crate::gbuffer::{self, GBuffer};
use crate::lights::{
    FLICKER_SLOTS, FrameClusters, GpuCluster, GpuLight, LightList, MAX_CLUSTERS, MAX_LIGHTS,
    MAX_PAIRS, Step,
};
use crate::passes::cache::RadianceCache;
use crate::passes::{
    IMAGE_PASS_CONSTANTS, TraceBackend, WorldGroups, WorldLayouts, build_compute_entry,
    build_trace_variants_backend, dispatch_size, storage_entry, texture_bind_group,
};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "emissive.wgsl";
/// Light subsets drawn per frame, and lights per subset (RTXDI uses 128
/// of 1024; Lithium's lists are smaller).
pub const SUBSETS: u32 = 64;
/// Lights per subset.
pub const SUBSET_SIZE: u32 = 256;
/// Candidates per pixel per frame.
pub const CANDIDATES: u32 = 8;
// In the held light's reach every other candidate is the held light
// (`HELD_PICK` in emissive.wgsl): an even count keeps its share.
const _: () = assert!(CANDIDATES.is_multiple_of(2));
/// Workgroup size of `emissive_presample` (fixed in the WGSL).
const PRESAMPLE_GROUP: u32 = 64;

/// The pipelines of one build.
type Pipelines = (
    wgpu::ComputePipeline,
    [wgpu::ComputePipeline; crate::passes::VARIANTS],
    [wgpu::ComputePipeline; crate::passes::VARIANTS],
);

/// Light list parameters. WGSL twin: `LightParams` in
/// `emissive.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct LightParams {
    /// Lights in the list.
    pub count: u32,
    /// Subsets drawn per frame.
    pub subsets: u32,
    /// Lights per subset.
    pub subset_size: u32,
    /// Candidates per pixel.
    pub candidates: u32,
    /// Sum of emissive luminance times open faces.
    pub total_power: f32,
    /// Area of a level 0 voxel face in m^2.
    pub face_area: f32,
    /// The flicker's clock: presentation seconds times the flicker speed
    /// (wrapped at an hour).
    pub time_s: f32,
    /// The held light's material (0: no held light).
    pub held_material: u32,
    /// The held light's centre, render-relative metres.
    pub held_pos: [f32; 3],
    /// The held light's cube edge, metres.
    pub held_size: f32,
    /// Share of the presampled lights that are the held light: its power
    /// over the total (0 without one, so the list samples as before).
    pub held_share: f32,
    /// Amplitude of the flicker of `FLAG_FLICKER` lights.
    pub flicker: f32,
    /// Metres beyond which the held light lights nothing (its light is
    /// a few thousandths of the sun's there): no candidates or shadow
    /// rays for pixels it cannot reach.
    pub held_range: f32,
    /// How far past its voxels a `FLAG_FLAME` light comes from, level 0
    /// voxels ([`crate::lights::TorchLights::flame_glow`]).
    pub flame_glow: f32,
    /// Metres at which a list light's light on surfaces has faded to
    /// nothing (0: no limit; [`crate::RenderSettings::emitter_range`]).
    pub range: f32,
    /// The first index of the live list in the lights and draw buffers (the
    /// staged build fills the other half).
    pub light_base: u32,
    /// The live list's sum of draw weights: a light's probability is its
    /// draw weight over it.
    pub draw_total: f32,
    /// The flicker seed table's first entry in the lights buffer (after
    /// both lists; `lights::clusters`).
    pub flicker_base: u32,
    /// The table's slots minus one (0: no table yet).
    pub flicker_mask: u32,
    /// Clusters in [`LightParams::clusters`].
    pub cluster_count: u32,
    /// Pairs in [`LightParams::pairs`].
    pub pair_count: u32,
    /// Padding (16-byte alignment).
    pub _pad: u32,
    /// The torches near the camera and the clusters near the dynamic
    /// objects (`emissive.wgsl` `baked_emitters`).
    pub clusters: [GpuCluster; MAX_CLUSTERS],
    /// (cluster | object << 16), four a vector.
    pub pairs: [[u32; 4]; MAX_PAIRS / 4],
}

const _: () = assert!(size_of::<LightParams>() == 1376);

/// One pixel's DI reservoir. WGSL twin: `DiReservoir` in
/// `emissive.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct DiReservoir {
    /// Absolute level 0 voxel of the light sample.
    pub voxel: [i32; 3],
    /// Material, face and point on the face.
    pub packed: u32,
    /// Unbiased contribution weight W (0 once occluded).
    pub w: f32,
    /// M (low 16 bits) and age (high 16 bits).
    pub m_age: u32,
}

const _: () = assert!(size_of::<DiReservoir>() == 24);

/// Buffers made with the first lights.
#[derive(Debug)]
struct Gpu {
    /// Two lists of [`MAX_LIGHTS`] (the live one and the one being built).
    lights: wgpu::Buffer,
    /// Per light of `lights`: cumulative draw weight and its own.
    draw: wgpu::Buffer,
    subsets: wgpu::Buffer,
    params: wgpu::Buffer,
    /// Reservoirs and bind groups of one internal size.
    sized: Option<(glam::UVec2, [wgpu::BindGroup; 2])>,
}

/// The held light this frame, ready for [`LightParams`].
#[derive(Debug, Clone, Copy)]
struct Held {
    pos: [f32; 3],
    size: f32,
    material: u32,
    /// Luminance times open faces in face units (as the list counts it).
    power: f32,
    /// Reach, metres.
    range: f32,
}

/// The ReSTIR DI pass.
#[derive(Debug)]
pub struct EmissivePass {
    presample: wgpu::ComputePipeline,
    /// Entry `emissive_di` per tracing variant (`passes::variant`).
    di: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// Entry `cache_emissive` per tracing variant.
    cache: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    layout: wgpu::BindGroupLayout,
    gpu: Option<Gpu>,
    count: u32,
    total_power: f32,
    /// The live list's half of the buffers and its sum of draw weights.
    slot: u32,
    draw_total: f32,
    /// [`LightParams::range`] ([`EmissivePass::set_range`]).
    range: f32,
    /// [`LightParams::flicker`] ([`EmissivePass::set_flicker`]).
    flicker: f32,
    /// The flicker seed table is in the lights buffer
    /// ([`EmissivePass::upload_flicker_table`]).
    flicker_table: bool,
    /// The held torch light, set each frame by [`EmissivePass::prepare`].
    held: Option<Held>,
    /// How `emissive_di` traces its shadow rays.
    backend: TraceBackend,
}

impl EmissivePass {
    /// Group 2 layout; WGSL twin: the bindings in `emissive.wgsl`
    /// and the radiance cache's (`cache.wgsl`, 48, 49 and 53).
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("emissive"),
            entries: &Self::layout_entries(),
        })
    }

    /// The entries of the group 2 layout (static, so the binding budget
    /// test can count them without a device).
    pub(crate) fn layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::{load_entry as load, storage_write_entry as store};
        let r = size_of::<DiReservoir>() as u64;
        let mut entries = vec![
            load(0, c, gbuffer::DEPTH_FORMAT),
            load(1, c, gbuffer::NORMAL_MATERIAL_FORMAT),
            load(2, c, gbuffer::MOTION_FORMAT),
            load(3, c, gbuffer::GEOMETRY_FORMAT),
            store(4, gbuffer::LIGHT_FORMAT),
            storage_entry(5, true, size_of::<GpuLight>() as u64),
            storage_entry(6, true, 8),
            storage_entry(7, false, 8),
            wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: c,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<LightParams>() as u64),
                },
                count: None,
            },
            storage_entry(9, true, r),
            storage_entry(10, false, r),
        ];
        entries.extend(RadianceCache::layout_entries());
        entries
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        rest: [&wgpu::BindGroupLayout; 2],
        backend: TraceBackend,
    ) -> Result<Pipelines, ShaderError> {
        let [frame, layout] = rest;
        let presample = build_compute_entry(
            device,
            loader,
            SHADER,
            "emissive_presample",
            &[Some(world.compute), Some(frame), Some(layout)],
            IMAGE_PASS_CONSTANTS,
        )?;
        let layouts = [Some(world.of(backend)), Some(frame), Some(layout)];
        let di = build_trace_variants_backend(
            device,
            loader,
            SHADER,
            "emissive_di",
            &layouts,
            &[
                ("WG_X", super::WORKGROUP as f64),
                ("WG_Y", super::WORKGROUP as f64),
                ("TRACE_BOXES", 1.0),
            ],
            backend,
        )?;
        let cache = build_trace_variants_backend(
            device,
            loader,
            SHADER,
            "cache_emissive",
            &layouts,
            &[("TRACE_BOXES", 1.0)],
            backend,
        )?;
        Ok((presample, di, cache))
    }

    /// Build the pipelines (`emissive_di` on `backend`; buffers come with
    /// the first lights).
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        backend: TraceBackend,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let (presample, di, cache) = Self::build(device, loader, world, [frame, &layout], backend)?;
        Ok(Self {
            presample,
            di,
            cache,
            layout,
            gpu: None,
            count: 0,
            total_power: 0.0,
            slot: 0,
            draw_total: 0.0,
            range: 0.0,
            flicker: 0.0,
            flicker_table: false,
            held: None,
            backend,
        })
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        (self.presample, self.di, self.cache) =
            Self::build(device, loader, world, [frame, &self.layout], self.backend)?;
        Ok(())
    }

    /// Drop the reservoirs after the G-buffer was recreated.
    pub fn resize(&mut self) {
        if let Some(g) = &mut self.gpu {
            g.sized = None;
        }
    }

    /// The light list's buffers for the fog's emitters: the lights, this
    /// frame's presampled subsets and the parameters; `None` before the
    /// first lights.
    pub fn light_buffers(&self) -> Option<crate::passes::fog::LightBuffers<'_>> {
        self.gpu
            .as_ref()
            .map(|g| [&g.lights, &g.subsets, &g.params])
    }

    /// Whether DI runs this frame: the list holds lights or the held
    /// light is on (after [`EmissivePass::prepare`]).
    pub fn active(&self) -> bool {
        self.count > 0 || self.held.is_some()
    }

    fn ensure_gpu(&mut self, device: &wgpu::Device) -> &Gpu {
        self.gpu.get_or_insert_with(|| {
            let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage: usage | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            };
            let s = wgpu::BufferUsages::STORAGE;
            Gpu {
                // Two lists, then the flicker seed table.
                lights: buffer(
                    "emissive.lights",
                    ((2 * MAX_LIGHTS + FLICKER_SLOTS) * size_of::<GpuLight>()) as u64,
                    s,
                ),
                draw: buffer("emissive.draw", (2 * MAX_LIGHTS * 8) as u64, s),
                // Index and draw probability per entry.
                subsets: buffer("emissive.subsets", (SUBSETS * SUBSET_SIZE * 8) as u64, s),
                params: buffer(
                    "emissive.params",
                    size_of::<LightParams>() as u64,
                    wgpu::BufferUsages::UNIFORM,
                ),
                sized: None,
            }
        })
    }

    /// Upload what this frame's [`LightList::step`] made, into the half
    /// of the buffers the build fills, and take the new list live when it
    /// swapped.
    pub fn apply(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        list: &LightList,
        step: &Step,
    ) {
        if !step.made.is_empty() {
            let (lights, draw) = list.made(step.made.clone());
            let at = step.slot as usize * MAX_LIGHTS + step.made.start;
            let gpu = self.ensure_gpu(device);
            let l = size_of::<GpuLight>();
            queue.write_buffer(&gpu.lights, (at * l) as u64, bytemuck::cast_slice(lights));
            queue.write_buffer(&gpu.draw, (at * 8) as u64, bytemuck::cast_slice(draw));
        }
        if step.swapped {
            self.count = list.lights().len() as u32;
            self.total_power = list.total_power();
            self.slot = list.slot();
            self.draw_total = list.draw_total();
        }
    }

    /// Upload the flicker seed table (`LightList::take_flicker_table`)
    /// after both lists. Nothing before the first lights (a table holds
    /// cells only of lights).
    pub fn upload_flicker_table(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        table: &[GpuLight],
    ) {
        if self.gpu.is_none() && table.iter().all(|e| e.voxel[0] == i32::MIN) {
            return;
        }
        let gpu = self.ensure_gpu(device);
        let at = 2 * MAX_LIGHTS * size_of::<GpuLight>();
        queue.write_buffer(&gpu.lights, at as u64, bytemuck::cast_slice(table));
        self.flicker_table = true;
    }

    /// Metres at which the list lights' light on surfaces has faded to
    /// nothing (0: no limit); read by the next [`EmissivePass::prepare`].
    pub fn set_range(&mut self, range_m: f32) {
        self.range = range_m.max(0.0);
    }

    /// The flicker's amplitude (0: steady); read by the next
    /// [`EmissivePass::prepare`].
    pub fn set_flicker(&mut self, amplitude: f32) {
        self.flicker = amplitude.clamp(0.0, 1.0);
    }

    /// This frame's parameters: the list's counts, the held light
    /// (`torches.held`, render-relative to `origin`; its emission is
    /// `materials`' for its material), the flicker at flicker clock
    /// `clock` and this frame's `clusters`. Call every frame DI may run.
    #[allow(clippy::too_many_arguments)] // reason: the frame's light inputs, each from its own owner
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        torches: &crate::lights::TorchLights,
        origin: glam::DVec3,
        clock: f32,
        clusters: &FrameClusters,
        materials: &lithium_core::MaterialRegistry,
    ) {
        let face_area = 1.0 / (lithium_core::consts::VOXELS_PER_METER as f32).powi(2);
        self.held = torches.held.and_then(|h| {
            let e = materials.get(h.material).emission;
            let lum = (0.2126 * e[0] + 0.7152 * e[1] + 0.0722 * e[2]).max(0.0);
            let size = h.size_m.max(0.01);
            (lum > 0.0).then(|| Held {
                pos: (h.position - origin).as_vec3().to_array(),
                size,
                material: h.material as u32,
                power: lum * 6.0 * size * size / face_area,
                range: h.range_m.max(0.1),
            })
        });
        if !self.active() {
            return;
        }
        let (held, total_power) = match self.held {
            Some(h) => (h, self.total_power + h.power),
            None => (
                Held {
                    pos: [0.0; 3],
                    size: 0.0,
                    material: 0,
                    power: 0.0,
                    range: 0.0,
                },
                self.total_power,
            ),
        };
        let params = LightParams {
            count: self.count,
            subsets: SUBSETS,
            subset_size: SUBSET_SIZE,
            candidates: CANDIDATES,
            total_power,
            face_area,
            time_s: clock,
            held_material: held.material,
            held_pos: held.pos,
            held_size: held.size,
            held_share: if held.power > 0.0 {
                held.power / total_power
            } else {
                0.0
            },
            flicker: self.flicker,
            held_range: held.range,
            flame_glow: torches.flame_glow.clamp(0.0, 8.0),
            range: self.range,
            light_base: self.slot * MAX_LIGHTS as u32,
            draw_total: self.draw_total,
            flicker_base: 2 * MAX_LIGHTS as u32,
            flicker_mask: if self.flicker_table {
                FLICKER_SLOTS as u32 - 1
            } else {
                0
            },
            cluster_count: clusters.clusters.len().min(MAX_CLUSTERS) as u32,
            pair_count: clusters.pairs.len().min(MAX_PAIRS) as u32,
            _pad: 0,
            clusters: [GpuCluster::default(); MAX_CLUSTERS],
            pairs: [[0; 4]; MAX_PAIRS / 4],
        };
        let mut params = params;
        for (d, c) in params.clusters.iter_mut().zip(&clusters.clusters) {
            *d = *c;
        }
        for (i, &p) in clusters.pairs.iter().take(MAX_PAIRS).enumerate() {
            params.pairs[i / 4][i % 4] = p;
        }
        let gpu = self.ensure_gpu(device);
        queue.write_buffer(&gpu.params, 0, bytemuck::bytes_of(&params));
    }

    fn bind_groups(&mut self, device: &wgpu::Device, g: &GBuffer, cache: &RadianceCache) {
        let layout = &self.layout;
        let Some(gpu) = &mut self.gpu else {
            return;
        };
        if gpu.sized.as_ref().is_some_and(|(s, _)| *s == g.size) {
            return;
        }
        let bytes = (g.size.x as u64 * g.size.y as u64 * size_of::<DiReservoir>() as u64).max(64);
        let reservoirs = [0, 1].map(|i| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("emissive.reservoirs[{i}]")),
                size: bytes,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        });
        fn buffer(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            }
        }
        let groups = [0usize, 1].map(|p| {
            let views = [
                &g.depth.view,
                &g.normal_material.view,
                &g.motion.view,
                &g.geometry[1 - p].view,
                &g.emissive.view,
            ];
            let mut buffers = vec![
                buffer(5, &gpu.lights),
                buffer(6, &gpu.draw),
                buffer(7, &gpu.subsets),
                buffer(8, &gpu.params),
                buffer(9, &reservoirs[1 - p]),
                buffer(10, &reservoirs[p]),
            ];
            buffers.extend(cache.bind_entries());
            texture_bind_group(device, "emissive", layout, 0, &views, &buffers)
        });
        log::info!(
            "ReSTIR DI: {} MiB of reservoirs at {}",
            (2 * bytes) >> 20,
            g.size
        );
        gpu.sized = Some((g.size, groups));
    }

    /// Record the presample and DI dispatches for frame parity `parity`
    /// (call only while [`EmissivePass::active`]);
    /// `variant` selects the tracing variant.
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes
    pub fn record(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        world: WorldGroups<'_>,
        frame: &wgpu::BindGroup,
        g: &GBuffer,
        cache: &RadianceCache,
        parity: usize,
        variant: usize,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        self.bind_groups(device, g, cache);
        let Some((_, groups)) = self.gpu.as_ref().and_then(|gpu| gpu.sized.as_ref()) else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("emissive"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world.compute, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, &groups[parity & 1], &[]);
        pass.set_pipeline(&self.presample);
        pass.dispatch_workgroups((SUBSETS * SUBSET_SIZE).div_ceil(PRESAMPLE_GROUP), 1, 1);
        if self.backend != TraceBackend::Compute {
            pass.set_bind_group(0, world.of(self.backend), &[]);
        }
        pass.set_pipeline(&self.di[variant]);
        let (x, y) = dispatch_size(g.size);
        pass.dispatch_workgroups(x, y, 1);
    }

    /// Dispatch `cache_emissive` into `pass` (groups 0 and 1 already set,
    /// group 0 to `world.compute`, which it is again afterwards) after the
    /// cache's `cache_update`, with the cache's indirect arguments `args`:
    /// the queued samples' light from the list. Call after
    /// [`EmissivePass::record`] in a frame with lights in the list.
    pub fn record_cache(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        world: WorldGroups<'_>,
        parity: usize,
        variant: usize,
        args: &wgpu::Buffer,
    ) {
        let Some((_, groups)) = self.gpu.as_ref().and_then(|gpu| gpu.sized.as_ref()) else {
            return;
        };
        if self.count == 0 {
            return;
        }
        if self.backend != TraceBackend::Compute {
            pass.set_bind_group(0, world.of(self.backend), &[]);
        }
        pass.set_pipeline(&self.cache[variant]);
        pass.set_bind_group(2, &groups[parity & 1], &[]);
        pass.dispatch_workgroups_indirect(args, 0);
        if self.backend != TraceBackend::Compute {
            pass.set_bind_group(0, world.compute, &[]);
        }
    }
}
