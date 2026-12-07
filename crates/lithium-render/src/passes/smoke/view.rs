//! The smoke volume's view (`smoke_view.wgsl`: half resolution, then a
//! depth-aware resolve): entry `smoke_view` walks one ray per 2x2 internal
//! pixels into the half-resolution light and depth, entry `smoke_resolve`
//! blends each internal pixel's half-resolution neighbours of its depth
//! over the resolved clouds into `GBuffer::clouds`.

use glam::UVec2;

use super::{BRICK_BYTES, C, META_WORDS, bind};
use crate::gbuffer::{self, GBuffer, Target};
use crate::passes::clouds::CloudPass;

/// Format of the half-resolution smoke (rgb light, a transmittance).
const HALF_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Format of the half-resolution depth (the walk's clip).
const HALF_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// The half-resolution size of an internal image of `size` pixels
/// (WGSL twin: `sv_half_size`).
pub(super) fn half_size(size: UVec2) -> UVec2 {
    UVec2::new(size.x.div_ceil(2), size.y.div_ceil(2))
}

/// The view's layouts, groups and half-resolution targets.
pub(super) struct SmokeView {
    pub(super) walk_layout: wgpu::BindGroupLayout,
    pub(super) resolve_layout: wgpu::BindGroupLayout,
    walk_group: wgpu::BindGroup,
    /// By the cloud view's parity (whose resolved clouds it reads).
    resolve_groups: [wgpu::BindGroup; 2],
    half: Target,
    half_depth: Target,
}

impl SmokeView {
    /// `buffers`: the cells, bricks and meta.
    pub(super) fn new(
        device: &wgpu::Device,
        g: &GBuffer,
        clouds: &CloudPass,
        buffers: [&wgpu::Buffer; 3],
    ) -> Self {
        use crate::passes::storage_entry;
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let walk_layout = layout(
            "smoke view",
            &[
                gbuffer::load_entry(0, C, gbuffer::DEPTH_FORMAT),
                gbuffer::volume_entry(1, C),
                storage_entry(4, true, 4),
                storage_entry(5, true, BRICK_BYTES),
                storage_entry(6, true, META_WORDS * 4),
                gbuffer::storage_write_entry(7, HALF_FORMAT),
                gbuffer::storage_write_entry(8, HALF_DEPTH_FORMAT),
            ],
        );
        let resolve_layout = layout(
            "smoke resolve",
            &[
                gbuffer::load_entry(0, C, gbuffer::DEPTH_FORMAT),
                gbuffer::load_entry(2, C, gbuffer::LIGHT_FORMAT),
                gbuffer::storage_write_entry(3, gbuffer::LIGHT_FORMAT),
                gbuffer::load_entry(9, C, HALF_FORMAT),
                gbuffer::load_entry(10, C, HALF_DEPTH_FORMAT),
            ],
        );
        let (half, half_depth) = Self::targets(device, g.size);
        let (walk_group, resolve_groups) = Self::groups(
            device,
            [&walk_layout, &resolve_layout],
            g,
            clouds,
            buffers,
            [&half, &half_depth],
        );
        Self {
            walk_layout,
            resolve_layout,
            walk_group,
            resolve_groups,
            half,
            half_depth,
        }
    }

    fn targets(device: &wgpu::Device, size: UVec2) -> (Target, Target) {
        let h = half_size(size);
        (
            Target::new(device, "smoke half", h, HALF_FORMAT),
            Target::new(device, "smoke half depth", h, HALF_DEPTH_FORMAT),
        )
    }

    fn groups(
        device: &wgpu::Device,
        [walk, resolve]: [&wgpu::BindGroupLayout; 2],
        g: &GBuffer,
        clouds: &CloudPass,
        [cells, bricks, meta]: [&wgpu::Buffer; 3],
        [half, half_depth]: [&Target; 2],
    ) -> (wgpu::BindGroup, [wgpu::BindGroup; 2]) {
        use wgpu::BindingResource as R;
        let walk_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("smoke view"),
            layout: walk,
            entries: &[
                bind(0, R::TextureView(&g.depth.view)),
                bind(1, R::TextureView(&g.fog_integrated.view)),
                bind(4, cells.as_entire_binding()),
                bind(5, bricks.as_entire_binding()),
                bind(6, meta.as_entire_binding()),
                bind(7, R::TextureView(&half.view)),
                bind(8, R::TextureView(&half_depth.view)),
            ],
        });
        let history = clouds.history();
        let resolve_groups = [0usize, 1].map(|p| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("smoke resolve"),
                layout: resolve,
                entries: &[
                    bind(0, R::TextureView(&g.depth.view)),
                    bind(2, R::TextureView(history[p])),
                    bind(3, R::TextureView(&g.clouds.view)),
                    bind(9, R::TextureView(&half.view)),
                    bind(10, R::TextureView(&half_depth.view)),
                ],
            })
        });
        (walk_group, resolve_groups)
    }

    /// New G-buffer textures (after the cloud pass's resize).
    pub(super) fn resize(
        &mut self,
        device: &wgpu::Device,
        g: &GBuffer,
        clouds: &CloudPass,
        buffers: [&wgpu::Buffer; 3],
    ) {
        (self.half, self.half_depth) = Self::targets(device, g.size);
        (self.walk_group, self.resolve_groups) = Self::groups(
            device,
            [&self.walk_layout, &self.resolve_layout],
            g,
            clouds,
            buffers,
            [&self.half, &self.half_depth],
        );
    }

    /// The walk at half resolution, then the resolve at the internal
    /// `size`, in `pass`.
    pub(super) fn record(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        [walk, resolve]: [&wgpu::ComputePipeline; 2],
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        cloud_parity: usize,
        size: UVec2,
    ) {
        let h = half_size(size);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(3, sky, &[]);
        pass.set_pipeline(walk);
        pass.set_bind_group(2, &self.walk_group, &[]);
        pass.dispatch_workgroups(h.x.div_ceil(8), h.y.div_ceil(8), 1);
        pass.set_pipeline(resolve);
        pass.set_bind_group(2, &self.resolve_groups[cloud_parity & 1], &[]);
        pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    }
}
