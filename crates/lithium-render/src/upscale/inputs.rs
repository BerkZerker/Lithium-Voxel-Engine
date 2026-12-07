//! The inputs of the temporal upscalers (`upscale_inputs.wgsl`,
//! `docs/systems/upscaling.md` "Inputs"): one pass after the exposure
//! and bloom passes that writes, per internal pixel, the jittered
//! display-referred colour, the reverse-Z device depth, the unjittered
//! current-to-previous motion and the reactive and transparency masks.
//! Runs only while an upscaler other than the engine's TAA is selected.

use bytemuck::{Pod, Zeroable};
use glam::UVec2;

use crate::gbuffer::{self, GBuffer, Target};
use crate::passes::exposure::{EXPOSURE_STATE_BYTES, ExposurePass, ExposureUniform};
use crate::passes::{build_compute_entry, texture_bind_group};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the pass.
pub const SHADER: &str = "upscale_inputs.wgsl";
/// Colour input: display-referred linear RGB (before the sRGB encode).
pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Depth input: reverse-Z device depth `near / z`, 0 for sky.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// Motion input: uv offset to last frame's position, unjittered.
pub const MOTION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
/// Masks: r reactive, g transparency and composition, b foliage.
pub const MASKS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Ray Reconstruction's guides (normals and roughness, albedos).
pub const GUIDE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// `UpscaleUniform.flags` bit: the foliage sways this frame. WGSL twin:
/// `UPSCALE_FLAG_SWAY`.
pub const UPSCALE_FLAG_SWAY: u32 = 1;

/// How much of this frame's colour a temporal upscaler takes over its
/// history per kind of surface (the reactive mask, 0 none to 1 all), and
/// the transparency-and-composition value of translucent surfaces
/// ([`crate::RenderSettings::upscale_masks`]; a game tunes them for its
/// own content). Voxel content animates without motion vectors (the
/// sway rewrites bricks, water waves and flames are shaded, not moved),
/// so these surfaces would otherwise ghost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UpscaleMasks {
    /// Foliage and grass blades while the sway runs.
    pub foliage: f32,
    /// Liquids (waves, ripples, caustics).
    pub liquid: f32,
    /// Translucent surfaces (glass, water seen through): the
    /// transparency-and-composition mask.
    pub translucent: f32,
    /// Flickering torch heads and flames.
    pub flicker: f32,
    /// Burning voxels.
    pub fire: f32,
    /// Other emitters.
    pub emissive: f32,
    /// Sky (drifting clouds).
    pub sky: f32,
}

impl Default for UpscaleMasks {
    fn default() -> Self {
        Self {
            foliage: 0.3,
            liquid: 0.5,
            translucent: 0.6,
            flicker: 0.8,
            fire: 0.7,
            emissive: 0.0,
            sky: 0.0,
        }
    }
}

/// The pass's uniform. WGSL twin: `UpscaleUniform` in
/// `upscale_inputs.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct UpscaleUniform {
    /// The camera's forward axis.
    pub forward: [f32; 3],
    /// The camera's near plane, metres.
    pub near: f32,
    /// [`UpscaleMasks::foliage`].
    pub foliage: f32,
    /// [`UpscaleMasks::liquid`].
    pub liquid: f32,
    /// [`UpscaleMasks::translucent`].
    pub translucent: f32,
    /// [`UpscaleMasks::flicker`].
    pub flicker: f32,
    /// [`UpscaleMasks::fire`].
    pub fire: f32,
    /// [`UpscaleMasks::emissive`].
    pub emissive: f32,
    /// [`UpscaleMasks::sky`].
    pub sky: f32,
    /// [`UPSCALE_FLAG_SWAY`].
    pub flags: u32,
}

const _: () = assert!(size_of::<UpscaleUniform>() == 48);

