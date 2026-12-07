//! Emitters and the sky probe in the fog (`fog_emissive.wgsl`,
//! `[fog] emitters` and `[fog] sky_occlusion` in `look.toml`):
//! `fog_emissive` lights the froxels from the emissive light list (one
//! resampled light and one short shadow ray per froxel) and probes the
//! sky's visibility (one coarse ray) into its own volume, which `fog_light`
//! adds to (rgb) and scales its sky ambient by (alpha) before the temporal
//! blend. Off, the volume is a 1x1x1 dummy and nothing is dispatched. The
//! sky probe reads the sky grid ([`super::sky_grid`]) and traces only for
//! unknown cells.

use crate::gbuffer::{FOG_FORMAT, Volume, volume_entry};
use crate::passes::{TraceBackend, WorldLayouts, build_trace_variants_backend, storage_entry};
use crate::shader::{ShaderError, ShaderLoader};

use super::sky_grid::{BUCKETS, CELLS, SWEEP, SkyGrid, SkyGridParams};
use super::{FOG_SIZE, FogUniform};

/// Shader file of the entry.
const SHADER: &str = "fog_emissive.wgsl";
/// Override constants: the tight brick boxes, like `fog_light`.
const CONSTANTS: &[(&str, f64)] = &[("TRACE_BOXES", 1.0)];
/// Bindings of the light list (passes::emissive's buffers) and the output.
const LIGHTS_BINDING: u32 = 8;
const SUBSETS_BINDING: u32 = 9;
const PARAMS_BINDING: u32 = 10;
const OUT_BINDING: u32 = 11;
/// `fog_light`'s binding of the volume (WGSL `fog_emit`).
pub(super) const IN_BINDING: u32 = 12;
/// Bindings of the sky grid (WGSL `sky_grid`, `u_sky_grid`).
const GRID_BINDING: u32 = 13;
const GRID_PARAMS_BINDING: u32 = 14;
/// The sky grid's entries: update, invalidate.
const GRID_ENTRIES: [&str; 2] = ["fog_sky_update", "fog_sky_invalidate"];

/// The emissive light list's buffers `fog_emissive` reads: the lights,
/// this frame's presampled subsets and the parameters
/// (`passes::emissive::EmissivePass::light_buffers`).
pub type LightBuffers<'a> = [&'a wgpu::Buffer; 3];

/// See the module docs.
#[derive(Debug)]
pub(super) struct FogEmitters {
    pipelines: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// [`GRID_ENTRIES`]' pipelines per tracing variant.
    grid_pipelines: [[wgpu::ComputePipeline; crate::passes::VARIANTS]; 2],
    /// The sky grid (created with the volume).
    grid: Option<SkyGrid>,
    /// Whether the sky grid runs this frame (the probe is on).
    grid_on: bool,
    layout: wgpu::BindGroupLayout,
    /// The emitters' in-scatter (`FOG_SIZE` with `step` slices merged),
    /// or a 1x1x1 dummy while off.
    volume: Volume,
    /// Slices per texel of `volume` (0: off, the dummy).
    step: u32,
    /// Group 2 of `fog_emissive` while on.
    group: Option<wgpu::BindGroup>,
    /// Whether `group` binds the light list (else the stand-ins).
    lists: bool,
    /// Zeroed light list buffers for the sky probe without emitters.
    stand_ins: Option<[wgpu::Buffer; 3]>,
}

