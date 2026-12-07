// taa.wgsl: temporal anti-aliasing (Karis 2014; lighting-math "TAA").
// Entry `taa`, one thread per internal pixel, after the exposure pass: this frame's display-referred
// colour (scene_hdr through exposure and the tone map, before the sRGB
// encode) is blended with last frame's TAA output, reprojected through
// the un-jittered motion of the nearest surface in the 3x3 neighbourhood
// and clipped to the neighbourhood's colour box in YCoCg (mean +- gamma
// standard deviations, clamped to min/max). The camera jitters by a
// Halton (2, 3) sub-pixel offset per frame (CameraUniform.jitter), so the
// blend resolves voxel edges. Luminance-weighted blending keeps bright
// sub-pixel features from flickering.
//
// Bind group 2: Rust twin lithium_render::passes::taa (shade.wgsl's
// bindings 0..=4, 20, 21, then 11, 12 and 13..=16); group 3 the sky.

#include "shade.wgsl"
#include "tonemap.wgsl"

@group(2) @binding(11) var<uniform> u_exposure: ExposureUniform;
@group(2) @binding(12) var<storage, read> exposure_state: ExposureState;
@group(2) @binding(13) var taa_motion: texture_2d<f32>;
@group(2) @binding(14) var taa_prev: texture_2d<f32>;
@group(2) @binding(15) var taa_out: texture_storage_2d<rgba16float, write>;
// The bloom's glow (bloom_blur.wgsl's finest sum).
@group(2) @binding(24) var t_bloom: texture_2d<f32>;
// The upscaling TAA: this frame's colour per internal pixel, written by
// `taa_current` and read by `taau` (separate bind groups).
@group(2) @binding(16) var taau_current_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(17) var taau_current: texture_2d<f32>;

// The bloom's glow at pixel `src` (bloom.wgsl, bloom_blur.wgsl),
// exposed, scaled by its intensity over the chain's total weight.
fn bloom_glow(src: vec2<u32>) -> vec3<f32> {
    let uv = (vec2<f32>(src) + 0.5) * u_camera.inv_resolution;
    return textureSampleLevel(t_bloom, sky_sampler, uv, 0.0).rgb * u_frame.look.bloom_intensity;
}

// Weight of the current frame once history exists.
const TAA_ALPHA: f32 = 0.1;
// Width of the colour box in standard deviations (variance clipping).
const TAA_GAMMA: f32 = 1.25;

var<workgroup> tile: array<vec3<f32>, 324>;

fn frame_exposure() -> f32 {
    var e = u_frame.exposure;
    if ((u_exposure.flags & EXPOSURE_FLAG_AUTO) != 0u && exposure_state.exposure > 0.0) {
        e = exposure_state.exposure;
    }
    return e * u_exposure.compensation;
}

fn rgb_to_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        0.25 * c.r + 0.5 * c.g + 0.25 * c.b,
        0.5 * c.r - 0.5 * c.b,
        -0.25 * c.r + 0.5 * c.g - 0.25 * c.b,
    );
}

fn ycocg_to_rgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

// Display-referred colour of internal pixel `p` (clamped to the image),
// in YCoCg.
fn current(p: vec2<i32>, exposure: f32) -> vec3<f32> {
    let q = vec2<u32>(clamp(p, vec2<i32>(0), vec2<i32>(u_frame.internal_size) - 1));
    var c = scene_seen(q, exposure) * exposure;
    if (u_frame.look.bloom_intensity > 0.0) {
        c += bloom_glow(q);
    }
    return rgb_to_ycocg(tonemap_graded(c, exposure_grade(u_exposure)));
}

