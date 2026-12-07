// denoise.wgsl: temporal accumulation and à-trous wavelet filtering of the
// lighting (ARCHITECTURE §7 step 3; SVGF-lite after Schied et al. 2017,
// with grass disocclusion handling).
//
// Entry `temporal` (bindings 0..=17,
// Rust twin: passes::temporal):
// reproject last frame's history through the motion vectors with a
// bilinear 2x2 footprint, drop taps whose stored geometry disagrees with
// this pixel (depth within a level-scaled tolerance, normal), and when
// none passes search the 3x3 around the reprojected pixel (SVGF's rule for
// thin geometry; indirect light only). Blend this frame's raw light in
// with alpha = max(1 / history, alpha_min). A pixel with neither a sample
// nor history (gi_interleave > 1) starts from this frame's indirect mip
// chain (history_mip.wgsl) at its distance. Also tracks the first two
// moments of the indirect luminance. Their variance (a spatial estimate
// from the mip chain while the history is short), divided by the number
// of samples the history averages, is the noise of the accumulated light
// that steers the spatial filter.
//
// Entry `atrous` (bindings 32..=39, Rust twin: passes::atrous): one 3x3
// binomial à-trous iteration (KERNEL_RADIUS; 2 gives the 5x5 B3 spline)
// with edge stopping on plane distance, normal and luminance (scaled by
// the filtered variance). With ATROUS_FLAG_FOLIAGE (opt-in), foliage
// pixels instead accept foliage neighbours facing the same side within
// FOLIAGE_DEPTH_RELATIVE of their depth. Iteration 0 also smooths the
// direct light of pixels whose direct history is still short, and writes
// the indirect history the next frame's temporal pass reads: its own
// filtered output for foliage pixels younger than FEEDBACK_HISTORY
// frames (SVGF §4.3), the unfiltered temporal result for every other
// pixel.
//
// Translucent pixels (pipelines built with TRACE_TRANSLUCENT):
// their whole light is in the direct texture (translucent.wgsl). They keep
// a short history (TRANSLUCENT_ALPHA_MIN: a reflection does not move with
// the surface's motion vectors, so a long one smears) and bypass the
// à-trous filter: their geometry texel is TRANSLUCENT_GEOMETRY, which the
// filter reads as sky (passed through, never a neighbour).
//
// Both entry points live in one module; their bindings use disjoint
// numbers so each pipeline layout only declares its own.

#include "common.wgsl"
#include "world.wgsl"
#include "frame.wgsl"

override WG_X: u32 = 8u;
override WG_Y: u32 = 8u;
// Pipeline constant (Rust: passes::TRANSLUCENT_CONSTANT): the temporal
// pass handles translucent pixels; bound only while the world mirror holds
// translucent voxels (the same switch as trace.wgsl's).
override TRACE_TRANSLUCENT: bool = false;

// Longest history counted (frames); exact in a 16-bit float.
const MAX_HISTORY: f32 = 255.0;
// Reprojected depth must match within this many voxels of the pixel's
// level plus this fraction of the distance.
const DEPTH_TOLERANCE_VOXELS: f32 = 2.0;
const DEPTH_TOLERANCE_RELATIVE: f32 = 0.01;
// Reprojected normal must agree this well (world voxel normals are axis
// aligned; object normals turn with the object).
const NORMAL_THRESHOLD: f32 = 0.9;
// Below this many samples the temporal variance estimate is unreliable:
// a spatial estimate replaces it, and direct light is filtered.
const SHORT_HISTORY: f32 = 4.0;
// Mip texels whose mean distance differs from the pixel's by this
// fraction get no weight (a linear tent).
const MIP_DEPTH_RELATIVE: f32 = 0.02;

// Geometry texel (rg32uint): x = hit distance bits with the foliage flag
// in the sign bit (distances are positive), y = pack2x16unorm(oct normal).
const GEOMETRY_FOLIAGE_BIT: u32 = 0x80000000u;

// Geometry texel depth word of a translucent pixel (temporal_translucent).
// The bits of +infinity with the sign (foliage) bit: geometry_depth reads
// it as infinite depth (past INF, the sky's 3e38), so the filter passes it
// through; sky texels are the bits of INF without the bit.
const TRANSLUCENT_GEOMETRY: u32 = 0xFF800000u;
// Smallest blend weight of a translucent pixel's new light: at most the
// last couple of frames.
const TRANSLUCENT_ALPHA_MIN: f32 = 0.5;

