//! The wgpu instance, adapter, device and queue (ARCHITECTURE §7).

use std::sync::Arc;

use crate::RenderError;
use crate::passes::TraceBackend;

/// Everything needed to talk to the GPU. Created once; shared by the
/// renderer, the app (surface, egui) and tests. A clone names the same
/// device (a renderer made again for a world of another size takes one).
#[derive(Clone)]
pub struct GpuContext {
    /// The wgpu instance (creates surfaces).
    pub instance: wgpu::Instance,
    /// The chosen adapter.
    pub adapter: wgpu::Adapter,
    /// The logical device.
    pub device: wgpu::Device,
    /// The device queue.
    pub queue: wgpu::Queue,
    /// Optional features actually enabled (e.g. `TIMESTAMP_QUERY`).
    pub features: wgpu::Features,
    /// Limits actually granted (the adapter's maxima).
    pub limits: wgpu::Limits,
    /// The world-trace backend of each tracing pipeline, resolved from the
    /// [`TraceBackendChoice`] and the adapter.
    pub trace_backends: TraceBackends,
}

/// The world-trace backend asked for (`--trace-backend`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TraceBackendChoice {
    /// The compute DDA for every pipeline (the default).
    #[default]
    Compute,
    /// Hardware ray queries for every pipeline that has a ray-query
    /// variant, where the adapter offers them (else the compute DDA, with
    /// a warning).
    RayQuery,
    /// Ray queries only for the pipelines measured faster with them on
    /// this kind of adapter ([`TraceBackends::auto`]); the compute DDA
    /// everywhere else, silently.
    Auto,
}

/// The backend of each pipeline that traces secondary rays (the primary
/// and beam passes always use the compute DDA: their rays start at the
/// camera and step through every level, which hardware traversal cannot
/// do; ARCHITECTURE §5 "Trace backends").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TraceBackends {
    /// The lighting pass: sun shadow, bounce, radiance cache and
    /// specular rays (`lighting.wgsl`).
    pub lighting: TraceBackend,
    /// The froxel fog's sun shadow rays (`fog.wgsl`).
    pub fog: TraceBackend,
    /// ReSTIR DI shadow rays to emissive voxels (`emissive.wgsl`).
    pub emissive: TraceBackend,
}

impl TraceBackends {
    /// Every pipeline on `backend`.
    pub const fn all(backend: TraceBackend) -> Self {
        Self {
            lighting: backend,
            fog: backend,
            emissive: backend,
        }
    }

    /// Whether any pipeline uses ray queries (the device then needs the
    /// feature and the renderer builds acceleration structures).
    pub fn any_ray_query(&self) -> bool {
        [self.lighting, self.fog, self.emissive].contains(&TraceBackend::RayQuery)
    }

    /// What `auto` picks on `info`'s adapter when it offers ray queries:
    /// ray queries only where measured faster. Measured on NVIDIA under
    /// Vulkan only; every other vendor and backend keeps the compute DDA
    /// until measured (Intel Arc loses its thread sorting unit with ray
    /// queries; Apple Silicon / Metal ray queries are unverified).
    pub fn auto(info: &wgpu::AdapterInfo) -> Self {
        let nvidia_vulkan =
            info.vendor == NVIDIA_VENDOR_ID && info.backend == wgpu::Backend::Vulkan;
        if nvidia_vulkan {
            AUTO_NVIDIA
        } else {
            Self::default()
        }
    }

    /// One line for logs and reports: `lighting rq, fog compute, ...`.
    pub fn summary(&self) -> String {
        format!(
            "lighting {}, fog {}, emissive {}",
            self.lighting.name(),
            self.fog.name(),
            self.emissive.name()
        )
    }
}

/// PCI vendor id of NVIDIA.
const NVIDIA_VENDOR_ID: u32 = 0x10DE;

/// `auto` on NVIDIA under Vulkan: compute DDA everywhere. Benchmarks on
/// desktop Vulkan hardware showed ray queries 2 % slower in the default
/// world (7 % faster only without translucent voxels, 50 % slower indoors),
/// fog 35 % slower, and the emissive pass 8 % faster only while emitters
/// exist, which does not pay for maintaining the acceleration structures
/// (0.8 ms of CPU encoding per frame, plus GPU builds while streaming).
const AUTO_NVIDIA: TraceBackends = TraceBackends {
    lighting: TraceBackend::Compute,
    fog: TraceBackend::Compute,
    emissive: TraceBackend::Compute,
};

