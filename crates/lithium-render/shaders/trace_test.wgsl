// trace_test.wgsl: traces a buffer of rays with trace.wgsl for the
// GPU-vs-CPU agreement test (crates/lithium-render/tests/gpu_trace.rs).
// Bind group 1 (Rust twins: TestRay, TestHit in that test).

#include "common.wgsl"
#include "trace.wgsl"

struct TestRay {
    origin: vec3<f32>,
    t_max: f32,
    dir: vec3<f32>,
    min_level: u32,
    // Beam skip distance (trace_skip_t); only used by pipelines built
    // with TRACE_RESTART.
    t_skip: f32,
    // Bit 0: cross translucent voxels (trace_skip_translucent; pipelines
    // built with TRACE_TRANSLUCENT).
    flags: u32,
    _pad1: u32,
    _pad2: u32,
}

struct TestHit {
    t: f32,
    material: u32,
    level: u32,
    iterations: u32,
    normal: vec3<i32>,
    hit: u32,
    voxel: vec3<i32>,
    // Hit.object: index into `objects`, OBJECT_NONE for the world.
    object: u32,
    // trace_optical_depth and trace_translucent_t after the trace.
    optical_depth: vec3<f32>,
    translucent_t: f32,
}

@group(1) @binding(0) var<storage, read> rays: array<TestRay>;
@group(1) @binding(1) var<storage, read_write> hits: array<TestHit>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&rays)) {
        return;
    }
    let r = rays[i];
    trace_skip_t = r.t_skip;
    trace_translucent_begin((r.flags & 1u) != 0u);
    let h = trace(r.origin, r.dir, 0.0, r.t_max, r.min_level);
    hits[i] = TestHit(h.t, h.material, h.level, h.iterations, h.normal, select(0u, 1u, h.hit), h.voxel, h.object, trace_optical_depth, trace_translucent_t);
}
