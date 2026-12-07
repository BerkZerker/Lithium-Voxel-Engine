//! Render passes: beam pre-pass, primary (G-buffer), lighting, history
//! mip chain and temporal accumulation, à-trous filter, auto exposure,
//! composite (ARCHITECTURE §7).
//!
//! Every pass uses the same bind group convention: group 0 = world
//! (`world.wgsl`), group 1 = frame uniforms (`frame.wgsl`),
//! group 2 = the pass's own textures.

pub mod ao;
pub mod atrous;
pub mod beam;
#[cfg(test)]
mod binding_budget;
pub mod bloom;
pub mod cache;
pub mod clouds;
pub mod composite;
pub mod emissive;
pub mod exposure;
pub mod face_light;
pub mod fog;
pub mod history_mip;
pub mod light_pages;
pub mod light_res;
pub mod lighting;
pub mod primary;
pub mod sky;
pub mod smoke;
pub mod specular;
pub mod spray;
pub mod sway;
pub mod taa;
pub mod temporal;
pub mod view_model;

use crate::shader::{ShaderError, ShaderLoader, SourceVariant, validated, wgsl_module};

/// Workgroup edge of the compute passes (the WGSL `WG_X`/`WG_Y` overrides).
pub const WORKGROUP: u32 = 8;

/// Override constants for the 8x8 image passes.
pub const IMAGE_PASS_CONSTANTS: &[(&str, f64)] =
    &[("WG_X", WORKGROUP as f64), ("WG_Y", WORKGROUP as f64)];

/// The override that makes `trace.wgsl` trace dynamic objects
/// (`TRACE_OBJECTS`). The tracing passes build each pipeline without and
/// with it and use the object variant only while objects exist: compiled
/// in, the object loop costs registers (occupancy) even when it is skipped
/// at run time, about 0.14 ms per frame at 1080p.
pub const OBJECT_CONSTANT: (&str, f64) = ("TRACE_OBJECTS", 1.0);

/// The override that makes `trace.wgsl` handle translucent materials
/// (`TRACE_TRANSLUCENT`): primary rays stop at them as surfaces, shadow,
/// bounce and refracted rays cross them taking their tint, and the lighting
/// and denoiser passes shade translucent pixels. Bound only while the world
/// mirror holds translucent voxels (`GpuWorld::has_translucent`), so a
/// world without them renders the same bytes at the same cost.
pub const TRANSLUCENT_CONSTANT: (&str, f64) = ("TRACE_TRANSLUCENT", 1.0);

/// The override that lets `trace.wgsl` trace rays starting outside their
/// `min_level`'s window (`TRACE_OUTSIDE`): such a ray reads each finer
/// level from where it enters that level's window, as `World::trace` does.
/// Renderer rays all start inside, so no pass sets it (compiled in, it cost
/// the primary pass 1.4 %); the GPU tests do.
pub const OUTSIDE_CONSTANT: (&str, f64) = ("TRACE_OUTSIDE", 1.0);

/// The override of the moving water's walk (`WATER_VOXELS` in
/// `water_surface.wgsl`): the primary ray, and the reflection rays of the
/// lighting module (`water_view.wgsl`), meet the water in motion's surface
/// and falls. Bound only while there is moving water
/// (`WaterGpu::active`), so a world without it renders the same bytes at
/// the same cost.
pub const WATER_CONSTANT: (&str, f64) = ("WATER_VOXELS", 1.0);

