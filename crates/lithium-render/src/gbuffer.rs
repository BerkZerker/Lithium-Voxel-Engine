//! G-buffer, lighting, history and filter targets (ARCHITECTURE §7 steps
//! 1-3), recreated on resize. All are written as storage textures by one
//! compute pass and read with `textureLoad` by later passes.
//!
//! Per frame: primary writes the G-buffer; lighting writes the raw
//! `direct`/`indirect`; the history mip pass reduces the raw indirect into
//! `history_mip`; the temporal pass blends the raw light with last frame's
//! history (`direct_history[1 - p]`, `indirect_feedback`, `geometry[1 -
//! p]`, `moments[1 - p]`) into this frame's (`[p]`, `p = frame & 1`, and
//! `indirect_history`); the à-trous iterations ping-pong through `filter`
//! and end in `*_final`, which composite reads; iteration 0 also writes
//! `indirect_feedback`, the indirect history of the next frame.

use glam::UVec2;

use crate::RenderError;

/// `normal_material.a` value marking a sky pixel. WGSL twin: `SKY_LEVEL`.
pub const SKY_LEVEL: u16 = 0xFFFF;

/// Hit distance `t` (metres along the unit ray), `3e38` for sky.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// Octahedral normal (rg, unorm16 as integers), material (b), level (a).
pub const NORMAL_MATERIAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Uint;
/// Screen-space motion in uv units (current uv - previous uv) in `xy`; in
/// `z`, for pixels on a dynamic object, the distance from the previous
/// camera to where that point of the object was last frame (the temporal
/// pass's expected depth), else 0; `w` unused. `rgba32float`
/// because `rg16float` and `rgb32float` are not core WebGPU storage
/// formats.
pub const MOTION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
/// Palette albedo with per-voxel variation (sky colour for sky pixels).
pub const ALBEDO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Primary-ray DDA iterations (heat-map debug view).
pub const DEBUG_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
/// Direct and indirect light (HDR); also the history and filter targets.
/// Indirect alpha: bounce hit distance (raw), luminance variance (history
/// and filtered).
pub const LIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Froxel fog volumes: rgb light, a extinction (medium) or transmittance
/// (integrated).
pub const FOG_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The scene colour (`shade.wgsl` scene_hdr with no exposure) and the peak
/// of the pixel's emission. Half floats: `rgba32float` gave the readers the
/// very values they computed before but cost as much bandwidth as it saved;
/// the rounding moves the final 8-bit image by at most one step.
pub const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// TAA output and history (display-referred linear colour, before the
/// sRGB encode).
pub const TAA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Beam pre-pass result: conservative start distance (metres) per
/// `passes::beam::BEAM_TILE`-pixel tile.
pub const BEAM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// Temporal statistics: history length (frames), first and second moment
/// of the indirect luminance, variance.
pub const MOMENTS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Geometry for reprojection checks and edge stopping: depth bits with
/// the foliage flag in the sign bit ([`GEOMETRY_FOLIAGE_BIT`]), packed
/// octahedral normal (`pack2x16unorm`).
pub const GEOMETRY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Uint;
/// Bit of a geometry texel's depth word set for foliage materials (depths
/// are positive, so the sign bit is free). WGSL twin:
/// `GEOMETRY_FOLIAGE_BIT` in `denoise.wgsl`.
pub const GEOMETRY_FOLIAGE_BIT: u32 = 0x8000_0000;
/// History mip levels (rgb mean of this frame's raw indirect, mean hit
/// distance in alpha).
pub const HISTORY_MIP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Mean squared indirect luminance of history mip level 2.
pub const HISTORY_MOMENT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// Levels of the history mip chain (2x2, 4x4 and 8x8 pixel blocks).
pub const HISTORY_MIP_LEVELS: usize = 3;
/// This frame's raw ambient occlusion and the resolved one (`passes::ao`):
/// the open share of a pixel's short AO rays.
pub const AO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// The ambient occlusion history: (AO, hit distance, history length).
pub const AO_HISTORY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The bloom chain's textures (`passes::bloom`).
pub const BLOOM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Levels of the bloom chain: a quarter of the internal resolution, then
/// halved five times (about 15 texels high at 1080p: a wide glow).
pub const BLOOM_LEVELS: usize = 6;