// Last frame's TAA output at `uv`: a Catmull-Rom spline through the 4x4
// texels around it in five bilinear taps (the corners dropped; Jimenez 2016), so a
// moving camera does not soften the history a little more every frame.
// The spline can overshoot; the colour box clips it afterwards.
fn history_at(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(taa_prev));
    let pos = uv * size;
    let c1 = floor(pos - 0.5) + 0.5;
    let f = pos - c1;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let t0 = (c1 - 1.0) / size;
    let t3 = (c1 + 2.0) / size;
    let t12 = (c1 + w2 / w12) / size;
    var sum = textureSampleLevel(taa_prev, sky_sampler, vec2<f32>(t12.x, t0.y), 0.0).rgb * (w12.x * w0.y);
    sum += textureSampleLevel(taa_prev, sky_sampler, vec2<f32>(t0.x, t12.y), 0.0).rgb * (w0.x * w12.y);
    sum += textureSampleLevel(taa_prev, sky_sampler, t12, 0.0).rgb * (w12.x * w12.y);
    sum += textureSampleLevel(taa_prev, sky_sampler, vec2<f32>(t3.x, t12.y), 0.0).rgb * (w3.x * w12.y);
    sum += textureSampleLevel(taa_prev, sky_sampler, vec2<f32>(t12.x, t3.y), 0.0).rgb * (w12.x * w3.y);
    let total = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(sum / total, vec3<f32>(0.0));
}

@compute @workgroup_size(16, 16)
fn taa(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    let size = u_frame.internal_size;
    let exposure = frame_exposure();
    // This frame's colours of the group's 18x18 pixels (16x16 and a
    // one-pixel border) in workgroup memory (Rust: passes::taa::
    // TAA_WORKGROUP).
    let origin = vec2<i32>(wg.xy * 16u) - 1;
    for (var i = li; i < 324u; i += 256u) {
        tile[i] = current(origin + vec2<i32>(i32(i % 18u), i32(i / 18u)), exposure);
    }
    workgroupBarrier();
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let pixel = gid.xy;
    let local = vec2<i32>(pixel) - origin;
    let c = tile[u32(local.x + local.y * 18)];
    var m1 = vec3<f32>(0.0);
    var m2 = vec3<f32>(0.0);
    var lo = c;
    var hi = c;
    // The nearest surface of the 3x3 carries the motion (velocity
    // dilation: thin foreground edges keep their own motion).
    var nearest = 3.4e38;
    var near_px = pixel;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let s = tile[u32((local.x + dx) + (local.y + dy) * 18)];
            m1 += s;
            m2 += s * s;
            lo = min(lo, s);
            hi = max(hi, s);
            let q = vec2<i32>(pixel) + vec2<i32>(dx, dy);
            if (all(q >= vec2<i32>(0)) && all(q < vec2<i32>(size))) {
                let t = textureLoad(t_depth, vec2<u32>(q), 0).x;
                if (t < nearest) {
                    nearest = t;
                    near_px = vec2<u32>(q);
                }
            }
        }
    }
    var out = c;
    if ((u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        // Un-jittered motion: the motion texture holds the jittered
        // centres' difference (the lighting's reprojection wants that).
        let motion = textureLoad(taa_motion, near_px, 0).xy - u_camera.jitter + u_camera.prev_jitter;
        let uv = (vec2<f32>(pixel) + 0.5) * u_camera.inv_resolution;
        let prev_uv = uv - motion;
        if (all(prev_uv >= vec2<f32>(0.0)) && all(prev_uv <= vec2<f32>(1.0))) {
            let h = rgb_to_ycocg(history_at(prev_uv));
            let mean = m1 / 9.0;
            let sigma = sqrt(max(m2 / 9.0 - mean * mean, vec3<f32>(0.0)));
            let box_lo = max(lo, mean - TAA_GAMMA * sigma);
            let box_hi = min(hi, mean + TAA_GAMMA * sigma);
            let hc = clamp(h, box_lo, box_hi);
            // Luminance weights (Karis): w = 1 / (1 + luma).
            let wc = TAA_ALPHA / (1.0 + c.x);
            let wh = (1.0 - TAA_ALPHA) / (1.0 + hc.x);
            out = (c * wc + hc * wh) / (wc + wh);
        }
    }
    textureStore(taa_out, pixel, vec4<f32>(max(ycocg_to_rgb(out), vec3<f32>(0.0)), 1.0));
}