fn geometry_depth(g: vec2<u32>) -> f32 {
    return bitcast<f32>(g.x & ~GEOMETRY_FOLIAGE_BIT);
}

fn geometry_foliage(g: vec2<u32>) -> bool {
    return (g.x & GEOMETRY_FOLIAGE_BIT) != 0u;
}

// Unit normal of a G-buffer texel.
fn gbuffer_normal(nm: vec4<u32>) -> vec3<f32> {
    return gbuffer_normal_decode(nm.xy);
}

// ---------------------------------------------------------------------
// Temporal accumulation
// ---------------------------------------------------------------------

@group(2) @binding(0) var tp_depth: texture_2d<f32>;
@group(2) @binding(1) var tp_normal_material: texture_2d<u32>;
@group(2) @binding(2) var tp_motion: texture_2d<f32>;
@group(2) @binding(3) var tp_direct: texture_2d<f32>;
@group(2) @binding(4) var tp_indirect: texture_2d<f32>;
@group(2) @binding(5) var tp_prev_direct: texture_2d<f32>;
// Last frame's indirect history: the à-trous feedback (see `atrous`).
@group(2) @binding(6) var tp_prev_indirect: texture_2d<f32>;
// (indirect history length, luminance mean, luminance^2 mean, direct
// history length). The variance lives in the indirect history's alpha.
@group(2) @binding(7) var tp_prev_moments: texture_2d<f32>;
// Geometry texels (see GEOMETRY_FOLIAGE_BIT); depth INF for sky.
@group(2) @binding(8) var tp_prev_geometry: texture_2d<u32>;
@group(2) @binding(9) var tp_out_direct: texture_storage_2d<rgba16float, write>;
@group(2) @binding(10) var tp_out_indirect: texture_storage_2d<rgba16float, write>;
@group(2) @binding(11) var tp_out_moments: texture_storage_2d<rgba16float, write>;
@group(2) @binding(12) var tp_out_geometry: texture_storage_2d<rg32uint, write>;
// This frame's indirect mip chain (history_mip.wgsl): rgb mean, a mean t.
@group(2) @binding(13) var tp_mip1: texture_2d<f32>;
@group(2) @binding(14) var tp_mip2: texture_2d<f32>;
@group(2) @binding(15) var tp_mip3: texture_2d<f32>;
// Level 2's mean squared luminance.
@group(2) @binding(16) var tp_mip2_moment: texture_2d<f32>;
// Light from emissive voxels (emissive.wgsl), part of the direct light
// while FRAME_FLAG_EMISSIVE_DI is set.
@group(2) @binding(17) var tp_emissive: texture_2d<f32>;

// Whether last frame's texel `q` saw this pixel's surface: its distance
// matches `expected` within `tol` and its normal agrees with `n`.
fn history_tap_valid(q: vec2<i32>, expected: f32, tol: f32, n: vec3<f32>) -> bool {
    let g = textureLoad(tp_prev_geometry, q, 0).xy;
    let pn = oct_decode(unpack2x16unorm(g.y));
    return abs(geometry_depth(g) - expected) <= tol && dot(pn, n) >= NORMAL_THRESHOLD;
}

fn mip_texel(level: u32, q: vec2<i32>) -> vec4<f32> {
    switch level {
        case 1u: { return textureLoad(tp_mip1, q, 0); }
        case 2u: { return textureLoad(tp_mip2, q, 0); }
        default: { return textureLoad(tp_mip3, q, 0); }
    }
}

// Bilinear taps of mip `level` around `pixel`, each weighted by how well
// its mean distance matches `t`. Returns (weighted rgb, weight sum) and,
// in `moment`, the weighted mean squared luminance (level 2 only).
struct MipSample {
    color: vec4<f32>,
    moment: f32,
}