/// Size of bloom level `k` (0-based) of a `size` image: a quarter, then
/// halved `k` times (rounded up).
pub fn bloom_size(size: UVec2, k: u32) -> UVec2 {
    let d = 4u32 << k;
    UVec2::new(size.x.div_ceil(d), size.y.div_ceil(d))
}

/// One render target texture and its default view.
#[derive(Debug)]
pub struct Target {
    /// The texture.
    pub texture: wgpu::Texture,
    /// Its full view.
    pub view: wgpu::TextureView,
}

impl Target {
    /// A storage + sampled target of `size` texels.
    pub fn new(
        device: &wgpu::Device,
        label: &str,
        size: UVec2,
        format: wgpu::TextureFormat,
    ) -> Self {
        Self::with_usage(device, label, size, format, wgpu::TextureUsages::empty())
    }

    /// A target with `extra` usages (e.g. `COPY_SRC` for readback).
    fn with_usage(
        device: &wgpu::Device,
        label: &str,
        size: UVec2,
        format: wgpu::TextureFormat,
        extra: wgpu::TextureUsages,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.x,
                height: size.y,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | extra,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self { texture, view }
    }

    fn pair(
        device: &wgpu::Device,
        label: &str,
        size: UVec2,
        format: wgpu::TextureFormat,
    ) -> [Self; 2] {
        [0, 1].map(|i| Self::new(device, &format!("{label}[{i}]"), size, format))
    }
}

/// A 3D storage texture and its view (the froxel fog volumes).
#[derive(Debug)]
pub struct Volume {
    /// The texture.
    pub texture: wgpu::Texture,
    /// Its full view.
    pub view: wgpu::TextureView,
}

impl Volume {
    /// A `size` volume of `format`, written as storage, read by sampling.
    pub fn new(
        device: &wgpu::Device,
        label: &str,
        size: glam::UVec3,
        format: wgpu::TextureFormat,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size.x,
                height: size.y,
                depth_or_array_layers: size.z,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format,
            // COPY_SRC: read back by checks (`Renderer::read_fog_scatter`).
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self { texture, view }
    }
}

/// Layout entry for a filterable 3D float texture (the fog volumes).
pub fn volume_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D3,
            multisampled: false,
        },
        count: None,
    }
}

