//! Temporal anti-aliasing (`taa.wgsl`), timed pass "taa" after the
//! exposure pass: the camera jitters by a Halton (2, 3) sub-pixel offset per
//! frame ([`crate::camera::taa_jitter`]), and this pass blends each frame's
//! display-referred colour with the reprojected, neighbourhood-clipped
//! history into [`GBuffer::taa_history`], which the composite shows.

use crate::gbuffer::{self, GBuffer};
use crate::passes::exposure::{EXPOSURE_STATE_BYTES, ExposurePass, ExposureUniform};
use crate::passes::{build_compute_entry, texture_bind_group};

/// Edge of the TAA workgroup (`taa.wgsl`'s `@workgroup_size`): 16x16 pixels
/// share an 18x18 tile of this frame's colours, 1.27 colour evaluations per
/// pixel against 1.56 for 8x8 tiles (16 % faster).
pub const TAA_WORKGROUP: u32 = 16;
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "taa.wgsl";

/// The TAA pass; one bind group per frame parity.
#[derive(Debug)]
pub struct TaaPass {
    /// `taa`, and the upscaling pair `taa_current`, `taau`.
    pipelines: [wgpu::ComputePipeline; 3],
    layouts: [wgpu::BindGroupLayout; 3],
    /// Per entry, per frame parity.
    bind_groups: [[wgpu::BindGroup; 2]; 3],
    exposure: [wgpu::Buffer; 2],
}

/// The entries of `taa.wgsl`, in the order of [`TaaPass`]'s arrays, and
/// the extra binding each one's layout adds: the internal colour written
/// (16) or read (17).
const ENTRIES: [&str; 3] = ["taa", "taa_current", "taau"];

