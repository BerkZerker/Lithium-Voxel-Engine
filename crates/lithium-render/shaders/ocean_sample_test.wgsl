// ocean_sample_test.wgsl: reads the ocean's fields (ocean_sample.wgsl) at
// query points, as the wave maps and the far water's shading do, for the
// test against the simulation's sea
// (crates/lithium-render/tests/gpu_ocean.rs). Group 2 (Rust twins: the
// fields, sampler, water uniform, query and result buffers in that
// test); the includes are wave_map.wgsl's, whose bindings in groups 0
// and 1 the entry point does not touch.

#include "common.wgsl"
#include "frame.wgsl"
#include "trace.wgsl"
#include "water_common.wgsl"

@group(2) @binding(3) var ocean_field: texture_2d_array<f32>;
@group(2) @binding(4) var ocean_sampler: sampler;

#include "ocean_sample.wgsl"

// A point of the world: whole level 0 columns and the fraction of one.
struct OceanQuery {
    p: vec2<i32>,
    f: vec2<f32>,
}

@group(2) @binding(10) var<storage, read> queries: array<OceanQuery>;
// Per query: height, displacement x and z (level 0 voxels), the
// Jacobian less one, of cascades 1 and 2 (the ones lithium_core::sea
// holds) at level 0's mips.
@group(2) @binding(11) var<storage, read_write> results: array<vec4<f32>>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&queries)) {
        return;
    }
    let q = queries[i];
    results[i] = ocean_sample(q.p, q.f, 0.0, vec3<f32>(0.0, 1.0, 1.0));
}