/// All per-pixel intermediate textures at the internal resolution.
#[derive(Debug)]
pub struct GBuffer {
    /// Internal resolution.
    pub size: UVec2,
    /// [`DEPTH_FORMAT`].
    pub depth: Target,
    /// [`NORMAL_MATERIAL_FORMAT`].
    pub normal_material: Target,
    /// [`MOTION_FORMAT`].
    pub motion: Target,
    /// [`ALBEDO_FORMAT`].
    pub albedo: Target,
    /// [`DEBUG_FORMAT`].
    pub debug: Target,
    /// [`BEAM_FORMAT`], one texel per beam tile.
    pub beam: Target,
    /// This frame's direct sun light (one jittered shadow ray).
    pub direct: Target,
    /// This frame's indirect light (one bounce ray).
    pub indirect: Target,
    /// This frame's light from emissive voxels (ReSTIR DI; the temporal
    /// pass adds it to the direct light while DI runs).
    pub emissive: Target,
    /// Temporally accumulated direct light, by frame parity.
    pub direct_history: [Target; 2],
    /// This frame's temporally accumulated indirect light (alpha:
    /// variance), the à-trous input.
    pub indirect_history: Target,
    /// The indirect history the next frame reprojects (à-trous iteration
    /// 0: filtered for young foliage, else a copy of `indirect_history`).
    pub indirect_feedback: Target,
    /// [`HISTORY_MIP_FORMAT`] levels 1..=3 of this frame's raw indirect
    /// light, each half the size of the one before (rounded up).
    pub history_mip: [Target; HISTORY_MIP_LEVELS],
    /// [`HISTORY_MOMENT_FORMAT`] at the size of `history_mip[1]`.
    pub history_moment: Target,
    /// [`MOMENTS_FORMAT`] by parity.
    pub moments: [Target; 2],
    /// [`GEOMETRY_FORMAT`] by parity.
    pub geometry: [Target; 2],
    /// À-trous ping-pong targets.
    pub filter: [Target; 2],
    /// One `u32`: set by the primary pass when a pixel sees a glossy
    /// material; the specular pass dispatches only then and clears it.
    pub glossy: wgpu::Buffer,
    /// This frame's raw specular light of glossy pixels (lighting's
    /// `specular` entry; a: hit distance, -1 elsewhere).
    pub specular: Target,
    /// Resolved specular light by frame parity (a: history length).
    pub specular_history: [Target; 2],
    /// Resolved specular light (composite and exposure input).
    pub specular_final: Target,
    /// TAA output by frame parity: written this frame, read as history the
    /// next ([`TAA_FORMAT`]); at the output size (below it, the TAA pass
    /// upscales, `taa.wgsl` `taau`).
    pub taa_history: [Target; 2],
    /// This frame's display-referred colour per internal pixel in YCoCg,
    /// which the upscaling TAA resamples (1x1 while the internal size is
    /// the output size).
    pub taa_current: Target,
    /// Output size the TAA history has.
    pub output: UVec2,
    /// [`SCENE_FORMAT`]: each pixel's scene colour, written by the
    /// exposure pass while the bloom or the TAA reads it.
    pub scene: Target,
    /// Froxel fog medium and light by frame parity (`passes::fog`).
    pub fog_scatter: [Volume; 2],
    /// Integrated froxel fog (composite and exposure input).
    pub fog_integrated: Volume,
    /// Denoised direct light (composite input).
    pub direct_final: Target,
    /// Denoised indirect light (composite input).
    pub indirect_final: Target,
    /// The voxel clouds in front of each pixel (`passes::clouds`): rgb the
    /// light they send towards the camera through the air and fog in front,
    /// a their transmittance. Written and read only while clouds are drawn.
    pub clouds: Target,
    /// [`AO_FORMAT`]: this frame's raw ambient occlusion.
    pub ao: Target,
    /// [`AO_HISTORY_FORMAT`] by frame parity.
    pub ao_history: [Target; 2],
    /// [`AO_FORMAT`]: the resolved ambient occlusion (composite, TAA and
    /// exposure input; 1 where AO is off).
    pub ao_final: Target,
    /// [`BLOOM_FORMAT`] levels of the bloom's downsampled chain
    /// ([`bloom_size`]).
    pub bloom_down: [Target; BLOOM_LEVELS],
    /// The bright-pass's running average ([`bloom_size`] level 0), read and
    /// written on alternate frames.
    pub bloom_history: [Target; 2],
    /// [`BLOOM_FORMAT`] levels of its upsampled sums; `bloom_up[0]` is
    /// the glow the composite adds.
    pub bloom_up: [Target; BLOOM_LEVELS],
}

