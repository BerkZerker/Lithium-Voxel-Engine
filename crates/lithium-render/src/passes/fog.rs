//! Froxel volumetric fog and god rays (`fog.wgsl`), timed pass
//! "fog": `fog_light` lights a 160x90x64 froxel volume (one sun shadow ray
//! per froxel, temporal reprojection) and `fog_integrate` integrates it
//! front to back; the composite and the exposure meter apply it through
//! `shade.wgsl`. The volumes live in the G-buffer
//! ([`GBuffer::fog_scatter`], [`GBuffer::fog_integrated`]). With
//! translucent voxels in the world `fog_light` defers the froxels whose
//! shadow ray crosses them (`defer` module). With `[fog] emitters`
//! `fog_emissive` lights the froxels from the emissive light list first
//! (`emitters` module).

mod defer;
mod emitters;
pub mod sky_grid;

use defer::{FogDeferPipelines, FogQueue};
use emitters::FogEmitters;
pub use emitters::LightBuffers;

use bytemuck::{Pod, Zeroable};
use glam::UVec3;

use crate::gbuffer::{self, FOG_FORMAT, GBuffer};
use crate::passes::{
    TraceBackend, WorldGroups, WorldLayouts, build_compute_entry, build_trace_variants_backend,
    texture_bind_group,
};
use crate::settings::RenderSettings;
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "fog.wgsl";
/// `fog_light`'s override constants: the tight brick boxes.
const LIGHT_CONSTANTS: &[(&str, f64)] = &[("TRACE_BOXES", 1.0)];
/// Froxels across, down and in depth. WGSL twins: `FOG_SIZE_X/Y/Z`.
pub const FOG_SIZE: UVec3 = UVec3::new(160, 90, 64);
/// Ray distance of the first slice boundary (m). WGSL twin: `FOG_NEAR`.
pub const FOG_NEAR: f32 = 0.25;
/// Ray distance of the last slice boundary (m): the fog's reach; the
/// aerial perspective covers the distance beyond. WGSL twin: `FOG_FAR`.
pub const FOG_FAR: f32 = 96.0;

/// The fog medium, a height fog. Each field is a [`RenderSettings`] knob
/// (and a command line flag).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FogSettings {
    /// Extinction per metre at and below `base_height` (0: no fog).
    pub density: f32,
    /// Absolute height (m) below which the fog is densest.
    pub base_height: f32,
    /// Height over which the density falls by e above the base (m).
    pub falloff: f32,
    /// Henyey-Greenstein g: forward scattering (> 0) makes the shafts
    /// glow when looking towards the sun.
    pub anisotropy: f32,
    /// Single-scattering albedo (linear).
    pub albedo: glam::Vec3,
    /// Weight of this frame's light in the temporal blend (1: no history).
    pub history: f32,
    /// Longest froxel shadow ray (m).
    pub shadow_distance: f32,
    /// Emitters light the fog (`[fog] emitters`; needs the emissive light
    /// list, so emissive DI on).
    pub emitters: bool,
    /// Froxel slices per emitter sample in depth (1 or 2; 2 halves the
    /// emitters' cost).
    pub emitter_step: u32,
    /// Farthest emitter that lights a froxel (m).
    pub emitter_range: f32,
    /// The sky lights a froxel only as far as one probe ray per froxel sees
    /// it (`[fog] sky_occlusion`): the air in a closed room or a cave is
    /// not lit by the whole sky.
    pub sky_occlusion: bool,
}

/// [`FogUniform::flags`]: `fog_emissive` lights froxels from emitters.
/// WGSL twin: `FOG_FLAG_EMITTERS` in `fog_medium.wgsl`.
pub const FOG_FLAG_EMITTERS: u32 = 1;
/// [`FogUniform::flags`]: `fog_emissive` probes the sky's visibility.
/// WGSL twin: `FOG_FLAG_SKY`.
pub const FOG_FLAG_SKY: u32 = 2;
/// [`FogUniform::flags`]: `fog_light` traces the sun's shafts
/// ([`RenderSettings::god_rays`]). WGSL twin: `FOG_FLAG_SHAFTS`.
pub const FOG_FLAG_SHAFTS: u32 = 4;

