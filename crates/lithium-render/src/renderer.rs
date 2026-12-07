//! The renderer: owns the GPU world, G-buffer and passes, and renders one
//! frame per call (ARCHITECTURE §7). The frame itself is in `frame.rs`,
//! statistics and blocking readbacks in `access.rs`.

mod access;
mod frame;
mod held;
mod pages;
mod prepare;
mod sizes;
mod upscale;
mod view_models;

pub use access::{RendererStats, UploadStages};

use glam::UVec2;
use lithium_core::World;

use crate::RenderError;
use crate::accel::Accel;
use crate::camera::{Camera, CameraUniform};
use crate::context::GpuContext;
use crate::gbuffer::GBuffer;
use crate::gpu_world::GpuWorld;
use crate::passes::WorldLayouts;
use crate::passes::atrous::AtrousPass;
use crate::passes::beam::BeamPass;
use crate::passes::cache::RadianceCache;
use crate::passes::composite::CompositePass;
use crate::passes::emissive::EmissivePass;
use crate::passes::exposure::ExposurePass;
use crate::passes::fog::FogPass;
use crate::passes::history_mip::HistoryMipPass;
use crate::passes::lighting::LightingPass;
use crate::passes::primary::PrimaryPass;
use crate::passes::sky::SkyPass;
use crate::passes::specular::SpecularPass;
use crate::passes::taa::TaaPass;
use crate::passes::temporal::TemporalPass;
use crate::readback::{OFFSCREEN_FORMAT, OffscreenTarget};
use crate::settings::FrameUniform;
use crate::shader::ShaderLoader;
use crate::timing::GpuTimer;

/// Where the composite pass writes.
#[derive(Debug, Clone, Copy)]
pub enum RenderTarget<'a> {
    /// An external view (e.g. the swapchain texture) of `format`.
    View {
        /// The view to render into.
        view: &'a wgpu::TextureView,
        /// Its format (the composite pipeline is rebuilt if it changes).
        format: wgpu::TextureFormat,
    },
    /// The renderer's own offscreen texture (see [`Renderer::new_offscreen`]).
    Offscreen,
}