impl GBuffer {
    /// Create all targets at `size`, the TAA history at `output`.
    pub fn new(device: &wgpu::Device, size: UVec2, output: UVec2) -> Self {
        let size = size.max(UVec2::ONE);
        let output = output.max(UVec2::ONE);
        let upscale = output != size;
        // Depth and normal/material are read back by `Renderer::read_gbuffer`
        // (`--beam-check`).
        let t = |label, format| Target::new(device, label, size, format);
        let readable = |label, format| {
            Target::with_usage(device, label, size, format, wgpu::TextureUsages::COPY_SRC)
        };
        let pair = |label, format| Target::pair(device, label, size, format);
        Self {
            size,
            depth: readable("gbuffer.depth", DEPTH_FORMAT),
            normal_material: readable("gbuffer.normal_material", NORMAL_MATERIAL_FORMAT),
            motion: t("gbuffer.motion", MOTION_FORMAT),
            albedo: t("gbuffer.albedo", ALBEDO_FORMAT),
            // Read back by `Renderer::read_iterations` (`--bench`).
            debug: Target::with_usage(
                device,
                "gbuffer.debug",
                size,
                DEBUG_FORMAT,
                wgpu::TextureUsages::COPY_SRC,
            ),
            beam: Target::new(
                device,
                "beam",
                crate::passes::beam::tile_count(size),
                BEAM_FORMAT,
            ),
            direct: t("light.direct", LIGHT_FORMAT),
            indirect: t("light.indirect", LIGHT_FORMAT),
            emissive: t("light.emissive", LIGHT_FORMAT),
            direct_history: pair("history.direct", LIGHT_FORMAT),
            indirect_history: t("history.indirect", LIGHT_FORMAT),
            indirect_feedback: t("history.indirect_feedback", LIGHT_FORMAT),
            history_mip: [1u32, 2, 3].map(|k| {
                Target::new(
                    device,
                    &format!("history.mip{k}"),
                    mip_size(size, k),
                    HISTORY_MIP_FORMAT,
                )
            }),
            history_moment: Target::new(
                device,
                "history.mip2_moment",
                mip_size(size, 2),
                HISTORY_MOMENT_FORMAT,
            ),
            moments: pair("history.moments", MOMENTS_FORMAT),
            geometry: pair("history.geometry", GEOMETRY_FORMAT),
            filter: pair("filter", LIGHT_FORMAT),
            glossy: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("gbuffer.glossy"),
                size: 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            specular: t("light.specular", LIGHT_FORMAT),
            specular_history: pair("history.specular", LIGHT_FORMAT),
            specular_final: t("final.specular", LIGHT_FORMAT),
            taa_history: [0, 1]
                .map(|i| Target::new(device, &format!("history.taa[{i}]"), output, TAA_FORMAT)),
            taa_current: Target::new(
                device,
                "taa.current",
                if upscale { size } else { UVec2::ONE },
                TAA_FORMAT,
            ),
            output,
            scene: t("scene", SCENE_FORMAT),
            fog_scatter: [0, 1].map(|i| {
                Volume::new(
                    device,
                    &format!("fog.scatter[{i}]"),
                    crate::passes::fog::FOG_SIZE,
                    FOG_FORMAT,
                )
            }),
            fog_integrated: Volume::new(
                device,
                "fog.integrated",
                crate::passes::fog::FOG_SIZE,
                FOG_FORMAT,
            ),
            direct_final: t("final.direct", LIGHT_FORMAT),
            indirect_final: t("final.indirect", LIGHT_FORMAT),
            clouds: t("clouds.view", LIGHT_FORMAT),
            ao: t("light.ao", AO_FORMAT),
            ao_history: pair("history.ao", AO_HISTORY_FORMAT),
            ao_final: t("final.ao", AO_FORMAT),
            bloom_history: std::array::from_fn(|i| {
                Target::new(
                    device,
                    &format!("bloom.history{i}"),
                    bloom_size(size, 0),
                    BLOOM_FORMAT,
                )
            }),
            bloom_down: std::array::from_fn(|k| {
                Target::new(
                    device,
                    &format!("bloom.down{k}"),
                    bloom_size(size, k as u32),
                    BLOOM_FORMAT,
                )
            }),
            bloom_up: std::array::from_fn(|k| {
                Target::new(
                    device,
                    &format!("bloom.up{k}"),
                    bloom_size(size, k as u32),
                    BLOOM_FORMAT,
                )
            }),
        }
    }

    /// Bytes of GPU memory used (approximate, no padding).
    pub fn bytes(&self) -> u64 {
        Self::bytes_for(self.size)
    }

