// specular.wgsl: the specular resolve (lighting-math "GGX specular").
// Entry `specular_resolve`, one thread per pixel, after lighting.wgsl's
// `specular` traced the raw reflections: glossy pixels average the raw
// samples of the neighbours on their own plane with the same material
// (the ratio estimator of Stachowiak 2015 with the neighbours' lobes
// taken as equal: one plane, one roughness), over a square that shrinks
// with the roughness (5x5 from 0.2 up, 3x3 from 0.1, the pixel alone
// below: a mirror stays sharp), then blend that with last frame's
// specular
// at the reprojected pixel (motion vectors; geometry as the denoiser
// tests it) with a short history: at least SPEC_ALPHA_SMOOTH of the new
// value for mirror-like materials, SPEC_ALPHA_ROUGH at the glossy limit
// (look.toml [specular] max_roughness)
// (a reflection does not move with the surface, so a long history
// smears it). The sun's GGX lobe is added per pixel before the blend,
// evaluated analytically and shadowed by the visibility of this frame's
// sun ray (the raw direct light over the unshadowed sun term: no ray of
// its own). Other pixels write zero.

//
// Bind group 2: Rust twin lithium_render::passes::specular.

#include "common.wgsl"
#include "world.wgsl"
#include "frame.wgsl"
#include "ggx.wgsl"

@group(2) @binding(0) var sp_depth: texture_2d<f32>;
@group(2) @binding(1) var sp_normal_material: texture_2d<u32>;
@group(2) @binding(2) var sp_motion: texture_2d<f32>;
// Last frame's geometry (denoise.wgsl's geometry texels).
@group(2) @binding(3) var sp_prev_geometry: texture_2d<u32>;
// lighting.wgsl `specular`: rgb light before Fresnel, a hit distance
// (-1: not glossy).
@group(2) @binding(4) var sp_raw: texture_2d<f32>;
// Last frame's history: rgb, a history length.
@group(2) @binding(5) var sp_prev: texture_2d<f32>;
@group(2) @binding(6) var sp_out: texture_storage_2d<rgba16float, write>;
// The composite's input (the same light).
@group(2) @binding(7) var sp_final: texture_storage_2d<rgba16float, write>;
// This frame's raw sun light (lighting.wgsl out_direct).
@group(2) @binding(10) var sp_direct: texture_2d<f32>;

// The sun's highlight is clamped to this luminance (translucent.wgsl's
// MAX_REFLECTION_LUMINANCE: a glint, not a firefly).
const SPEC_MAX_SUN_LUMINANCE: f32 = 64.0;

// The sun's GGX lobe at a surface with normal `n` seen along `v` (towards
// the camera), shadowed by visibility `vis`: D G2 E / (4 n.v), E the
// sun's irradiance.
fn sun_lobe(n: vec3<f32>, v: vec3<f32>, a: f32, vis: f32) -> vec3<f32> {
    let nl = dot(n, u_frame.sun_dir);
    if (nl <= 0.0 || u_frame.sun_intensity <= 0.0 || vis <= 0.0) {
        return vec3<f32>(0.0);
    }
    let nv = max(dot(n, v), 1e-4);
    let h = normalize(v + u_frame.sun_dir);
    let lobe = ggx_d(max(dot(n, h), 0.0), a) * smith_g1(nv, a) * smith_g1(nl, a) / (4.0 * nv);
    var sun = u_frame.sun_color * (u_frame.sun_intensity * PI * lobe);
    let lum = luminance(sun);
    if (lum > SPEC_MAX_SUN_LUMINANCE) {
        sun *= SPEC_MAX_SUN_LUMINANCE / lum;
    }
    return sun * vis;
}

// Smallest blend weight of new light: mirror-like and at the glossy limit.
const SPEC_ALPHA_SMOOTH: f32 = 0.3;
const SPEC_ALPHA_ROUGH: f32 = 0.08;
// Longest history counted (frames).
const SPEC_MAX_HISTORY: f32 = 64.0;
// Largest neighbour radius of the resolve (pixels), and the radius per
// unit of roughness below it (0.2 and up: 2; 0.1: 1; a mirror: 0).
const SPEC_RADIUS: i32 = 2;
const SPEC_RADIUS_PER_ROUGHNESS: f32 = 10.0;

