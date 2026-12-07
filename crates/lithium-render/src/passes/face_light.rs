//! One light per voxel face of a dynamic object (so each voxel face of a
//! dynamic object receives uniform per-face lighting, matching static
//! geometry), for each [`FaceTerm`]: timed pass "face_light" (the denoised
//! indirect light, after the upsample) and "face_emitters" (ReSTIR DI's
//! raw emitter light, before the temporal pass). `face_light.wgsl`
//! `face_sum` adds each object pixel's light into its face's slot of a
//! hash table and `face_mean` writes every object pixel its face's mean.
//! Only the 8x8 tiles the objects' screen bounds touch do any work
//! ([`FaceLightPass::prepare`]), and the passes are recorded only while
//! objects exist, so a world without them renders the same bytes at the
//! same cost.

use glam::{Mat4, UVec2, Vec3, Vec4};

use crate::camera::CameraUniform;
use crate::gbuffer::{self, GBuffer};
use crate::passes::{
    WORKGROUP, build_compute_entry, dispatch_size, storage_entry, texture_bind_group,
};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of this pass.
pub const SHADER: &str = "face_light.wgsl";

/// Slots of the face table: the most object faces a frame averages (the
/// rest keep their pixels' own light). WGSL twin: `FACE_SLOTS`.
pub const SLOTS: u64 = 1 << 17;
/// Words of a slot (`FACE_WORDS`): key, count, three 64-bit sums.
const WORDS: u64 = 8;

/// The light a [`FaceLightPass`] makes one value a face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaceTerm {
    /// The denoised indirect light at the internal size
    /// ([`GBuffer::indirect_final`]), after the upsample.
    Indirect,
    /// This frame's emitter light from ReSTIR DI at the lighting size
    /// ([`GBuffer::emissive`]), before the temporal pass: every pixel of
    /// an object face traces its own samples at the face's centre, so the
    /// mean is an estimate from all of them.
    Emitters,
}

impl FaceTerm {
    fn view(self, g: &GBuffer) -> &wgpu::TextureView {
        match self {
            Self::Indirect => &g.indirect_final.view,
            Self::Emitters => &g.emissive.view,
        }
    }

    /// The alpha `face_mean` writes (`FACE_ALPHA`): the emitter light's
    /// marks a live estimate (2 would be an exact bake, temporal pass).
    fn alpha(self) -> f64 {
        match self {
            Self::Indirect => 0.0,
            Self::Emitters => 1.0,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Indirect => "face_light",
            Self::Emitters => "face_emitters",
        }
    }
}

/// The two entries, their layouts, the table, the tile mask and the bind
/// groups of one size, for one [`FaceTerm`].
#[derive(Debug)]
pub struct FaceLightPass {
    term: FaceTerm,
    sum: wgpu::ComputePipeline,
    mean: wgpu::ComputePipeline,
    sum_layout: wgpu::BindGroupLayout,
    mean_layout: wgpu::BindGroupLayout,
    table: wgpu::Buffer,
    /// One bit per 8x8 tile of the internal image: whether an object's
    /// screen bounds touch it (WGSL `tile_mask`).
    tiles: wgpu::Buffer,
    /// The mask built on the CPU, reused every frame.
    mask: Vec<u32>,
    groups: [wgpu::BindGroup; 2],
}

/// Tiles across and down an internal image of `size`.
fn tile_dims(size: UVec2) -> UVec2 {
    UVec2::new(size.x.div_ceil(WORKGROUP), size.y.div_ceil(WORKGROUP))
}

/// Mask words for an internal image of `size`.
fn mask_words(size: UVec2) -> usize {
    let t = tile_dims(size);
    ((t.x * t.y).div_ceil(32)).max(1) as usize
}

/// Set bits `a..b` of `mask`.
fn set_bits(mask: &mut [u32], a: usize, b: usize) {
    let mut i = a;
    while i < b {
        let bit = i & 31;
        let n = (32 - bit).min(b - i);
        let ones = if n == 32 {
            u32::MAX
        } else {
            ((1u32 << n) - 1) << bit
        };
        mask[i >> 5] |= ones;
        i += n;
    }
}