impl FogEmitters {
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fog_emissive"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: c,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<FogUniform>() as u64),
                    },
                    count: None,
                },
                storage_entry(LIGHTS_BINDING, true, 16),
                storage_entry(SUBSETS_BINDING, true, 8),
                wgpu::BindGroupLayoutEntry {
                    binding: PARAMS_BINDING,
                    visibility: c,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<
                            crate::passes::emissive::LightParams,
                        >() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: OUT_BINDING,
                    visibility: c,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: FOG_FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D3,
                    },
                    count: None,
                },
                storage_entry(GRID_BINDING, false, (CELLS as u64 + BUCKETS as u64) * 4),
                wgpu::BindGroupLayoutEntry {
                    binding: GRID_PARAMS_BINDING,
                    visibility: c,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<SkyGridParams>() as u64),
                    },
                    count: None,
                },
            ],
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        layout: &wgpu::BindGroupLayout,
        backend: TraceBackend,
    ) -> Result<[wgpu::ComputePipeline; crate::passes::VARIANTS], ShaderError> {
        Self::build_entry(
            device,
            loader,
            world,
            frame,
            layout,
            backend,
            "fog_emissive",
        )
    }

    fn build_entry(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        layout: &wgpu::BindGroupLayout,
        backend: TraceBackend,
        entry: &str,
    ) -> Result<[wgpu::ComputePipeline; crate::passes::VARIANTS], ShaderError> {
        build_trace_variants_backend(
            device,
            loader,
            SHADER,
            entry,
            &[Some(world.of(backend)), Some(frame), Some(layout)],
            CONSTANTS,
            backend,
        )
    }

    fn build_grid(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        layout: &wgpu::BindGroupLayout,
        backend: TraceBackend,
    ) -> Result<[[wgpu::ComputePipeline; crate::passes::VARIANTS]; 2], ShaderError> {
        let [a, b] = GRID_ENTRIES
            .map(|e| Self::build_entry(device, loader, world, frame, layout, backend, e));
        Ok([a?, b?])
    }

    fn dummy(device: &wgpu::Device) -> Volume {
        Volume::new(device, "fog.emit (off)", glam::UVec3::ONE, FOG_FORMAT)
    }

    pub(super) fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        backend: TraceBackend,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let pipelines = Self::build(device, loader, world, frame, &layout, backend)?;
        let grid_pipelines = Self::build_grid(device, loader, world, frame, &layout, backend)?;
        Ok(Self {
            pipelines,
            grid_pipelines,
            grid: None,
            grid_on: false,
            layout,
            volume: Self::dummy(device),
            step: 0,
            group: None,
            lists: false,
            stand_ins: None,
        })
    }

    pub(super) fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        backend: TraceBackend,
    ) -> Result<(), ShaderError> {
        self.pipelines = Self::build(device, loader, world, frame, &self.layout, backend)?;
        self.grid_pipelines =
            Self::build_grid(device, loader, world, frame, &self.layout, backend)?;
        Ok(())
    }

    /// The volume `fog_light` reads (binding [`IN_BINDING`]).
    pub(super) fn view(&self) -> &wgpu::TextureView {
        &self.volume.view
    }

    /// Slices per texel this frame (0: off).
    pub(super) fn step(&self) -> u32 {
        self.step
    }

    /// Turn on with `step` slices per texel (0: off) and the light list's
    /// `buffers` (`None`: no list yet; small zeroed stand-ins, no
    /// emitters). Returns whether the volume was replaced (the fog's
    /// groups must be rebuilt).
    pub(super) fn configure(
        &mut self,
        device: &wgpu::Device,
        uniform: &wgpu::Buffer,
        step: u32,
        buffers: Option<LightBuffers<'_>>,
    ) -> bool {
        let step = step.min(4);
        let lists = buffers.is_some();
        if step == self.step && (step == 0 || lists == self.lists) {
            return false;
        }
        let resized = step != self.step;
        self.step = step;
        self.lists = lists;
        if step == 0 {
            self.volume = Self::dummy(device);
            self.group = None;
            return true;
        }
        if resized {
            let size = glam::UVec3::new(FOG_SIZE.x, FOG_SIZE.y, FOG_SIZE.z.div_ceil(step));
            self.volume = Volume::new(device, "fog.emit", size, FOG_FORMAT);
        }
        let stand_ins = self.stand_ins.get_or_insert_with(|| {
            let buffer = |label, size, usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            // Zeroed: no lights, no held light (fog_emissive lights nothing).
            [
                buffer("fog.emit no lights", 16, wgpu::BufferUsages::STORAGE),
                buffer("fog.emit no subsets", 8, wgpu::BufferUsages::STORAGE),
                // Sized from the type: a fixed 64 failed validation once
                // LightParams grew.
                buffer(
                    "fog.emit no params",
                    size_of::<crate::passes::emissive::LightParams>() as u64,
                    wgpu::BufferUsages::UNIFORM,
                ),
            ]
        });
        let [lights, subsets, params] =
            buffers.unwrap_or([&stand_ins[0], &stand_ins[1], &stand_ins[2]]);
        let grid = self.grid.get_or_insert_with(|| SkyGrid::new(device));
        fn buffer(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            }
        }
        self.group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fog_emissive"),
            layout: &self.layout,
            entries: &[
                buffer(0, uniform),
                buffer(LIGHTS_BINDING, lights),
                buffer(SUBSETS_BINDING, subsets),
                buffer(PARAMS_BINDING, params),
                wgpu::BindGroupEntry {
                    binding: OUT_BINDING,
                    resource: wgpu::BindingResource::TextureView(&self.volume.view),
                },
                buffer(GRID_BINDING, &grid.cells),
                buffer(GRID_PARAMS_BINDING, &grid.params),
            ],
        }));
        resized
    }

    /// This frame's sky grid window round `camera` and changed bricks
    /// (see [`SkyGrid::prepare`]); nothing while off.
    pub(super) fn prepare_grid(
        &mut self,
        queue: &wgpu::Queue,
        camera: glam::DVec3,
        changed: &[(u8, glam::IVec3)],
        complete: bool,
        reset: bool,
        on: bool,
    ) {
        let was = self.grid_on;
        self.grid_on = false;
        if on
            && self.group.is_some()
            && let Some(grid) = &mut self.grid
        {
            // Changes made while it was off were not followed: forget
            // every cell when it comes back on.
            grid.prepare(queue, camera, changed, complete, reset || !was);
            self.grid_on = true;
        }
    }

    /// Dispatch the sky grid's forgetting and update, then `fog_emissive`,
    /// into `pass` (groups 0 and 1 already set; leaves its own group 2
    /// bound). Nothing while off.
    pub(super) fn record(&self, pass: &mut wgpu::ComputePass<'_>, variant: usize) {
        let Some(group) = &self.group else {
            return;
        };
        pass.set_bind_group(2, group, &[]);
        if self.grid_on
            && let Some(grid) = &self.grid
        {
            let [update, invalidate] = &self.grid_pipelines;
            let n = grid.invalidate_threads();
            if n > 0 {
                pass.set_pipeline(&invalidate[variant]);
                pass.dispatch_workgroups(n.div_ceil(64), 1, 1);
            }
            pass.set_pipeline(&update[variant]);
            pass.dispatch_workgroups((BUCKETS + SWEEP).div_ceil(64), 1, 1);
        }
        pass.set_pipeline(&self.pipelines[variant]);
        pass.dispatch_workgroups(
            FOG_SIZE.x.div_ceil(4),
            FOG_SIZE.y.div_ceil(4),
            FOG_SIZE.z.div_ceil(self.step.max(1)).div_ceil(4),
        );
    }
}

/// `fog_light`'s layout entry for the volume.
pub(super) fn in_layout_entry() -> wgpu::BindGroupLayoutEntry {
    volume_entry(IN_BINDING, wgpu::ShaderStages::COMPUTE)
}
