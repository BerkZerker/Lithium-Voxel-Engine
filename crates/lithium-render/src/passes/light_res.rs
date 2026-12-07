//! Half-resolution lighting (lighting-math "Half-resolution lighting"). At
//! [`RenderSettings::lighting_scale`] 0.5 the lighting side of the frame
//! (lighting, emissive light, the light pages' samples, AO, history mip,
//! temporal, à-trous, specular) runs on a second [`GBuffer`] at half the internal
//! size per axis, bound with a frame group of its own whose camera
//! ([`CameraUniform::for_lighting`]) traces each lighting pixel along the ray of
//! the internal pixel at twice its coordinates. The primary pass fills that
//! G-buffer ([`crate::settings::FRAME_FLAG_LIGHT_HALF`], the gather pass of round
//! 1 folded in); `upsample.wgsl` `upsample` writes the internal finals from the
//! lighting ones, guided by the internal G-buffer, before the fog and the
//! composite, adding the internal-resolution sun (`lighting.wgsl` `main_full`)
//! under [`crate::settings::FRAME_FLAG_DIRECT_FULL`]. At scale 1 none of this
//! exists and the frame is the full-resolution one.
//!
//! [`RenderSettings::lighting_scale`]: crate::RenderSettings::lighting_scale

use glam::UVec2;

use crate::camera::CameraUniform;
use crate::gbuffer::{self, GBuffer};
use crate::passes::{build_compute_entry, dispatch_size};
use crate::settings::{
    FRAME_FLAG_CHECKER_SPACE, FRAME_FLAG_LIGHT_CHECKER, FRAME_FLAG_LIGHT_HALF, FrameUniform,
};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the upsample entry.
pub const SHADER: &str = "upsample.wgsl";

/// The lighting G-buffer, its frame group and the upsample pass.
#[derive(Debug)]
pub struct LightRes {
    camera_buf: wgpu::Buffer,
    frame_buf: wgpu::Buffer,
    frame_group: wgpu::BindGroup,
    /// Entries `upsample` (2x2 blocks) and `upsample_checker`.
    upsample: [wgpu::ComputePipeline; 2],
    upsample_layout: wgpu::BindGroupLayout,
    /// Present while lighting runs below the internal resolution.
    active: Option<Active>,
}

#[derive(Debug)]
struct Active {
    gbuffer: GBuffer,
    upsample: wgpu::BindGroup,
    /// The lighting checker (lighting pixel p is internal pixel
    /// (2 p.x + (p.y & 1), p.y)) rather than 2x2 blocks.
    checker: bool,
}

