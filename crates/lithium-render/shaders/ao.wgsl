// ao.wgsl: the short-range ambient occlusion's resolve (lighting.md
// "Short-range ambient occlusion"). Rust twin: lithium_render::passes::ao. Entry `ao_resolve`, one thread per pixel,
// after the lighting pass's `ao` entry: the raw AO of the pixel's 3x3
// neighbours on its own plane (same normal, depth within 5 %), blended
// with the pixel's history reprojected through the motion vectors (kept
// when last frame's distance to the same point agrees within 5 %), at
// most LookUniform.ao_history frames deep. Its own filter, not the GI's
// à-trous: that one blurs contact darkness away. shade.wgsl multiplies
// the result into the indirect light.

#include "common.wgsl"
#include "frame.wgsl"

@group(2) @binding(0) var ao_depth: texture_2d<f32>;
@group(2) @binding(1) var ao_normal_material: texture_2d<u32>;
@group(2) @binding(2) var ao_motion: texture_2d<f32>;
// This frame's raw AO (lighting.wgsl `ao`).
@group(2) @binding(3) var ao_raw: texture_2d<f32>;
// Last frame's history and this frame's: (AO, distance, length).
@group(2) @binding(4) var ao_prev: texture_2d<f32>;
@group(2) @binding(5) var ao_hist_out: texture_storage_2d<rgba16float, write>;
// The resolved AO (shade.wgsl).
@group(2) @binding(6) var ao_out: texture_storage_2d<r32float, write>;

// Relative distance difference that still counts as the same surface.
const AO_SAME_DEPTH: f32 = 0.05;

@compute @workgroup_size(8, 8)
fn ao_resolve(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let pixel = gid.xy;
    let nm = textureLoad(ao_normal_material, pixel, 0);
    if (nm.a == SKY_LEVEL) {
        textureStore(ao_hist_out, pixel, vec4<f32>(1.0, 0.0, 0.0, 0.0));
        textureStore(ao_out, pixel, vec4<f32>(1.0));
        return;
    }
    let t = textureLoad(ao_depth, pixel, 0).x;
    let raw = textureLoad(ao_raw, pixel, 0).x;
    if (raw >= AO_BAKED) {
        // Baked per voxel face (lighting.wgsl `ao`): no filter, no history.
        textureStore(ao_hist_out, pixel, vec4<f32>(raw - AO_BAKED, t, 1.0, 0.0));
        textureStore(ao_out, pixel, vec4<f32>(raw - AO_BAKED));
        return;
    }
    // The pixel's plane in its 3x3.
    var sum = 0.0;
    var weight = 0.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let q = vec2<i32>(pixel) + vec2<i32>(dx, dy);
            if (any(q < vec2<i32>(0)) || any(q >= vec2<i32>(size))) {
                continue;
            }
            let qn = textureLoad(ao_normal_material, vec2<u32>(q), 0);
            let qt = textureLoad(ao_depth, vec2<u32>(q), 0).x;
            if (all(qn.xy == nm.xy) && abs(qt - t) <= AO_SAME_DEPTH * t) {
                let v = textureLoad(ao_raw, vec2<u32>(q), 0).x;
                sum += select(v, v - AO_BAKED, v >= AO_BAKED);
                weight += 1.0;
            }
        }
    }
    let now = sum / max(weight, 1.0);
    var ao = now;
    var len = 1.0;
    if ((u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        let uv = pixel_uv(pixel);
        let prev_uv = uv - textureLoad(ao_motion, pixel, 0).xy;
        let q = uv_pixel(prev_uv);
        if (all(q >= vec2<i32>(0)) && all(q < vec2<i32>(size))) {
            let h = textureLoad(ao_prev, vec2<u32>(q), 0);
            // Last frame's distance to this pixel's point.
            let p = camera_ray_dir(pixel) * t + u_camera.position - u_camera.prev_position;
            let expect = length(p);
            if (h.z > 0.0 && abs(h.y - expect) <= AO_SAME_DEPTH * expect) {
                len = min(h.z + 1.0, f32(max(u_frame.look.ao_history, 1u)));
                ao = mix(h.x, now, 1.0 / len);
            }
        }
    }
    textureStore(ao_hist_out, pixel, vec4<f32>(ao, t, len, 0.0));
    textureStore(ao_out, pixel, vec4<f32>(ao));
}
