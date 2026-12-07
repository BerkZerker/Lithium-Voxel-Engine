//! The ray-query world layout and bind group (group 0 of every ray-query
//! pipeline: `world.wgsl`'s bindings, then `trace_rq.wgsl`'s).

use super::Accel;
use crate::gpu_world::GpuWorld;

impl Accel {
    /// The ray-query world layout: `GpuWorld`'s group 0 entries, then the
    /// records (9), brick lists (10) and the TLAS (12); the structures'
    /// offset is in the world uniform (`WorldUniform::rq_offset`). Mirrors
    /// `trace_rq.wgsl`.
    pub fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("world rq"),
            entries: &Self::layout_entries(),
        })
    }

    /// The entries of [`Accel::create_layout`] (static, so the binding
    /// budget test can count them without a device).
    pub fn layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
        let c = wgpu::ShaderStages::COMPUTE;
        let storage = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: c,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let mut entries = GpuWorld::layout_entries().to_vec();
        entries.push(storage(9));
        entries.push(storage(10));
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 12,
            visibility: c,
            ty: wgpu::BindingType::AccelerationStructure {
                vertex_return: false,
            },
            count: None,
        });
        entries
    }

    pub(super) fn bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        gpu_world: &GpuWorld,
        records: &wgpu::Buffer,
        prims: &wgpu::Buffer,
        tlas: &wgpu::Tlas,
    ) -> wgpu::BindGroup {
        let mut entries = gpu_world.bind_entries().to_vec();
        entries.push(wgpu::BindGroupEntry {
            binding: 9,
            resource: records.as_entire_binding(),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 10,
            resource: prims.as_entire_binding(),
        });
        entries.push(wgpu::BindGroupEntry {
            binding: 12,
            resource: tlas.as_binding(),
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world rq"),
            layout,
            entries: &entries,
        })
    }
}
