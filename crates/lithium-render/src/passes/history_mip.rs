//! History mip chain (`history_mip.wgsl`): three levels of this
//! frame's raw indirect light with depth, reduced in one dispatch. The
//! temporal pass reads them to give freshly disoccluded pixels the local
//! mean of 4 to 64 bounce samples instead of their single sample (lighting
//! step 2). Recorded inside the temporal pass's timed compute pass
//! ([`super::temporal::TemporalPass::record`]).

use crate::gbuffer::{self, GBuffer};
use crate::passes::{build_compute, texture_bind_group};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "history_mip.wgsl";

/// Pixels per workgroup edge: an 8x8 workgroup reduces 16x16 pixels
/// (WGSL twin: the fixed `@workgroup_size(8, 8)` and `GROUP` in
/// [`SHADER`]).
pub const PIXELS_PER_GROUP: u32 = 16;

/// The history mip pass.
#[derive(Debug)]
pub struct HistoryMipPass {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
}

impl HistoryMipPass {
    /// Group 2 layout; WGSL twin: the bindings in `history_mip.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::{load_entry as load, storage_write_entry as store};
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("history_mip"),
            entries: &[
                load(0, c, gbuffer::DEPTH_FORMAT),
                load(1, c, gbuffer::NORMAL_MATERIAL_FORMAT),
                load(2, c, gbuffer::LIGHT_FORMAT),
                store(3, gbuffer::HISTORY_MIP_FORMAT),
                store(4, gbuffer::HISTORY_MIP_FORMAT),
                store(5, gbuffer::HISTORY_MIP_FORMAT),
                store(6, gbuffer::HISTORY_MOMENT_FORMAT),
            ],
        })
    }

    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> wgpu::BindGroup {
        let views = [
            &g.depth.view,
            &g.normal_material.view,
            &g.indirect.view,
            &g.history_mip[0].view,
            &g.history_mip[1].view,
            &g.history_mip[2].view,
            &g.history_moment.view,
        ];
        texture_bind_group(device, "history_mip", layout, 0, &views, &[])
    }

    /// Build the pipeline and bind the G-buffer.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let pipeline = build_compute(
            device,
            loader,
            SHADER,
            &[Some(world), Some(frame), Some(&layout)],
            &[],
        )?;
        let bind_group = Self::create_bind_group(device, &layout, g);
        Ok(Self {
            pipeline,
            layout,
            bind_group,
        })
    }

    /// Recompile; on error the old pipeline stays.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        self.pipeline = build_compute(
            device,
            loader,
            SHADER,
            &[Some(world), Some(frame), Some(&self.layout)],
            &[],
        )?;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.bind_group = Self::create_bind_group(device, &self.layout, g);
    }

    /// Dispatch the reduction of a `size` image into `pass` (groups 0
    /// and 1 already set).
    pub fn dispatch(&self, pass: &mut wgpu::ComputePass<'_>, size: glam::UVec2) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.dispatch_workgroups(
            size.x.div_ceil(PIXELS_PER_GROUP),
            size.y.div_ceil(PIXELS_PER_GROUP),
            1,
        );
    }
}
