// secondary.wgsl: secondary rays with LOD stepping, shared by the passes
// that trace from a surface (lighting.wgsl, emissive.wgsl, fog.wgsl).
// Ray utilities only: no light. Needs trace.wgsl (and world.wgsl).

// Secondary rays start this many voxels (of the hit level) off the surface.
const SPAWN_OFFSET_VOXELS: f32 = 0.02;

// Secondary rays trace the hit's own level for this many of its voxels,
// then switch to the next coarser level, doubling the segment each time
// (a cone-like footprint: distant occluders only need coarse detail).
// 160 voxels (16 m at level 0) keep a canopy's gaps: the any-rule closes
// them at the coarser levels, and with 8 and 4 voxels a closed stand's
// floor got no sun, sky or bounce at all.
const SUN_SEGMENT_VOXELS: f32 = 160.0;
const BOUNCE_SEGMENT_VOXELS: f32 = 160.0;

// How far past its limit a ray that found nothing is followed before it
// counts as open sky (metres; trace_escapes).
const ESCAPE_DISTANCE: f32 = 64.0;

// Whether a ray that stopped at `p` (its limit) without a hit reaches the
// sky: followed at the coarsest level for ESCAPE_DISTANCE, starting two
// coarse voxels on (the any-rule's fatter voxels around `p`). Without it
// every bounce, shadow and fog ray limited to tens of metres would see
// sky and sun inside large sealed underground chambers.
fn trace_escapes(p: vec3<f32>, dir: vec3<f32>) -> bool {
    let coarsest = u_world.level_count - 1u;
    let t0 = 2.0 * lod_voxel_size(coarsest);
    return !trace_world(p, dir, t0, ESCAPE_DISTANCE, coarsest).hit;
}

// trace() for secondary rays with LOD stepping: [0, s) at `level`,
// [s, 3s) at level + 1, [3s, 7s) at level + 2, ..., up to t_max. The
// first segment clears the surface's own fine detail, so the fatter
// coarse geometry (any-rule) never self-intersects at the origin.
// Objects are traced once, after the world, up to the world hit.
fn trace_secondary(origin: vec3<f32>, dir: vec3<f32>, t_max: f32, level: u32, segment_voxels: f32) -> Hit {
    if (!TRACE_OBJECTS) {
        return trace_secondary_world(origin, dir, t_max, level, segment_voxels);
    }
    let h = trace_secondary_world(origin, dir, t_max, level, segment_voxels);
    let o = trace_objects(origin, dir, 0.0, select(t_max, h.t, h.hit));
    if (o.hit) {
        return o;
    }
    return h;
}

// The world part of trace_secondary.
fn trace_secondary_world(origin: vec3<f32>, dir: vec3<f32>, t_max: f32, level: u32, segment_voxels: f32) -> Hit {
    let coarsest = u_world.level_count - 1u;
    var seg = segment_voxels * lod_voxel_size(level);
    var t0 = 0.0;
    var l = level;
    loop {
        let t1 = select(min(t0 + seg, t_max), t_max, l >= coarsest);
        let h = trace_world(origin, dir, t0, t1, l);
        if (h.hit || t1 >= t_max) {
            return h;
        }
        t0 = t1;
        seg *= 2.0;
        l += 1u;
    }
    return miss(0u);
}


// trace() for the rays that show the world to the camera by way of a
// surface: reflections (water, glass, glossy materials) and the view
// through glass and water. They take the primary rays' level schedule
// from the surface on (each level while the ray is within its
// max_trace_distance, never finer than the surface's own level), so what
// they show is as detailed as the view itself would be at that distance;
// the light rays' LOD-stepped cone (trace_secondary) went coarse after 4
// to 8 voxels, which is immediately noticeable in a mirror reflection.
// Their cost is bounded by their distance limits and the glossy roughness
// cut, not by detail.
fn trace_view(origin: vec3<f32>, dir: vec3<f32>, t_max: f32, level: u32) -> Hit {
    return trace(origin, dir, 0.0, t_max, level);
}

// Segment length of trace_to_point in voxels of the segment's level
// (chosen to balance LOD transition overhead against fine traversal cost
// for ReSTIR DI shadow rays).
const POINT_SEGMENT_VOXELS: f32 = 32.0;

// trace() towards a point `t_max` away (a shadow ray to a light voxel's
// face): LOD-stepped like trace_secondary, but a segment never uses a
// level whose voxels are larger than a quarter of the distance left, so
// the fatter coarse voxels never swallow the end point (the ray steps
// back down to fine levels as it nears the target). Objects are traced
// after the world, up to its hit.
fn trace_to_point(origin: vec3<f32>, dir: vec3<f32>, t_max: f32, level: u32) -> Hit {
    let h = trace_to_point_world(origin, dir, t_max, level);
    if (TRACE_OBJECTS) {
        let o = trace_objects(origin, dir, 0.0, select(t_max, h.t, h.hit));
        if (o.hit) {
            return o;
        }
    }
    return h;
}

// The world part of trace_to_point (the light store's bake: the static
// world only).
fn trace_to_point_world(origin: vec3<f32>, dir: vec3<f32>, t_max: f32, level: u32) -> Hit {
    let coarsest = u_world.level_count - 1u;
    var t0 = 0.0;
    var l = level;
    var h = miss(0u);
    loop {
        let remain = t_max - t0;
        let cap = u32(max(floor(log2(max(remain * VOXELS_PER_METER * 0.25, 1.0))), 0.0));
        let lv = min(min(l, max(cap, 0u)), coarsest);
        let t1 = min(t0 + POINT_SEGMENT_VOXELS * lod_voxel_size(lv), t_max);
        h = trace_world(origin, dir, t0, t1, lv);
        if (h.hit || t1 >= t_max) {
            break;
        }
        t0 = t1;
        l += 1u;
    }
    return h;
}
