//! The per-pixel view of the cloud volume at an eighth of the pixels a frame
//! (`cloud_view.wgsl`): entry `cloud_walk` walks one pixel of every
//! [`TILE`] tile (the eight in turn over eight frames) into a target of a texel
//! per tile, and `cloud_resolve` writes every pixel of `GBuffer::clouds`: the
//! walked one as walked, the others reprojected from the previous frame's
//! resolved clouds at the distance the walked pixel of their tile found, checked
//! against the distance last frame's walk found there (the walked value where
//! that fails or after a history reset). While the camera moves, a pixel's
//! history is also tested against this frame's depth: each resolved pixel keeps
//! its first cloud's distance, the distance its clouds were clipped at and the
//! frames since it was walked; a pixel without a history that fits takes the
//! nearest walked value that fits, else walks itself, so the resolve also reads
//! the froxel fog. A still camera converges to the full-resolution walk in eight
//! frames; the walk costs an eighth of the per-pixel one.

use crate::gbuffer::{self, GBuffer};

const C: wgpu::ShaderStages = wgpu::ShaderStages::COMPUTE;
/// Format of the clouds' light and transmittance (the G-buffer's).
const LIGHT: wgpu::TextureFormat = gbuffer::LIGHT_FORMAT;
/// Format of the first cloud's distance (-1: none).
const DIST: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// Format of a resolved pixel's first cloud distance (-1: none) and the
/// distance its clouds were clipped at (the surface, or the layer's far
/// edge), packed as two f16 (`pack2x16float`; the clip's low three mantissa
/// bits hold the frames since the pixel was walked): half the bandwidth of
/// rg32float, and storage-writable everywhere (rg16float is not).
const DIST2: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
/// Pixels per walk tile (one walked a frame). WGSL twin: `CLOUD_TILE`.
pub(super) const TILE: glam::UVec2 = glam::UVec2::new(4, 2);

/// The view's textures of one internal size and their bind groups.
#[derive(Debug)]
struct Targets {
    size: glam::UVec2,
    /// The resolved clouds by parity (the smoke view composites over
    /// this frame's).
    hist: [wgpu::TextureView; 2],
    /// Per frame parity: write the walked distances `p`.
    walk_groups: [wgpu::BindGroup; 2],
    /// Per frame parity: read history and walked distances `1 - p`,
    /// write history `p`.
    resolve_groups: [wgpu::BindGroup; 2],
}

/// Layouts and per-size targets of the cloud view.
#[derive(Debug)]
pub(super) struct CloudView {
    pub(super) walk_layout: wgpu::BindGroupLayout,
    pub(super) resolve_layout: wgpu::BindGroupLayout,
    targets: Targets,
    /// Frames of valid history (0: none; the resolve then copies the
    /// walked pixels to their tiles).
    history: u32,
    /// The frame counter (its low bits pick the walked pixel).
    frame: u32,
}

