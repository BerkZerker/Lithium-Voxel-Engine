//! À-trous wavelet filter (`denoise.wgsl`, entry `atrous`): up to
//! [`MAX_ATROUS_ITERATIONS`] edge-stopping 3x3 iterations with steps 1, 2,
//! 4, 8 on the accumulated indirect light; the first iteration also
//! smooths the direct light of pixels with a short history and writes
//! `indirect_feedback`, the indirect history the next frame reprojects
//! (filtered for young foliage, a copy otherwise). The last iteration
//! writes `indirect_final`/`direct_final`. With zero iterations (or
//! denoising off) one pass-through dispatch copies the history there.

use bytemuck::{Pod, Zeroable};

use crate::gbuffer::{self, GBuffer};
use crate::passes::{IMAGE_PASS_CONSTANTS, build_compute_entry, dispatch_size, texture_bind_group};
use crate::settings::MAX_ATROUS_ITERATIONS;
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "denoise.wgsl";
/// Entry point in [`SHADER`].
pub const ENTRY: &str = "atrous";

const ITERS: usize = MAX_ATROUS_ITERATIONS as usize;

/// Per-iteration constants.
///
/// WGSL twin: `AtrousParams` in `denoise.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct AtrousParams {
    /// Tap spacing in pixels (2^iteration).
    pub step: u32,
    /// Iteration index (0 also filters the direct light).
    pub iteration: u32,
    /// `ATROUS_FLAG_*` bits.
    pub flags: u32,
    /// Padding to 16 bytes.
    pub _pad: u32,
}

/// [`AtrousParams::flags`] bit: foliage pixels use the foliage edge stop
/// ([`crate::RenderSettings::foliage_filter`]). WGSL twin:
/// `ATROUS_FLAG_FOLIAGE` in `denoise.wgsl`.
pub const ATROUS_FLAG_FOLIAGE: u32 = 1;

const _: () = assert!(size_of::<AtrousParams>() == 16);

/// The à-trous pass. Bind groups are indexed `[parity][iteration][last]`.
#[derive(Debug)]
pub struct AtrousPass {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    params: Vec<wgpu::Buffer>,
    bind_groups: Vec<wgpu::BindGroup>,
    /// The flags last written to `params`.
    flags: u32,
}

fn group_index(parity: usize, iteration: usize, last: bool) -> usize {
    (parity * ITERS + iteration) * 2 + last as usize
}

impl AtrousPass {
    /// Group 2 layout; WGSL twin: the `atrous` bindings (32..=39) in
    /// `denoise.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::{load_entry as load, storage_write_entry as store};
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("atrous"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 32,
                    visibility: c,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<AtrousParams>() as u64),
                    },
                    count: None,
                },
                load(33, c, gbuffer::GEOMETRY_FORMAT),
                load(34, c, gbuffer::MOMENTS_FORMAT),
                load(35, c, gbuffer::LIGHT_FORMAT),
                store(36, gbuffer::LIGHT_FORMAT),
                load(37, c, gbuffer::LIGHT_FORMAT),
                store(38, gbuffer::LIGHT_FORMAT),
                store(39, gbuffer::LIGHT_FORMAT),
            ],
        })
    }

    fn create_bind_groups(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        params: &[wgpu::Buffer],
        g: &GBuffer,
    ) -> Vec<wgpu::BindGroup> {
        let mut groups = Vec::with_capacity(2 * ITERS * 2);
        for p in 0..2 {
            for (k, param) in params.iter().enumerate() {
                for last in [false, true] {
                    debug_assert_eq!(groups.len(), group_index(p, k, last));
                    let src = if k == 0 {
                        &g.indirect_history.view
                    } else {
                        &g.filter[(k - 1) % 2].view
                    };
                    let dst = if last {
                        &g.indirect_final.view
                    } else {
                        &g.filter[k % 2].view
                    };
                    let views = [
                        &g.geometry[p].view,
                        &g.moments[p].view,
                        src,
                        dst,
                        &g.direct_history[p].view,
                        &g.direct_final.view,
                        &g.indirect_feedback.view,
                    ];
                    let uniform = wgpu::BindGroupEntry {
                        binding: 32,
                        resource: param.as_entire_binding(),
                    };
                    groups.push(texture_bind_group(
                        device,
                        "atrous",
                        layout,
                        33,
                        &views,
                        &[uniform],
                    ));
                }
            }
        }
        groups
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
    ) -> Result<wgpu::ComputePipeline, ShaderError> {
        build_compute_entry(device, loader, SHADER, ENTRY, layouts, IMAGE_PASS_CONSTANTS)
    }

    /// Build the pipeline, the per-iteration constants, and bind the
    /// G-buffer.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let pipeline = Self::build(device, loader, &[Some(world), Some(frame), Some(&layout)])?;
        let params: Vec<wgpu::Buffer> = (0..ITERS as u32)
            .map(|k| {
                let buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("atrous params"),
                    size: size_of::<AtrousParams>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&buf, 0, bytemuck::bytes_of(&Self::params_for(k, 0)));
                buf
            })
            .collect();
        let bind_groups = Self::create_bind_groups(device, &layout, &params, g);
        Ok(Self {
            pipeline,
            layout,
            params,
            bind_groups,
            flags: 0,
        })
    }

    fn params_for(iteration: u32, flags: u32) -> AtrousParams {
        AtrousParams {
            step: 1 << iteration,
            iteration,
            flags,
            _pad: 0,
        }
    }

    /// Set the filter options for the next frames (writes the per-iteration
    /// constants only when they change).
    pub fn set_options(&mut self, queue: &wgpu::Queue, foliage_filter: bool) {
        let flags = if foliage_filter {
            ATROUS_FLAG_FOLIAGE
        } else {
            0
        };
        if flags == self.flags {
            return;
        }
        self.flags = flags;
        for (k, buf) in self.params.iter().enumerate() {
            queue.write_buffer(
                buf,
                0,
                bytemuck::bytes_of(&Self::params_for(k as u32, flags)),
            );
        }
    }

    /// Recompile; on error the old pipeline stays.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        self.pipeline = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout)],
        )?;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.bind_groups = Self::create_bind_groups(device, &self.layout, &self.params, g);
    }

    /// Record `iterations` filter iterations (at least one dispatch, which
    /// is a copy when `iterations` is 0) for frame parity `parity`, in one
    /// timed compute pass.
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes plus parity/iterations
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        size: glam::UVec2,
        parity: usize,
        iterations: u32,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let n = (iterations as usize).clamp(1, ITERS);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("atrous"),
            timestamp_writes: timestamps,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        let (x, y) = dispatch_size(size);
        for k in 0..n {
            let group = &self.bind_groups[group_index(parity & 1, k, k + 1 == n)];
            pass.set_bind_group(2, group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
    }
}