impl TaaPass {
    /// Group 2 layout; WGSL twin: the bindings of `taa.wgsl` and
    /// the `shade.wgsl` ones it includes.
    fn create_layout(device: &wgpu::Device, entry: usize) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::load_entry as load;
        let [s0, s1, s2, s3, s4, s20, s21, s22, s23] = gbuffer::shade_entries(c);
        let buffer = |binding, ty, size| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: c,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let extra = match entry {
            1 => vec![gbuffer::storage_write_entry(16, gbuffer::TAA_FORMAT)],
            2 => vec![load(17, c, gbuffer::TAA_FORMAT)],
            _ => Vec::new(),
        };
        let base = [
            s0,
            s1,
            s2,
            s3,
            s4,
            s20,
            s21,
            s22,
            s23,
            gbuffer::filtered_entry(24, c),
            gbuffer::scene_entry(c),
            buffer(
                11,
                wgpu::BufferBindingType::Uniform,
                size_of::<ExposureUniform>() as u64,
            ),
            buffer(
                12,
                wgpu::BufferBindingType::Storage { read_only: true },
                EXPOSURE_STATE_BYTES,
            ),
            load(13, c, gbuffer::MOTION_FORMAT),
            wgpu::BindGroupLayoutEntry {
                binding: 14,
                visibility: c,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            gbuffer::storage_write_entry(15, gbuffer::TAA_FORMAT),
        ];
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(ENTRIES[entry]),
            entries: &[base.to_vec(), extra].concat(),
        })
    }

    fn create_bind_groups(
        device: &wgpu::Device,
        layouts: &[wgpu::BindGroupLayout; 3],
        g: &GBuffer,
        exposure: &[wgpu::Buffer; 2],
    ) -> [[wgpu::BindGroup; 2]; 3] {
        [0usize, 1, 2]
            .map(|e| Self::entry_bind_groups(device, e, &layouts[e], g, &g.taa_history, exposure))
    }

    fn entry_bind_groups(
        device: &wgpu::Device,
        entry: usize,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
        history: &[gbuffer::Target; 2],
        [uniform, state]: &[wgpu::Buffer; 2],
    ) -> [wgpu::BindGroup; 2] {
        [0usize, 1].map(|p| {
            fn view(binding: u32, v: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
                wgpu::BindGroupEntry {
                    binding,
                    resource: wgpu::BindingResource::TextureView(v),
                }
            }
            let mut entries = g.shade_bindings().to_vec();
            entries.extend([view(24, &g.bloom_up[0].view), g.scene_binding()]);
            texture_bind_group(
                device,
                "taa",
                layout,
                0,
                &[],
                &[
                    entries,
                    vec![
                        wgpu::BindGroupEntry {
                            binding: 11,
                            resource: uniform.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 12,
                            resource: state.as_entire_binding(),
                        },
                        view(13, &g.motion.view),
                        view(14, &history[1 - p].view),
                        view(15, &history[p].view),
                    ],
                    match entry {
                        1 => vec![view(16, &g.taa_current.view)],
                        2 => vec![view(17, &g.taa_current.view)],
                        _ => Vec::new(),
                    },
                ]
                .concat(),
            )
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        layouts: &[wgpu::BindGroupLayout; 3],
    ) -> Result<[wgpu::ComputePipeline; 3], ShaderError> {
        let build = |e: usize| {
            let groups = [Some(world), Some(frame), Some(&layouts[e]), Some(sky)];
            build_compute_entry(device, loader, SHADER, ENTRIES[e], &groups, &[])
        };
        Ok([build(0)?, build(1)?, build(2)?])
    }

    /// Build the pipeline and bind the G-buffer and the exposure buffers.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        g: &GBuffer,
        exposure: &ExposurePass,
    ) -> Result<Self, ShaderError> {
        let layouts = [0, 1, 2].map(|e| Self::create_layout(device, e));
        let pipelines = Self::build(device, loader, world, frame, sky, &layouts)?;
        let exposure = [exposure.uniform().clone(), exposure.state().clone()];
        let bind_groups = Self::create_bind_groups(device, &layouts, g, &exposure);
        Ok(Self {
            pipelines,
            layouts,
            bind_groups,
            exposure,
        })
    }

    /// Recompile; on error the old pipeline stays.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        self.pipelines = Self::build(device, loader, world, frame, sky, &self.layouts)?;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.bind_groups = Self::create_bind_groups(device, &self.layouts, g, &self.exposure);
    }

    /// Bind groups of the plain `taa` entry over `history` (a pair of
    /// internal-size [`gbuffer::TAA_FORMAT`] targets) instead of the
    /// output-size TAA history: a spatial upscaler's anti-aliased input
    /// (`crate::upscale::fsr1`), by frame parity.
    pub fn internal_groups(
        &self,
        device: &wgpu::Device,
        g: &GBuffer,
        history: &[gbuffer::Target; 2],
    ) -> [wgpu::BindGroup; 2] {
        Self::entry_bind_groups(device, 0, &self.layouts[0], g, history, &self.exposure)
    }

    /// Record the plain `taa` entry at the internal resolution `size` with
    /// `groups` ([`TaaPass::internal_groups`]) for frame parity `parity`.
    #[allow(clippy::too_many_arguments)] // reason: mirrors `record`
    pub fn record_internal(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        size: glam::UVec2,
        groups: &[wgpu::BindGroup; 2],
        parity: usize,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("taa internal"),
            timestamp_writes: None,
        });
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(3, sky, &[]);
        pass.set_pipeline(&self.pipelines[0]);
        pass.set_bind_group(2, &groups[parity & 1], &[]);
        pass.dispatch_workgroups(
            size.x.div_ceil(TAA_WORKGROUP),
            size.y.div_ceil(TAA_WORKGROUP),
            1,
        );
    }

    /// Record the pass for frame parity `parity` over `size` internal
    /// pixels; below the `output` size, the upscaling pair.
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        size: glam::UVec2,
        output: glam::UVec2,
        parity: usize,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("taa"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(3, sky, &[]);
        if output != size {
            for (e, s) in [(1, size), (2, output)] {
                pass.set_pipeline(&self.pipelines[e]);
                pass.set_bind_group(2, &self.bind_groups[e][parity & 1], &[]);
                let (x, y) = crate::passes::dispatch_size(s);
                pass.dispatch_workgroups(x, y, 1);
            }
            return;
        }
        pass.set_pipeline(&self.pipelines[0]);
        pass.set_bind_group(2, &self.bind_groups[0][parity & 1], &[]);
        pass.dispatch_workgroups(
            size.x.div_ceil(TAA_WORKGROUP),
            size.y.div_ceil(TAA_WORKGROUP),
            1,
        );
    }
}