fn texture(
    device: &wgpu::Device,
    label: &str,
    size: glam::UVec2,
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.x.max(1),
                height: size.y.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

impl CloudView {
    pub(super) fn new(device: &wgpu::Device, g: &GBuffer) -> Self {
        use gbuffer::{load_entry as load, storage_write_entry as store};
        let walk_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cloud walk"),
            entries: &[
                load(0, C, gbuffer::DEPTH_FORMAT),
                gbuffer::volume_entry(1, C),
                store(2, LIGHT),
                store(3, DIST),
            ],
        });
        let resolve_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cloud resolve"),
            entries: &[
                gbuffer::volume_entry(1, C),
                load(4, C, LIGHT),
                load(5, C, DIST),
                load(6, C, LIGHT),
                load(7, C, DIST),
                store(8, LIGHT),
                store(9, LIGHT),
                load(10, C, gbuffer::DEPTH_FORMAT),
                load(11, C, DIST2),
                store(12, DIST2),
            ],
        });
        let targets = Self::targets(device, &walk_layout, &resolve_layout, g);
        Self {
            walk_layout,
            resolve_layout,
            targets,
            history: 0,
            frame: 0,
        }
    }

    fn targets(
        device: &wgpu::Device,
        walk_layout: &wgpu::BindGroupLayout,
        resolve_layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> Targets {
        let tiles = (g.size + TILE - 1) / TILE;
        let walk = texture(device, "clouds.walk", tiles, LIGHT);
        let walk_t = [0, 1].map(|i| texture(device, &format!("clouds.walk_t[{i}]"), tiles, DIST));
        let hist = [0, 1].map(|i| texture(device, &format!("clouds.history[{i}]"), g.size, LIGHT));
        let hist_t =
            [0, 1].map(|i| texture(device, &format!("clouds.history_t[{i}]"), g.size, DIST2));
        let view = |binding, v| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(v),
        };
        let walk_groups = [0usize, 1].map(|p| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("cloud walk"),
                layout: walk_layout,
                entries: &[
                    view(0, &g.depth.view),
                    view(1, &g.fog_integrated.view),
                    view(2, &walk),
                    view(3, &walk_t[p]),
                ],
            })
        });
        let resolve_groups = [0usize, 1].map(|p| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("cloud resolve"),
                layout: resolve_layout,
                entries: &[
                    view(1, &g.fog_integrated.view),
                    view(4, &walk),
                    view(5, &walk_t[p]),
                    view(6, &hist[1 - p]),
                    view(7, &walk_t[1 - p]),
                    view(8, &g.clouds.view),
                    view(9, &hist[p]),
                    view(10, &g.depth.view),
                    view(11, &hist_t[1 - p]),
                    view(12, &hist_t[p]),
                ],
            })
        });
        Targets {
            size: g.size,
            hist,
            walk_groups,
            resolve_groups,
        }
    }

    /// New G-buffer textures: new targets, no history.
    pub(super) fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.targets = Self::targets(device, &self.walk_layout, &self.resolve_layout, g);
        self.history = 0;
    }

    /// Start over: the first walked pixel, no history (the renderer's
    /// `restart`: the same frames render the same images again).
    pub(super) fn restart(&mut self) {
        self.frame = 0;
        self.history = 0;
    }

    /// Forget the history (the clouds were off, or the field changed).
    pub(super) fn reset(&mut self) {
        self.history = 0;
    }

    /// This frame's walked tile pixel (0..8) and whether the history is
    /// valid; advances the frame. The renderer's own history resets
    /// (`FRAME_FLAG_HISTORY_RESET`) are honoured in the shader.
    pub(super) fn next_frame(&mut self) -> (u32, u32) {
        let out = (self.frame & 7, u32::from(self.history > 0));
        self.frame = self.frame.wrapping_add(1);
        self.history = self.history.saturating_add(1);
        out
    }

    /// The resolved clouds by parity.
    pub(super) fn history(&self) -> [&wgpu::TextureView; 2] {
        [&self.targets.hist[0], &self.targets.hist[1]]
    }

    /// The parity this frame's resolve writes (after `next_frame`).
    pub(super) fn parity(&self) -> usize {
        (self.frame.wrapping_sub(1) & 1) as usize
    }

    /// Record the walk and the resolve (groups 1 and 3 set by the caller).
    pub(super) fn record(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        walk: &wgpu::ComputePipeline,
        resolve: &wgpu::ComputePipeline,
    ) {
        let t = &self.targets;
        let q = (t.size + TILE - 1) / TILE;
        // The frame counter already moved on: the parity of this frame.
        let p = self.parity();
        pass.set_pipeline(walk);
        pass.set_bind_group(2, &t.walk_groups[p], &[]);
        pass.dispatch_workgroups(q.x.div_ceil(8), q.y.div_ceil(8), 1);
        pass.set_pipeline(resolve);
        pass.set_bind_group(2, &t.resolve_groups[p], &[]);
        pass.dispatch_workgroups(t.size.x.div_ceil(8), t.size.y.div_ceil(8), 1);
    }
}