/// The pipeline `build` makes of `constants` plus [`WATER_CONSTANT`]; when
/// the driver refuses it, `plain` with a warning (`what` names the
/// pipeline and what moving water then lacks).
pub fn water_variant(
    what: &str,
    constants: &[(&'static str, f64)],
    plain: &wgpu::ComputePipeline,
    build: impl FnOnce(&[(&'static str, f64)]) -> Result<wgpu::ComputePipeline, ShaderError>,
) -> Result<wgpu::ComputePipeline, ShaderError> {
    let mut k = constants.to_vec();
    k.push(WATER_CONSTANT);
    match build(&k) {
        Ok(p) => Ok(p),
        Err(e @ ShaderError::Driver { .. }) => {
            log::warn!("{what}: the moving water variant failed ({e})");
            Ok(plain.clone())
        }
        Err(e) => Err(e),
    }
}

/// Tracing pipeline variants per entry ([`trace_variants`]).
pub const VARIANTS: usize = 4;

/// `constants` with every combination of [`OBJECT_CONSTANT`] and
/// [`TRANSLUCENT_CONSTANT`], indexed by [`variant`].
pub fn trace_variants(constants: &[(&'static str, f64)]) -> [Vec<(&'static str, f64)>; VARIANTS] {
    std::array::from_fn(|i| {
        let mut c = constants.to_vec();
        if i & 1 != 0 {
            c.push(OBJECT_CONSTANT);
        }
        if i & 2 != 0 {
            c.push(TRANSLUCENT_CONSTANT);
        }
        c
    })
}

/// Index of the tracing pipeline variant for a frame with `objects` and
/// `translucent` voxels in the world mirror ([`trace_variants`]).
pub const fn variant(objects: bool, translucent: bool) -> usize {
    objects as usize | (translucent as usize) << 1
}

/// The index of `variant` among the variants without its translucent bit
/// (the object bit: `0..2`), for pipelines built only without
/// `TRACE_TRANSLUCENT` or only with it (the deferral's).
pub const fn opaque_index(variant: usize) -> usize {
    variant & 1
}

/// How a tracing pipeline traces the world (ARCHITECTURE §5 "Trace
/// backends"). Chosen per pipeline at startup
/// ([`crate::context::TraceBackends`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TraceBackend {
    /// The chunk, brick and voxel DDA of `trace.wgsl` (the default,
    /// everywhere).
    #[default]
    Compute,
    /// Hardware ray queries against per-chunk acceleration structures
    /// (`trace_rq.wgsl`, [`crate::accel`]); needs wgpu's experimental
    /// ray queries. The pipeline's group 0 is the ray-query world group
    /// ([`crate::accel::Accel::layout`]).
    RayQuery,
}

impl TraceBackend {
    /// The shader source variant of this backend.
    pub const fn source(self) -> SourceVariant {
        match self {
            Self::Compute => SourceVariant::PLAIN,
            Self::RayQuery => SourceVariant {
                prelude: "enable wgpu_ray_query;\n",
                aliases: &[("trace_backend.wgsl", "trace_rq.wgsl")],
            },
        }
    }

    /// Short name for logs and reports (`compute`, `rq`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Compute => "compute",
            Self::RayQuery => "rq",
        }
    }
}

/// The group 0 layouts of a renderer: the world's, and with the
/// ray-query backend the ray-query world's ([`crate::accel::Accel`]).
#[derive(Debug, Clone, Copy)]
pub struct WorldLayouts<'a> {
    /// `GpuWorld`'s layout (`world.wgsl`).
    pub compute: &'a wgpu::BindGroupLayout,
    /// The ray-query world layout, while any pipeline uses ray queries.
    pub rq: Option<&'a wgpu::BindGroupLayout>,
}

impl<'a> WorldLayouts<'a> {
    /// The group 0 layout of a pipeline on `backend`.
    pub fn of(&self, backend: TraceBackend) -> &'a wgpu::BindGroupLayout {
        match (backend, self.rq) {
            (TraceBackend::RayQuery, Some(rq)) => rq,
            _ => self.compute,
        }
    }
}

/// The group 0 bind groups of a frame, as [`WorldLayouts`].
#[derive(Debug, Clone, Copy)]
pub struct WorldGroups<'a> {
    /// `GpuWorld`'s bind group.
    pub compute: &'a wgpu::BindGroup,
    /// The ray-query world bind group, while any pipeline uses ray queries.
    pub rq: Option<&'a wgpu::BindGroup>,
}

impl<'a> WorldGroups<'a> {
    /// The group 0 bind group of a pipeline on `backend`.
    pub fn of(&self, backend: TraceBackend) -> &'a wgpu::BindGroup {
        match (backend, self.rq) {
            (TraceBackend::RayQuery, Some(rq)) => rq,
            _ => self.compute,
        }
    }
}