impl LightRes {
    /// Group 2 layout; WGSL twin: the bindings of `upsample.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::{load_entry as load, storage_write_entry as store};
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("upsample"),
            entries: &[
                load(0, c, gbuffer::DEPTH_FORMAT),
                load(1, c, gbuffer::NORMAL_MATERIAL_FORMAT),
                load(2, c, gbuffer::DEPTH_FORMAT),
                load(3, c, gbuffer::NORMAL_MATERIAL_FORMAT),
                load(4, c, gbuffer::LIGHT_FORMAT),
                load(5, c, gbuffer::LIGHT_FORMAT),
                load(6, c, gbuffer::LIGHT_FORMAT),
                load(7, c, gbuffer::AO_FORMAT),
                store(8, gbuffer::LIGHT_FORMAT),
                store(9, gbuffer::LIGHT_FORMAT),
                store(10, gbuffer::LIGHT_FORMAT),
                store(11, gbuffer::AO_FORMAT),
                load(12, c, gbuffer::LIGHT_FORMAT),
            ],
        })
    }

    fn group(
        device: &wgpu::Device,
        label: &str,
        layout: &wgpu::BindGroupLayout,
        views: &[(u32, &wgpu::TextureView)],
    ) -> wgpu::BindGroup {
        let entries: Vec<wgpu::BindGroupEntry> = views
            .iter()
            .map(|&(binding, v)| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(v),
            })
            .collect();
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &entries,
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<[wgpu::ComputePipeline; 2], ShaderError> {
        let entry = |name| {
            build_compute_entry(
                device,
                loader,
                SHADER,
                name,
                &[Some(world), Some(frame), Some(layout)],
                &[],
            )
        };
        Ok([entry("upsample")?, entry("upsample_checker")?])
    }

    /// Build the pipeline and the lighting frame group (inactive until
    /// [`Self::resize`] gets a lighting size below the internal one).
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<Self, ShaderError> {
        let upsample_layout = Self::create_layout(device);
        let upsample = Self::build(device, loader, world, frame, &upsample_layout)?;
        let uniform = |label, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let camera_buf = uniform("lighting camera", size_of::<CameraUniform>());
        let frame_buf = uniform("lighting frame", size_of::<FrameUniform>());
        let frame_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lighting frame"),
            layout: frame,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: frame_buf.as_entire_binding(),
                },
            ],
        });
        Ok(Self {
            camera_buf,
            frame_buf,
            frame_group,
            upsample,
            upsample_layout,
            active: None,
        })
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        self.upsample = Self::build(device, loader, world, frame, &self.upsample_layout)?;
        Ok(())
    }

    /// Light at `light` pixels for the internal G-buffer `full`, in 2x2
    /// blocks or with `checker` the lighting checker: inactive (and the
    /// lighting G-buffer freed) when `light` is its size.
    pub fn resize(&mut self, device: &wgpu::Device, full: &GBuffer, light: UVec2, checker: bool) {
        if light == full.size {
            self.active = None;
            return;
        }
        let g = GBuffer::new(device, light, light);
        let upsample = Self::group(
            device,
            "upsample",
            &self.upsample_layout,
            &[
                (0, &full.depth.view),
                (1, &full.normal_material.view),
                (2, &g.depth.view),
                (3, &g.normal_material.view),
                (4, &g.direct_final.view),
                (5, &g.indirect_final.view),
                (6, &g.specular_final.view),
                (7, &g.ao_final.view),
                (8, &full.direct_final.view),
                (9, &full.indirect_final.view),
                (10, &full.specular_final.view),
                (11, &full.ao_final.view),
                (12, &full.direct.view),
            ],
        );
        self.active = Some(Active {
            gbuffer: g,
            upsample,
            checker,
        });
    }

    /// Whether lighting runs in the lighting checker.
    pub fn checker(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.checker)
    }

    /// The lighting size, if lighting runs below the internal resolution.
    pub fn size(&self) -> Option<UVec2> {
        self.active.as_ref().map(|a| a.gbuffer.size)
    }

    /// The G-buffer the lighting passes bind: the lighting one, else `full`.
    pub fn gbuffer<'a>(&'a self, full: &'a GBuffer) -> &'a GBuffer {
        self.active.as_ref().map_or(full, |a| &a.gbuffer)
    }

    /// The frame group the lighting passes bind: the lighting one, else
    /// `full`.
    pub fn frame_group<'a>(&'a self, full: &'a wgpu::BindGroup) -> &'a wgpu::BindGroup {
        if self.active.is_some() {
            &self.frame_group
        } else {
            full
        }
    }

    /// Write the lighting camera and frame uniforms from this frame's
    /// (`full`: the internal size).
    pub fn write_uniforms(
        &self,
        queue: &wgpu::Queue,
        camera: &CameraUniform,
        frame: &FrameUniform,
        full: UVec2,
    ) {
        let Some(light) = self.size() else {
            return;
        };
        let mut fu = *frame;
        fu.internal_size = light.to_array();
        fu.flags &= !(FRAME_FLAG_LIGHT_CHECKER | FRAME_FLAG_LIGHT_HALF);
        // The checker keeps the internal camera; frame.wgsl view_pixel
        // maps its pixels.
        let cam = if self.checker() {
            fu.flags |= FRAME_FLAG_CHECKER_SPACE;
            *camera
        } else {
            camera.for_lighting(full, light)
        };
        queue.write_buffer(&self.camera_buf, 0, bytemuck::bytes_of(&cam));
        queue.write_buffer(&self.frame_buf, 0, bytemuck::bytes_of(&fu));
    }

    /// Record `upsample` (after the specular pass) at internal size
    /// `full` with the internal frame group `frame`, if active.
    pub fn record_upsample(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        full: UVec2,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let Some(a) = &self.active else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("upsample"),
            timestamp_writes: timestamps,
        });
        pass.set_pipeline(&self.upsample[a.checker as usize]);
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, &a.upsample, &[]);
        let (x, y) = dispatch_size(full);
        pass.dispatch_workgroups(x, y, 1);
    }
}
