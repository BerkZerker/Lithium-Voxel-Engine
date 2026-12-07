//! Metal's per-stage binding budget: Apple GPUs allow at most 29 buffer
//! and acceleration structure bindings per shader stage across all bind
//! groups of a pipeline, while desktop Vulkan GPUs allow far more, so a
//! layout that grows past it only fails on Apple Silicon / Metal. This
//! test counts the layouts of the pipelines that bind the most (the
//! lighting, emissive and temporal passes and the light pages' upkeep, on
//! both world layouts) against that limit.

use crate::accel::Accel;
use crate::gpu_world::GpuWorld;
use crate::passes::cache::RadianceCache;
use crate::passes::emissive::EmissivePass;
use crate::passes::lighting::LightingPass;
use crate::passes::sky::SkyPass;
use crate::passes::storage_entry;
use crate::passes::temporal::TemporalPass;
use crate::renderer::frame_layout_entries;

/// `max_buffers_and_acceleration_structures_per_shader_stage` on Apple
/// silicon (Metal argument table limit of 31 minus wgpu's reserved slots).
const METAL_BUFFERS_PER_STAGE: usize = 29;

fn counted(entries: &[wgpu::BindGroupLayoutEntry]) -> usize {
    entries
        .iter()
        .filter(|e| {
            matches!(
                e.ty,
                wgpu::BindingType::Buffer { .. } | wgpu::BindingType::AccelerationStructure { .. }
            ) && e.visibility.contains(wgpu::ShaderStages::COMPUTE)
        })
        .count()
}

/// Every pipeline's bind groups, by name, on the compute and ray-query
/// world layouts.
fn pipelines() -> Vec<(String, usize)> {
    let frame = frame_layout_entries().to_vec();
    let cache_args = vec![storage_entry(0, false, 16)];
    let worlds = [
        ("compute", GpuWorld::layout_entries().to_vec()),
        ("rq", Accel::layout_entries()),
    ];
    let mut out = Vec::new();
    for (backend, world) in &worlds {
        let groups: [(&str, Vec<Vec<wgpu::BindGroupLayoutEntry>>); 4] = [
            (
                "lighting",
                vec![
                    LightingPass::layout_entries(),
                    SkyPass::read_layout_entries(),
                ],
            ),
            ("emissive", vec![EmissivePass::layout_entries()]),
            ("temporal", vec![TemporalPass::layout_entries()]),
            (
                "cache upkeep",
                vec![RadianceCache::layout_entries().to_vec(), cache_args.clone()],
            ),
        ];
        for (name, rest) in groups {
            let n =
                counted(world) + counted(&frame) + rest.iter().map(|g| counted(g)).sum::<usize>();
            out.push((format!("{name} ({backend})"), n));
        }
    }
    out
}

#[test]
fn every_layout_fits_metals_buffer_budget() {
    let pipelines = pipelines();
    for (name, n) in &pipelines {
        println!("{name}: {n} buffer bindings");
    }
    let over: Vec<_> = pipelines
        .iter()
        .filter(|(_, n)| *n > METAL_BUFFERS_PER_STAGE)
        .collect();
    assert!(
        over.is_empty(),
        "over Metal's {METAL_BUFFERS_PER_STAGE} buffer bindings per stage: {over:?}"
    );
}
