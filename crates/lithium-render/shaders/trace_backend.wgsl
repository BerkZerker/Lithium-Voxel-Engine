// trace_backend.wgsl: the world trace of the compute backend (the
// default, ARCHITECTURE §5, §7). Included by trace.wgsl; a pipeline built
// for the hardware ray-query backend loads trace_rq.wgsl in its place
// (Rust: passes::TraceBackend, ShaderLoader::load_variant), which
// defines trace_world with the same signature.

// The multi-level world trace without objects: the chunk, brick and
// voxel DDA of trace.wgsl.
fn trace_world(origin: vec3<f32>, dir: vec3<f32>, t_min: f32, t_max: f32, min_level: u32) -> Hit {
    return trace_world_dda(origin, dir, t_min, t_max, min_level);
}