/// The pixel rectangle (min, max exclusive) that the render-relative box
/// `lo..hi` covers through camera `cam` at `size`, padded a pixel for
/// the jitter; `None` when any corner is behind the near plane (the
/// caller marks the whole image).
fn screen_rect(lo: Vec3, hi: Vec3, cam: &CameraUniform, size: UVec2) -> Option<(UVec2, UVec2)> {
    let vp = Mat4::from_cols_array_2d(&cam.view_proj);
    let eye = Vec3::from(cam.position);
    let s = size.as_vec2();
    let mut min = glam::Vec2::splat(f32::INFINITY);
    let mut max = glam::Vec2::splat(f32::NEG_INFINITY);
    for i in 0..8 {
        let c = Vec3::new(
            if i & 1 == 0 { lo.x } else { hi.x },
            if i & 2 == 0 { lo.y } else { hi.y },
            if i & 4 == 0 { lo.z } else { hi.z },
        );
        let p = vp * Vec4::from((c - eye, 1.0));
        if p.w <= cam.near {
            return None;
        }
        let ndc = p.truncate().truncate() / p.w;
        let px = glam::Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * s;
        min = min.min(px);
        max = max.max(px);
    }
    let a = (min - 1.0).floor().clamp(glam::Vec2::ZERO, s);
    let b = (max + 1.0).ceil().clamp(glam::Vec2::ZERO, s);
    (a.x < b.x && a.y < b.y).then(|| (a.as_uvec2(), b.as_uvec2()))
}