/// Ray-query bindings a pipeline needs per shader stage: the one
/// top-level acceleration structure holding every level's instances
/// (`trace_rq.wgsl`'s `rq_tlas`, a level per instance mask bit).
const RQ_ACCELERATION_STRUCTURES: u32 = 1;

/// Whether `adapter` can run the ray-query backend: wgpu's experimental
/// ray queries, and a top-level structure per level per stage.
fn ray_queries_offered(adapter: &wgpu::Adapter) -> bool {
    adapter
        .features()
        .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        && adapter
            .limits()
            .max_acceleration_structures_per_shader_stage
            >= RQ_ACCELERATION_STRUCTURES
}

/// Resolve `choice` for `adapter`.
fn resolve_backends(choice: TraceBackendChoice, adapter: &wgpu::Adapter) -> TraceBackends {
    let offered = ray_queries_offered(adapter);
    match choice {
        TraceBackendChoice::Compute => TraceBackends::default(),
        TraceBackendChoice::RayQuery if offered => TraceBackends::all(TraceBackend::RayQuery),
        TraceBackendChoice::RayQuery => {
            log::warn!(
                "--trace-backend rq: the adapter offers no hardware ray queries (EXPERIMENTAL_RAY_QUERY); using the compute DDA"
            );
            TraceBackends::default()
        }
        TraceBackendChoice::Auto if offered => TraceBackends::auto(&adapter.get_info()),
        TraceBackendChoice::Auto => TraceBackends::default(),
    }
}

impl std::fmt::Debug for GpuContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuContext")
            .field("adapter", &self.adapter.get_info().name)
            .field("features", &self.features)
            .finish_non_exhaustive()
    }
}

/// Optional features used when the adapter has them (a pipeline cache:
/// Vulkan).
const OPTIONAL_FEATURES: wgpu::Features =
    wgpu::Features::TIMESTAMP_QUERY.union(wgpu::Features::PIPELINE_CACHE);

impl GpuContext {
    /// A context without a surface (offscreen rendering, tests), every
    /// pipeline on the compute DDA.
    pub fn new_headless() -> Result<Self, RenderError> {
        Self::new_headless_with(TraceBackendChoice::Compute)
    }

    /// A context without a surface whose tracing pipelines use `backend`.
    pub fn new_headless_with(backend: TraceBackendChoice) -> Result<Self, RenderError> {
        Self::new(instance_descriptor(), None, backend)
    }

