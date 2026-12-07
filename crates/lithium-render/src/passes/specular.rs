//! GGX specular, timed pass "specular": the lighting pass's `specular`
//! entry traces one reflection ray per glossy pixel
//! (`lighting.wgsl`), then `specular.wgsl`'s
//! `specular_resolve` averages it over the pixel's plane and blends it with
//! a short reprojected history. The composite multiplies it by the lobe's
//! mean Fresnel (`shade.wgsl`). Both run as indirect dispatches
//! sized by `specular_args` from the primary pass's glossy flag
//! ([`GBuffer::glossy`]): a frame without glossy pixels dispatches nothing.

use crate::gbuffer::{self, GBuffer};
use crate::passes::lighting::LightingPass;
use crate::passes::{build_compute_entry, storage_entry, texture_bind_group};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the resolve.
pub const SHADER: &str = "specular.wgsl";

/// The specular resolve; one bind group per frame parity.
#[derive(Debug)]
pub struct SpecularPass {
    pipeline: wgpu::ComputePipeline,
    args_pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    args_layout: wgpu::BindGroupLayout,
    bind_groups: [wgpu::BindGroup; 2],
    /// Indirect dispatch arguments (`specular_args`).
    args: wgpu::Buffer,
    args_group: wgpu::BindGroup,
}

impl SpecularPass {
    /// Group 2 layout; WGSL twin: the bindings in `specular.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::{load_entry as load, storage_write_entry as store};
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("specular"),
            entries: &[
                load(0, c, gbuffer::DEPTH_FORMAT),
                load(1, c, gbuffer::NORMAL_MATERIAL_FORMAT),
                load(2, c, gbuffer::MOTION_FORMAT),
                load(3, c, gbuffer::GEOMETRY_FORMAT),
                load(4, c, gbuffer::LIGHT_FORMAT),
                load(5, c, gbuffer::LIGHT_FORMAT),
                store(6, gbuffer::LIGHT_FORMAT),
                store(7, gbuffer::LIGHT_FORMAT),
                load(10, c, gbuffer::LIGHT_FORMAT),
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
                &g.geometry[1 - p].view,
                &g.specular.view,
                &g.specular_history[1 - p].view,
                &g.specular_history[p].view,
                &g.specular_final.view,
            ];
            texture_bind_group(
                device,
                "specular",
                layout,
                0,
                &views,
                &[wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::TextureView(&g.direct.view),
                }],
            )
        })
    }

    fn create_args_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("specular_args"),
            entries: &[storage_entry(8, false, 4), storage_entry(9, false, 12)],
        })
    }

    fn create_args_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
        args: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("specular_args"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: g.glossy.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: args.as_entire_binding(),
                },
            ],
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        layouts: [&wgpu::BindGroupLayout; 2],
    ) -> Result<[wgpu::ComputePipeline; 2], ShaderError> {
        let b = |entry: &str, layout: &wgpu::BindGroupLayout| {
            build_compute_entry(
                device,
                loader,
                SHADER,
                entry,
                &[Some(world), Some(frame), Some(layout)],
                &[],
            )
        };
        Ok([
            b("specular_resolve", layouts[0])?,
            b("specular_args", layouts[1])?,
        ])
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
        let args_layout = Self::create_args_layout(device);
        let [pipeline, args_pipeline] =
            Self::build(device, loader, world, frame, [&layout, &args_layout])?;
        let bind_groups = Self::create_bind_groups(device, &layout, g);
        let args = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("specular args"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
            mapped_at_creation: false,
        });
        let args_group = Self::create_args_group(device, &args_layout, g, &args);
        Ok(Self {
            pipeline,
            args_pipeline,
            layout,
            args_layout,
            bind_groups,
            args,
            args_group,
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
        [self.pipeline, self.args_pipeline] = Self::build(
            device,
            loader,
            world,
            frame,
            [&self.layout, &self.args_layout],
        )?;
        Ok(())
    }

    /// Rebind after the G-buffers were recreated: `lighting` is the one
    /// the lighting passes bind, `full` the primary pass's, whose glossy
    /// flag gates the dispatch (at half-resolution lighting the two differ).
    pub fn resize(&mut self, device: &wgpu::Device, full: &GBuffer, lighting: &GBuffer) {
        self.bind_groups = Self::create_bind_groups(device, &self.layout, lighting);
        self.args_group = Self::create_args_group(device, &self.args_layout, full, &self.args);
    }

    /// Record the reflection rays (`lighting`'s `specular` entry, tracing
    /// variant `variant`) and the resolve for frame parity `parity` in one
    /// timed compute pass.
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: crate::passes::WorldGroups<'_>,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        lighting: &LightingPass,
        parity: usize,
        variant: usize,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("specular"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world.compute, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_pipeline(&self.args_pipeline);
        pass.set_bind_group(2, &self.args_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
        lighting.record_specular(&mut pass, world, sky, variant, &self.args);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(2, &self.bind_groups[parity & 1], &[]);
        pass.dispatch_workgroups_indirect(&self.args, 0);
    }
}