fn mip_sample(level: u32, pixel: vec2<u32>, t: f32) -> MipSample {
    let size = (vec2<i32>(u_frame.internal_size) + (1 << level) - 1) >> vec2<u32>(level);
    let pos = (vec2<f32>(pixel) + 0.5) / f32(1u << level) - 0.5;
    let base = vec2<i32>(floor(pos));
    let f = pos - floor(pos);
    var out: MipSample;
    out.color = vec4<f32>(0.0);
    out.moment = 0.0;
    for (var j = 0; j < 4; j++) {
        let o = vec2<i32>(j & 1, j >> 1u);
        let q = base + o;
        if (any(q < vec2<i32>(0)) || any(q >= size)) {
            continue;
        }
        let m = mip_texel(level, q);
        if (m.a <= 0.0) {
            continue;
        }
        let wv = select(1.0 - f, f, o == vec2<i32>(1));
        let w = wv.x * wv.y * max(1.0 - abs(m.a - t) / (MIP_DEPTH_RELATIVE * t), 0.0);
        out.color += vec4<f32>(m.rgb * w, w);
        if (level == 2u) {
            out.moment += textureLoad(tp_mip2_moment, q, 0).x * w;
        }
    }
    return out;
}

// This frame's local mean of the indirect light around `pixel` at
// distance `t`, from mip `level` or, where no texel there matches the
// distance, a finer one. Alpha: the weight found (0: none).
fn reconstruct(pixel: vec2<u32>, t: f32, level: u32) -> vec4<f32> {
    for (var k = level; k >= 1u; k--) {
        let m = mip_sample(k, pixel, t).color;
        if (m.w > 1e-3) {
            return vec4<f32>(m.rgb / m.w, m.w);
        }
    }
    return vec4<f32>(0.0);
}

// Spatial variance of the indirect luminance around `pixel` (16-sample
// blocks of mip level 2), or -1 when no block matches the distance.
fn spatial_variance(pixel: vec2<u32>, t: f32) -> f32 {
    let m = mip_sample(2u, pixel, t);
    if (m.color.w <= 1e-3) {
        return -1.0;
    }
    let mean = luminance(m.color.rgb / m.color.w);
    return max(m.moment / m.color.w - mean * mean, 0.0);
}

// How many of its own samples' worth a settling face's baked sky takes
// at least of a pixel's history a frame (see `temporal`).
const BAKE_LAG: f32 = 2.0;

