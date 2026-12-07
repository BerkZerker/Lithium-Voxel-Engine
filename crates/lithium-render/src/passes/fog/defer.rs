//! Deferred translucency of the fog pass (`DEFER_TRANSLUCENT` in
//! `fog.wgsl`, following [`crate::passes::lighting`]'s deferral):
//! in a world with translucent voxels `fog_light` runs without
//! `TRACE_TRANSLUCENT` (72 registers instead of 96 on a desktop NVIDIA
//! GPU) and queues the froxels whose shadow ray stops at a translucent
//! voxel for `fog_light_deferred`. Same bytes.

use crate::passes::lighting::DEFER_CONSTANT;
use crate::passes::{TraceBackend, build_compute_backend, storage_entry, trace_variants};
use crate::shader::{ShaderError, ShaderLoader};

use super::{FOG_SIZE, SHADER};

/// Bind group 2 bindings of the queue and the arguments (`fog_light`'s
/// layout).
const QUEUE_BINDING: u32 = 5;
const ARGS_BINDING: u32 = 6;
/// The arguments buffer: x, y, z and the queue length.
const ARGS_BYTES: u64 = 16;

/// The froxel queue and the indirect arguments of `fog_light_deferred`.
#[derive(Debug)]
pub(super) struct FogQueue {
    queue: wgpu::Buffer,
    args: wgpu::Buffer,
    /// Bound in place of `args` while `fog_light_deferred` reads them.
    dummy_args: wgpu::Buffer,
}

impl FogQueue {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        use wgpu::BufferUsages as U;
        let froxels = u64::from(FOG_SIZE.x * FOG_SIZE.y * FOG_SIZE.z);
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            queue: buffer("fog defer queue", froxels * 4, U::STORAGE),
            args: buffer(
                "fog defer args",
                ARGS_BYTES,
                U::STORAGE | U::INDIRECT | U::COPY_DST,
            ),
            dummy_args: buffer("fog defer args (unused)", ARGS_BYTES, U::STORAGE),
        }
    }

    /// The layout entries of the queue and the arguments.
    pub(super) fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
        [
            storage_entry(QUEUE_BINDING, false, 4),
            storage_entry(ARGS_BINDING, false, ARGS_BYTES),
        ]
    }

    /// The bind group entries; `deferred`: for `fog_light_deferred` (the
    /// dummy arguments).
    pub(super) fn entries(&self, deferred: bool) -> [wgpu::BindGroupEntry<'_>; 2] {
        let args = if deferred {
            &self.dummy_args
        } else {
            &self.args
        };
        [
            wgpu::BindGroupEntry {
                binding: QUEUE_BINDING,
                resource: self.queue.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: ARGS_BINDING,
                resource: args.as_entire_binding(),
            },
        ]
    }

    /// Empty the queue (before the fog pass): the arguments and the
    /// length that follows them.
    pub(super) fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.clear_buffer(&self.args, 0, None);
    }

    /// The indirect arguments of `fog_light_deferred`.
    pub(super) fn args(&self) -> &wgpu::Buffer {
        &self.args
    }
}

/// `fog_light` deferring (variants without `TRACE_TRANSLUCENT`) and
/// `fog_light_deferred` (with it), indexed by the object bit of the
/// tracing variant (`passes::opaque_index`).
#[derive(Debug)]
pub(super) struct FogDeferPipelines {
    pub(super) light: [wgpu::ComputePipeline; 2],
    pub(super) deferred: [wgpu::ComputePipeline; 2],
}

impl FogDeferPipelines {
    /// Build the four pipelines; `None` (with a warning) when the driver
    /// fails to build one: the fog then uses its `TRACE_TRANSLUCENT`
    /// variants.
    pub(super) fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
        constants: &[(&'static str, f64)],
        backend: TraceBackend,
    ) -> Result<Option<Self>, ShaderError> {
        let variants = trace_variants(constants);
        let build = |entry: &str, variant: usize, defer: bool| {
            let mut c = variants[variant].clone();
            if defer {
                c.push(DEFER_CONSTANT);
            }
            build_compute_backend(device, loader, SHADER, entry, layouts, &c, backend)
        };
        let built = (|| {
            Ok(Self {
                light: [build("fog_light", 0, true)?, build("fog_light", 1, true)?],
                deferred: [
                    build("fog_light_deferred", 2, false)?,
                    build("fog_light_deferred", 3, false)?,
                ],
            })
        })();
        match built {
            Ok(p) => Ok(Some(p)),
            Err(e @ ShaderError::Driver { .. }) => {
                log::warn!("fog: deferred translucency off: {e}");
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}
