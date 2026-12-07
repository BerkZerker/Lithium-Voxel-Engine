//! Deferred translucency of the lighting pass (`DEFER_TRANSLUCENT` in
//! `lighting.wgsl`). In a world with translucent voxels the `main`
//! and `bounce` entries would need the `TRACE_TRANSLUCENT` variant for the
//! few pixels whose rays cross water, and that variant takes far more
//! registers (128 against 72 and 96 on a desktop NVIDIA GPU), halving the
//! occupancy of every pixel. Instead they run the plain variant, queue the
//! pixels that need the crossing walk, and `deferred` (the same code with
//! `TRACE_TRANSLUCENT`) lights the queued pixels of both in one indirect
//! dispatch after them. On Metal the deferred work is split into
//! `deferred_direct` and `deferred_bounce`, two dispatches over the same
//! arguments (to avoid a Metal shader compiler crash on the single
//! combined kernel). The frames are the same bytes.
//!
//! The same buffer holds the sun-ray queue of `main` (all worlds): `main`
//! classifies its pixels and queues those whose sun ray must be traced, and
//! `main_sun` traces them in an indirect dispatch, 64 rays to a workgroup
//! instead of the 30-60 % of lanes that had one.

use crate::passes::{
    TraceBackend, build_compute_backend, storage_entry, trace_variants, water_variant,
};
use crate::shader::{ShaderError, ShaderLoader};

use super::{LIGHTING_CONSTANTS, ONE_RAY_CONSTANT, SHADER};

/// The override that makes `main` and `bounce` defer translucent work
/// (`DEFER_TRANSLUCENT` in `lighting.wgsl`).
pub const DEFER_CONSTANT: (&str, f64) = ("DEFER_TRANSLUCENT", 1.0);

/// Words of the queue buffer before the queues: the two deferral queue
/// lengths, their sum and the sun queue's length (`DEFER_HEADER` in
/// `lighting_defer.wgsl`).
pub const DEFER_HEADER_WORDS: u64 = 4;

/// Bind group 2 bindings of the queue and the two argument buffers
/// (clear of the water's 7, 8 and 14-18, which the lighting module's
/// view rays read under the same numbers as the primary pass).
const QUEUE_BINDING: u32 = 20;
const ARGS_BINDING: u32 = 21;
const SUN_ARGS_BINDING: u32 = 22;

/// Which dispatch a bind group serves ([`DeferQueue::entries`]): an
/// indirect dispatch must not see its own arguments bound for writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QueueUse {
    /// Every other entry: both argument buffers bound.
    Write,
    /// `main_sun`: a dummy in place of the sun arguments.
    Sun,
    /// `deferred`: a dummy in place of its arguments.
    Deferred,
}

/// The queues and the indirect arguments of `main_sun` and the deferred
/// entry, sized for the G-buffer (one item per pixel in each queue).
#[derive(Debug)]
pub(super) struct DeferQueue {
    queue: wgpu::Buffer,
    args: wgpu::Buffer,
    sun_args: wgpu::Buffer,
    /// Bound in place of `args` or `sun_args` while the dispatch that
    /// reads them runs (a buffer cannot be both).
    dummy_args: wgpu::Buffer,
}

impl DeferQueue {
    /// Buffers for a G-buffer of `size` pixels.
    pub(super) fn new(device: &wgpu::Device, size: glam::UVec2) -> Self {
        use wgpu::BufferUsages as U;
        let pixels = u64::from(size.x) * u64::from(size.y);
        let buffer = |label, bytes, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            queue: buffer(
                "lighting queues",
                (DEFER_HEADER_WORDS + 3 * pixels) * 4,
                U::STORAGE | U::COPY_DST,
            ),
            args: buffer(
                "lighting defer args",
                12,
                U::STORAGE | U::INDIRECT | U::COPY_DST,
            ),
            sun_args: buffer(
                "lighting sun args",
                12,
                U::STORAGE | U::INDIRECT | U::COPY_DST,
            ),
            dummy_args: buffer("lighting defer args (unused)", 12, U::STORAGE),
        }
    }

    /// The layout entries of the queue and the arguments.
    pub(super) fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 3] {
        [
            storage_entry(QUEUE_BINDING, false, DEFER_HEADER_WORDS * 4),
            storage_entry(ARGS_BINDING, false, 12),
            storage_entry(SUN_ARGS_BINDING, false, 12),
        ]
    }

    /// The bind group entries for `usage`.
    pub(super) fn entries(&self, usage: QueueUse) -> [wgpu::BindGroupEntry<'_>; 3] {
        fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }
        }
        let (args, sun_args) = match usage {
            QueueUse::Write => (&self.args, &self.sun_args),
            QueueUse::Sun => (&self.args, &self.dummy_args),
            QueueUse::Deferred => (&self.dummy_args, &self.sun_args),
        };
        [
            entry(QUEUE_BINDING, &self.queue),
            entry(ARGS_BINDING, args),
            entry(SUN_ARGS_BINDING, sun_args),
        ]
    }

    /// Empty the queues (before the lighting pass).
    pub(super) fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.clear_buffer(&self.queue, 0, Some(DEFER_HEADER_WORDS * 4));
        encoder.clear_buffer(&self.args, 0, None);
        encoder.clear_buffer(&self.sun_args, 0, None);
    }

    /// The indirect arguments of `deferred`.
    pub(super) fn args(&self) -> &wgpu::Buffer {
        &self.args
    }

    /// The indirect arguments of `main_sun`.
    pub(super) fn sun_args(&self) -> &wgpu::Buffer {
        &self.sun_args
    }
}

