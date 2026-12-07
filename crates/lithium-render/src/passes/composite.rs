//! Composite pass: fullscreen triangle to the output (`composite.wgsl`):
//! exposure, tone map, debug views. Binds the exposure pass's uniform and
//! state (`passes::exposure`).

use crate::gbuffer::{self, GBuffer};
use crate::passes::exposure::{EXPOSURE_STATE_BYTES, ExposurePass, ExposureUniform};
use crate::passes::texture_bind_group;
use crate::shader::{ShaderError, ShaderLoader, validated, wgsl_module};

/// Shader file of this pass.
pub const SHADER: &str = "composite.wgsl";

/// Tonemap + debug views into the surface or offscreen texture.
#[derive(Debug)]
pub struct CompositePass {
    pipeline: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    bind_groups: [wgpu::BindGroup; 2],
    /// The exposure uniform and state buffers (bindings 11 and 12).
    exposure: [wgpu::Buffer; 2],
    /// The spray pass's index and colour buffers (bindings 14 and 15).
    spray: [wgpu::Buffer; 2],
}

impl CompositePass {
    /// Group 2 layout; WGSL twin: the bindings in `composite.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let f = wgpu::ShaderStages::FRAGMENT;
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite"),
            entries: &[
                gbuffer::load_entry(0, f, gbuffer::ALBEDO_FORMAT),
                gbuffer::load_entry(1, f, gbuffer::LIGHT_FORMAT),
                gbuffer::load_entry(2, f, gbuffer::LIGHT_FORMAT),
                gbuffer::load_entry(3, f, gbuffer::NORMAL_MATERIAL_FORMAT),
                gbuffer::load_entry(4, f, gbuffer::DEPTH_FORMAT),
                gbuffer::load_entry(5, f, gbuffer::DEBUG_FORMAT),
                gbuffer::load_entry(6, f, gbuffer::LIGHT_FORMAT),
                gbuffer::load_entry(7, f, gbuffer::LIGHT_FORMAT),
                gbuffer::load_entry(8, f, gbuffer::MOMENTS_FORMAT),
                gbuffer::load_entry(9, f, gbuffer::MOTION_FORMAT),
                gbuffer::load_entry(10, f, gbuffer::LIGHT_FORMAT),
                gbuffer::volume_entry(20, f),
                gbuffer::load_entry(21, f, gbuffer::LIGHT_FORMAT),
                gbuffer::load_entry(22, f, gbuffer::LIGHT_FORMAT),
                gbuffer::load_entry(23, f, gbuffer::AO_FORMAT),
                gbuffer::filtered_entry(24, f),
                gbuffer::load_entry(13, f, gbuffer::TAA_FORMAT),
                wgpu::BindGroupLayoutEntry {
                    binding: 14,
                    visibility: f,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(4),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 15,
                    visibility: f,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 11,
                    visibility: f,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<ExposureUniform>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 12,
                    visibility: f,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(EXPOSURE_STATE_BYTES),
                    },
                    count: None,
                },
            ],
        })
    }

    /// One bind group per frame parity (which moments slot is current).
    fn create_bind_groups(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
        lg: &GBuffer,
        [uniform, state]: &[wgpu::Buffer; 2],
        [spray_index, spray_color]: &[wgpu::Buffer; 2],
    ) -> [wgpu::BindGroup; 2] {
        [0usize, 1].map(|p| {
            let views = [
                &g.albedo.view,
                &g.direct_final.view,
                &g.indirect_final.view,
                &g.normal_material.view,
                &g.depth.view,
                &g.debug.view,
                &lg.direct.view,
                &lg.indirect.view,
                &lg.moments[p].view,
                &g.motion.view,
                &lg.indirect_history.view,
            ];
            let buffers = [
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 12,
                    resource: state.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 20,
                    resource: wgpu::BindingResource::TextureView(&g.fog_integrated.view),
                },
                wgpu::BindGroupEntry {
                    binding: 21,
                    resource: wgpu::BindingResource::TextureView(&g.specular_final.view),
                },
                wgpu::BindGroupEntry {
                    binding: 22,
                    resource: wgpu::BindingResource::TextureView(&g.clouds.view),
                },
                wgpu::BindGroupEntry {
                    binding: 23,
                    resource: wgpu::BindingResource::TextureView(&g.ao_final.view),
                },
                wgpu::BindGroupEntry {
                    binding: 24,
                    resource: wgpu::BindingResource::TextureView(&g.bloom_up[0].view),
                },
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: wgpu::BindingResource::TextureView(&g.taa_history[p].view),
                },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: spray_index.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: spray_color.as_entire_binding(),
                },
            ];
            texture_bind_group(device, "composite", layout, 0, &views, &buffers)
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
        format: wgpu::TextureFormat,
    ) -> Result<wgpu::RenderPipeline, ShaderError> {
        Self::build_variant(device, loader, layouts, format, &[])
    }

    fn build_variant(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
        format: wgpu::TextureFormat,
        constants: &[(&str, f64)],
    ) -> Result<wgpu::RenderPipeline, ShaderError> {
        let source = loader.load(SHADER)?;
        validated(device, SHADER, || {
            let module = wgsl_module(device, SHADER, None, source.clone());
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(SHADER),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(SHADER),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: loader.pipeline_cache(),
            })
        })
    }

    /// Build the pipeline for output `format` and bind the G-buffer and
    /// `exposure`'s buffers.
    #[allow(clippy::too_many_arguments)] // reason: the shared layouts plus the G-buffer, exposure and format
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        g: &GBuffer,
        exposure: &ExposurePass,
        spray: &crate::passes::spray::SprayPass,
        format: wgpu::TextureFormat,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let pipeline = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&layout), Some(sky)],
            format,
        )?;
        let exposure = [exposure.uniform().clone(), exposure.state().clone()];
        let spray = [spray.index.clone(), spray.color.clone()];
        let bind_groups = Self::create_bind_groups(device, &layout, g, g, &exposure, &spray);
        Ok(Self {
            pipeline,
            format,
            layout,
            bind_groups,
            exposure,
            spray,
        })
    }

    /// Output format the pipeline was built for.
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Recompile (optionally for a new output format); on error the old
    /// pipeline stays.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
    ) -> Result<(), ShaderError> {
        self.pipeline = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout), Some(sky)],
            format,
        )?;
        self.format = format;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated; `lg`: the lighting
    /// G-buffer, whose raw and history textures the debug views show.
    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        g: &GBuffer,
        lg: &GBuffer,
        spray: &crate::passes::spray::SprayPass,
    ) {
        self.spray = [spray.index.clone(), spray.color.clone()];
        self.bind_groups =
            Self::create_bind_groups(device, &self.layout, g, lg, &self.exposure, &self.spray);
    }

    /// Record the pass into `target` for frame parity `parity`.
    #[allow(clippy::too_many_arguments)] // reason: the shared bind groups plus the target and parity
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        target: &wgpu::TextureView,
        parity: usize,
        timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: timestamps,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, &self.bind_groups[parity & 1], &[]);
        pass.set_bind_group(3, sky, &[]);
        pass.draw(0..3, 0..1);
    }
}