    /// Bytes of GPU memory a G-buffer of `size` takes (approximate, no
    /// padding), without creating it.
    pub fn bytes_for(size: UVec2) -> u64 {
        let block = |f: wgpu::TextureFormat| f.block_copy_size(None).unwrap_or(0) as u64;
        let single = [
            DEPTH_FORMAT,
            NORMAL_MATERIAL_FORMAT,
            MOTION_FORMAT,
            ALBEDO_FORMAT,
            DEBUG_FORMAT,
            LIGHT_FORMAT, // direct
            LIGHT_FORMAT, // indirect
            LIGHT_FORMAT, // emissive
            LIGHT_FORMAT, // specular
            LIGHT_FORMAT, // specular_final
            LIGHT_FORMAT, // indirect_history
            LIGHT_FORMAT, // indirect_feedback
            LIGHT_FORMAT, // direct_final
            LIGHT_FORMAT, // indirect_final
            LIGHT_FORMAT, // clouds
            SCENE_FORMAT, // scene
            AO_FORMAT,    // ao
            AO_FORMAT,    // ao_final
        ];
        // direct history, moments, geometry, filter.
        let pairs = [
            LIGHT_FORMAT,
            MOMENTS_FORMAT,
            GEOMETRY_FORMAT,
            LIGHT_FORMAT,
            LIGHT_FORMAT, // specular_history
            TAA_FORMAT,
            AO_HISTORY_FORMAT,
        ];
        let per_px =
            single.map(block).iter().sum::<u64>() + 2 * pairs.map(block).iter().sum::<u64>();
        let px = size.x as u64 * size.y as u64;
        let texels = |s: UVec2| s.x as u64 * s.y as u64;
        let mips = (1..=HISTORY_MIP_LEVELS as u32)
            .map(|k| texels(mip_size(size, k)) * block(HISTORY_MIP_FORMAT))
            .sum::<u64>()
            + texels(mip_size(size, 2)) * block(HISTORY_MOMENT_FORMAT);
        let tiles = crate::passes::beam::tile_count(size);
        let f = crate::passes::fog::FOG_SIZE;
        let fog = 3 * (f.x * f.y * f.z) as u64 * block(FOG_FORMAT);
        let bloom = (0..BLOOM_LEVELS as u32)
            .map(|k| 2 * texels(bloom_size(size, k)) * block(BLOOM_FORMAT))
            .sum::<u64>();
        px * per_px + mips + texels(tiles) * block(BEAM_FORMAT) + fog + bloom
    }

    /// Check that a G-buffer (and output) of `size` fits the device: each
    /// side within `max_texture_dimension_2d`, and the estimated G-buffer
    /// memory within [`MAX_GBUFFER_BYTES`]. Texture creation failures are
    /// only logged by wgpu, so a size that does not fit must be refused
    /// before anything is created.
    pub fn check_size(limits: &wgpu::Limits, size: UVec2) -> Result<(), RenderError> {
        let max = limits.max_texture_dimension_2d;
        let too_large = |reason: String| RenderError::SizeTooLarge {
            width: size.x,
            height: size.y,
            reason,
        };
        if size.x > max || size.y > max {
            return Err(too_large(format!(
                "the device allows at most {max} pixels per side"
            )));
        }
        let bytes = Self::bytes_for(size);
        if bytes > MAX_GBUFFER_BYTES {
            return Err(too_large(format!(
                "the G-buffer would need {} MiB, more than the {} MiB cap; lower --size or --resolution-scale",
                bytes >> 20,
                MAX_GBUFFER_BYTES >> 20
            )));
        }
        Ok(())
    }
}

/// Size of history mip level `k` (1-based) of a `size` image: halved `k`
/// times, rounded up.
pub fn mip_size(size: UVec2, k: u32) -> UVec2 {
    let d = 1u32 << k;
    UVec2::new(size.x.div_ceil(d), size.y.div_ceil(d))
}

/// Largest G-buffer [`GBuffer::check_size`] accepts (about 4K at 210
/// bytes per pixel is 1.7 GiB; wgpu cannot report free GPU memory, so
/// this is a fixed cap, \[design\]).
pub const MAX_GBUFFER_BYTES: u64 = 4 << 30;