/// The pipelines of the deferral, indexed by the object bit of the
/// tracing variant (`passes::opaque_index`).
#[derive(Debug)]
pub(super) struct DeferPipelines {
    /// `main` without `TRACE_TRANSLUCENT`, deferring.
    pub(super) main: [wgpu::ComputePipeline; 2],
    /// `main_sun` without `TRACE_TRANSLUCENT`, deferring.
    pub(super) main_sun: [wgpu::ComputePipeline; 2],
    /// `bounce` without `TRACE_TRANSLUCENT`, deferring.
    pub(super) bounce: [wgpu::ComputePipeline; 2],
    /// `deferred` with `TRACE_TRANSLUCENT`, or with `split`
    /// `deferred_direct`.
    pub(super) deferred: [wgpu::ComputePipeline; 2],
    /// `deferred` (with `split` `deferred_direct`) with the moving
    /// water's walk (`passes::WATER_CONSTANT`: the reflection off water
    /// and glass meets the water in motion), run in its place while there
    /// is moving water.
    pub(super) deferred_water: [wgpu::ComputePipeline; 2],
    /// With `split` (Metal, working around an Apple shader compiler crash
    /// on the single `deferred` kernel): `deferred_bounce`, dispatched
    /// after `deferred_direct` over the same arguments. Elsewhere the
    /// single kernel stays: two dispatches serialise two tails of long
    /// items (~1 ms extra lighting cost on lake views).
    pub(super) deferred_bounce: Option<[wgpu::ComputePipeline; 2]>,
}

impl DeferPipelines {
    /// Build the eight pipelines (ten with `split`; with `transmission`
    /// tracing sunlight through transmitting materials, see
    /// `TRANSMISSION_CONSTANT`); `None` (with a warning) when the driver
    /// fails to build one (Metal's compiler service): the lighting pass
    /// then uses its `TRACE_TRANSLUCENT` variants as before.
    pub(super) fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
        backend: TraceBackend,
        split: bool,
        transmission: bool,
    ) -> Result<Option<Self>, ShaderError> {
        let variants = trace_variants(&super::with_transmission(LIGHTING_CONSTANTS, transmission));
        let constants = |entry: &str, variant: usize, defer: bool| {
            let mut constants = variants[variant].clone();
            if defer {
                constants.push(DEFER_CONSTANT);
            }
            if !entry.starts_with("main") {
                // Bounce deferral runs only with one ray per pixel.
                constants.push(ONE_RAY_CONSTANT);
            }
            constants
        };
        let build = |entry: &str, variant: usize, defer: bool| {
            let c = constants(entry, variant, defer);
            build_compute_backend(device, loader, SHADER, entry, layouts, &c, backend)
        };
        // Every opaque index of `entry`; a variant the driver refuses
        // (Metal's compiler service) takes the superset variant's pipeline
        // (objects compiled in: the same image), so one crashing kernel
        // does not turn the deferral off.
        let pair = |entry: &str,
                    translucent: bool|
         -> Result<[wgpu::ComputePipeline; 2], ShaderError> {
            let t = if translucent { 2 } else { 0 };
            // Opaque index k: the object bit.
            let v = |k: usize| t | (k & 1);
            let mut out: [Option<wgpu::ComputePipeline>; 2] = Default::default();
            let mut refused = None;
            for (k, slot) in out.iter_mut().enumerate().rev() {
                match build(entry, v(k), !translucent) {
                    Ok(p) => *slot = Some(p),
                    Err(e @ ShaderError::Driver { .. }) if k < 1 => refused = Some(e),
                    Err(e) => return Err(e),
                }
            }
            let superset = out[1].clone().expect("variant 1 built or returned");
            if let Some(e) = refused {
                log::warn!("lighting: {entry}: a deferral variant uses the superset variant: {e}");
            }
            Ok(out.map(|p| p.unwrap_or_else(|| superset.clone())))
        };
        let direct = if split { "deferred_direct" } else { "deferred" };
        let built = (|| {
            let deferred = pair(direct, true)?;
            let water = |k: usize| {
                water_variant(
                    "lighting.wgsl (deferred: water and glass then do not reflect moving water)",
                    &constants(direct, 2 | k, false),
                    &deferred[k],
                    |c| build_compute_backend(device, loader, SHADER, direct, layouts, c, backend),
                )
            };
            Ok(Self {
                main: pair("main", false)?,
                main_sun: pair("main_sun", false)?,
                bounce: pair("bounce", false)?,
                deferred_water: [water(0)?, water(1)?],
                deferred,
                deferred_bounce: if split {
                    Some(pair("deferred_bounce", true)?)
                } else {
                    None
                },
            })
        })();
        match built {
            Ok(p) => Ok(Some(p)),
            Err(e @ ShaderError::Driver { .. }) => {
                log::warn!("lighting: deferred translucency off: {e}");
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}
