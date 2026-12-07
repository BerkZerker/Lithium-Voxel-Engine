// attr_test.wgsl: reads attribute values through world.wgsl attr_value
// for the attribute readback test
// (crates/lithium-render/tests/gpu_attr.rs). Bind group 1 (Rust twins:
// the query and result arrays in that test).

#include "common.wgsl"
#include "world.wgsl"

// x: brick pool slot; y: voxel index (bits 0..15) and layer (16..31).
@group(1) @binding(0) var<storage, read> queries: array<vec2<u32>>;
// The value, or ATTR_NONE when the brick has no page.
@group(1) @binding(1) var<storage, read_write> results: array<u32>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&queries)) {
        return;
    }
    let q = queries[i];
    results[i] = attr_value(q.x, q.y & 0xFFFFu, q.y >> 16u, ATTR_NONE);
}
