//! The FSR 3.1 passes' bind group layouts and groups, described once per
//! pass as `(binding, Slot)` lists that both the layout and the groups
//! are made from (WGSL twins: the `@binding`s of each `fsr3_*.wgsl`).

/// What a binding holds.
#[derive(Debug, Clone, Copy)]
pub(super) enum Slot {
    /// The constants (`Fsr3Constants`).
    Uniform,
    /// The linear clamp sampler.
    Sampler,
    /// A float texture read with `textureLoad` only.
    Load,
    /// A float texture sampled with filtering (and maybe loaded).
    Sampled,
    /// A write-only storage texture of this format.
    Store(wgpu::TextureFormat),
    /// A read-only storage buffer.
    BufRead,
    /// A read-write storage buffer.
    BufRw,
}

/// A bound resource.
pub(super) enum Res<'a> {
    Buffer(&'a wgpu::Buffer),
    View(&'a wgpu::TextureView),
    Sampler(&'a wgpu::Sampler),
}

use Slot::*;

/// `fsr3_prepare_inputs.wgsl`.
pub(super) const PREPARE_INPUTS: &[(u32, Slot)] = &[
    (0, Uniform),
    (1, Load),
    (2, Load),
    (3, Load),
    (4, Store(wgpu::TextureFormat::Rg32Float)),
    (5, Store(wgpu::TextureFormat::R32Float)),
    (6, BufRw),
    (7, Store(wgpu::TextureFormat::R32Float)),
    (8, Store(wgpu::TextureFormat::R32Float)),
];
/// `fsr3_farthest.wgsl`.
pub(super) const FARTHEST: &[(u32, Slot)] = &[
    (0, Uniform),
    (1, Load),
    (2, Store(wgpu::TextureFormat::Rgba16Float)),
];
/// `fsr3_shading_pyramid.wgsl` `scp_mip0`.
pub(super) const SCP_MIP0: &[(u32, Slot)] = &[
    (0, Uniform),
    (1, Load),
    (2, Load),
    (3, Load),
    (4, Store(wgpu::TextureFormat::Rgba16Float)),
];
/// `fsr3_shading_pyramid.wgsl` `scp_down`.
pub(super) const SCP_DOWN: &[(u32, Slot)] = &[
    (0, Uniform),
    (5, Load),
    (6, Store(wgpu::TextureFormat::Rgba16Float)),
];
/// `fsr3_shading_change.wgsl`.
pub(super) const SHADING_CHANGE: &[(u32, Slot)] = &[
    (0, Uniform),
    (1, Sampled),
    (2, Sampler),
    (3, Store(wgpu::TextureFormat::R32Float)),
];
/// `fsr3_reactivity.wgsl`.
pub(super) const REACTIVITY: &[(u32, Slot)] = &[
    (0, Uniform),
    (1, BufRead),
    (2, Load),
    (3, Load),
    (4, Sampled),
    (5, Sampler),
    (6, Load),
    (7, Load),
    (8, Load),
    (9, Store(wgpu::TextureFormat::Rgba16Float)),
    (10, BufRw),
    (11, Store(wgpu::TextureFormat::R32Float)),
];
/// `fsr3_instability.wgsl`.
pub(super) const INSTABILITY: &[(u32, Slot)] = &[
    (0, Uniform),
    (1, Sampled),
    (2, Sampler),
    (3, Load),
    (4, Sampled),
    (6, Load),
    (7, Store(wgpu::TextureFormat::Rgba16Float)),
    (8, Store(wgpu::TextureFormat::R32Float)),
];
/// `fsr3_accumulate.wgsl`.
pub(super) const ACCUMULATE: &[(u32, Slot)] = &[
    (0, Uniform),
    (1, Sampled),
    (2, Sampler),
    (3, Load),
    (4, Load),
    (5, Sampled),
    (6, Load),
    (7, Load),
    (8, Store(wgpu::TextureFormat::Rgba16Float)),
    (9, BufRw),
];
/// `fsr3_rcas.wgsl`.
pub(super) const RCAS: &[(u32, Slot)] = &[
    (0, Uniform),
    (1, Load),
    (2, Store(wgpu::TextureFormat::Rgba16Float)),
];

/// The layout of `slots`.
pub(super) fn layout(
    device: &wgpu::Device,
    label: &str,
    slots: &[(u32, Slot)],
) -> wgpu::BindGroupLayout {
    let entries: Vec<wgpu::BindGroupLayoutEntry> = slots
        .iter()
        .map(|&(binding, slot)| {
            let ty = match slot {
                Uniform => wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        size_of::<super::Fsr3Constants>() as u64
                    ),
                },
                Sampler => wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                Load | Sampled => wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float {
                        filterable: matches!(slot, Sampled),
                    },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                Store(format) => wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                BufRead | BufRw => wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage {
                        read_only: matches!(slot, BufRead),
                    },
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(4),
                },
            };
            wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty,
                count: None,
            }
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

/// A group of `layout` over `resources` (binding order of its slots).
pub(super) fn group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    resources: &[(u32, Res<'_>)],
) -> wgpu::BindGroup {
    let entries: Vec<wgpu::BindGroupEntry> = resources
        .iter()
        .map(|(binding, r)| wgpu::BindGroupEntry {
            binding: *binding,
            resource: match r {
                Res::Buffer(b) => b.as_entire_binding(),
                Res::View(v) => wgpu::BindingResource::TextureView(v),
                Res::Sampler(s) => wgpu::BindingResource::Sampler(s),
            },
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}