impl UpscaleUniform {
    /// The uniform for a camera looking along `forward` with near plane
    /// `near`, masks `m`, foliage swaying when `sway`.
    pub fn new(forward: glam::Vec3, near: f32, m: &UpscaleMasks, sway: bool) -> Self {
        let c = |v: f32| v.clamp(0.0, 1.0);
        Self {
            forward: forward.normalize_or(glam::Vec3::Z).to_array(),
            near: near.max(1e-4),
            foliage: c(m.foliage),
            liquid: c(m.liquid),
            translucent: c(m.translucent),
            flicker: c(m.flicker),
            fire: c(m.fire),
            emissive: c(m.emissive),
            sky: c(m.sky),
            flags: if sway { UPSCALE_FLAG_SWAY } else { 0 },
        }
    }
}

/// The input textures at the internal resolution.
#[derive(Debug)]
pub struct UpscaleInputs {
    /// Internal size.
    pub size: UVec2,
    /// [`COLOR_FORMAT`]; for a spatial upscaler the engine TAA's output is
    /// used instead (`UpscaleContext::inputs` then points at a copy whose
    /// `color` is that).
    pub color: Target,
    /// [`DEPTH_FORMAT`].
    pub depth: Target,
    /// [`MOTION_FORMAT`].
    pub motion: Target,
    /// [`MASKS_FORMAT`].
    pub masks: Target,
    /// DLSS Ray Reconstruction's guides ([`GUIDE_FORMAT`], written only
    /// while it runs): world normal (xyz) and roughness (w).
    pub normal_roughness: Target,
    /// Specular albedo (the split-sum environment BRDF of the surface).
    pub specular_albedo: Target,
    /// Diffuse albedo.
    pub diffuse_albedo: Target,
}

impl UpscaleInputs {
    /// Inputs for an internal image of `size`.
    pub fn new(device: &wgpu::Device, size: UVec2) -> Self {
        let t = |label, format| Target::new(device, label, size, format);
        Self {
            size,
            color: t("upscale.color", COLOR_FORMAT),
            depth: t("upscale.depth", DEPTH_FORMAT),
            motion: t("upscale.motion", MOTION_FORMAT),
            masks: t("upscale.masks", MASKS_FORMAT),
            normal_roughness: t("upscale.normal_roughness", GUIDE_FORMAT),
            specular_albedo: t("upscale.specular_albedo", GUIDE_FORMAT),
            diffuse_albedo: t("upscale.diffuse_albedo", GUIDE_FORMAT),
        }
    }
}

/// The inputs pass.
#[derive(Debug)]
pub struct UpscaleInputsPass {
    pipeline: wgpu::ComputePipeline,
    /// `upscale_guides` (DLSS Ray Reconstruction only).
    guides: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    exposure: [wgpu::Buffer; 2],
    /// The textures and their bind group, for the G-buffer they were made
    /// for (`None` until first used).
    bound: Option<(UpscaleInputs, wgpu::BindGroup)>,
}