@compute @workgroup_size(WG_X, WG_Y)
fn temporal(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let pixel = gid.xy;
    let nm = textureLoad(tp_normal_material, pixel, 0);
    if (nm.a == SKY_LEVEL) {
        textureStore(tp_out_direct, pixel, vec4<f32>(0.0));
        textureStore(tp_out_indirect, pixel, vec4<f32>(0.0));
        textureStore(tp_out_moments, pixel, vec4<f32>(0.0));
        textureStore(tp_out_geometry, pixel, vec4<u32>(bitcast<u32>(INF), 0u, 0u, 0u));
        return;
    }
    if (TRACE_TRANSLUCENT) {
        if ((materials[nm.b].flags & FLAG_TRANSLUCENT) != 0u) {
            temporal_translucent(pixel, nm, size);
            return;
        }
    }
    let t = textureLoad(tp_depth, pixel, 0).x;
    let n = gbuffer_normal(nm);
    let p_pos = camera_ray_dir(pixel) * t;
    // Under FRAME_FLAG_DIRECT_FULL the sun joins after the upsample
    // (lighting.wgsl main_full): only the emitters' light is filtered here.
    var direct = select(textureLoad(tp_direct, pixel, 0).rgb, vec3<f32>(0.0), (u_frame.flags & FRAME_FLAG_DIRECT_FULL) != 0u);
    // The direct light is exact (nothing to average) where the emitters'
    // is a settled face's bake alone (emissive.wgsl alpha 2): the sun is
    // one ray a face. Blended, a torch's flicker showed at a quarter.
    var exact = false;
    if ((u_frame.flags & FRAME_FLAG_EMISSIVE_DI) != 0u) {
        let em = textureLoad(tp_emissive, pixel, 0);
        direct += em.rgb;
        exact = em.a >= 2.0;
    }
    let raw = textureLoad(tp_indirect, pixel, 0);
    // Alpha -1: the bounce of this pixel's block was traced elsewhere.
    var has_sample = raw.a >= 0.0;
    var indirect = raw.rgb;
    let denoise = (u_frame.flags & FRAME_FLAG_DENOISE) != 0u;

    var prev_direct = vec3<f32>(0.0);
    var prev_indirect = vec3<f32>(0.0);
    var prev_moments = vec4<f32>(0.0);
    var w_sum = 0.0;
    // History found by the 3x3 search: it belongs to a neighbouring
    // surface, close enough for smooth indirect light but not for direct
    // light, whose shadow edges it would smear.
    var fallback = false;
    if (denoise && (u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        let uv = pixel_uv(pixel);
        let motion = textureLoad(tp_motion, pixel, 0);
        let prev_uv = uv - motion.xy;
        // Distance the previous camera saw this point at: both positions
        // are relative to the current render origin. A point on a moving
        // object was elsewhere last frame; the primary pass wrote that
        // distance into motion.z (0 for world pixels).
        var expected = length(p_pos + u_camera.position - u_camera.prev_position);
        if (motion.z > 0.0) {
            expected = motion.z;
        }
        let tol = DEPTH_TOLERANCE_VOXELS * lod_voxel_size(nm.a) + DEPTH_TOLERANCE_RELATIVE * expected;
        for (var j = 0; j < 4; j++) {
            let tap = history_tap(prev_uv, j);
            let q = tap.q;
            if (any(q < vec2<i32>(0)) || any(q >= vec2<i32>(size))) {
                continue;
            }
            let w = tap.w;
            if (w <= 0.0 || !history_tap_valid(q, expected, tol, n)) {
                continue;
            }
            prev_direct += w * textureLoad(tp_prev_direct, q, 0).rgb;
            prev_indirect += w * textureLoad(tp_prev_indirect, q, 0).rgb;
            prev_moments += w * textureLoad(tp_prev_moments, q, 0);
            w_sum += w;
        }
        if (w_sum <= 1e-3) {
            // No bilinear tap saw this surface: a blade that moved by a
            // pixel may still be in the 3x3 around the reprojected pixel.
            prev_direct = vec3<f32>(0.0);
            prev_indirect = vec3<f32>(0.0);
            prev_moments = vec4<f32>(0.0);
            w_sum = 0.0;
            let c = uv_pixel(prev_uv);
            for (var j = 0; j < 9; j++) {
                let q = c + vec2<i32>(j % 3 - 1, j / 3 - 1);
                if (any(q < vec2<i32>(0)) || any(q >= vec2<i32>(size)) || !history_tap_valid(q, expected, tol, n)) {
                    continue;
                }
                prev_indirect += textureLoad(tp_prev_indirect, q, 0).rgb;
                prev_moments += textureLoad(tp_prev_moments, q, 0);
                w_sum += 1.0;
            }
            fallback = w_sum > 0.0;
        }
    }
    let history = w_sum > 1e-3;
    let foliage = (materials[nm.b].flags & FLAG_FOLIAGE) != 0u;
    var len = 1.0;
    var len_direct = 1.0;
    if (history) {
        prev_direct /= w_sum;
        prev_indirect /= w_sum;
        prev_moments /= w_sum;
        len = min(prev_moments.x + 1.0, MAX_HISTORY);
        if (!fallback) {
            len_direct = min(prev_moments.w + 1.0, MAX_HISTORY);
        }
    }
    if (!has_sample && !history && denoise) {
        // No sample this frame (gi_interleave > 1) and nothing to keep:
        // start from the neighbourhood's samples at this distance.
        let r = reconstruct(pixel, t, 3u);
        if (r.w > 0.0) {
            indirect = r.rgb;
            has_sample = true;
        }
    }
    let lum = luminance(indirect);

    // Direct light has a sample every frame; indirect one per
    // gi_interleave frames, so its blend weights scale with the interleave
    // (same time constant, fewer samples).
    let interleave = f32(u_frame.gi_interleave);
    var alpha = max(1.0 / len_direct, u_frame.temporal_alpha_min);
    var alpha_i = min(max(interleave / len, u_frame.temporal_alpha_min * interleave), 1.0);
    if (raw.a > 0.0) {
        // The pixel's baked sky is a face still settling (raw.a: the
        // samples its entry's light weighs as, lighting_bounce.wgsl): its
        // value moves as the entry converges, and history at the floor
        // would lag it by tens of frames. A settled face weighs
        // far past BAKE_LAG over the floor and is unchanged.
        alpha_i = max(alpha_i, min(BAKE_LAG * interleave / raw.a, 1.0));
    }
    if (!denoise) {
        alpha = 1.0;
        alpha_i = 1.0;
    }
    if (exact) {
        alpha = 1.0;
    }
    if (!has_sample) {
        alpha_i = 0.0;
    }
    let out_direct = mix(prev_direct, direct, alpha);
    let out_indirect = mix(prev_indirect, indirect, alpha_i);
    let m1 = mix(prev_moments.y, lum, alpha_i);
    let m2 = mix(prev_moments.z, lum * lum, alpha_i);
    // Per-sample variance of the indirect luminance.
    var variance = max(m2 - m1 * m1, 0.0);
    let samples = len / interleave;
    if (samples < SHORT_HISTORY) {
        // Too few samples for the temporal moments: the 16-sample blocks
        // of mip level 2 at this distance, else a relative standard
        // deviation of at least 2.
        let sv = spatial_variance(pixel, t);
        if (sv >= 0.0 && denoise) {
            variance = sv;
        } else {
            variance = max(variance, m1 * m1) * SHORT_HISTORY;
        }
    }
    // The accumulated light averages `samples` samples (a running mean)
    // or, once alpha reaches its floor a, an exponential average whose
    // variance is a / (2 - a) of one sample's.
    let a = min(u_frame.temporal_alpha_min * interleave, 1.0);
    variance *= max(1.0 / max(samples, 1.0), a / (2.0 - a));
    var depth_bits = bitcast<u32>(t);
    if (foliage) {
        depth_bits |= GEOMETRY_FOLIAGE_BIT;
    }
    textureStore(tp_out_direct, pixel, vec4<f32>(out_direct, 1.0));
    textureStore(tp_out_indirect, pixel, vec4<f32>(out_indirect, variance));
    textureStore(tp_out_moments, pixel, vec4<f32>(len, m1, m2, len_direct));
    textureStore(tp_out_geometry, pixel, vec4<u32>(depth_bits, pack2x16unorm(oct_encode(n)), 0u, 0u));
}


// A translucent pixel's temporal step: last frame's light reprojected
// bilinearly through the motion vectors from taps that were translucent
// too, blended with at least TRANSLUCENT_ALPHA_MIN of this frame's;
// nothing indirect; the geometry marker that keeps it out of the filter.
fn temporal_translucent(pixel: vec2<u32>, nm: vec4<u32>, size: vec2<u32>) {
    let direct = textureLoad(tp_direct, pixel, 0).rgb;
    var prev = vec3<f32>(0.0);
    var w_sum = 0.0;
    var len = 0.0;
    let denoise = (u_frame.flags & FRAME_FLAG_DENOISE) != 0u;
    if (denoise && (u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        let prev_uv = pixel_uv(pixel) - textureLoad(tp_motion, pixel, 0).xy;
        for (var j = 0; j < 4; j++) {
            let tap = history_tap(prev_uv, j);
            let q = tap.q;
            if (any(q < vec2<i32>(0)) || any(q >= vec2<i32>(size))) {
                continue;
            }
            let w = tap.w;
            if (w <= 0.0 || textureLoad(tp_prev_geometry, q, 0).x != TRANSLUCENT_GEOMETRY) {
                continue;
            }
            prev += w * textureLoad(tp_prev_direct, q, 0).rgb;
            len += w * textureLoad(tp_prev_moments, q, 0).w;
            w_sum += w;
        }
    }
    var out = direct;
    var history = 1.0;
    if (w_sum > 1e-3) {
        history = min(len / w_sum + 1.0, MAX_HISTORY);
        let alpha = max(1.0 / history, TRANSLUCENT_ALPHA_MIN);
        out = mix(prev / w_sum, direct, alpha);
    }
    textureStore(tp_out_direct, pixel, vec4<f32>(out, 1.0));
    textureStore(tp_out_indirect, pixel, vec4<f32>(0.0));
    textureStore(tp_out_moments, pixel, vec4<f32>(0.0, 0.0, 0.0, history));
    textureStore(tp_out_geometry, pixel, vec4<u32>(TRANSLUCENT_GEOMETRY, pack2x16unorm(oct_encode(gbuffer_normal(nm))), 0u, 0u));
}

// ---------------------------------------------------------------------
// À-trous filter
// ---------------------------------------------------------------------

// Rust twin: lithium_render::passes::atrous::AtrousParams (16 bytes).
struct AtrousParams {
    // Tap spacing in pixels (2^iteration).
    step: u32,
    iteration: u32,
    // ATROUS_FLAG_* bits.
    flags: u32,
    _pad0: u32,
}

// AtrousParams.flags: foliage edge stopping (passes::atrous::ATROUS_FLAG_FOLIAGE).
const ATROUS_FLAG_FOLIAGE: u32 = 1u;

@group(2) @binding(32) var<uniform> u_atrous: AtrousParams;
// This frame's geometry from the temporal pass (see GEOMETRY_FOLIAGE_BIT);
// depth INF for sky. Normals come from voxel faces (axis aligned in the
// world, turned with an object), so equal normals have equal packed bits.
@group(2) @binding(33) var at_geometry: texture_2d<u32>;
@group(2) @binding(34) var at_moments: texture_2d<f32>;
// rgb: indirect light, a: its luminance variance.
@group(2) @binding(35) var at_src: texture_2d<f32>;
@group(2) @binding(36) var at_dst: texture_storage_2d<rgba16float, write>;
@group(2) @binding(37) var at_direct_src: texture_2d<f32>;
@group(2) @binding(38) var at_direct_dst: texture_storage_2d<rgba16float, write>;
// Iteration 0 only: the indirect history the next frame reprojects.
@group(2) @binding(39) var at_feedback: texture_storage_2d<rgba16float, write>;

// Taps per side of the kernel: 1 (3x3, binomial) or 2 (5x5, B3 spline).
const KERNEL_RADIUS: i32 = 1;
// Luminance edge stopping: differences of this many standard deviations
// weigh e^-1.
const SIGMA_LUMINANCE: f32 = 4.0;
// Plane-distance edge stopping: e^-1 at this many voxels of the centre's
// level plus this many pixel footprints per unit of step.
const PLANE_TOLERANCE_VOXELS: f32 = 1.5;
const PLANE_TOLERANCE_FOOTPRINTS: f32 = 1.0;
// Foliage edge stopping (ATROUS_FLAG_FOLIAGE): a foliage neighbour facing
// the same side counts when its distance is within this fraction of the
// centre's (thin blades have no same-plane neighbours; parallel blades at
// one distance then share their light).
const FOLIAGE_DEPTH_RELATIVE: f32 = 0.05;
// Foliage pixels with fewer frames of indirect history than this feed
// their first filtered iteration back as history.
const FEEDBACK_HISTORY: f32 = 8.0;

// Kernel weight for |offset| = 0, 1, 2.
fn kernel_weight(i: i32) -> f32 {
    if (KERNEL_RADIUS == 1) {
        return select(0.25, 0.5, i == 0);
    }
    switch abs(i) {
        case 0: { return 0.375; }
        case 1: { return 0.25; }
        default: { return 0.0625; }
    }
}

// 3x3 Gaussian of the variance around `p` (SVGF's prefilter), so single
// noisy variance estimates do not stop the filter. Later iterations read
// variance the previous one already filtered.
fn filtered_variance(p: vec2<i32>, size: vec2<i32>) -> f32 {
    var v = 0.0;
    var w = 0.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let q = p + vec2<i32>(dx, dy);
            if (any(q < vec2<i32>(0)) || any(q >= size)) {
                continue;
            }
            let k = select(0.25, 0.5, dx == 0) * select(0.25, 0.5, dy == 0);
            v += k * textureLoad(at_src, q, 0).a;
            w += k;
        }
    }
    return v / w;
}

