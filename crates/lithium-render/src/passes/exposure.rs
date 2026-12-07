//! Auto exposure (`exposure.wgsl`): a luminance histogram of the
//! lit scene and a one-workgroup adaptation step, both GPU only (no
//! readback per frame). The composite reads the exposure state and the
//! [`ExposureUniform`] (tone map choice, compensation) from the buffers
//! this pass owns.

use bytemuck::{Pod, Zeroable};

use crate::RenderError;
use crate::gbuffer::{self, GBuffer};
use crate::passes::{build_compute_entry, texture_bind_group};
use crate::settings::RenderSettings;
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "exposure.wgsl";

/// Bins of the log2 luminance histogram. WGSL twin: `HISTOGRAM_BINS` in
/// `tonemap.wgsl`.
pub const HISTOGRAM_BINS: usize = 128;
/// One metered pixel per `METER_STEP` x `METER_STEP` block. WGSL twin:
/// `METER_STEP` in `exposure.wgsl`.
pub const METER_STEP: u32 = 4;
/// Workgroup edge of the histogram and scene entries
/// (`@workgroup_size(16, 16)`).
const HISTOGRAM_GROUP: u32 = 16;
/// Bytes of the persistent `ExposureState` (WGSL twin in
/// `tonemap.wgsl`): exposure, mean log2 luminance, target, pad.
pub const EXPOSURE_STATE_BYTES: u64 = 16;

/// [`ExposureUniform::flags`] bit: auto exposure on. WGSL twin:
/// `EXPOSURE_FLAG_AUTO`.
pub const EXPOSURE_FLAG_AUTO: u32 = 1;
/// [`ExposureUniform::flags`] bit: jump to the target this frame instead
/// of adapting (first frame, history reset). WGSL twin:
/// `EXPOSURE_FLAG_SNAP`.
pub const EXPOSURE_FLAG_SNAP: u32 = 2;

/// Histogram fractions left out at the dark and bright ends before
/// averaging (deep shadow and the sun disc do not steer the exposure).
pub const METER_LOW_FRACTION: f32 = 0.1;
/// See [`METER_LOW_FRACTION`].
pub const METER_HIGH_FRACTION: f32 = 0.1;

/// Exposure and display settings for one frame.
///
/// WGSL twin: `ExposureUniform` in `tonemap.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ExposureUniform {
    /// Unused padding.
    pub _pad0: u32,
    /// `EXPOSURE_FLAG_*` bits.
    pub flags: u32,
    /// 2^compensation.
    pub compensation: f32,
    /// Adaptation rate (1/s).
    pub speed: f32,
    /// Seconds since the previous frame.
    pub dt: f32,
    /// Lower bound of the auto exposure multiplier.
    pub min_exposure: f32,
    /// Upper bound of the auto exposure multiplier.
    pub max_exposure: f32,
    /// [`RenderSettings::exposure_key`].
    pub key: f32,
    /// [`METER_LOW_FRACTION`].
    pub low_fraction: f32,
    /// [`METER_HIGH_FRACTION`].
    pub high_fraction: f32,
    /// [`RenderSettings::auto_exposure_strength`].
    pub strength: f32,
    /// log2 of [`RenderSettings::exposure_reference`].
    pub reference_log2: f32,
    /// The darkest metered mean (log2 luminance) the exposure adapts to
    /// (`sky.toml` `[exposure] floor_ev` relative to the reference): darker
    /// scenes are shown darker.
    pub floor_log2: f32,
    /// The tone curve's grade: contrast, saturation, warmth
    /// ([`RenderSettings::grade`]).
    pub grade: [f32; 3],
}

const _: () = assert!(size_of::<ExposureUniform>() == 64);