impl FaceLightPass {
    /// Group 2 layouts of `face_sum` (reads the indirect light) and
    /// `face_mean` (writes it); WGSL twin: the bindings of
    /// `face_light.wgsl`.
    fn create_layouts(device: &wgpu::Device) -> [wgpu::BindGroupLayout; 2] {
        let c = wgpu::ShaderStages::COMPUTE;
        use gbuffer::{load_entry as load, storage_write_entry as store};
        let gbuf = [
            load(0, c, gbuffer::DEPTH_FORMAT),
            load(1, c, gbuffer::NORMAL_MATERIAL_FORMAT),
            load(2, c, gbuffer::MOTION_FORMAT),
            storage_entry(4, false, 0),
            storage_entry(6, true, 0),
        ];
        let layout = |label, extra| {
            let mut entries = gbuf.to_vec();
            entries.push(extra);
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &entries,
            })
        };
        [
            layout("face_sum", load(3, c, gbuffer::LIGHT_FORMAT)),
            layout("face_mean", store(5, gbuffer::LIGHT_FORMAT)),
        ]
    }

    fn create_tiles(device: &wgpu::Device, size: UVec2) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("face tile mask"),
            size: mask_words(size) as u64 * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn create_groups(
        device: &wgpu::Device,
        layouts: [&wgpu::BindGroupLayout; 2],
        table: &wgpu::Buffer,
        tiles: &wgpu::Buffer,
        g: &GBuffer,
        term: FaceTerm,
    ) -> [wgpu::BindGroup; 2] {
        let views = [&g.depth.view, &g.normal_material.view, &g.motion.view];
        let buffers = [
            wgpu::BindGroupEntry {
                binding: 4,
                resource: table.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: tiles.as_entire_binding(),
            },
        ];
        let light = |binding| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(term.view(g)),
        };
        [(0, "face_sum", 3), (1, "face_mean", 5)].map(|(i, label, binding)| {
            let mut extra = buffers.to_vec();
            extra.push(light(binding));
            texture_bind_group(device, label, layouts[i], 0, &views, &extra)
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        layouts: [&wgpu::BindGroupLayout; 2],
        term: FaceTerm,
    ) -> Result<[wgpu::ComputePipeline; 2], ShaderError> {
        let entry = |name, layout| {
            build_compute_entry(
                device,
                loader,
                SHADER,
                name,
                &[Some(world), Some(frame), Some(layout)],
                &[("FACE_ALPHA", term.alpha())],
            )
        };
        Ok([
            entry("face_sum", layouts[0])?,
            entry("face_mean", layouts[1])?,
        ])
    }

    /// Build the pass for `term` of G-buffer `g` (the internal one for
    /// [`FaceTerm::Indirect`], the lighting one for
    /// [`FaceTerm::Emitters`]).
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        g: &GBuffer,
        term: FaceTerm,
    ) -> Result<Self, ShaderError> {
        let [sum_layout, mean_layout] = Self::create_layouts(device);
        let [sum, mean] = Self::build(
            device,
            loader,
            world,
            frame,
            [&sum_layout, &mean_layout],
            term,
        )?;
        let table = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("face table"),
            size: SLOTS * WORDS * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tiles = Self::create_tiles(device, g.size);
        let groups =
            Self::create_groups(device, [&sum_layout, &mean_layout], &table, &tiles, g, term);
        Ok(Self {
            term,
            sum,
            mean,
            sum_layout,
            mean_layout,
            table,
            tiles,
            mask: Vec::new(),
            groups,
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
        [self.sum, self.mean] = Self::build(
            device,
            loader,
            world,
            frame,
            [&self.sum_layout, &self.mean_layout],
            self.term,
        )?;
        Ok(())
    }

    /// Rebind for a new G-buffer (as in [`Self::new`]).
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.tiles = Self::create_tiles(device, g.size);
        self.groups = Self::create_groups(
            device,
            [&self.sum_layout, &self.mean_layout],
            &self.table,
            &self.tiles,
            g,
            self.term,
        );
    }

    /// Mark the tiles of the pass's image (`size`) that the objects'
    /// render-relative world bounds `bounds` cover through the internal
    /// camera `cam` (at `internal` pixels; the lighting image is scaled
    /// from it, the lighting checker's halved columns too), for this
    /// frame's [`Self::record`].
    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        bounds: impl Iterator<Item = (Vec3, Vec3)>,
        cam: &CameraUniform,
        internal: UVec2,
        size: UVec2,
    ) {
        let t = tile_dims(size);
        let scale = size.as_vec2() / internal.max(UVec2::ONE).as_vec2();
        self.mask.clear();
        self.mask.resize(mask_words(size), 0);
        for (lo, hi) in bounds {
            let Some((a, b)) = screen_rect(lo, hi, cam, internal) else {
                self.mask.fill(u32::MAX);
                break;
            };
            let a = (a.as_vec2() * scale).floor().as_uvec2();
            let b = (b.as_vec2() * scale).ceil().as_uvec2().min(size);
            if a.x >= b.x || a.y >= b.y {
                continue;
            }
            let (ta, tb) = (a / WORKGROUP, (b - 1) / WORKGROUP);
            for y in ta.y..=tb.y {
                let row = (y * t.x) as usize;
                set_bits(&mut self.mask, row + ta.x as usize, row + tb.x as usize + 1);
            }
        }
        queue.write_buffer(&self.tiles, 0, bytemuck::cast_slice(&self.mask));
    }

    /// Record both entries over the pass's size `size` (with the frame
    /// group of that size, `frame`) after [`Self::prepare`]; the caller
    /// records it only while objects exist.
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        size: UVec2,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        encoder.clear_buffer(&self.table, 0, None);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(self.term.label()),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        let (x, y) = dispatch_size(size);
        for (pipeline, group) in [&self.sum, &self.mean].into_iter().zip(&self.groups) {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(2, group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_bits_covers_exactly_the_range() {
        for (a, b) in [(0, 1), (3, 40), (31, 33), (32, 64), (5, 100), (64, 64)] {
            let mut m = vec![0u32; 4];
            set_bits(&mut m, a, b);
            for i in 0..128 {
                let on = m[i >> 5] & (1 << (i & 31)) != 0;
                assert_eq!(on, (a..b).contains(&i), "{a}..{b} bit {i}");
            }
        }
    }
}