@compute @workgroup_size(WG_X, WG_Y)
fn atrous(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let pixel = vec2<i32>(gid.xy);
    let isize = vec2<i32>(size);
    let first = u_atrous.iteration == 0u;
    let g = textureLoad(at_geometry, pixel, 0).xy;
    let t = geometry_depth(g);
    let foliage = geometry_foliage(g);
    // The foliage rule replaces the plane rule for foliage pixels.
    let foliage_rule = foliage && (u_atrous.flags & ATROUS_FLAG_FOLIAGE) != 0u;
    let center = textureLoad(at_src, pixel, 0);
    let passthrough = (u_frame.flags & FRAME_FLAG_DENOISE) == 0u || u_frame.atrous_iterations == 0u;
    if (t >= INF || passthrough) {
        textureStore(at_dst, pixel, center);
        if (first) {
            textureStore(at_direct_dst, pixel, textureLoad(at_direct_src, pixel, 0));
            textureStore(at_feedback, pixel, center);
        }
        return;
    }
    let n = oct_decode(unpack2x16unorm(g.y));
    let dir = camera_ray_dir(gid.xy);
    let p_pos = dir * t;
    let step = i32(u_atrous.step);
    // Primary rays are affine in the camera pixel before normalisation;
    // one camera pixel's step in x and y lets each tap rebuild its ray
    // cheaply (in the lighting checker a tap's camera offset depends on
    // its row's parity).
    let vp = view_pixel(gid.xy);
    let ddx = view_ray_dir(vp + vec2<u32>(1u, 0u)) - dir;
    let ddy = view_ray_dir(vp + vec2<u32>(0u, 1u)) - dir;
    let row = i32(gid.y & 1u);
    // Pixel footprint at this distance (metres).
    let footprint = t * length(ddx);
    // The plane tolerance grows with the step: wider taps compare points
    // further apart on bumpy micro-voxel surfaces.
    let plane_tol = PLANE_TOLERANCE_VOXELS / VOXELS_PER_METER
        + PLANE_TOLERANCE_FOOTPRINTS * footprint * f32(step);
    let lum_c = luminance(center.rgb);
    var variance = center.a;
    if (first) {
        variance = filtered_variance(pixel, isize);
    }
    let lum_tol = SIGMA_LUMINANCE * sqrt(variance) + 1e-4;
    // (indirect history length, .., .., direct history length)
    let moments = textureLoad(at_moments, pixel, 0);
    let filter_direct = first && moments.w < SHORT_HISTORY;

    var sum = vec4<f32>(0.0);
    var w_sum = 0.0;
    var direct_sum = vec3<f32>(0.0);
    var direct_w = 0.0;
    for (var dy = -KERNEL_RADIUS; dy <= KERNEL_RADIUS; dy++) {
        for (var dx = -KERNEL_RADIUS; dx <= KERNEL_RADIUS; dx++) {
            let o = vec2<i32>(dx, dy) * step;
            let q = pixel + o;
            if (any(q < vec2<i32>(0)) || any(q >= isize)) {
                continue;
            }
            let gq = textureLoad(at_geometry, q, 0).xy;
            // Loaded before the edge tests that may skip it: the two
            // loads overlap instead of waiting on each other.
            let c = textureLoad(at_src, q, 0);
            let qt = geometry_depth(gq);
            if (qt >= INF) {
                continue; // sky
            }
            // The plane rule: same face orientation, near this pixel's plane.
            var w_plane = 0.0;
            if (gq.y == g.y) {
                var cx = f32(o.x);
                if (checker_space()) {
                    cx = f32(2 * o.x + ((q.y & 1) - row));
                }
                let q_dir = normalize(dir + ddx * cx + ddy * f32(o.y));
                w_plane = kernel_weight(dx) * kernel_weight(dy)
                    * exp(-abs(dot(n, q_dir * qt - p_pos)) / plane_tol);
            }
            var w_geo = w_plane;
            if (foliage_rule) {
                w_geo = 0.0;
                let same_side = gq.y == g.y || dot(n, oct_decode(unpack2x16unorm(gq.y))) > 0.0;
                if (geometry_foliage(gq) && same_side && abs(qt - t) <= FOLIAGE_DEPTH_RELATIVE * t) {
                    w_geo = kernel_weight(dx) * kernel_weight(dy);
                }
            }
            if (w_geo <= 0.0 && w_plane <= 0.0) {
                continue;
            }
            let w = w_geo * exp(-abs(luminance(c.rgb) - lum_c) / lum_tol);
            // Variance combines with squared weights.
            sum += vec4<f32>(c.rgb * w, c.a * w * w);
            w_sum += w;
            if (filter_direct && w_plane > 0.0) {
                // Direct light keeps the plane rule: blade micro shadows
                // stay sharp.
                direct_sum += w_plane * textureLoad(at_direct_src, q, 0).rgb;
                direct_w += w_plane;
            }
        }
    }
    // The centre tap always has weight k(0)^2 > 0 under either rule, so
    // w_sum > 0.
    let filtered = vec4<f32>(sum.rgb / w_sum, sum.a / (w_sum * w_sum));
    textureStore(at_dst, pixel, filtered);
    if (first) {
        var direct = textureLoad(at_direct_src, pixel, 0);
        if (filter_direct) {
            direct = vec4<f32>(direct_sum / direct_w, 1.0);
        }
        textureStore(at_direct_dst, pixel, direct);
        textureStore(at_feedback, pixel, select(center, filtered, foliage && moments.x < FEEDBACK_HISTORY));
    }
}
