//! The world bind group (group 0): its layout entries, which mirror
//! `world.wgsl`, and the entries binding [`GpuWorld`]'s buffers.

use super::*;

/// Entries of the world layout ([`GpuWorld::layout_entries`]).
pub const LAYOUT_ENTRIES: usize = 12;
/// The bindings the base world layout leaves out: the sway's fields,
/// which the field pass writes (it keeps `u_sway`).
pub(super) const BASE_SKIPS: [u32; 2] = [14, 15];

fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

impl GpuWorld {
    /// The group 0 layout: bricks, chunks, level_tables, levels (uniform),
    /// materials, attr_index, objects, attr_pages, chunk_boxes (with the
    /// object grid's cells after the chunk slots), then the sway's field
    /// (14), last frame's field (15) and u_sway (16). Mirrors
    /// `world.wgsl`.
    pub fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world"),
            entries: &Self::layout_entries(),
        })
    }

    /// The group 0 layout entries (see [`GpuWorld::create_layout`]); the
    /// ray-query world layout extends them.
    pub fn layout_entries() -> [wgpu::BindGroupLayoutEntry; LAYOUT_ENTRIES] {
        [
            storage_entry(0),
            storage_entry(1),
            storage_entry(2),
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<WorldUniform>() as u64),
                },
                count: None,
            },
            storage_entry(4),
            storage_entry(5),
            storage_entry(6),
            storage_entry(7),
            storage_entry(8),
            storage_entry(14),
            storage_entry(15),
            wgpu::BindGroupLayoutEntry {
                binding: 16,
                visibility: wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(size_of::<SwayParams>() as u64),
                },
                count: None,
            },
        ]
    }

    /// The group 0 bind group entries, in [`GpuWorld::layout_entries`]
    /// order.
    pub fn bind_entries(&self) -> [wgpu::BindGroupEntry<'_>; LAYOUT_ENTRIES] {
        fn e(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            }
        }
        [
            e(0, &self.bricks),
            e(1, &self.chunks),
            e(2, &self.level_tables),
            e(3, &self.levels),
            e(4, &self.materials),
            e(5, &self.attr_index),
            e(6, &self.objects),
            e(7, &self.attr_pages),
            e(8, &self.chunk_boxes),
            e(14, &self.sway.field),
            e(15, &self.sway.field_prev),
            e(16, &self.sway.uniform),
        ]
    }
}