/// How far the froxels' sun rays reach while the camera is under cover
/// towards the sun (metres; [`camera_covered`]). A shadow ray that finds
/// nothing within [`FogSettings::shadow_distance`] lights its froxel, so
/// in a sealed underground chamber wider than that the air would otherwise
/// glow in the sun's direction. Longer rays everywhere cost 0.15 ms in the
/// default view; under cover they are only paid where they matter.
pub const COVERED_SHADOW_DISTANCE: f32 = 256.0;

/// Whether the camera is under cover towards the sun: one CPU ray from it
/// within [`COVERED_SHADOW_DISTANCE`] hits the world. Presentation only.
pub fn camera_covered(
    world: &lithium_core::World,
    position: glam::DVec3,
    sun_dir: glam::Vec3,
) -> bool {
    sun_dir.y > -0.05
        && world
            .raycast(
                lithium_core::raycast::Ray::from_world(position, sun_dir),
                COVERED_SHADOW_DISTANCE,
            )
            .is_some()
}

/// Upper-hemisphere directions [`CameraSky`] probes (cosine-weighted, a
/// golden-angle spiral).
const SKY_PROBES: usize = 16;
/// Probes cast a frame after the first (all of them then).
const SKY_PROBES_PER_FRAME: usize = 2;
/// How far a probe must reach unblocked to count as sky, metres.
const SKY_PROBE_DISTANCE: f32 = 128.0;
/// The share of probes open from which the air is fully sky-lit (a valley
/// or a forest still sees most of its sky; only enclosure dims it).
const SKY_OPEN_FULL: f32 = 0.3;
/// Metres the camera moves before every probe is cast again (two a frame
/// left a fast dig down seeing the sky for half a second).
const SKY_RECAST_M: f64 = 0.5;

/// How much of the sky the camera's surroundings see (0 to 1): the share
/// of `SKY_PROBES` upward rays from the camera that leave the world
/// within `SKY_PROBE_DISTANCE` over `SKY_OPEN_FULL` (capped at 1),
/// two re-cast a frame and eased, so a walk into a cave fades the
/// sky-lit air (aerial perspective) out over a few frames. A cut, or a
/// move of `SKY_RECAST_M` since they were last all cast, re-casts them
/// all, and a closing sky eases twice as fast as an opening one.
#[derive(Clone, Debug, Default)]
pub struct CameraSky {
    escaped: [bool; SKY_PROBES],
    next: usize,
    open: f32,
    primed: bool,
    /// Where every probe was last cast.
    cast_at: glam::DVec3,
}

impl CameraSky {
    /// The openness at `position` this frame (`cut`: the camera jumped).
    pub fn update(&mut self, world: &lithium_core::World, position: glam::DVec3, cut: bool) -> f32 {
        let moved = position.distance(self.cast_at) >= SKY_RECAST_M;
        let all = cut || !self.primed || moved;
        if all {
            self.cast_at = position;
        }
        let n = if all {
            SKY_PROBES
        } else {
            SKY_PROBES_PER_FRAME
        };
        for _ in 0..n {
            let i = self.next;
            self.next = (self.next + 1) % SKY_PROBES;
            let u = (i as f32 + 0.5) / SKY_PROBES as f32;
            let y = u.sqrt();
            let r = (1.0 - y * y).max(0.0).sqrt();
            let phi = i as f32 * 2.399_963;
            let dir = glam::Vec3::new(r * phi.cos(), y, r * phi.sin());
            self.escaped[i] = world
                .raycast(
                    lithium_core::raycast::Ray::from_world(position, dir),
                    SKY_PROBE_DISTANCE,
                )
                .is_none();
        }
        let seen = self.escaped.iter().filter(|&&e| e).count() as f32 / SKY_PROBES as f32;
        let target = (seen / SKY_OPEN_FULL).min(1.0);
        self.open = if cut || !self.primed {
            target
        } else {
            let rate = if target < self.open { 0.5 } else { 0.25 };
            self.open + (target - self.open) * rate
        };
        self.primed = true;
        self.open
    }
}

