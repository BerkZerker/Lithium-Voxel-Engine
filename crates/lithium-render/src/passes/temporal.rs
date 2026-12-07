//! Temporal accumulation (`denoise.wgsl`, entry `temporal`):
//! reprojects last frame's history with the motion vectors (a 3x3 search
//! when the bilinear footprint fails), rejects it on depth/normal mismatch,
//! blends this frame's raw lighting in, and lets young pixels lean on the
//! history mip chain; translucent pixels (the `TRACE_TRANSLUCENT` variant)
//! keep a short history of their light and a geometry marker that keeps
//! them out of the à-trous filter. The timed pass also runs the history mip
//! reduction ([`HistoryMipPass`]) first.

use crate::gbuffer::{self, GBuffer};
use crate::passes::history_mip::HistoryMipPass;
use crate::passes::{
    IMAGE_PASS_CONSTANTS, TRANSLUCENT_CONSTANT, build_compute_entry, dispatch_size,
    texture_bind_group,
};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "denoise.wgsl";
/// Entry point in [`SHADER`].
pub const ENTRY: &str = "temporal";

/// The temporal pass; one bind group per frame parity (which history
/// slot is read and which is written).
#[derive(Debug)]
pub struct TemporalPass {
    /// Without and with translucent pixels (`TRACE_TRANSLUCENT`).
    pipelines: [wgpu::ComputePipeline; 2],
    layout: wgpu::BindGroupLayout,
    bind_groups: [wgpu::BindGroup; 2],
}

impl TemporalPass {
    /// Group 2 layout; WGSL twin: the `temporal` bindings (0..=16) in
    /// `denoise.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("temporal"),
            entries: &Self::layout_entries(),
        })
    }

    /// The entries of the group 2 layout (static, so the binding budget
    /// test can count them without a device).
    pub(crate) fn layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::{load_entry as load, storage_write_entry as store};
        let entries = vec![
            load(0, c, gbuffer::DEPTH_FORMAT),
            load(1, c, gbuffer::NORMAL_MATERIAL_FORMAT),
            load(2, c, gbuffer::MOTION_FORMAT),
            load(3, c, gbuffer::LIGHT_FORMAT),
            load(4, c, gbuffer::LIGHT_FORMAT),
            load(5, c, gbuffer::LIGHT_FORMAT),
            load(6, c, gbuffer::LIGHT_FORMAT),
            load(7, c, gbuffer::MOMENTS_FORMAT),
            load(8, c, gbuffer::GEOMETRY_FORMAT),
            store(9, gbuffer::LIGHT_FORMAT),
            store(10, gbuffer::LIGHT_FORMAT),
            store(11, gbuffer::MOMENTS_FORMAT),
            store(12, gbuffer::GEOMETRY_FORMAT),
            load(13, c, gbuffer::HISTORY_MIP_FORMAT),
            load(14, c, gbuffer::HISTORY_MIP_FORMAT),
            load(15, c, gbuffer::HISTORY_MIP_FORMAT),
            load(16, c, gbuffer::HISTORY_MOMENT_FORMAT),
            load(17, c, gbuffer::LIGHT_FORMAT),
        ];
        entries
    }

    fn create_bind_groups(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> [wgpu::BindGroup; 2] {
        [0usize, 1].map(|p| {
            let prev = 1 - p;
            let views = [
                &g.depth.view,
                &g.normal_material.view,
                &g.motion.view,
                &g.direct.view,
                &g.indirect.view,
                &g.direct_history[prev].view,
                &g.indirect_feedback.view,
                &g.moments[prev].view,
                &g.geometry[prev].view,
                &g.direct_history[p].view,
                &g.indirect_history.view,
                &g.moments[p].view,
                &g.geometry[p].view,
                &g.history_mip[0].view,
                &g.history_mip[1].view,
                &g.history_mip[2].view,
                &g.history_moment.view,
                &g.emissive.view,
            ];
            texture_bind_group(device, "temporal", layout, 0, &views, &[])
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
    ) -> Result<[wgpu::ComputePipeline; 2], ShaderError> {
        let mut translucent = IMAGE_PASS_CONSTANTS.to_vec();
        translucent.push(TRANSLUCENT_CONSTANT);
        Ok([
            build_compute_entry(device, loader, SHADER, ENTRY, layouts, IMAGE_PASS_CONSTANTS)?,
            build_compute_entry(device, loader, SHADER, ENTRY, layouts, &translucent)?,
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
        let pipelines = Self::build(device, loader, &[Some(world), Some(frame), Some(&layout)])?;
        let bind_groups = Self::create_bind_groups(device, &layout, g);
        Ok(Self {
            pipelines,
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
        self.pipelines = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout)],
        )?;
        Ok(())
    }

    /// Rebind after the G-buffer was recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.bind_groups = Self::create_bind_groups(device, &self.layout, g);
    }

    /// Record the pass for frame parity `parity` (0 or 1): the history
    /// mip reduction `mip`, then the temporal dispatch, in one timed
    /// compute pass; `translucent`: the world mirror holds translucent
    /// voxels (use the variant that handles their pixels).
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes plus the mip pass
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        size: glam::UVec2,
        parity: usize,
        mip: &HistoryMipPass,
        translucent: bool,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("temporal"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        mip.dispatch(&mut pass, size);
        pass.set_pipeline(&self.pipelines[translucent as usize]);
        pass.set_bind_group(2, &self.bind_groups[parity & 1], &[]);
        let (x, y) = dispatch_size(size);
        pass.dispatch_workgroups(x, y, 1);
    }
}