/// The renderer.
pub struct Renderer {
    ctx: GpuContext,
    loader: ShaderLoader,
    #[cfg(feature = "hot-reload")]
    watcher: Option<crate::hot_reload::ShaderWatcher>,
    gpu_world: GpuWorld,
    /// The ray-query acceleration structures, while any pipeline traces
    /// with ray queries.
    accel: Option<Accel>,
    frame_layout: wgpu::BindGroupLayout,
    camera_buf: wgpu::Buffer,
    frame_buf: wgpu::Buffer,
    frame_bind_group: wgpu::BindGroup,
    gbuffer: GBuffer,
    /// Half-resolution lighting: the lighting G-buffer and frame group
    /// while `lighting_scale` is below 1.
    light_res: crate::passes::light_res::LightRes,
    /// One indirect light per face of a dynamic object.
    face_light: crate::passes::face_light::FaceLightPass,
    /// One emitter light per face of a dynamic object, from all its
    /// pixels' samples.
    face_emitters: crate::passes::face_light::FaceLightPass,
    beam: BeamPass,
    sky: SkyPass,
    /// The volumetric cloud layer.
    clouds: crate::passes::clouds::CloudPass,
    /// Fire's smoke volume.
    smoke: crate::passes::smoke::SmokePass,
    primary: PrimaryPass,
    lighting: LightingPass,
    emissive: EmissivePass,
    lights: crate::lights::LightList,
    cache: RadianceCache,
    history_mip: HistoryMipPass,
    temporal: TemporalPass,
    atrous: AtrousPass,
    exposure: ExposurePass,
    fog: FogPass,
    specular: SpecularPass,
    taa: TaaPass,
    /// Every upscaler but the engine's TAA (`crate::upscale`).
    upscale: crate::upscale::Upscaling,
    /// Short-range ambient occlusion's resolve.
    ao: crate::passes::ao::AoPass,
    /// Bloom.
    bloom: crate::passes::bloom::BloomPass,
    /// This frame's flames.
    flames: crate::flames::Flames,
    spray: crate::passes::spray::SprayPass,
    /// The foliage sway's field and rewrite.
    sway_pass: crate::passes::sway::SwayPass,
    composite: CompositePass,
    /// The held view drawn over the composited frame (presentation only;
    /// nothing until the app hands it shapes and draws).
    view_model: crate::passes::view_model::ViewModelPass,
    timer: GpuTimer,
    output_size: UVec2,
    offscreen: Option<OffscreenTarget>,
    frame: u32,
    prev_camera: Option<Camera>,
    /// Last frame's TAA jitter in pixels (zero without TAA).
    prev_jitter: glam::Vec2,
    /// Discard the temporal history on the next frame (set by
    /// [`Renderer::reset_history`], new G-buffers, the first frame).
    history_reset_pending: bool,
    /// The last G-buffer resize ran out of GPU memory: frames are skipped
    /// and the resize retried until it fits.
    sizes_failed: bool,
    /// CPU (upload, encode) milliseconds of the last frame.
    cpu_ms: (f32, f32),
    /// The upload's stages in the last frame.
    cpu_stages: UploadStages,
    /// What the frame's light list rescan scanned.
    light_counts: crate::lights::ScanCounts,
    /// The wind's global term for the next frames ([`Renderer::set_wind`]).
    wind: crate::wind::WindUniform,
    /// Presentation time of the sky ([`Renderer::set_sky_time`]).
    sky_time: f64,
    /// The torch flicker's clock: `sky_time` times the flicker speed plus
    /// this offset, which keeps the clock continuous when the speed
    /// changes; and the speed it was set for (negative: none yet).
    flicker_offset: f64,
    flicker_speed: f64,
    /// This frame's light clusters (`lights::clusters`), reused.
    frame_clusters: crate::lights::FrameClusters,
    /// Pipeline builds after start-up ([`Renderer::pipeline_builds`]).
    pipeline_builds: u64,
    /// The last frames' submissions, newest last ([`Renderer::wait_for_frame`]).
    submissions: std::collections::VecDeque<wgpu::SubmissionIndex>,
    /// The primary pass writes its iterations ([`Renderer::keep_iterations`]).
    keep_iterations: bool,
    /// The held torch light and the flicker ([`Renderer::set_torches`]).
    torches: crate::lights::TorchLights,
    /// The foliage sway for the next frames ([`Renderer::set_sway`]).
    sway: lithium_core::sway::SwayParams,
    /// Seconds since the previous frame ([`Renderer::set_delta_time`]).
    delta_time: f32,
    /// Bricks the world changed since the last frame (the radiance
    /// cache's invalidations; reused every frame).
    changed_bricks: Vec<(u8, glam::IVec3)>,
    /// Whether the last frame's changed bricks were all listed (the world
    /// drops the list past `MAX_CHANGED_BRICKS`).
    changed_complete: bool,
    /// Bricks of emitter edits whose light list went live this frame, for
    /// the light pages; reused.
    emit_edits: Vec<(u8, glam::IVec3)>,
    /// How much of the sky the camera sees (the aerial perspective).
    camera_sky: crate::passes::fog::CameraSky,
    /// The last frame's reads of the world, for frames drawn without it
    /// (`held.rs`).
    held: Option<held::HeldWorld>,
    /// The palette at the last hand-off of the world (`Renderer::hold_world`).
    held_materials: lithium_core::MaterialRegistry,
    /// Moving water for the next frame ([`Renderer::water_input`]).
    water_in: WaterInput,
}

/// What the app hands the renderer of moving water each frame (presentation
/// only): the voxels the particles occupy and spray points.
#[derive(Debug, Default)]
pub struct WaterInput {
    /// The moving water's voxels the primary pass walks, kept between
    /// frames: uploaded when its `generation` moved.
    pub moving: lithium_core::water::MovingWater,
    /// The particle pass's points (water spray, remnants, leaves, dust),
    /// in level 0 voxels from `anchor`.
    pub spray: Vec<lithium_core::particle::ParticlePoint>,
    /// The level 0 voxel the frame's particle points (and the flames) are
    /// measured from (`lithium_core::particle::presentation_anchor` of the
    /// camera).
    pub anchor: glam::IVec3,
    /// Still-water waves and ripple rings.
    pub waves: WaterWaves,
    /// The water's presentation events of its latest tick (what throws the
    /// GPU drops and draws white rings), kept until the next tick's.
    pub spray_events: Vec<lithium_core::particle::SprayEvent>,
    /// The events' generation (the app passes it back to the
    /// simulation, which moves it on with each new tick).
    pub spray_seen: u64,
    /// The events are new this frame: bursts throw and rings start.
    pub spray_fresh: bool,
    /// Water seconds per world second (the drops fly on the water's
    /// clock).
    pub time_scale: f32,
    /// A simulation tick's length, seconds: the moving water's surface
    /// moves between its snapshots over it.
    pub tick_s: f64,
}

