//! FSR 3.1's own textures and buffers (the SDK's internal and shared
//! resources, `ffx_fsr3upscaler.cpp` `getInternalResourceDescriptions`),
//! in WebGPU-core storage formats (`fsr3_common.wgsl` lists the
//! substitutions). Pairs are by the backend's own frame parity.

use glam::UVec2;

use crate::gbuffer::Target;

/// Mips of the shading-change pyramid the shading-change pass samples.
pub(super) const SPD_MIPS: u32 = 3;

/// The shading-change pyramid: one texture, a view per mip and one of
/// all of them.
#[derive(Debug)]
pub(super) struct Pyramid {
    pub all: wgpu::TextureView,
    pub mips: Vec<wgpu::TextureView>,
    pub sizes: Vec<UVec2>,
}

impl Pyramid {
    fn new(device: &wgpu::Device, size: UVec2) -> Self {
        let levels = (32 - size.x.max(size.y).max(1).leading_zeros()).min(SPD_MIPS);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fsr3.spd_mips"),
            size: wgpu::Extent3d {
                width: size.x,
                height: size.y,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mips = (0..levels)
            .map(|m| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: m,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let sizes = (0..levels)
            .map(|m| UVec2::new((size.x >> m).max(1), (size.y >> m).max(1)))
            .collect();
        Self {
            all: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            mips,
            sizes,
        }
    }
}

/// Every FSR 3.1 resource for one (render, output) size.
#[derive(Debug)]
pub(super) struct Resources {
    pub render: UVec2,
    pub output: UVec2,
    pub half: UVec2,
    pub dilated_depth: Target,
    pub dilated_motion: Target,
    /// Reconstructed previous nearest depth, `u32` float bits per render
    /// pixel (atomics; cleared every frame).
    pub recon_depth: wgpu::Buffer,
    pub farthest: Target,
    pub farthest_mip1: Target,
    pub luma: [Target; 2],
    pub pyramid: Pyramid,
    pub shading_change: Target,
    pub accumulation: [Target; 2],
    pub dilated_reactive: Target,
    pub luma_history: [Target; 2],
    pub luma_instability: Target,
    /// The output-size history (rgb colour, a lock).
    pub history: [Target; 2],
    /// New locks, `f32` per output pixel (written by the reactivity pass,
    /// read and cleared by the accumulation).
    pub new_locks: wgpu::Buffer,
}

impl Resources {
    pub(super) fn new(device: &wgpu::Device, render: UVec2, output: UVec2) -> Self {
        use wgpu::TextureFormat as F;
        let half = (render / 2).max(UVec2::ONE);
        let t = |label: &str, size, format| Target::new(device, label, size, format);
        let pair = |label: &str, size, format| {
            [0, 1].map(|i| Target::new(device, &format!("{label}[{i}]"), size, format))
        };
        let buffer = |label, texels: UVec2| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 4 * texels.x as u64 * texels.y as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            render,
            output,
            half,
            dilated_depth: t("fsr3.dilated_depth", render, F::R32Float),
            dilated_motion: t("fsr3.dilated_motion", render, F::Rg32Float),
            recon_depth: buffer("fsr3.recon_depth", render),
            farthest: t("fsr3.farthest", render, F::R32Float),
            farthest_mip1: t("fsr3.farthest_mip1", half, F::Rgba16Float),
            luma: pair("fsr3.luma", render, F::R32Float),
            pyramid: Pyramid::new(device, half),
            shading_change: t("fsr3.shading_change", half, F::R32Float),
            accumulation: pair("fsr3.accumulation", render, F::R32Float),
            dilated_reactive: t("fsr3.dilated_reactive", render, F::Rgba16Float),
            luma_history: pair("fsr3.luma_history", render, F::Rgba16Float),
            luma_instability: t("fsr3.luma_instability", render, F::R32Float),
            history: pair("fsr3.history", output, F::Rgba16Float),
            new_locks: buffer("fsr3.new_locks", output),
        }
    }
}