impl Default for FogSettings {
    fn default() -> Self {
        Self {
            density: 0.003,
            base_height: 4.0,
            falloff: 12.0,
            anisotropy: 0.6,
            albedo: glam::Vec3::splat(0.9),
            history: 0.1,
            shadow_distance: 64.0,
            emitters: false,
            emitter_step: 1,
            emitter_range: 16.0,
            sky_occlusion: false,
        }
    }
}

/// The fog pass's uniform. WGSL twin: `FogUniform` in `fog.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct FogUniform {
    /// Extinction per metre at the base.
    pub density: f32,
    /// Base height (absolute m).
    pub base_height: f32,
    /// Falloff height (m).
    pub falloff: f32,
    /// Henyey-Greenstein g.
    pub anisotropy: f32,
    /// Albedo (linear).
    pub albedo: [f32; 3],
    /// Absolute camera height (m).
    pub camera_height: f32,
    /// Weight of this frame in the temporal blend.
    pub history: f32,
    /// Depth jitter in slices.
    pub jitter: f32,
    /// Longest shadow ray (m).
    pub shadow_distance: f32,
    /// Padding, always 0: `fog.wgsl` turns it into a run-time 1.0.
    pub _pad: u32,
    /// `fog_emissive`'s volume: 0 off, else froxel slices per texel. Set by
    /// the renderer, which knows whether the light list exists.
    pub emit_step: u32,
    /// Farthest emitter that lights a froxel (m).
    pub emit_range: f32,
    /// [`FOG_FLAG_EMITTERS`] | [`FOG_FLAG_SKY`]: what `fog_emissive`
    /// computes (set by the renderer with `emit_step`), and
    /// [`FOG_FLAG_SHAFTS`].
    pub flags: u32,
    /// Padding.
    pub _pad1: u32,
}

const _: () = assert!(size_of::<FogUniform>() == 64);

impl FogUniform {
    /// The uniform of frame `frame` for `s` with the camera at absolute
    /// height `camera_height`.
    pub fn new(s: &RenderSettings, camera_height: f32, frame: u32) -> Self {
        let f = &s.fog_settings;
        // Golden-ratio sequence in [-0.5, 0.5).
        let jitter = (frame as f32 * 0.618_034).fract() - 0.5;
        Self {
            density: f.density.max(0.0),
            base_height: f.base_height,
            falloff: f.falloff.max(0.01),
            anisotropy: f.anisotropy.clamp(-0.95, 0.95),
            albedo: f.albedo.max(glam::Vec3::ZERO).to_array(),
            camera_height,
            history: f.history.clamp(0.01, 1.0),
            jitter,
            shadow_distance: f.shadow_distance.max(1.0),
            _pad: 0,
            emit_step: 0,
            emit_range: f.emitter_range.max(0.0),
            flags: 0,
            _pad1: 0,
        }
    }
}

/// The fog pass.
#[derive(Debug)]
pub struct FogPass {
    /// Entry `fog_light` per tracing variant (`passes::variant`).
    light: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    integrate: wgpu::ComputePipeline,
    /// `fog_light` deferring translucent work and `fog_light_deferred`;
    /// `None` when the driver could not build them.
    defer: Option<FogDeferPipelines>,
    queue: FogQueue,
    /// By frame parity: `fog_light_deferred`'s group (dummy arguments).
    deferred_groups: [wgpu::BindGroup; 2],
    /// Layouts of `fog_light` (bindings 0..=2) and `fog_integrate` (0, 3, 4).
    layouts: [wgpu::BindGroupLayout; 2],
    uniform: wgpu::Buffer,
    /// By frame parity (this frame writes `fog_scatter[p]`): the light and
    /// integrate groups.
    bind_groups: [[wgpu::BindGroup; 2]; 2],
    /// How `fog_light` traces its sun rays.
    backend: TraceBackend,
    /// `fog_emissive` and its volume.
    emitters: FogEmitters,
}

