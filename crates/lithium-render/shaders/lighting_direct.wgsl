// lighting_direct.wgsl: entries `main` and `main_sun` (part of
// lighting.wgsl), the direct light of every pixel, and the deferred
// entries (`deferred`, on Metal `deferred_direct` and `deferred_bounce`)
// that replay `main` and `bounce` for the pixels lighting_defer.wgsl
// queued.

// light_direct_start's results: the pixel is done, needs its sun ray, or
// is deferred (DEFER_TRANSLUCENT).
const START_DONE: u32 = 0u;
const START_SUN: u32 = 1u;
const START_DEFER: u32 = 2u;
// A `main` workgroup with more sun rays than this traces them in place
// (its lanes are busy anyway; queueing costs more there).
const SUN_DENSE: u32 = 32u;

// Entry `main_full` (FRAME_FLAG_DIRECT_FULL: lighting at half
// resolution, the sun at the internal one), one thread per internal
// pixel, bound with the internal frame group and G-buffer: the live sun
// of the pixel's voxel face (face_sun_light) into the internal raw direct
// texture, which upsample.wgsl adds to the upsampled light; 0 where
// `main` lights the whole pixel itself (sky, translucent surfaces, bright
// emitters).
@compute @workgroup_size(WG_X, WG_Y)
fn main_full(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let s = load_surface(gid.xy);
    var sun = vec3<f32>(0.0);
    if (s.valid && (materials[s.material].flags & FLAG_TRANSLUCENT) == 0u && !skip_lighting(s.material) && face_sees_sun(s.n, s.material)) {
        sun = face_sun_light(surface_voxel(s), s.level, s.n, s.material);
    }
    textureStore(out_direct, gid.xy, vec4<f32>(sun, 1.0));
}

// The pixels of a `main` workgroup that trace a sun ray or are deferred,
// and where their runs of the sun and deferral queues start.
var<workgroup> sun_count: atomic<u32>;
var<workgroup> sun_base: u32;
var<workgroup> defer_count: atomic<u32>;
var<workgroup> defer_base: u32;

// Entry `main`, one thread per pixel: direct sun light, and the indirect
// texel when GI is off (unoccluded sky ambient). In a workgroup with at
// most SUN_DENSE sun rays the pixels that need one are queued for
// `main_sun` instead (in the usual view a third to a half of the pixels
// face the sun, so warps tracing in place idle most of their lanes; queued, every lane of `main_sun` traces). One atomic per
// workgroup reserves each queue's run: per-pixel atomics on the shared
// counters cost more than the compaction saved where many pixels defer
// (the lake).
@compute @workgroup_size(WG_X, WG_Y)
fn main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(local_invocation_index) li: u32) {
    let size = u_frame.internal_size;
    let pixel = gid.xy;
    if (gid.y == 0u && gid.x < 6u) {
        sky_cube_update(gid.x);
    }
    var code = START_DONE;
    if (pixel.x < size.x && pixel.y < size.y) {
        code = light_direct_start(pixel);
    }
    var rank = 0u;
    if (code == START_SUN) {
        rank = atomicAdd(&sun_count, 1u);
    } else if (code == START_DEFER) {
        rank = atomicAdd(&defer_count, 1u);
    }
    workgroupBarrier();
    let dense = atomicLoad(&sun_count) > SUN_DENSE;
    if (li == 0u) {
        let n = select(atomicLoad(&sun_count), 0u, dense);
        var base = 0u;
        if (n > 0u) {
            base = atomicAdd(&defer_queue[DEFER_SUN], n);
            let groups = (base + n + 63u) / 64u;
            atomicMax(&sun_args[0], min(groups, DEFER_GROUPS_X));
            atomicMax(&sun_args[1], (groups + DEFER_GROUPS_X - 1u) / DEFER_GROUPS_X);
            atomicStore(&sun_args[2], 1u);
        }
        sun_base = base;
        let m = atomicLoad(&defer_count);
        var dbase = 0u;
        if (m > 0u) {
            dbase = atomicAdd(&defer_queue[DEFER_MAIN], m);
            let t = atomicAdd(&defer_queue[DEFER_TOTAL], m);
            let groups = (t + m + 63u) / 64u;
            atomicMax(&defer_args[0], min(groups, DEFER_GROUPS_X));
            atomicMax(&defer_args[1], (groups + DEFER_GROUPS_X - 1u) / DEFER_GROUPS_X);
            atomicStore(&defer_args[2], 1u);
        }
        defer_base = dbase;
    }
    workgroupBarrier();
    let item = pixel.x | (pixel.y << 16u);
    if (code == START_DEFER) {
        atomicStore(&defer_queue[DEFER_HEADER + defer_base + rank], item);
    } else if (code == START_SUN) {
        if (dense) {
            light_direct_sun(pixel);
        } else {
            atomicStore(&defer_queue[DEFER_HEADER + 2u * size.x * size.y + sun_base + rank], item);
        }
    }
}

// Entry `main_sun`, one thread per pixel `main` queued: its sun ray.
@compute @workgroup_size(64)
fn main_sun(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x + gid.y * (DEFER_GROUPS_X * 64u);
    if (i >= atomicLoad(&defer_queue[DEFER_SUN])) {
        return;
    }
    let cap = u_frame.internal_size.x * u_frame.internal_size.y;
    light_direct_sun(defer_pixel(atomicLoad(&defer_queue[DEFER_HEADER + 2u * cap + i])));
}