impl ExposureUniform {
    /// Build from settings; `dt` in seconds, `snap` skips adaptation.
    pub fn new(s: &RenderSettings, dt: f32, snap: bool) -> Self {
        let mut flags = 0;
        if s.auto_exposure {
            flags |= EXPOSURE_FLAG_AUTO;
        }
        if snap {
            flags |= EXPOSURE_FLAG_SNAP;
        }
        let (lo, hi) = s.auto_exposure_range;
        let lo = lo.max(1e-6);
        Self {
            _pad0: 0,
            flags,
            compensation: s.exposure_compensation.clamp(-16.0, 16.0).exp2(),
            speed: s.exposure_speed.max(0.0),
            dt: dt.clamp(0.0, 1.0),
            min_exposure: lo,
            max_exposure: hi.max(lo),
            key: s.exposure_key.max(1e-6),
            low_fraction: METER_LOW_FRACTION,
            high_fraction: METER_HIGH_FRACTION,
            strength: s.auto_exposure_strength.clamp(0.0, 1.0),
            reference_log2: s.exposure_reference.max(1e-9).log2(),
            floor_log2: s.exposure_reference.max(1e-9).log2() + s.sky.exposure.floor_ev.min(0.0),
            grade: [
                s.grade[0].clamp(0.25, 4.0),
                s.grade[1].clamp(0.0, 4.0),
                s.grade[2].clamp(-0.5, 0.5),
            ],
        }
    }
}

/// What auto exposure decided last (a blocking readback, for logs and
/// tests; [`ExposurePass::read_state`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExposureReading {
    /// The exposure multiplier in use (before compensation; 0 before the
    /// first metered frame).
    pub exposure: f32,
    /// Metered mean log2 luminance of the scene.
    pub mean_log2: f32,
    /// The exposure adaptation is heading for.
    pub target: f32,
}

/// The exposure pass and the buffers the composite reads.
#[derive(Debug)]
pub struct ExposurePass {
    histogram_pipeline: wgpu::ComputePipeline,
    scene_pipeline: wgpu::ComputePipeline,
    adapt_pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    histogram: wgpu::Buffer,
    state: wgpu::Buffer,
}

