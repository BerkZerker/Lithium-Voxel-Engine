// lighting_defer.wgsl: the lighting pass's queues (part of lighting.wgsl,
// which includes it after its bindings): the deferral queues of
// DEFER_TRANSLUCENT and the sun queue of `main_sun` in defer_queue, and
// trace_lighting, the trace every lighting ray of `main` and `bounce`
// takes, which flags a pixel for deferral when its plain walk stops at a
// translucent voxel. The entries that drain the queues are in
// lighting_direct.wgsl (Rust: passes::lighting::DeferQueue).

// defer_queue layout (passes::lighting::DEFER_HEADER_WORDS).
const DEFER_MAIN: u32 = 0u;
const DEFER_BOUNCE: u32 = 1u;
const DEFER_TOTAL: u32 = 2u;
const DEFER_SUN: u32 = 3u;
const DEFER_HEADER: u32 = 4u;
// Workgroups per row of a deferred dispatch (64 threads each;
// passes::lighting::DEFER_GROUPS_X).
const DEFER_GROUPS_X: u32 = 1024u;

// Set by trace_lighting under DEFER_TRANSLUCENT when the plain walk
// stopped at a translucent voxel: the pixel is deferred.
var<private> lighting_deferred: bool = false;

// Set while tracing a light page entry's static sun ray: the pages hold
// the static world's visibility (pixels near objects trace their own
// rays), so the ray does not see objects.
var<private> lighting_world_only: bool = false;

// Queue `pixel` on queue `q` and grow its dispatch.
fn defer_push(q: u32, pixel: vec2<u32>) {
    let i = atomicAdd(&defer_queue[q], 1u);
    let cap = u_frame.internal_size.x * u_frame.internal_size.y;
    atomicStore(&defer_queue[DEFER_HEADER + q * cap + i], pixel.x | (pixel.y << 16u));
    let t = atomicAdd(&defer_queue[DEFER_TOTAL], 1u);
    if (t % 64u == 0u) {
        let groups = t / 64u + 1u;
        atomicMax(&defer_args[0], min(groups, DEFER_GROUPS_X));
        atomicMax(&defer_args[1], (groups + DEFER_GROUPS_X - 1u) / DEFER_GROUPS_X);
        atomicStore(&defer_args[2], 1u);
    }
}

fn defer_pixel(item: u32) -> vec2<u32> {
    return vec2<u32>(item & 0xFFFFu, item >> 16u);
}

// trace_secondary for the lighting rays: under DEFER_TRANSLUCENT the
// world walk stops at a translucent voxel as at any other, and such a
// hit sets lighting_deferred (the crossing walk would go on from there;
// objects are traced only after a world hit that is final).
fn trace_lighting(origin: vec3<f32>, dir: vec3<f32>, t_max: f32, level: u32, segment_voxels: f32) -> Hit {
    if (!DEFER_TRANSLUCENT) {
        if (TRACE_OBJECTS && lighting_world_only) {
            return trace_secondary_world(origin, dir, t_max, level, segment_voxels);
        }
        return trace_secondary(origin, dir, t_max, level, segment_voxels);
    }
    let h = trace_secondary_world(origin, dir, t_max, level, segment_voxels);
    if (h.hit && is_translucent(h.material)) {
        lighting_deferred = true;
        return h;
    }
    if (!TRACE_OBJECTS || lighting_world_only) {
        return h;
    }
    let o = trace_objects(origin, dir, 0.0, select(t_max, h.t, h.hit));
    if (o.hit) {
        return o;
    }
    return h;
}