// ---- upscaling TAA (FRAME_FLAG_TAAU; lighting-math "TAA upscaling"):
// below the output resolution the history lives at the output size. `taa_current` stores each internal pixel's colour (as
// `current` above); `taau`, one thread per output pixel, reconstructs this
// frame's colour at the pixel centre from the 3x3 internal samples around
// it (a Gaussian fit of Blackman-Harris over their jittered distance in
// output pixels, Karis 2014), clips the reprojected history to their
// colour box and blends with a weight that shrinks when no sample lies
// close (Yang et al. 2020): over the jitter sequence every output pixel
// gathers samples at its own centre.

@compute @workgroup_size(8, 8)
fn taa_current(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    textureStore(taau_current_out, gid.xy, vec4<f32>(current(vec2<i32>(gid.xy), frame_exposure()), 1.0));
}

// Gaussian fit of the Blackman-Harris window of radius 1 output pixel
// (squared distance in output pixels).
const TAAU_KERNEL: f32 = 2.29;

@compute @workgroup_size(8, 8)
fn taau(@builtin(global_invocation_id) gid: vec3<u32>) {
    let out_size = u_frame.output_size;
    if (gid.x >= out_size.x || gid.y >= out_size.y) {
        return;
    }
    let o = gid.xy;
    let osz = vec2<f32>(out_size);
    let isz = vec2<f32>(u_frame.internal_size);
    let imax = vec2<i32>(u_frame.internal_size) - 1;
    let uv = (vec2<f32>(o) + 0.5) / osz;
    // Internal pixel i shows the un-jittered point at uv (i + 0.5) / isz
    // - jitter: the nearest one to this output pixel's centre.
    let centre = vec2<i32>(floor((uv + u_camera.jitter) * isz));
    var m1 = vec3<f32>(0.0);
    var m2 = vec3<f32>(0.0);
    var lo = vec3<f32>(3.4e38);
    var hi = vec3<f32>(-3.4e38);
    var sum = vec3<f32>(0.0);
    var sum_w = 0.0;
    var best_w = 0.0;
    var nearest = 3.4e38;
    var near_px = vec2<u32>(clamp(centre, vec2<i32>(0), imax));
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let q = vec2<u32>(clamp(centre + vec2<i32>(dx, dy), vec2<i32>(0), imax));
            let s = textureLoad(taau_current, q, 0).rgb;
            m1 += s;
            m2 += s * s;
            lo = min(lo, s);
            hi = max(hi, s);
            let d = ((vec2<f32>(q) + 0.5) / isz - u_camera.jitter - uv) * osz;
            let w = exp(-TAAU_KERNEL * dot(d, d));
            sum += w * s;
            sum_w += w;
            best_w = max(best_w, w);
            let t = textureLoad(t_depth, q, 0).x;
            if (t < nearest) {
                nearest = t;
                near_px = q;
            }
        }
    }
    let c = sum / max(sum_w, 1e-6);
    var out = c;
    if ((u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        let motion = textureLoad(taa_motion, near_px, 0).xy - u_camera.jitter + u_camera.prev_jitter;
        let prev_uv = uv - motion;
        if (all(prev_uv >= vec2<f32>(0.0)) && all(prev_uv <= vec2<f32>(1.0))) {
            let h = rgb_to_ycocg(history_at(prev_uv));
            let mean = m1 / 9.0;
            let sigma = sqrt(max(m2 / 9.0 - mean * mean, vec3<f32>(0.0)));
            let box_lo = max(lo, mean - TAA_GAMMA * sigma);
            let box_hi = min(hi, mean + TAA_GAMMA * sigma);
            let hc = clamp(h, box_lo, box_hi);
            let a = TAA_ALPHA * best_w;
            let wc = a / (1.0 + c.x);
            let wh = (1.0 - a) / (1.0 + hc.x);
            out = (c * wc + hc * wh) / (wc + wh);
        }
    }
    textureStore(taa_out, o, vec4<f32>(max(ycocg_to_rgb(out), vec3<f32>(0.0)), 1.0));
}