// Entry `deferred` (with TRACE_TRANSLUCENT), after `main` and `bounce`:
// one thread per deferred pixel, the `main` queue's first, then the
// `bounce` queue's (one dispatch, so one tail of the few long items).
@compute @workgroup_size(64)
fn deferred(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x + gid.y * (DEFER_GROUPS_X * 64u);
    let cap = u_frame.internal_size.x * u_frame.internal_size.y;
    let mains = atomicLoad(&defer_queue[DEFER_MAIN]);
    if (i < mains) {
        light_direct(defer_pixel(atomicLoad(&defer_queue[DEFER_HEADER + i])));
    } else if (i - mains < atomicLoad(&defer_queue[DEFER_BOUNCE])) {
        let item = atomicLoad(&defer_queue[DEFER_HEADER + cap + i - mains]);
        light_bounce(defer_pixel(item));
    }
}

// Entries `deferred_direct` and `deferred_bounce`: `deferred` in two
// kernels, dispatched one after the other over the same indirect
// arguments, on Metal only (Apple's shader compiler service crashed
// building the single kernel, which inlines both the translucent shading
// and the bounce; elsewhere two dispatches cost a second tail).
@compute @workgroup_size(64)
fn deferred_direct(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x + gid.y * (DEFER_GROUPS_X * 64u);
    if (i < atomicLoad(&defer_queue[DEFER_MAIN])) {
        light_direct(defer_pixel(atomicLoad(&defer_queue[DEFER_HEADER + i])));
    }
}

@compute @workgroup_size(64)
fn deferred_bounce(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x + gid.y * (DEFER_GROUPS_X * 64u);
    let cap = u_frame.internal_size.x * u_frame.internal_size.y;
    let mains = atomicLoad(&defer_queue[DEFER_MAIN]);
    if (i >= mains && i - mains < atomicLoad(&defer_queue[DEFER_BOUNCE])) {
        let item = atomicLoad(&defer_queue[DEFER_HEADER + cap + i - mains]);
        light_bounce(defer_pixel(item));
    }
}

// The work of `main` and `main_sun` at `pixel` in one thread (the
// deferred entries', built without DEFER_TRANSLUCENT).
fn light_direct(pixel: vec2<u32>) {
    if (light_direct_start(pixel) == START_SUN) {
        light_direct_sun(pixel);
    }
}

// The work of `main` at `pixel` up to its sun ray: START_SUN when the
// ray must be traced (light_direct_sun), START_DEFER for a translucent
// surface under DEFER_TRANSLUCENT (the caller queues it), else
// START_DONE with the pixel's light stored (sky, a translucent surface,
// no sun on the surface).
fn light_direct_start(pixel: vec2<u32>) -> u32 {
    let s = load_surface(pixel);
    let gi = (u_frame.flags & FRAME_FLAG_GI) != 0u;
    if (!s.valid) {
        store_direct(pixel, vec4<f32>(0.0));
        if (!gi) {
            store_indirect(pixel, vec4<f32>(0.0));
        }
        return START_DONE;
    }
    if (DEFER_TRANSLUCENT) {
        if ((materials[s.material].flags & FLAG_TRANSLUCENT) != 0u) {
            return START_DEFER;
        }
    }
    if (TRACE_TRANSLUCENT) {
        let m = materials[s.material];
        if ((m.flags & FLAG_TRANSLUCENT) != 0u) {
            // A translucent surface: all of its light (translucent.wgsl).
            let l = shade_translucent(pixel, s, m, camera_ray_dir(pixel));
            store_direct(pixel, vec4<f32>(l, 1.0));
            if (!gi) {
                store_indirect(pixel, vec4<f32>(0.0));
            }
            return START_DONE;
        }
    }
    // face_sun_light's tests before its ray; under FRAME_FLAG_DIRECT_FULL
    // `main_full` lights the pixel's sun, and only the specular pass reads
    // this one (its glossy pixels' shadow).
    var sun = face_sees_sun(s.n, s.material) && !skip_lighting(s.material);
    if ((u_frame.flags & FRAME_FLAG_DIRECT_FULL) != 0u) {
        sun = sun && (u_frame.flags & FRAME_FLAG_SPECULAR) != 0u && is_glossy(materials[s.material]);
    }
    if (sun) {
        return START_SUN;
    }
    store_direct(pixel, vec4<f32>(0.0, 0.0, 0.0, 1.0));
    if (!gi) {
        store_indirect(pixel, vec4<f32>(sky_ambient(s.n), 0.0));
    }
    return START_DONE;
}

// The rest of `main`'s work at `pixel` (light_direct_start returned
// true): its face's live sun ray.
fn light_direct_sun(pixel: vec2<u32>) {
    let s = load_surface(pixel);
    let gi = (u_frame.flags & FRAME_FLAG_GI) != 0u;
    let direct = face_sun_light(surface_voxel(s), s.level, s.n, s.material);
    if (DEFER_TRANSLUCENT && lighting_deferred) {
        defer_push(DEFER_MAIN, pixel);
        return;
    }
    store_direct(pixel, vec4<f32>(direct, 1.0));
    if (!gi) {
        store_indirect(pixel, vec4<f32>(sky_ambient(s.n), 0.0));
    }
}