impl UpscaleInputsPass {
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        let buffer = |binding, ty, size| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: c,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let mut entries = gbuffer::shade_entries(c).to_vec();
        entries.extend([
            gbuffer::filtered_entry(24, c),
            gbuffer::scene_entry(c),
            buffer(
                11,
                wgpu::BufferBindingType::Uniform,
                size_of::<ExposureUniform>() as u64,
            ),
            buffer(
                12,
                wgpu::BufferBindingType::Storage { read_only: true },
                EXPOSURE_STATE_BYTES,
            ),
            gbuffer::load_entry(13, c, gbuffer::MOTION_FORMAT),
            gbuffer::storage_write_entry(30, COLOR_FORMAT),
            gbuffer::storage_write_entry(31, DEPTH_FORMAT),
            gbuffer::storage_write_entry(32, MOTION_FORMAT),
            gbuffer::storage_write_entry(33, MASKS_FORMAT),
            gbuffer::storage_write_entry(35, GUIDE_FORMAT),
            gbuffer::storage_write_entry(36, GUIDE_FORMAT),
            gbuffer::storage_write_entry(37, GUIDE_FORMAT),
            buffer(
                34,
                wgpu::BufferBindingType::Uniform,
                size_of::<UpscaleUniform>() as u64,
            ),
        ]);
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("upscale_inputs"),
            entries: &entries,
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        groups: [&wgpu::BindGroupLayout; 4],
    ) -> Result<[wgpu::ComputePipeline; 2], ShaderError> {
        let [w, f, l, s] = groups;
        let b = |entry| {
            build_compute_entry(
                device,
                loader,
                SHADER,
                entry,
                &[Some(w), Some(f), Some(l), Some(s)],
                &[],
            )
        };
        Ok([b("upscale_inputs")?, b("upscale_guides")?])
    }

    /// Build the pipeline over the world, frame and sky layouts.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        exposure: &ExposurePass,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let [pipeline, guides] = Self::build(device, loader, [world, frame, &layout, sky])?;
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("upscale_inputs.uniform"),
            size: size_of::<UpscaleUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            pipeline,
            guides,
            layout,
            uniform,
            exposure: [exposure.uniform().clone(), exposure.state().clone()],
            bound: None,
        })
    }

    /// Recompile; on error the old pipeline stays.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        [self.pipeline, self.guides] =
            Self::build(device, loader, [world, frame, &self.layout, sky])?;
        Ok(())
    }

    /// Forget the textures (the G-buffer was recreated).
    pub fn resize(&mut self) {
        self.bound = None;
    }

    /// The textures, once [`UpscaleInputsPass::record`] made them.
    pub fn inputs(&self) -> Option<&UpscaleInputs> {
        self.bound.as_ref().map(|(i, _)| i)
    }

    /// Make the textures for `g` if they are not (a spatial upscaler
    /// skips the pass but its context carries them).
    pub fn ensure(&mut self, device: &wgpu::Device, g: &GBuffer) {
        if self.bound.as_ref().is_none_or(|(i, _)| i.size != g.size) {
            let inputs = UpscaleInputs::new(device, g.size);
            let group = self.bind_group(device, g, &inputs);
            self.bound = Some((inputs, group));
        }
    }

    /// Write `uniform` and record the pass over `g`'s internal image;
    /// with `guides`, Ray Reconstruction's guides too.
    #[allow(clippy::too_many_arguments)] // reason: the three shared groups plus the pass's own
    pub fn record(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        g: &GBuffer,
        groups: [&wgpu::BindGroup; 3],
        uniform: &UpscaleUniform,
        guides: bool,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        self.ensure(device, g);
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(uniform));
        let Some((_, group)) = &self.bound else {
            return;
        };
        let [world, frame, sky] = groups;
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("upscale inputs"),
            timestamp_writes: timestamps,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, group, &[]);
        pass.set_bind_group(3, sky, &[]);
        let (x, y) = crate::passes::dispatch_size(g.size);
        pass.dispatch_workgroups(x, y, 1);
        if guides {
            pass.set_pipeline(&self.guides);
            pass.dispatch_workgroups(x, y, 1);
        }
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        g: &GBuffer,
        inputs: &UpscaleInputs,
    ) -> wgpu::BindGroup {
        let mut entries = g.shade_bindings().to_vec();
        let [uniform, state] = &self.exposure;
        entries.extend([
            g.scene_binding(),
            wgpu::BindGroupEntry {
                binding: 11,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: state.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 34,
                resource: self.uniform.as_entire_binding(),
            },
        ]);
        let views = [
            (24, &g.bloom_up[0].view),
            (13, &g.motion.view),
            (30, &inputs.color.view),
            (31, &inputs.depth.view),
            (32, &inputs.motion.view),
            (33, &inputs.masks.view),
            (35, &inputs.normal_roughness.view),
            (36, &inputs.specular_albedo.view),
            (37, &inputs.diffuse_albedo.view),
        ];
        entries.extend(views.map(|(binding, v)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(v),
        }));
        texture_bind_group(device, "upscale_inputs", &self.layout, 0, &[], &entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_are_clamped_and_flags_set() {
        let m = UpscaleMasks {
            foliage: 2.0,
            sky: -1.0,
            ..UpscaleMasks::default()
        };
        let u = UpscaleUniform::new(glam::Vec3::new(0.0, 0.0, 2.0), 0.05, &m, true);
        assert_eq!(u.foliage, 1.0);
        assert_eq!(u.sky, 0.0);
        assert_eq!(u.forward, [0.0, 0.0, 1.0]);
        assert_eq!(u.flags, UPSCALE_FLAG_SWAY);
    }
}