/// Build entry `entry` of `file` in the [`VARIANTS`] [`trace_variants`]
/// of `constants` (indexed by [`variant`]). A variant the driver fails to
/// build ([`ShaderError::Driver`]: Metal's compiler service dies on some
/// large kernels) is replaced by a built superset variant (its object or
/// translucent code does nothing while there are none, so frames are the
/// same), else by any built variant (objects or translucent voxels then
/// render wrongly), with a warning. Fails only when no variant builds or
/// on a shader error.
pub fn build_trace_variants(
    device: &wgpu::Device,
    loader: &ShaderLoader,
    file: &str,
    entry: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    constants: &[(&'static str, f64)],
) -> Result<[wgpu::ComputePipeline; VARIANTS], ShaderError> {
    build_trace_variants_backend(
        device,
        loader,
        file,
        entry,
        layouts,
        constants,
        TraceBackend::Compute,
    )
}

/// [`build_trace_variants`] for the tracing backend `backend`
/// (`layouts[0]` must be that backend's world layout).
pub fn build_trace_variants_backend(
    device: &wgpu::Device,
    loader: &ShaderLoader,
    file: &str,
    entry: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    constants: &[(&'static str, f64)],
    backend: TraceBackend,
) -> Result<[wgpu::ComputePipeline; VARIANTS], ShaderError> {
    let variants = trace_variants(constants);
    let mut built: [Option<wgpu::ComputePipeline>; VARIANTS] = Default::default();
    let mut driver_error = None;
    for (i, c) in variants.iter().enumerate() {
        match build_compute_backend(device, loader, file, entry, layouts, c, backend) {
            Ok(p) => built[i] = Some(p),
            Err(e @ ShaderError::Driver { .. }) => {
                log::warn!("{file} ({entry}): variant {i} failed: {e}");
                driver_error = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    let fallback = |i: usize| -> Option<(usize, wgpu::ComputePipeline)> {
        let superset = (0..VARIANTS).find(|&j| j & i == i && built[j].is_some());
        let any = (0..VARIANTS).find(|&j| built[j].is_some());
        let j = superset.or(any)?;
        if superset.is_some() {
            log::warn!("{file} ({entry}): variant {i} uses variant {j} (same image)");
        } else {
            log::warn!(
                "{file} ({entry}): variant {i} uses variant {j}; objects or translucent voxels will render wrongly"
            );
        }
        built[j].clone().map(|p| (j, p))
    };
    let mut out: Vec<wgpu::ComputePipeline> = Vec::with_capacity(VARIANTS);
    for (i, b) in built.iter().enumerate() {
        match b {
            Some(p) => out.push(p.clone()),
            None => match fallback(i) {
                Some((_, p)) => out.push(p),
                None => break,
            },
        }
    }
    out.try_into().map_err(|_| {
        driver_error.unwrap_or_else(|| ShaderError::Driver {
            name: format!("{file} ({entry})"),
            message: "no variant built".to_owned(),
        })
    })
}

/// Load `file`, compile it and build a compute pipeline with entry point
/// `main` over `layouts`, setting the WGSL `override` `constants`.
/// Validation errors are returned, not raised, so a broken shader edit
/// during hot reload keeps the old pipeline.
pub fn build_compute(
    device: &wgpu::Device,
    loader: &ShaderLoader,
    file: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    constants: &[(&str, f64)],
) -> Result<wgpu::ComputePipeline, ShaderError> {
    build_compute_entry(device, loader, file, "main", layouts, constants)
}

/// [`build_compute`] with entry point `entry` (a file with several).
pub fn build_compute_entry(
    device: &wgpu::Device,
    loader: &ShaderLoader,
    file: &str,
    entry: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    constants: &[(&str, f64)],
) -> Result<wgpu::ComputePipeline, ShaderError> {
    build_compute_backend(
        device,
        loader,
        file,
        entry,
        layouts,
        constants,
        TraceBackend::Compute,
    )
}

/// [`build_compute_entry`] for the tracing backend `backend` (its source
/// variant; `layouts[0]` must be that backend's world layout).
pub fn build_compute_backend(
    device: &wgpu::Device,
    loader: &ShaderLoader,
    file: &str,
    entry: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    constants: &[(&str, f64)],
    backend: TraceBackend,
) -> Result<wgpu::ComputePipeline, ShaderError> {
    let source = loader.load_variant(file, backend.source())?;
    compile(
        device,
        file,
        entry,
        layouts,
        constants,
        source,
        loader.pipeline_cache(),
    )
}

/// Compile `source` of `file` and build its compute pipeline `entry`.
fn compile(
    device: &wgpu::Device,
    file: &str,
    entry: &str,
    layouts: &[Option<&wgpu::BindGroupLayout>],
    constants: &[(&str, f64)],
    source: String,
    cache: Option<&wgpu::PipelineCache>,
) -> Result<wgpu::ComputePipeline, ShaderError> {
    validated(device, &format!("{file} ({entry})"), || {
        let module = wgsl_module(device, file, Some(entry), source.clone());
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(file),
            bind_group_layouts: layouts,
            immediate_size: 0,
        });
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: Some(&layout),
            module: &module,
            entry_point: Some(entry),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            },
            cache,
        })
    })
}

/// Layout entry for a compute storage buffer of at least `min` bytes.
pub fn storage_entry(binding: u32, read_only: bool, min: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(min),
        },
        count: None,
    }
}

/// A bind group whose bindings `first..` are `views` in order.
pub fn texture_bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    first: u32,
    views: &[&wgpu::TextureView],
    extra: &[wgpu::BindGroupEntry<'_>],
) -> wgpu::BindGroup {
    let mut entries: Vec<wgpu::BindGroupEntry> = views
        .iter()
        .enumerate()
        .map(|(i, v)| wgpu::BindGroupEntry {
            binding: first + i as u32,
            resource: wgpu::BindingResource::TextureView(v),
        })
        .collect();
    entries.extend_from_slice(extra);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

/// Workgroup counts covering `size` pixels.
pub fn dispatch_size(size: glam::UVec2) -> (u32, u32) {
    (size.x.div_ceil(WORKGROUP), size.y.div_ceil(WORKGROUP))
}
