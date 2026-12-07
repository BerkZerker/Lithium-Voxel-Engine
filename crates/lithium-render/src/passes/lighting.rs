//! Lighting pass (`lighting.wgsl`): one soft sun shadow ray per
//! pixel (entry `main`) and one diffuse bounce per block of `gi_interleave`
//! pixels (entry `bounce`), in one timed compute pass. `main` queues the
//! sun rays of sparse workgroups for `main_sun`, and with translucent
//! voxels in the world `main` and `bounce` defer the pixels that need the
//! crossing walk (`defer` module). While lighting runs at half resolution
//! with the sun at the internal one (`RenderSettings::full_res_direct`),
//! entry `main_full` traces the sun of every internal pixel. The dispatches
//! of a frame are recorded in the `record` module.

mod defer;
mod record;

pub use defer::{DEFER_CONSTANT, DEFER_HEADER_WORDS};
use defer::{DeferPipelines, DeferQueue, QueueUse};
pub use record::{FullDirect, SplitWrites};

use crate::blue_noise::{BlueNoise, NOISE_FORMAT};
use crate::gbuffer::{self, GBuffer};
use crate::passes::cache::RadianceCache;
use crate::passes::{
    TraceBackend, WORKGROUP, WorldLayouts, build_compute_backend, build_trace_variants_backend,
    texture_bind_group, trace_variants, water_variant,
};
use crate::shader::{ShaderError, ShaderLoader};
use crate::water::{WaterGpu, WaveMap};

/// Shader file of this pass.
pub const SHADER: &str = "lighting.wgsl";

/// Override constants: the 8x8 workgroup and `TRACE_BOXES` (in
/// `trace.wgsl`): each chunk's brick walk is clipped to the chunk's tight
/// brick box, exact, 2.5-3 % faster here. The Chebyshev jumps
/// (`TRACE_JUMPS`) stay off: they made this pass 3 % slower; its rays walk
/// short LOD-stepped segments. `TRACE_LIQUID_ENTRY` (in `trace.wgsl`): a
/// crossing ray notes the first liquid it enters from the air, where the
/// view rays through glass and off glossy floors draw still water's surface
/// (`water_view.wgsl`).
pub const LIGHTING_CONSTANTS: &[(&str, f64)] = &[
    ("WG_X", WORKGROUP as f64),
    ("WG_Y", WORKGROUP as f64),
    ("TRACE_BOXES", 1.0),
    ("TRACE_LIQUID_ENTRY", 1.0),
];

/// The override that fixes the bounce entries' ray count at one (`GI_RAYS`
/// in `lighting.wgsl`): the pipelines used with `gi_rays` 1, the default,
/// set it; with the count known the ray loop goes and the kernel needs
/// fewer registers.
pub const ONE_RAY_CONSTANT: (&str, f64) = ("GI_RAYS", 1.0);

/// The override that compiles sunlight through materials with a
/// `transmission` (backlit leaves; `TRANSMISSION` in `lighting.wgsl`) into
/// the entries that trace sun rays. Set only while the palette has such a
/// material ([`LightingPass::set_transmission`]): the pass-through loop
/// costs `main` 16 registers, so a palette without one renders the same
/// bytes at the same cost.
pub const TRANSMISSION_CONSTANT: (&str, f64) = ("TRANSMISSION", 1.0);