/// Still-water waves for a frame: the world's sea at the frame's time (the
/// one its bodies ride) and what the app derives for the view alone (the
/// crests' white, the ripple rings, the camera in a trough).
#[derive(Debug, Clone, Default)]
pub struct WaterWaves {
    /// Wind waves on still water.
    pub waves: bool,
    /// Ripple rings.
    pub rings: bool,
    /// The world's sea at the frame's hold
    /// (`lithium_core::sea::SeaSettings::params` at `Sea::hold_of` the
    /// frame's step): the waves drawn are the ones the simulation's
    /// bodies ride.
    pub sea: lithium_core::sea::SeaParams,
    /// Wind speed on the water, m/s: the white of the crests and their
    /// spray follow it.
    pub wind: f32,
    /// Presentation time, seconds (wrapped for the shader,
    /// [`crate::water::wave_clock`]).
    pub time: f64,
    /// Metres of water the world holds over the camera where it stands
    /// in the air of a wave's trough, under the still water's flat
    /// level (`lithium_core::sea::Sea::trough_over` of the sea at
    /// `time`), 0 elsewhere: such a camera is not under water.
    pub over_m: f32,
    /// Rings; at most [`crate::water::MAX_RIPPLES`] (the newest are
    /// kept).
    pub ripples: Vec<WaveRing>,
}

impl WaterWaves {
    /// `camera` moved over the water the world holds over it in a wave's
    /// trough ([`WaterWaves::over_m`]), `camera` itself anywhere else:
    /// where the renderer's CPU reads of the world round the camera
    /// start (how open the sky is, the cover towards the sun), which
    /// would take that water for a roof.
    pub fn air_over(&self, camera: glam::DVec3) -> glam::DVec3 {
        if self.over_m > 0.0 {
            let voxel = 1.0 / lithium_core::consts::VOXELS_PER_METER as f64;
            camera + glam::DVec3::Y * (f64::from(self.over_m) + voxel)
        } else {
            camera
        }
    }
}

/// One ripple ring on still water (presentation only).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WaveRing {
    /// Centre x, z: global level 0 voxels.
    pub centre: glam::DVec2,
    /// Start, presentation seconds.
    pub start: f64,
    /// Strength, 0..1.
    pub strength: f32,
}

impl Drop for Renderer {
    /// A pipeline cache save is finished (bounded), so the next launch
    /// keeps it. No worker of the renderer's calls into the driver, so none
    /// is left there when the process exits.
    fn drop(&mut self) {
        if let Some(c) = self.loader.disk_cache() {
            c.finish_saving(crate::pipeline_cache::FINISH_SAVE);
        }
    }
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field("output_size", &self.output_size)
            .field("frame", &self.frame)
            .finish_non_exhaustive()
    }
}

/// The group 1 layout of every pass: the camera and frame uniforms.
pub(crate) fn frame_layout_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
    [
        uniform_entry(0, size_of::<CameraUniform>()),
        uniform_entry(1, size_of::<FrameUniform>()),
    ]
}

fn uniform_entry(binding: u32, size: usize) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size as u64),
        },
        count: None,
    }
}