@compute @workgroup_size(8, 8)
fn specular_resolve(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let pixel = gid.xy;
    let nm = textureLoad(sp_normal_material, pixel, 0);
    if (nm.a == SKY_LEVEL || !is_glossy(materials[nm.b])) {
        textureStore(sp_out, pixel, vec4<f32>(0.0));
        textureStore(sp_final, pixel, vec4<f32>(0.0));
        return;
    }
    let m = materials[nm.b];
    let n = gbuffer_normal_decode(nm.xy);
    let t = textureLoad(sp_depth, pixel, 0).x;
    let x = camera_ray_dir(pixel) * t;
    let tol = 0.5 * lod_voxel_size(nm.a);
    let radius = min(SPEC_RADIUS, i32(m.roughness * SPEC_RADIUS_PER_ROUGHNESS + 1e-3));
    var sum = vec3<f32>(0.0);
    var w_sum = 0.0;
    for (var dy = -radius; dy <= radius; dy++) {
        for (var dx = -radius; dx <= radius; dx++) {
            let q = vec2<i32>(pixel) + vec2<i32>(dx, dy);
            if (any(q < vec2<i32>(0)) || any(q >= vec2<i32>(size))) {
                continue;
            }
            let qu = vec2<u32>(q);
            let qnm = textureLoad(sp_normal_material, qu, 0);
            if (qnm.b != nm.b || any(qnm.xy != nm.xy) || qnm.a == SKY_LEVEL) {
                continue;
            }
            let qx = camera_ray_dir(qu) * textureLoad(sp_depth, qu, 0).x;
            if (abs(dot(n, qx - x)) > tol) {
                continue;
            }
            let r = textureLoad(sp_raw, qu, 0);
            if (r.a < 0.0) {
                continue;
            }
            sum += r.rgb;
            w_sum += 1.0;
        }
    }
    var cur = textureLoad(sp_raw, pixel, 0).rgb;
    if (w_sum > 0.0) {
        cur = sum / w_sum;
    }
    // Sun visibility of this frame's (jittered, tinted) sun ray.
    let unshadowed = luminance(u_frame.sun_color) * u_frame.sun_intensity * max(dot(n, u_frame.sun_dir), 0.0);
    let vis = select(0.0, clamp(luminance(textureLoad(sp_direct, pixel, 0).rgb) / unshadowed, 0.0, 1.0), unshadowed > 0.0);
    let view = -camera_ray_dir(pixel);
    cur += sun_lobe(n, view, ggx_alpha(m.roughness), vis);
    var out = cur;
    var len = 1.0;
    if ((u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        let uv = pixel_uv(pixel);
        let motion = textureLoad(sp_motion, pixel, 0);
        let q = uv_pixel(uv - motion.xy);
        if (all(q >= vec2<i32>(0)) && all(q < vec2<i32>(size))) {
            var expected = length(x + u_camera.position - u_camera.prev_position);
            if (motion.z > 0.0) {
                expected = motion.z;
            }
            let gtol = 2.0 * lod_voxel_size(nm.a) + 0.01 * expected;
            let g = textureLoad(sp_prev_geometry, q, 0).xy;
            let pn = oct_decode(unpack2x16unorm(g.y));
            let pt = bitcast<f32>(g.x & 0x7FFFFFFFu);
            let prev = textureLoad(sp_prev, q, 0);
            if (prev.a > 0.0 && abs(pt - expected) <= gtol && dot(pn, n) >= 0.9) {
                len = min(prev.a + 1.0, SPEC_MAX_HISTORY);
                let floor_alpha = mix(SPEC_ALPHA_SMOOTH, SPEC_ALPHA_ROUGH, clamp(m.roughness / u_frame.look.specular_max_roughness, 0.0, 1.0));
                out = mix(prev.rgb, cur, max(1.0 / len, floor_alpha));
            }
        }
    }
    textureStore(sp_out, pixel, vec4<f32>(out, len));
    textureStore(sp_final, pixel, vec4<f32>(out, 1.0));
}

// Entry `specular_args` (one thread, Rust twin: passes::specular): the
// indirect dispatch size of the specular trace and resolve, the whole
// image when the primary pass saw a glossy pixel and nothing otherwise;
// clears the flag for the next frame.
@group(2) @binding(8) var<storage, read_write> sa_glossy: u32;
@group(2) @binding(9) var<storage, read_write> sa_args: array<u32, 3>;

@compute @workgroup_size(1)
fn specular_args() {
    let seen = sa_glossy != 0u;
    let groups = (u_frame.internal_size + vec2<u32>(7u)) / 8u;
    sa_args[0] = select(0u, groups.x, seen);
    sa_args[1] = select(0u, groups.y, seen);
    sa_args[2] = 1u;
    sa_glossy = 0u;
}