/// Layout entries of the bindings `shade.wgsl` declares (0..=4 and
/// 20..=23), for every pass that includes it.
pub fn shade_entries(visibility: wgpu::ShaderStages) -> [wgpu::BindGroupLayoutEntry; 9] {
    [
        load_entry(0, visibility, ALBEDO_FORMAT),
        load_entry(1, visibility, LIGHT_FORMAT),
        load_entry(2, visibility, LIGHT_FORMAT),
        load_entry(3, visibility, NORMAL_MATERIAL_FORMAT),
        load_entry(4, visibility, DEPTH_FORMAT),
        volume_entry(20, visibility),
        load_entry(21, visibility, LIGHT_FORMAT),
        load_entry(22, visibility, LIGHT_FORMAT),
        load_entry(23, visibility, AO_FORMAT),
    ]
}

/// Binding of the scene colour ([`GBuffer::scene`]) in the groups of the
/// passes that read it (bloom, TAA, the upscalers' inputs). WGSL twin:
/// `t_scene` in `shade.wgsl`.
pub const SCENE_BINDING: u32 = 25;

/// Layout entry for [`SCENE_BINDING`].
pub fn scene_entry(visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    load_entry(SCENE_BINDING, visibility, SCENE_FORMAT)
}

/// Layout entry for a texture sampled with filtering (`binding`).
pub fn filtered_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

impl GBuffer {
    /// Bind group entries for [`shade_entries`].
    pub fn shade_bindings(&self) -> [wgpu::BindGroupEntry<'_>; 9] {
        fn view(binding: u32, v: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(v),
            }
        }
        [
            view(0, &self.albedo.view),
            view(1, &self.direct_final.view),
            view(2, &self.indirect_final.view),
            view(3, &self.normal_material.view),
            view(4, &self.depth.view),
            view(20, &self.fog_integrated.view),
            view(21, &self.specular_final.view),
            view(22, &self.clouds.view),
            view(23, &self.ao_final.view),
        ]
    }

    /// Bind group entry for [`scene_entry`].
    pub fn scene_binding(&self) -> wgpu::BindGroupEntry<'_> {
        wgpu::BindGroupEntry {
            binding: SCENE_BINDING,
            resource: wgpu::BindingResource::TextureView(&self.scene.view),
        }
    }
}

/// Layout entry for a write-only storage texture.
pub fn storage_write_entry(
    binding: u32,
    format: wgpu::TextureFormat,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

/// Layout entry for a texture read with `textureLoad`.
pub fn load_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    format: wgpu::TextureFormat,
) -> wgpu::BindGroupLayoutEntry {
    let sample_type = match format {
        wgpu::TextureFormat::Rgba16Uint
        | wgpu::TextureFormat::R32Uint
        | wgpu::TextureFormat::Rg32Uint => wgpu::TextureSampleType::Uint,
        _ => wgpu::TextureSampleType::Float { filterable: false },
    };
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_beyond_the_device_or_memory_are_refused() {
        let limits = wgpu::Limits {
            max_texture_dimension_2d: 8192,
            ..wgpu::Limits::default()
        };
        assert!(GBuffer::check_size(&limits, UVec2::new(1920, 1080)).is_ok());
        assert!(GBuffer::check_size(&limits, UVec2::new(8193, 16)).is_err());
        let wide = wgpu::Limits {
            max_texture_dimension_2d: 16384,
            ..limits
        };
        // 16384^2 at ~210 B/px is about 56 GB.
        let e = GBuffer::check_size(&wide, UVec2::splat(16384)).unwrap_err();
        assert!(e.to_string().contains("MiB"), "{e}");
        let px = 1920 * 1080;
        let per_px = GBuffer::bytes_for(UVec2::new(1920, 1080)) / px;
        assert!((180..300).contains(&per_px), "{per_px} bytes per pixel");
    }
}