impl FogPass {
    /// Group 2 layout; WGSL twin: the bindings in `fog.wgsl`.
    fn create_layouts(device: &wgpu::Device) -> [wgpu::BindGroupLayout; 2] {
        let c = wgpu::ShaderStages::COMPUTE;
        let store3 = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: c,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: FOG_FORMAT,
                view_dimension: wgpu::TextureViewDimension::D3,
            },
            count: None,
        };
        let uniform = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: c,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size_of::<FogUniform>() as u64),
            },
            count: None,
        };
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        [
            layout(
                "fog_light",
                &[
                    uniform,
                    gbuffer::volume_entry(1, c),
                    store3(2),
                    FogQueue::layout_entries()[0],
                    FogQueue::layout_entries()[1],
                    emitters::in_layout_entry(),
                ],
            ),
            layout(
                "fog_integrate",
                &[uniform, gbuffer::volume_entry(3, c), store3(4)],
            ),
        ]
    }

    /// The light and integrate groups by parity, and the deferred light
    /// groups by parity.
    fn create_bind_groups(
        device: &wgpu::Device,
        layouts: &[wgpu::BindGroupLayout; 2],
        uniform: &wgpu::Buffer,
        queue: &FogQueue,
        g: &GBuffer,
        emit: &wgpu::TextureView,
    ) -> ([[wgpu::BindGroup; 2]; 2], [wgpu::BindGroup; 2]) {
        let u = || wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        };
        let light = |p: usize, deferred: bool| {
            let [qa, qb] = queue.entries(deferred);
            texture_bind_group(
                device,
                "fog_light",
                &layouts[0],
                1,
                &[&g.fog_scatter[1 - p].view, &g.fog_scatter[p].view],
                &[
                    u(),
                    qa,
                    qb,
                    wgpu::BindGroupEntry {
                        binding: emitters::IN_BINDING,
                        resource: wgpu::BindingResource::TextureView(emit),
                    },
                ],
            )
        };
        let groups = [0usize, 1].map(|p| {
            [
                light(p, false),
                texture_bind_group(
                    device,
                    "fog_integrate",
                    &layouts[1],
                    3,
                    &[&g.fog_scatter[p].view, &g.fog_integrated.view],
                    &[u()],
                ),
            ]
        });
        (groups, [0usize, 1].map(|p| light(p, true)))
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        layouts: &[wgpu::BindGroupLayout; 2],
        backend: TraceBackend,
    ) -> Result<
        (
            [wgpu::ComputePipeline; crate::passes::VARIANTS],
            wgpu::ComputePipeline,
            Option<FogDeferPipelines>,
        ),
        ShaderError,
    > {
        let light_layouts = [
            Some(world.of(backend)),
            Some(frame),
            Some(&layouts[0]),
            Some(sky),
        ];
        let light = build_trace_variants_backend(
            device,
            loader,
            SHADER,
            "fog_light",
            &light_layouts,
            LIGHT_CONSTANTS,
            backend,
        )?;
        // With ray queries the deferral measured slower at the lake
        // (0.320 -> 0.340 ms): the ray-query fog keeps its variants.
        let defer = match backend {
            TraceBackend::Compute => {
                FogDeferPipelines::build(device, loader, &light_layouts, LIGHT_CONSTANTS, backend)?
            }
            TraceBackend::RayQuery => None,
        };
        let integrate = build_compute_entry(
            device,
            loader,
            SHADER,
            "fog_integrate",
            &[
                Some(world.compute),
                Some(frame),
                Some(&layouts[1]),
                Some(sky),
            ],
            &[],
        )?;
        Ok((light, integrate, defer))
    }

    /// Build the pipelines (`fog_light` on `backend`) and bind the
    /// G-buffer's fog volumes.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        g: &GBuffer,
        backend: TraceBackend,
    ) -> Result<Self, ShaderError> {
        let layouts = Self::create_layouts(device);
        let (light, integrate, defer) =
            Self::build(device, loader, world, frame, sky, &layouts, backend)?;
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fog uniform"),
            size: size_of::<FogUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let queue = FogQueue::new(device);
        let emitters = FogEmitters::new(device, loader, world, frame, backend)?;
        let (bind_groups, deferred_groups) =
            Self::create_bind_groups(device, &layouts, &uniform, &queue, g, emitters.view());
        Ok(Self {
            light,
            integrate,
            defer,
            queue,
            deferred_groups,
            layouts,
            uniform,
            bind_groups,
            backend,
            emitters,
        })
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        (self.light, self.integrate, self.defer) = Self::build(
            device,
            loader,
            world,
            frame,
            sky,
            &self.layouts,
            self.backend,
        )?;
        self.emitters
            .rebuild(device, loader, world, frame, self.backend)?;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        (self.bind_groups, self.deferred_groups) = Self::create_bind_groups(
            device,
            &self.layouts,
            &self.uniform,
            &self.queue,
            g,
            self.emitters.view(),
        );
    }

    /// Emitters for the next frames: `step` slices per sample (0: off) from
    /// the light list's `buffers` (`None`: no list, off). Returns the step
    /// in effect, for [`FogUniform::emit_step`].
    pub fn set_emitters(
        &mut self,
        device: &wgpu::Device,
        g: &GBuffer,
        step: u32,
        buffers: Option<LightBuffers<'_>>,
    ) -> u32 {
        if self
            .emitters
            .configure(device, &self.uniform, step, buffers)
        {
            self.resize(device, g);
        }
        self.emitters.step()
    }

    /// This frame's sky grid: its window round `camera` (absolute metres)
    /// and the bricks that changed (`complete` false: too many to list;
    /// `reset`: the world was replaced), or none (`on` false: the probe is
    /// off, or the fog). Call every frame after [`FogPass::set_emitters`]
    /// while the fog runs, and with `on` false while it does not.
    pub fn prepare_sky_grid(
        &mut self,
        queue: &wgpu::Queue,
        camera: glam::DVec3,
        changed: &[(u8, glam::IVec3)],
        complete: bool,
        reset: bool,
        on: bool,
    ) {
        self.emitters
            .prepare_grid(queue, camera, changed, complete, reset, on);
    }

    /// Write this frame's uniform.
    pub fn write(&self, queue: &wgpu::Queue, u: &FogUniform) {
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(u));
    }

    /// Whether `fog_emissive` runs (after [`FogPass::set_emitters`]).
    pub fn emitters_active(&self) -> bool {
        self.emitters.step() > 0
    }

    /// Record `fog_emissive` in its own timed compute pass (timer slot
    /// "fog_emissive"), before [`FogPass::record`]; nothing while off.
    pub fn record_emitters(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: WorldGroups<'_>,
        frame: &wgpu::BindGroup,
        variant: usize,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        if !self.emitters_active() {
            return;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("fog_emissive"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world.of(self.backend), &[]);
        pass.set_bind_group(1, frame, &[]);
        self.emitters.record(&mut pass, variant);
    }

    /// Record both dispatches for frame parity `parity` in one timed
    /// compute pass; `variant` selects the tracing variant.
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: WorldGroups<'_>,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        parity: usize,
        variant: usize,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let defer = self.defer.as_ref().filter(|_| variant & 2 != 0);
        if defer.is_some() {
            self.queue.clear(encoder);
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("fog"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world.of(self.backend), &[]);
        pass.set_bind_group(1, frame, &[]);
        let [light, integrate] = &self.bind_groups[parity & 1];
        pass.set_bind_group(2, light, &[]);
        pass.set_bind_group(3, sky, &[]);
        pass.set_pipeline(match defer {
            Some(d) => &d.light[crate::passes::opaque_index(variant)],
            None => &self.light[variant],
        });
        pass.dispatch_workgroups(
            FOG_SIZE.x.div_ceil(4),
            FOG_SIZE.y.div_ceil(4),
            FOG_SIZE.z.div_ceil(4),
        );
        if let Some(d) = defer {
            pass.set_pipeline(&d.deferred[crate::passes::opaque_index(variant)]);
            pass.set_bind_group(2, &self.deferred_groups[parity & 1], &[]);
            pass.dispatch_workgroups_indirect(self.queue.args(), 0);
        }
        pass.set_pipeline(&self.integrate);
        if self.backend != TraceBackend::Compute {
            pass.set_bind_group(0, world.compute, &[]);
        }
        pass.set_bind_group(2, integrate, &[]);
        pass.dispatch_workgroups(FOG_SIZE.x.div_ceil(8), FOG_SIZE.y.div_ceil(8), 1);
    }
}
