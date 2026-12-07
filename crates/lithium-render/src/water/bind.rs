//! The water's bindings in group 2 of a pass that reads it: the primary
//! pass, and the lighting pass, whose view rays (reflections, the ray
//! through glass) meet water as the primary ray does. Both bind the same
//! numbers, so the water's shader files serve both.
//!
//! WGSL twins: `water_common.wgsl` (7), `water_surface.wgsl` (8),
//! `water_waves.wgsl` (14-18).

use super::{WaterGpu, WaveMap};

/// Bindings of the water uniform and the moving water's store.
const UNIFORM: u32 = 7;
const STORE: u32 = 8;
/// First of the five wave bindings: the maps, the pyramids of highest
/// tops, the water columns, the ocean's field and its sampler.
const WAVES: u32 = 14;

/// The layout's entries.
pub(crate) fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 7] {
    let compute = wgpu::ShaderStages::COMPUTE;
    let texture = |binding: u32, sample_type| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: compute,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    };
    let uint = wgpu::TextureSampleType::Uint;
    [
        wgpu::BindGroupLayoutEntry {
            binding: UNIFORM,
            visibility: compute,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        crate::passes::storage_entry(STORE, true, 4),
        texture(WAVES, uint),
        texture(WAVES + 1, uint),
        texture(WAVES + 2, uint),
        texture(
            WAVES + 3,
            wgpu::TextureSampleType::Float { filterable: true },
        ),
        wgpu::BindGroupLayoutEntry {
            binding: WAVES + 4,
            visibility: compute,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ]
}

/// The bind group's entries for `water` and `waves`.
pub(crate) fn bind_entries<'a>(
    water: &'a WaterGpu,
    waves: &'a WaveMap,
) -> [wgpu::BindGroupEntry<'a>; 7] {
    let view = |binding: u32, v: &'a wgpu::TextureView| wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(v),
    };
    [
        wgpu::BindGroupEntry {
            binding: UNIFORM,
            resource: water.uniform.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: STORE,
            resource: water.store.as_entire_binding(),
        },
        view(WAVES, &waves.columns),
        view(WAVES + 1, &waves.max),
        view(WAVES + 2, &waves.water.view),
        view(WAVES + 3, &waves.ocean.field),
        wgpu::BindGroupEntry {
            binding: WAVES + 4,
            resource: wgpu::BindingResource::Sampler(&waves.ocean.sampler),
        },
    ]
}
