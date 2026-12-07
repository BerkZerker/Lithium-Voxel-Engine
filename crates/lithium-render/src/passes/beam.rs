//! Beam pre-pass (`beam.wgsl`): one conservative start distance per
//! [`BEAM_TILE`] x [`BEAM_TILE`] pixel tile, from a cone march that encloses
//! every pixel ray of the tile. The primary pass skips the chunks and
//! bricks that end before it; hits are unchanged (ARCHITECTURE §7 step 0).

use crate::gbuffer::{self, GBuffer};
use crate::passes::{WORKGROUP, build_compute, texture_bind_group};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "beam.wgsl";

/// Pixels per tile edge. WGSL twins: `BEAM_TILE` in `beam.wgsl`,
/// `BEAM_TILE_PX` in `primary.wgsl`.
pub const BEAM_TILE: u32 = 8;

/// Tiles covering `size` pixels.
pub fn tile_count(size: glam::UVec2) -> glam::UVec2 {
    (size + glam::UVec2::splat(BEAM_TILE - 1)) / BEAM_TILE
}

/// The beam pre-pass.
#[derive(Debug)]
pub struct BeamPass {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
}

impl BeamPass {
    /// Group 2 layout: the tile texture, written.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("beam"),
            entries: &[gbuffer::storage_write_entry(0, gbuffer::BEAM_FORMAT)],
        })
    }

    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> wgpu::BindGroup {
        texture_bind_group(device, "beam", layout, 0, &[&g.beam.view], &[])
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
    ) -> Result<wgpu::ComputePipeline, ShaderError> {
        build_compute(device, loader, SHADER, layouts, &[])
    }

    /// Build the pipeline and bind the tile texture.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let pipeline = Self::build(device, loader, &[Some(world), Some(frame), Some(&layout)])?;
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
        self.pipeline = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout)],
        )?;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.bind_group = Self::create_bind_group(device, &self.layout, g);
    }

    /// Record the pass over the tiles of `size` pixels. Without `enabled`
    /// the pass is empty (the primary pass then ignores the tile texture);
    /// the caller then passes no timestamps (an empty pass writes zeros on
    /// Metal) and the timer reports 0 ms for it.
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        size: glam::UVec2,
        enabled: bool,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("beam"),
            timestamp_writes: timestamps,
        });
        if !enabled {
            return;
        }
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, &self.bind_group, &[]);
        let tiles = tile_count(size);
        let groups = (tiles.x.div_ceil(WORKGROUP), tiles.y.div_ceil(WORKGROUP));
        pass.set_pipeline(&self.pipeline);
        pass.dispatch_workgroups(groups.0, groups.1, 1);
    }
}
