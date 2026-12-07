// cloud_field_test.wgsl: evaluates the cloud field (cloud_field.wgsl) at
// query columns for the CPU/GPU equality test
// (crates/lithium-render/tests/gpu_clouds.rs). Bind group 0 (Rust twins:
// the field, query and result buffers in that test).

#include "cloud_field.wgsl"

@group(0) @binding(0) var<storage, read> field: CloudFrame;
@group(0) @binding(1) var<storage, read> cells: array<vec2<i32>>;
// The column's 128 cell bits.
@group(0) @binding(2) var<storage, read_write> results: array<vec4<u32>>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&cells)) {
        return;
    }
    let f = field;
    results[i] = cloud_column(f, cells[i]);
}
