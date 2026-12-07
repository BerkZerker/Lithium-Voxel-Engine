//! Short-range ambient occlusion, timed pass "ao" after the lighting pass:
//! the lighting pass's `ao` entry traces the rays
//! (`lighting_ao.wgsl`, short cosine rays at the surface's level)
//! into [`GBuffer::ao`], and `ao.wgsl`'s `ao_resolve` filters them
//! over the pixel's plane and accumulates them over frames into
//! [`GBuffer::ao_final`], which `shade.wgsl` multiplies into the indirect
//! light. Its own filter, not the GI's: the à-trous blurs contact darkness
//! away.

use crate::gbuffer::{self, GBuffer};
use crate::passes::lighting::LightingPass;
use crate::passes::{WorldGroups, build_compute_entry, dispatch_size, texture_bind_group};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the resolve.
pub const SHADER: &str = "ao.wgsl";

/// The AO resolve; one bind group per frame parity.
#[derive(Debug)]
pub struct AoPass {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    bind_groups: [wgpu::BindGroup; 2],
}

impl AoPass {
    /// Group 2 layout; WGSL twin: the bindings in `ao.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::{load_entry as load, storage_write_entry as store};
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ao"),
            entries: &[
                load(0, c, gbuffer::DEPTH_FORMAT),
                load(1, c, gbuffer::NORMAL_MATERIAL_FORMAT),
                load(2, c, gbuffer::MOTION_FORMAT),
                load(3, c, gbuffer::AO_FORMAT),
                load(4, c, gbuffer::AO_HISTORY_FORMAT),
                store(5, gbuffer::AO_HISTORY_FORMAT),
                store(6, gbuffer::AO_FORMAT),
            ],
        })
    }

    fn create_bind_groups(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> [wgpu::BindGroup; 2] {
        [0usize, 1].map(|p| {
            let views = [
                &g.depth.view,
                &g.normal_material.view,
                &g.motion.view,
                &g.ao.view,
                &g.ao_history[1 - p].view,
                &g.ao_history[p].view,
                &g.ao_final.view,
            ];
            texture_bind_group(device, "ao", layout, 0, &views, &[])
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::ComputePipeline, ShaderError> {
        build_compute_entry(
            device,
            loader,
            SHADER,
            "ao_resolve",
            &[Some(world), Some(frame), Some(layout)],
            &[],
        )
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
        let pipeline = Self::build(device, loader, world, frame, &layout)?;
        let bind_groups = Self::create_bind_groups(device, &layout, g);
        Ok(Self {
            pipeline,
            layout,
            bind_groups,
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
        self.pipeline = Self::build(device, loader, world, frame, &self.layout)?;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.bind_groups = Self::create_bind_groups(device, &self.layout, g);
    }

    /// Record the AO rays (`lighting`'s `ao` entry, tracing variant
    /// `variant`) and the resolve for frame parity `parity` over `size`
    /// pixels in one timed compute pass.
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: WorldGroups<'_>,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        lighting: &LightingPass,
        size: glam::UVec2,
        parity: usize,
        variant: usize,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("ao"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world.compute, &[]);
        pass.set_bind_group(1, frame, &[]);
        lighting.record_ao(&mut pass, world, sky, variant, size);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(2, &self.bind_groups[parity & 1], &[]);
        let (x, y) = dispatch_size(size);
        pass.dispatch_workgroups(x, y, 1);
    }
}