    /// A context for a new instance from `instance_desc`, or, when
    /// `surface_for` is given, for that existing instance with an adapter
    /// that can present to the surface (create both with
    /// [`GpuContext::instance_for`]). `backend` chooses the tracing
    /// backends; ray queries are requested from the device only when a
    /// pipeline resolves to them.
    pub fn new(
        instance_desc: wgpu::InstanceDescriptor,
        surface_for: Option<(&wgpu::Instance, &wgpu::Surface<'_>)>,
        backend: TraceBackendChoice,
    ) -> Result<Self, RenderError> {
        let instance = match surface_for {
            Some((inst, _)) => inst.clone(),
            None => create_instance(instance_desc),
        };
        let surface = surface_for.map(|(_, s)| s);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: surface,
            apply_limit_buckets: false,
        }))
        .map_err(|e| RenderError::NoAdapter(e.to_string()))?;
        let info = adapter.get_info();
        log::info!(
            "GPU: {} ({:?}, driver {} {})",
            info.name,
            info.backend,
            info.driver,
            info.driver_info
        );

        let trace_backends = resolve_backends(backend, &adapter);
        let ray_query = trace_backends.any_ray_query();
        log::info!("trace backends: {}", trace_backends.summary());
        let mut features = adapter.features() & OPTIONAL_FEATURES;
        if ray_query {
            features |= wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        }
        let experimental_features = if ray_query {
            // SAFETY: wgpu's ray queries are experimental (their API and
            // validation may change); they are enabled only when the user
            // or `auto` picked the ray-query backend on an adapter that
            // offers them, and the compute DDA stays the default.
            unsafe { wgpu::ExperimentalFeatures::enabled() }
        } else {
            wgpu::ExperimentalFeatures::disabled()
        };
        // Ask for everything the adapter allows: the brick buffer alone is
        // hundreds of MB, beyond the WebGPU default binding size.
        let limits = adapter.limits();
        log::info!(
            "limits: max_buffer_size {} MB, max_storage_buffer_binding_size {} MB, timestamps {}",
            limits.max_buffer_size >> 20,
            limits.max_storage_buffer_binding_size >> 20,
            features.contains(wgpu::Features::TIMESTAMP_QUERY)
        );
        let device_desc = wgpu::DeviceDescriptor {
            label: Some("lithium"),
            required_features: features,
            required_limits: limits.clone(),
            experimental_features,
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        };
        // With the `dlss` feature on an NVIDIA Vulkan adapter: the device
        // with NGX's extensions (`upscale::dlss::vk`).
        let request = || pollster::block_on(adapter.request_device(&device_desc));
        #[cfg(feature = "dlss")]
        let result = crate::upscale::dlss::vk::request_device(&adapter, &device_desc)
            .unwrap_or_else(request);
        #[cfg(not(feature = "dlss"))]
        let result = request();
        let (device, queue) = result.map_err(|e| RenderError::RequestDevice(e.to_string()))?;
        device.on_uncaptured_error(Arc::new(|e: wgpu::Error| {
            log::error!("wgpu: {e}");
        }));
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            features,
            limits,
            trace_backends,
        })
    }

    /// An instance suitable for creating a window surface before the
    /// context (pass the window's display handle for GLES/Wayland).
    pub fn instance_for(
        display: Option<Box<dyn wgpu::wgt::WgpuHasDisplayHandle>>,
    ) -> wgpu::Instance {
        let mut desc = instance_descriptor();
        if let Some(d) = display {
            desc = desc.with_display_handle(d);
        }
        create_instance(desc)
    }

    /// Whether GPU timestamp queries are enabled.
    pub fn has_timestamps(&self) -> bool {
        self.features.contains(wgpu::Features::TIMESTAMP_QUERY)
    }

    /// Whether render-pass timestamps can be trusted. Not on Metal: Apple
    /// GPUs sample the start of the vertex stage and the end of the
    /// fragment stage, and the end often reads earlier than the begin
    /// so render passes are left untimed there.
    pub fn render_pass_timestamps_reliable(&self) -> bool {
        self.adapter.get_info().backend != wgpu::Backend::Metal
    }

    /// "name (backend)" of the adapter, for logs and benchmark reports.
    pub fn adapter_summary(&self) -> String {
        let info = self.adapter.get_info();
        format!("{} ({:?})", info.name, info.backend)
    }
}

/// The instance for `desc`: with the `dlss` feature a Vulkan instance
/// carrying NGX's extensions where possible (`upscale::dlss::vk`), else
/// wgpu's own.
fn create_instance(desc: wgpu::InstanceDescriptor) -> wgpu::Instance {
    #[cfg(feature = "dlss")]
    if let Some(i) = crate::upscale::dlss::vk::create_instance(&desc) {
        return i;
    }
    wgpu::Instance::new(desc)
}

/// The instance descriptor shared by headless and windowed contexts, so
/// offscreen benchmarks and the interactive app pick the same backend:
/// from the environment (`WGPU_BACKEND`), else the primary backends
/// (Vulkan, Metal, DX12), never GL as an alternative to Vulkan; without
/// wgpu's indirect-call validation in release builds.
fn instance_descriptor() -> wgpu::InstanceDescriptor {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    if desc.backends == wgpu::Backends::all() {
        desc.backends = wgpu::Backends::PRIMARY;
    }
    // Every indirect dispatch's arguments are bounded by construction (the
    // radiance cache's queue capacity, the specular pass's screen tiles,
    // the lighting queues' rows of 1024 workgroups), so wgpu's validation
    // of them only costs encoding time: about 0.015 ms a frame with the
    // lighting queues. `WGPU_VALIDATION_INDIRECT_CALL=1` turns it back on;
    // debug builds keep it.
    if !cfg!(debug_assertions) && std::env::var_os("WGPU_VALIDATION_INDIRECT_CALL").is_none() {
        desc.flags
            .remove(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL);
    }
    desc
}