fn buffer_entry(
    binding: u32,
    ty: wgpu::BufferBindingType,
    size: u64,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

impl ExposurePass {
    /// Group 2 layout; WGSL twin: the bindings in `shade.wgsl`
    /// (0..=4) and `exposure.wgsl` (5..=8).
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        let storage = wgpu::BufferBindingType::Storage { read_only: false };
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("exposure"),
            entries: &[
                gbuffer::shade_entries(c).as_slice(),
                &[
                    buffer_entry(
                        5,
                        wgpu::BufferBindingType::Uniform,
                        size_of::<ExposureUniform>() as u64,
                    ),
                    buffer_entry(6, storage, (HISTOGRAM_BINS * 4) as u64),
                    buffer_entry(7, storage, EXPOSURE_STATE_BYTES),
                    gbuffer::storage_write_entry(8, gbuffer::SCENE_FORMAT),
                ],
            ]
            .concat(),
        })
    }

    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
        [uniform, histogram, state]: [&wgpu::Buffer; 3],
    ) -> wgpu::BindGroup {
        let mut buffers = g.shade_bindings().to_vec();
        buffers.extend([
            wgpu::BindGroupEntry {
                binding: 5,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: histogram.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: state.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: wgpu::BindingResource::TextureView(&g.scene.view),
            },
        ]);
        texture_bind_group(device, "exposure", layout, 0, &[], &buffers)
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
    ) -> Result<[wgpu::ComputePipeline; 3], ShaderError> {
        Ok([
            build_compute_entry(device, loader, SHADER, "histogram_main", layouts, &[])?,
            build_compute_entry(device, loader, SHADER, "scene_main", layouts, &[])?,
            build_compute_entry(device, loader, SHADER, "adapt", layouts, &[])?,
        ])
    }

    /// Build the pipelines and buffers and bind the G-buffer.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let [histogram_pipeline, scene_pipeline, adapt_pipeline] = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&layout), Some(sky)],
        )?;
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        use wgpu::BufferUsages as U;
        let uniform = buffer(
            "exposure uniform",
            size_of::<ExposureUniform>() as u64,
            U::UNIFORM | U::COPY_DST,
        );
        // Buffers start zeroed: an empty histogram and exposure 0 (the
        // first adaptation step snaps to its target).
        let histogram = buffer(
            "exposure histogram",
            (HISTOGRAM_BINS * 4) as u64,
            U::STORAGE,
        );
        let state = buffer(
            "exposure state",
            EXPOSURE_STATE_BYTES,
            U::STORAGE | U::COPY_SRC,
        );
        let bind_group =
            Self::create_bind_group(device, &layout, g, [&uniform, &histogram, &state]);
        Ok(Self {
            histogram_pipeline,
            scene_pipeline,
            adapt_pipeline,
            layout,
            bind_group,
            uniform,
            histogram,
            state,
        })
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        [
            self.histogram_pipeline,
            self.scene_pipeline,
            self.adapt_pipeline,
        ] = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout), Some(sky)],
        )?;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.bind_group = Self::create_bind_group(
            device,
            &self.layout,
            g,
            [&self.uniform, &self.histogram, &self.state],
        );
    }

    /// The uniform the composite also binds.
    pub fn uniform(&self) -> &wgpu::Buffer {
        &self.uniform
    }

    /// The persistent exposure state the composite reads.
    pub fn state(&self) -> &wgpu::Buffer {
        &self.state
    }

    /// Read the exposure state back (blocks until the GPU is idle; not
    /// for per-frame use).
    pub fn read_state(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<ExposureReading, RenderError> {
        let err = |e: String| RenderError::Readback(e);
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("exposure readback"),
            size: EXPOSURE_STATE_BYTES,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("exposure readback"),
        });
        encoder.copy_buffer_to_buffer(&self.state, 0, &staging, 0, EXPOSURE_STATE_BYTES);
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging.map_async(wgpu::MapMode::Read, .., move |r| {
            // The receiver outlives this callback (we block on it below).
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| err(e.to_string()))?;
        rx.recv()
            .map_err(|e| err(e.to_string()))?
            .map_err(|e| err(e.to_string()))?;
        let v: [f32; 4] = {
            let view = staging
                .slice(..)
                .get_mapped_range()
                .map_err(|e| err(e.to_string()))?;
            bytemuck::pod_read_unaligned(&view[..16])
        };
        staging.unmap();
        Ok(ExposureReading {
            exposure: v[0],
            mean_log2: v[1],
            target: v[2],
        })
    }

    /// Upload this frame's [`ExposureUniform`].
    pub fn write(&self, queue: &wgpu::Queue, u: &ExposureUniform) {
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(u));
    }

    /// Record the histogram over a `size` image and the adaptation step
    /// in one timed compute pass (when `auto` is off only the uniform
    /// matters). With `scene` (the bloom or the TAA reads
    /// [`GBuffer::scene`]) every pixel's scene colour is written on the
    /// way, the histogram taken from the same pixels; without either
    /// nothing is dispatched.
    #[allow(clippy::too_many_arguments)] // reason: the shared bind groups plus size and switches
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        size: glam::UVec2,
        auto: bool,
        scene: bool,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("exposure"),
            timestamp_writes: timestamps,
        });
        if !auto && !scene {
            return;
        }
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.set_bind_group(3, sky, &[]);
        if scene {
            pass.set_pipeline(&self.scene_pipeline);
            pass.dispatch_workgroups(
                size.x.div_ceil(HISTOGRAM_GROUP),
                size.y.div_ceil(HISTOGRAM_GROUP),
                1,
            );
        } else {
            pass.set_pipeline(&self.histogram_pipeline);
            let metered = size.map(|v| v.div_ceil(METER_STEP));
            pass.dispatch_workgroups(
                metered.x.div_ceil(HISTOGRAM_GROUP),
                metered.y.div_ceil(HISTOGRAM_GROUP),
                1,
            );
        }
        if !auto {
            return;
        }
        pass.set_pipeline(&self.adapt_pipeline);
        pass.dispatch_workgroups(1, 1, 1);
    }
}