impl Renderer {
    /// A renderer for a window: composite targets `output_format` at
    /// `output_size`. Uploads the whole `world`.
    pub fn new(
        ctx: GpuContext,
        world: &mut World,
        loader: ShaderLoader,
        output_size: UVec2,
        output_format: wgpu::TextureFormat,
    ) -> Result<Self, RenderError> {
        let output_size = output_size.max(UVec2::ONE);
        GBuffer::check_size(&ctx.limits, output_size)?;
        let device = &ctx.device;
        let mut gpu_world = GpuWorld::new(device, &ctx.limits, world)?;
        gpu_world.set_memory_budget(crate::memory::MemoryBudget::of(&ctx.adapter), world);
        gpu_world.upload_all(&ctx.queue, world);
        let backends = ctx.trace_backends;
        let accel = backends.any_ray_query().then(|| {
            Accel::new(
                device,
                &ctx.queue,
                world,
                &mut gpu_world,
                GpuWorld::render_origin(world),
            )
        });

        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame"),
            entries: &frame_layout_entries(),
        });
        let uniform_buffer = |label, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let camera_buf = uniform_buffer("camera", size_of::<CameraUniform>());
        let frame_buf = uniform_buffer("frame", size_of::<FrameUniform>());
        let frame_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame"),
            layout: &frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: frame_buf.as_entire_binding(),
                },
            ],
        });

        let gbuffer = GBuffer::new(device, output_size, output_size);
        let wl = gpu_world.layout();
        let wls = WorldLayouts {
            compute: wl,
            rq: accel.as_ref().map(Accel::layout),
        };
        let beam = BeamPass::new(device, &loader, wl, &frame_layout, &gbuffer)?;
        // Room for the cloud levels this world's view needs at the default
        // cell size (more are added when the view grows,
        // `CloudPass::ensure_levels`).
        let cloud_levels = crate::passes::clouds::cloud_levels_for(
            crate::passes::clouds::view_reach_m(world),
            lithium_core::sky::CloudSettings::default().cell_m,
            crate::passes::clouds::MAX_CLOUD_LEVELS as u32,
        );
        let sky = SkyPass::new(device, &loader, &frame_layout, cloud_levels)?;
        let clouds =
            crate::passes::clouds::CloudPass::new(device, &loader, &sky, &frame_layout, &gbuffer)?;
        let smoke = crate::passes::smoke::SmokePass::new(
            device,
            &loader,
            &sky,
            &clouds,
            &frame_layout,
            &gbuffer,
        )?;
        let sl = sky.read_layout();
        let primary = PrimaryPass::new(device, &loader, wl, &frame_layout, sl, &gbuffer)?;
        let cache = RadianceCache::new(device, &ctx.queue, &loader, wl, &frame_layout)?;
        let lighting = LightingPass::new(
            device,
            &ctx.queue,
            &loader,
            wls,
            &frame_layout,
            sl,
            &gbuffer,
            &cache,
            (&primary.water, &primary.waves),
            backends.lighting,
            // Apple's compiler service crashed on the single deferred
            // kernel.
            ctx.adapter.get_info().backend == wgpu::Backend::Metal,
            gpu_world.has_transmission(),
        )?;
        let emissive = EmissivePass::new(device, &loader, wls, &frame_layout, backends.emissive)?;
        let history_mip = HistoryMipPass::new(device, &loader, wl, &frame_layout, &gbuffer)?;
        let temporal = TemporalPass::new(device, &loader, wl, &frame_layout, &gbuffer)?;
        let atrous = AtrousPass::new(device, &ctx.queue, &loader, wl, &frame_layout, &gbuffer)?;
        let exposure = ExposurePass::new(device, &loader, wl, &frame_layout, sl, &gbuffer)?;
        let fog = FogPass::new(
            device,
            &loader,
            wls,
            &frame_layout,
            sl,
            &gbuffer,
            backends.fog,
        )?;
        let specular = SpecularPass::new(device, &loader, wl, &frame_layout, &gbuffer)?;
        let taa = TaaPass::new(device, &loader, wl, &frame_layout, sl, &gbuffer, &exposure)?;
        let upscale =
            crate::upscale::Upscaling::new(device, &loader, [wl, &frame_layout, sl], &exposure)?;
        crate::upscale::record_availability(crate::upscale::quick_availability(&ctx));
        let ao = crate::passes::ao::AoPass::new(device, &loader, wl, &frame_layout, &gbuffer)?;
        let spray = crate::passes::spray::SprayPass::new(
            device,
            &loader,
            wl,
            &frame_layout,
            sl,
            &gbuffer,
            &primary.waves.columns,
        )?;
        let bloom = crate::passes::bloom::BloomPass::new(
            device,
            &loader,
            wl,
            &frame_layout,
            sl,
            &gbuffer,
            &exposure,
            &spray,
        )?;
        let sway_pass = crate::passes::sway::SwayPass::new(device, &loader, &gpu_world)?;
        let light_res =
            crate::passes::light_res::LightRes::new(device, &loader, wl, &frame_layout)?;
        let face_light = crate::passes::face_light::FaceLightPass::new(
            device,
            &loader,
            wl,
            &frame_layout,
            &gbuffer,
            crate::passes::face_light::FaceTerm::Indirect,
        )?;
        let face_emitters = crate::passes::face_light::FaceLightPass::new(
            device,
            &loader,
            wl,
            &frame_layout,
            &gbuffer,
            crate::passes::face_light::FaceTerm::Emitters,
        )?;
        let composite = CompositePass::new(
            device,
            &loader,
            wl,
            &frame_layout,
            sl,
            &gbuffer,
            &exposure,
            &spray,
            output_format,
        )?;
        let timer = GpuTimer::new(
            device,
            &ctx.queue,
            ctx.has_timestamps(),
            ctx.render_pass_timestamps_reliable(),
        );
        #[cfg(feature = "hot-reload")]
        let watcher = loader.dir().and_then(crate::hot_reload::ShaderWatcher::new);
        Ok(Self {
            loader,
            #[cfg(feature = "hot-reload")]
            watcher,
            gpu_world,
            accel,
            frame_layout,
            camera_buf,
            frame_buf,
            frame_bind_group,
            gbuffer,
            light_res,
            face_light,
            face_emitters,
            beam,
            sky,
            clouds,
            smoke,
            primary,
            lighting,
            emissive,
            lights: crate::lights::LightList::new(),
            cache,
            history_mip,
            temporal,
            atrous,
            exposure,
            fog,
            specular,
            taa,
            upscale,
            ao,
            bloom,
            flames: crate::flames::Flames::default(),
            spray,
            sway_pass,
            composite,
            view_model: Default::default(),
            timer,
            output_size,
            offscreen: None,
            frame: 0,
            prev_camera: None,
            prev_jitter: glam::Vec2::ZERO,
            history_reset_pending: true,
            sizes_failed: false,
            wind: crate::wind::WindUniform::OFF,
            sky_time: 0.0,
            flicker_offset: 0.0,
            flicker_speed: -1.0,
            frame_clusters: crate::lights::FrameClusters::default(),
            pipeline_builds: 0,
            submissions: Default::default(),
            keep_iterations: false,
            torches: crate::lights::TorchLights::default(),
            sway: lithium_core::sway::SwayParams::OFF,
            cpu_ms: (0.0, 0.0),
            cpu_stages: UploadStages::default(),
            light_counts: Default::default(),
            delta_time: DEFAULT_DELTA_TIME,
            changed_bricks: Vec::new(),
            changed_complete: true,
            emit_edits: Vec::new(),
            camera_sky: Default::default(),
            held: None,
            held_materials: Default::default(),
            water_in: WaterInput::default(),
            ctx,
        })
    }

    /// A renderer that draws into its own `size` texture (no window).
    pub fn new_offscreen(
        ctx: GpuContext,
        world: &mut World,
        loader: ShaderLoader,
        size: UVec2,
    ) -> Result<Self, RenderError> {
        let mut r = Self::new(ctx, world, loader, size, OFFSCREEN_FORMAT)?;
        r.offscreen = Some(OffscreenTarget::new(&r.ctx.device, r.output_size));
        Ok(r)
    }

    /// The GPU context (device, queue, adapter).
    pub fn ctx(&self) -> &GpuContext {
        &self.ctx
    }

    /// The GPU world mirror.
    pub fn gpu_world(&self) -> &GpuWorld {
        &self.gpu_world
    }

    /// The ray-query acceleration structures (`None` with the compute
    /// backend everywhere).
    pub fn accel(&self) -> Option<&Accel> {
        self.accel.as_ref()
    }

    /// The ray-query acceleration structures, mutable (e.g. to change the
    /// per-frame build budget).
    pub fn accel_mut(&mut self) -> Option<&mut Accel> {
        self.accel.as_mut()
    }

    /// The GPU world mirror, mutable (e.g. to change the upload budget or
    /// force a full upload).
    pub fn gpu_world_mut(&mut self) -> &mut GpuWorld {
        &mut self.gpu_world
    }

    /// Output size in pixels.
    pub fn output_size(&self) -> UVec2 {
        self.output_size
    }

    /// Change the output size (window resize). The G-buffer follows on the
    /// next frame. A size the device cannot hold is refused with a warning
    /// and the previous size kept.
    pub fn resize(&mut self, size: UVec2) {
        let size = size.max(UVec2::ONE);
        if size == self.output_size {
            return;
        }
        if let Err(e) = GBuffer::check_size(&self.ctx.limits, size) {
            log::warn!("resize ignored: {e}");
            return;
        }
        self.output_size = size;
        if self.offscreen.is_some() {
            self.offscreen = Some(OffscreenTarget::new(&self.ctx.device, size));
        }
    }

    /// Rebuild the lighting pipelines when the palette gained or lost a
    /// material that lets sunlight through (rare: a game registering one
    /// mid-session).
    fn sync_transmission(&mut self) {
        let want = self.gpu_world.has_transmission();
        if want == self.lighting.transmission() {
            return;
        }
        self.pipeline_builds += 1;
        let wls = WorldLayouts {
            compute: self.gpu_world.layout(),
            rq: self.accel.as_ref().map(Accel::layout),
        };
        if let Err(e) = self.lighting.set_transmission(
            &self.ctx.device,
            &self.loader,
            wls,
            &self.frame_layout,
            self.sky.read_layout(),
            want,
        ) {
            log::error!("lighting: transmission {want}: {e}");
        }
    }

    /// Rebuild every pipeline from the current shader sources. Pipelines
    /// that fail to compile keep their previous version; errors are logged.
    pub fn reload_shaders(&mut self) {
        self.pipeline_builds += 1;
        let device = &self.ctx.device;
        let wl = self.gpu_world.layout();
        let wls = WorldLayouts {
            compute: wl,
            rq: self.accel.as_ref().map(Accel::layout),
        };
        let fl = &self.frame_layout;
        let sky = self.sky.rebuild(device, &self.loader, fl);
        let sl = self.sky.read_layout();
        let clouds = self.clouds.rebuild(device, &self.loader, fl, sl);
        let smoke = self.smoke.rebuild(device, &self.loader, fl, sl);
        let results = [
            ("sky", sky),
            ("clouds", clouds),
            ("smoke", smoke),
            ("beam", self.beam.rebuild(device, &self.loader, wl, fl)),
            (
                "primary",
                self.primary.rebuild(device, &self.loader, wl, fl, sl),
            ),
            (
                "lighting",
                self.lighting.rebuild(device, &self.loader, wls, fl, sl),
            ),
            ("cache", self.cache.rebuild(device, &self.loader, wl, fl)),
            (
                "emissive",
                self.emissive.rebuild(device, &self.loader, wls, fl),
            ),
            (
                "history_mip",
                self.history_mip.rebuild(device, &self.loader, wl, fl),
            ),
            (
                "temporal",
                self.temporal.rebuild(device, &self.loader, wl, fl),
            ),
            ("atrous", self.atrous.rebuild(device, &self.loader, wl, fl)),
            (
                "exposure",
                self.exposure.rebuild(device, &self.loader, wl, fl, sl),
            ),
            ("fog", self.fog.rebuild(device, &self.loader, wls, fl, sl)),
            (
                "specular",
                self.specular.rebuild(device, &self.loader, wl, fl),
            ),
            ("taa", self.taa.rebuild(device, &self.loader, wl, fl, sl)),
            (
                "upscale",
                self.upscale.rebuild(device, &self.loader, [wl, fl, sl]),
            ),
            ("ao", self.ao.rebuild(device, &self.loader, wl, fl)),
            (
                "upsample",
                self.light_res.rebuild(device, &self.loader, wl, fl),
            ),
            (
                "face_light",
                self.face_light.rebuild(device, &self.loader, wl, fl),
            ),
            (
                "face_emitters",
                self.face_emitters.rebuild(device, &self.loader, wl, fl),
            ),
            (
                "bloom",
                self.bloom.rebuild(device, &self.loader, wl, fl, sl),
            ),
            (
                "spray",
                self.spray.rebuild(device, &self.loader, wl, fl, sl),
            ),
            (
                "sway",
                self.sway_pass
                    .rebuild(device, &self.loader, &self.gpu_world),
            ),
            (
                "composite",
                self.composite
                    .rebuild(device, &self.loader, wl, fl, sl, self.composite.format()),
            ),
        ];
        // Built again from the new sources on the next frame that draws.
        self.view_model.invalidate();
        for (name, r) in results {
            match r {
                Ok(()) => log::info!("shaders: rebuilt {name}"),
                Err(e) => log::error!("shaders: {name} kept its previous pipeline: {e}"),
            }
        }
    }

    /// Discard the temporal lighting history on the next frame, after a
    /// change reprojection cannot explain: the app calls it when a save is
    /// loaded (the world is replaced, the camera jumps). Brush edits do
    /// not need it: depth and normal rejection drop the history of the
    /// pixels an edit changes, like any disocclusion.
    pub fn reset_history(&mut self) {
        self.history_reset_pending = true;
    }

    /// The wind's global term for the following frames (the app builds it
    /// from the world's wind and the presentation time).
    /// [`crate::wind::WindUniform::OFF`], the default, renders exactly as
    /// without wind.
    pub fn set_wind(&mut self, wind: crate::wind::WindUniform) {
        self.wind = wind;
    }

    /// The torches for the following frames: the held light (presentation
    /// only: a transient emitter in the ReSTIR DI light list, never world
    /// voxels) and the flicker of `FLAG_FLICKER` lights. The default draws
    /// no held light and steady flames.
    pub fn set_torches(&mut self, torches: crate::lights::TorchLights) {
        self.torches = torches;
    }

    /// ReSTIR DI's light reach in level 0 chunks around the camera's chunk
    /// (default [`crate::lights::LIGHT_REACH_CHUNKS`]): emitters inside it
    /// light pixels directly, emitters outside reach them only through
    /// bounces. Wider reach increases DI pass cost wherever emitters are
    /// in range.
    pub fn set_light_reach(&mut self, reach: glam::UVec3) {
        self.lights.set_reach(reach);
        self.gpu_world.light_reach = reach;
    }

    /// How many times pipelines were built after start-up (shader reloads,
    /// a new output format): frames that built pipelines are stalls, which
    /// calibration must not measure.
    pub fn pipeline_builds(&self) -> u64 {
        self.pipeline_builds
    }

    /// The presentation time (seconds) at which the following frames draw
    /// the sky: the cloud layer's scroll with the world's prevailing wind.
    /// The app passes the world clock plus the frame's fraction of a step,
    /// as for the wind, so replays and peers draw the same clouds;
    /// offscreen runs keep it fixed so frames converge.
    pub fn set_sky_time(&mut self, seconds: f64) {
        self.sky_time = seconds;
    }

    /// The foliage sway for the following frames (the app builds it with
    /// `SwayParams::new` from the world's wind, the pack's `SwaySettings`
    /// and the presentation time, or passes
    /// [`lithium_core::sway::SwayParams::OFF`], the default, which renders
    /// exactly as without sway). The same value makes CPU picks match the
    /// frame (`TraceSkips::sway`).
    pub fn set_sway(&mut self, sway: lithium_core::sway::SwayParams) {
        self.sway = sway;
    }

    /// The foliage sway of the following frames ([`Renderer::set_sway`]).
    pub fn sway(&self) -> &lithium_core::sway::SwayParams {
        &self.sway
    }

    /// Moving water for the next frame, filled by the app from the water
    /// simulation (`lithium_sim::Simulation::water_present`); left empty,
    /// the frame is the one without moving water.
    pub fn water_input(&mut self) -> &mut WaterInput {
        &mut self.water_in
    }

    /// Bytes of moving water uploaded by the last frame: voxels (pages,
    /// grid, uniform) and spray points.
    pub fn water_upload_bytes(&self) -> (u64, u64) {
        (self.primary.water.uploaded, self.spray.upload_bytes())
    }

    /// Seconds since the previous frame, for time-based adaptation (auto
    /// exposure). The app sets the measured frame interval; offscreen
    /// runs keep [`DEFAULT_DELTA_TIME`] so their images are reproducible.
    pub fn set_delta_time(&mut self, seconds: f32) {
        self.delta_time = seconds;
    }

    /// Time the lighting pass's bounce rays and the radiance cache's sample
    /// rays on their own (`--split-timing`; see [`GpuTimer::set_split`]).
    pub fn set_split_timing(&mut self, on: bool) {
        self.timer.set_split(on);
    }
}

/// [`Renderer::set_delta_time`] until the app sets it: 60 fps, the
/// offscreen `--fly` step.
pub const DEFAULT_DELTA_TIME: f32 = 1.0 / 60.0;