/// `base` plus [`TRANSMISSION_CONSTANT`] with `transmission`.
fn with_transmission(base: &[(&'static str, f64)], transmission: bool) -> Vec<(&'static str, f64)> {
    let mut c = base.to_vec();
    if transmission {
        c.push(TRANSMISSION_CONSTANT);
    }
    c
}

/// [`LIGHTING_CONSTANTS`] plus [`ONE_RAY_CONSTANT`].
const ONE_RAY_CONSTANTS: &[(&str, f64)] = &[
    ("WG_X", WORKGROUP as f64),
    ("WG_Y", WORKGROUP as f64),
    ("TRACE_BOXES", 1.0),
    ("TRACE_LIQUID_ENTRY", 1.0),
    ONE_RAY_CONSTANT,
];

/// The pipelines of [`LightingPass::build`]: the eight entries' per
/// tracing variant, then `specular` with the moving water's walk.
type Pipelines = (
    [[wgpu::ComputePipeline; crate::passes::VARIANTS]; 8],
    [wgpu::ComputePipeline; 2],
);

/// The lighting pass: G-buffer in, raw direct and indirect light out.
#[derive(Debug)]
pub struct LightingPass {
    /// Entry `main`, per tracing variant (objects, translucent;
    /// `passes::variant`).
    direct: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// Entry `main_sun` (the sun rays `main` queued), per tracing variant.
    main_sun: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// Entry `main_full` (the internal-resolution sun under half-resolution
    /// lighting, `RenderSettings::full_res_direct`), per tracing variant.
    main_full: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// Entry `bounce` with one ray per pixel ([`ONE_RAY_CONSTANT`]), per
    /// tracing variant.
    bounce: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// Entry `bounce` with `gi_rays` from the frame uniform, per tracing
    /// variant.
    bounce_multi: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// Entry `cache_update`, per tracing variant.
    cache_update: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// Entry `specular`, per tracing variant.
    specular: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// Entry `specular` with translucent voxels and the moving water's
    /// walk (`passes::WATER_CONSTANT`: a glossy floor's reflection meets
    /// the water in motion), per opaque index.
    specular_water: [wgpu::ComputePipeline; 2],
    /// Whether there is moving water this frame
    /// ([`LightingPass::set_moving_water`]).
    moving_water: bool,
    /// Entry `ao` (`passes::ao`), per tracing variant.
    ao: [wgpu::ComputePipeline; crate::passes::VARIANTS],
    /// `main` and `bounce` deferring translucent work, and the deferred
    /// entries; `None` when the driver could not build them.
    defer: Option<DeferPipelines>,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    /// The bind group of `main_sun` (dummy sun arguments).
    sun_group: wgpu::BindGroup,
    /// The bind group of the deferred entry (dummy arguments).
    deferred_group: wgpu::BindGroup,
    /// The bind group of `main_full` (the internal G-buffer) while
    /// lighting runs below the internal resolution.
    full_group: Option<wgpu::BindGroup>,
    queue: DeferQueue,
    noise: BlueNoise,
    /// How every entry traces the world.
    backend: TraceBackend,
    /// Split the deferred kernel in two (Metal).
    split_deferred: bool,
    /// Whether the pipelines trace sunlight through transmitting
    /// materials ([`TRANSMISSION_CONSTANT`]).
    transmission: bool,
}

/// Group 2 binding of the G-buffer albedo: its alpha carries the foam of
/// moving water (WGSL `g_albedo`).
const ALBEDO_BINDING: u32 = 10;
/// Group 2 binding of entry `ao`'s output (WGSL `out_ao`).
const AO_BINDING: u32 = 11;

impl LightingPass {
    /// Group 2 layout; WGSL twin: the bindings in `lighting.wgsl`
    /// and the radiance cache's in `cache.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lighting"),
            entries: &Self::layout_entries(),
        })
    }

    /// The entries of the group 2 layout (static, so the binding budget
    /// test can count them without a device).
    pub(crate) fn layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
        let c = wgpu::ShaderStages::COMPUTE;
        let mut entries = vec![
            gbuffer::load_entry(0, c, gbuffer::DEPTH_FORMAT),
            gbuffer::load_entry(1, c, gbuffer::NORMAL_MATERIAL_FORMAT),
            gbuffer::storage_write_entry(2, gbuffer::LIGHT_FORMAT),
            gbuffer::storage_write_entry(3, gbuffer::LIGHT_FORMAT),
            gbuffer::load_entry(4, c, NOISE_FORMAT),
            gbuffer::storage_write_entry(5, gbuffer::LIGHT_FORMAT),
            gbuffer::load_entry(ALBEDO_BINDING, c, gbuffer::ALBEDO_FORMAT),
            gbuffer::storage_write_entry(AO_BINDING, gbuffer::AO_FORMAT),
        ];
        entries.extend(RadianceCache::layout_entries());
        entries.extend(DeferQueue::layout_entries());
        // The view rays meet water as the primary ray does.
        entries.extend(crate::water::bind::layout_entries());
        entries
    }

    /// The bind group with the queues' entries for one use (`queue`,
    /// [`DeferQueue::entries`]).
    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
        noise: &BlueNoise,
        cache: &RadianceCache,
        queue: [wgpu::BindGroupEntry<'_>; 3],
        water: (&WaterGpu, &WaveMap),
    ) -> wgpu::BindGroup {
        let views = [
            &g.depth.view,
            &g.normal_material.view,
            &g.direct.view,
            &g.indirect.view,
            &noise.view,
            &g.specular.view,
        ];
        let mut extra = cache.bind_entries().to_vec();
        extra.extend(queue);
        extra.extend(crate::water::bind::bind_entries(water.0, water.1));
        extra.push(wgpu::BindGroupEntry {
            binding: ALBEDO_BINDING,
            resource: wgpu::BindingResource::TextureView(&g.albedo.view),
        });
        extra.push(wgpu::BindGroupEntry {
            binding: AO_BINDING,
            resource: wgpu::BindingResource::TextureView(&g.ao.view),
        });
        texture_bind_group(device, "lighting", layout, 0, &views, &extra)
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
        backend: TraceBackend,
        transmission: bool,
    ) -> Result<Pipelines, ShaderError> {
        let entry = |name: &str, constants: &[(&'static str, f64)]| {
            build_trace_variants_backend(device, loader, SHADER, name, layouts, constants, backend)
        };
        let sun = with_transmission(LIGHTING_CONSTANTS, transmission);
        let specular = entry("specular", LIGHTING_CONSTANTS)?;
        let water = |k: usize| {
            water_variant(
                "lighting.wgsl (specular: glossy floors then do not reflect moving water)",
                &trace_variants(LIGHTING_CONSTANTS)[2 | k],
                &specular[2 | k],
                |c| build_compute_backend(device, loader, SHADER, "specular", layouts, c, backend),
            )
        };
        let specular_water = [water(0)?, water(1)?];
        let entries = [
            entry("main", &sun)?,
            entry("main_sun", &sun)?,
            entry("main_full", &sun)?,
            entry(
                "bounce",
                &with_transmission(ONE_RAY_CONSTANTS, transmission),
            )?,
            entry("bounce", &sun)?,
            entry("cache_update", &sun)?,
            specular,
            entry("ao", LIGHTING_CONSTANTS)?,
        ];
        Ok((entries, specular_water))
    }

    /// Build the pipelines on `backend` (with `transmission`, see
    /// [`TRANSMISSION_CONSTANT`]), generate the blue-noise map and bind
    /// the G-buffer.
    #[allow(clippy::too_many_arguments)] // reason: the shared layouts plus the G-buffer and cache
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        g: &GBuffer,
        cache: &RadianceCache,
        water: (&WaterGpu, &WaveMap),
        backend: TraceBackend,
        split_deferred: bool,
        transmission: bool,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let layouts = [
            Some(world.of(backend)),
            Some(frame),
            Some(&layout),
            Some(sky),
        ];
        let (
            [
                direct,
                main_sun,
                main_full,
                bounce,
                bounce_multi,
                cache_update,
                specular,
                ao,
            ],
            specular_water,
        ) = Self::build(device, loader, &layouts, backend, transmission)?;
        let defer = DeferPipelines::build(
            device,
            loader,
            &layouts,
            backend,
            split_deferred,
            transmission,
        )?;
        let noise = BlueNoise::new(device, queue);
        let defer_queue = DeferQueue::new(device, g.size);
        let group = |usage| {
            Self::create_bind_group(
                device,
                &layout,
                g,
                &noise,
                cache,
                defer_queue.entries(usage),
                water,
            )
        };
        let bind_group = group(QueueUse::Write);
        let sun_group = group(QueueUse::Sun);
        let deferred_group = group(QueueUse::Deferred);
        Ok(Self {
            direct,
            main_sun,
            main_full,
            bounce,
            bounce_multi,
            cache_update,
            specular,
            specular_water,
            moving_water: false,
            ao,
            defer,
            layout,
            bind_group,
            sun_group,
            deferred_group,
            full_group: None,
            queue: defer_queue,
            noise,
            backend,
            split_deferred,
            transmission,
        })
    }

    /// Whether there is moving water this frame (`WaterGpu::active`): the
    /// reflection entries then run their variants with its walk.
    pub fn set_moving_water(&mut self, moving: bool) {
        self.moving_water = moving;
    }

    /// Whether the pipelines trace sunlight through transmitting
    /// materials.
    pub fn transmission(&self) -> bool {
        self.transmission
    }

    /// Rebuild the pipelines with or without sunlight through
    /// transmitting materials (the palette gained or lost one); on error
    /// the old pipelines and setting stay.
    pub fn set_transmission(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: WorldLayouts<'_>,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        transmission: bool,
    ) -> Result<(), ShaderError> {
        let old = self.transmission;
        self.transmission = transmission;
        let r = self.rebuild(device, loader, world, frame, sky);
        if r.is_err() {
            self.transmission = old;
        }
        r
    }

    /// How this pass traces the world.
    pub fn backend(&self) -> TraceBackend {
        self.backend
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
        let layouts = [
            Some(world.of(self.backend)),
            Some(frame),
            Some(&self.layout),
            Some(sky),
        ];
        let (pipelines, specular_water) =
            Self::build(device, loader, &layouts, self.backend, self.transmission)?;
        let defer = DeferPipelines::build(
            device,
            loader,
            &layouts,
            self.backend,
            self.split_deferred,
            self.transmission,
        )?;
        [
            self.direct,
            self.main_sun,
            self.main_full,
            self.bounce,
            self.bounce_multi,
            self.cache_update,
            self.specular,
            self.ao,
        ] = pipelines;
        self.specular_water = specular_water;
        self.defer = defer;
        Ok(())
    }

    /// Rebind after the G-buffer or the wave maps were recreated: `g` the
    /// one lighting runs on, `full` the internal one while that is
    /// another (`main_full`), `water` the primary pass's water and waves.
    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        g: &GBuffer,
        full: Option<&GBuffer>,
        cache: &RadianceCache,
        water: (&WaterGpu, &WaveMap),
    ) {
        self.queue = DeferQueue::new(device, g.size);
        let group = |usage| {
            Self::create_bind_group(
                device,
                &self.layout,
                g,
                &self.noise,
                cache,
                self.queue.entries(usage),
                water,
            )
        };
        self.bind_group = group(QueueUse::Write);
        self.sun_group = group(QueueUse::Sun);
        self.deferred_group = group(QueueUse::Deferred);
        self.full_group = full.map(|f| {
            Self::create_bind_group(
                device,
                &self.layout,
                f,
                &self.noise,
                cache,
                self.queue.entries(QueueUse::Write),
                water,
            )
        });
    }
}
