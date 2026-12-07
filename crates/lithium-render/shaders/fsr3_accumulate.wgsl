// fsr3_accumulate.wgsl: FSR 3.1's accumulate pass
// (`ffx_fsr3upscaler_accumulate.h`, `_upsample.h`, `_reproject.h` and
// the bicubic fetch of `_sample.h`; licence and changes in
// fsr3_common.wgsl). One thread per output pixel: reproject the
// output-size history with a Lanczos-2 4x4 filter, update its lock (thin
// features found by the reactivity pass are kept against the clipping
// box), upsample this frame's jittered samples with a Lanczos-2 kernel
// stretched by the scale, rectify the history against their variance
// box and blend. Writes the new history (rgb colour, a lock), which the
// RCAS pass sharpens into the output. Rust twin:
// lithium_render::upscale::fsr3 (the `ACCUMULATE` bindings).

#include "fsr3_common.wgsl"

@group(0) @binding(1) var r_dilated_reactive: texture_2d<f32>;
@group(0) @binding(2) var s_linear_clamp: sampler;
@group(0) @binding(3) var r_dilated_motion: texture_2d<f32>;
@group(0) @binding(4) var r_history: texture_2d<f32>;
@group(0) @binding(5) var r_farthest_mip1: texture_2d<f32>;
@group(0) @binding(6) var r_luma_instability: texture_2d<f32>;
@group(0) @binding(7) var r_input_color: texture_2d<f32>;
@group(0) @binding(8) var rw_history: texture_storage_2d<rgba16float, write>;
@group(0) @binding(9) var<storage, read_write> rw_new_locks: array<f32>;

struct Params {
    hr_pos: vec2<i32>,
    hr_uv: vec2<f32>,
    lr_uv_jittered: vec2<f32>,
    lr_uv_hw: vec2<f32>,
    motion: vec2<f32>,
    reprojected_uv: vec2<f32>,
    velocity_4k: f32,
    disocclusion: f32,
    reactive: f32,
    shading_change: f32,
    accumulation: f32,
    luma_instability: f32,
    farthest_m: f32,
    existing: bool,
    new_sample: bool,
}

struct Box {
    center: vec3<f32>,
    vec: vec3<f32>,
    aabb_min: vec3<f32>,
    aabb_max: vec3<f32>,
    center_weight: f32,
}

struct Data {
    clip: Box,
    upsampled: vec3<f32>,
    upsampled_weight: f32,
    history: vec3<f32>,
    history_weight: f32,
    lock: f32,
    lock_this_frame: f32,
}

// ---- the history's Lanczos-2 4x4 fetch (DeclareCustomTextureSample) ----

fn history_load(p: vec2<i32>, size: vec2<i32>) -> vec4<f32> {
    // ClampCoord: offsets keep one texel inside the border.
    let c = clamp(p, vec2<i32>(1), max(size - 2, vec2<i32>(1)));
    return textureLoad(r_history, clamp(c, vec2<i32>(0), size - 1), 0);
}

fn lanczos2_4(c0: vec4<f32>, c1: vec4<f32>, c2: vec4<f32>, c3: vec4<f32>, t: f32) -> vec4<f32> {
    let w0 = lanczos2(-1.0 - t);
    let w1 = lanczos2(-0.0 - t);
    let w2 = lanczos2(1.0 - t);
    let w3 = lanczos2(2.0 - t);
    return (w0 * c0 + w1 * c1 + w2 * c2 + w3 * c3) / (w0 + w1 + w2 + w3);
}

fn history_row(base: vec2<i32>, dy: i32, size: vec2<i32>, t: f32) -> vec4<f32> {
    return lanczos2_4(
        history_load(base + vec2<i32>(-1, dy), size),
        history_load(base + vec2<i32>(0, dy), size),
        history_load(base + vec2<i32>(1, dy), size),
        history_load(base + vec2<i32>(2, dy), size),
        t,
    );
}

fn history_sample(uv: vec2<f32>, size: vec2<i32>) -> vec4<f32> {
    var px = uv * vec2<f32>(size) - 0.5;
    let frac = fract(px);
    px = clamp(px, vec2<f32>(0.0), vec2<f32>(size - 1));
    let base = vec2<i32>(floor(px));
    let x0 = history_row(base, -1, size, frac.x);
    let x1 = history_row(base, 0, size, frac.x);
    let x2 = history_row(base, 1, size, frac.x);
    let x3 = history_row(base, 2, size, frac.x);
    var c = lanczos2_4(x0, x1, x2, x3, frac.y);
    // Deringing against the 2x2 nearest.
    let d0 = history_load(base, size);
    let d1 = history_load(base + vec2<i32>(1, 0), size);
    let d2 = history_load(base + vec2<i32>(0, 1), size);
    let d3 = history_load(base + vec2<i32>(1, 1), size);
    c = clamp(c, min(min(d0, d1), min(d2, d3)), max(max(d0, d1), max(d2, d3)));
    return c;
}

// ---- InitPassData ----

fn init_params(hr: vec2<i32>) -> Params {
    var p: Params;
    let rs = render_size();
    p.hr_pos = hr;
    p.hr_uv = (vec2<f32>(hr) + 0.5) / vec2<f32>(upscale_size());
    p.lr_uv_jittered = p.hr_uv + jitter() / vec2<f32>(rs);
    p.lr_uv_hw = clamp_uv(p.lr_uv_jittered, rs, rs);
    let mvp = clamp(vec2<i32>(p.hr_uv * vec2<f32>(rs)), vec2<i32>(0), rs - 1);
    p.motion = textureLoad(r_dilated_motion, mvp, 0).xy;
    p.velocity_4k = get_4k_velocity(p.motion);
    p.reprojected_uv = p.hr_uv + p.motion;
    p.existing = is_uv_inside(p.reprojected_uv);
    p.luma_instability = sample_r(r_luma_instability, clamp_uv(p.hr_uv, rs, rs));
    let half = rs / 2;
    let fd = clamp_uv(p.lr_uv_jittered, half, vec2<i32>(textureDimensions(r_farthest_mip1)));
    p.farthest_m = textureSampleLevel(r_farthest_mip1, s_linear_clamp, fd, 0.0).x;
    p.new_sample = !p.existing || u_fsr.frame_index == 0.0;
    let m = textureSampleLevel(r_dilated_reactive, s_linear_clamp, p.lr_uv_hw, 0.0);
    p.reactive = saturate(m.x);
    p.disocclusion = saturate(m.y);
    p.shading_change = saturate(m.z);
    p.accumulation = saturate(m.w);
    p.accumulation *= f32(round(p.accumulation * 100.0) > 1.0);
    return p;
}

// ---- UpdateLockStatus ----

fn new_lock_index(hr: vec2<i32>) -> u32 {
    return u32(hr.x) + u32(hr.y) * u32(upscale_size().x);
}

fn update_lock(p: Params, d: ptr<function, Data>) {
    (*d).lock *= f32(!p.new_sample);
    let decrease = max(saturate(p.shading_change), max(p.reactive, p.disocclusion));
    (*d).lock = max(0.0, (*d).lock - decrease * LOCK_MAX);
    (*d).lock_this_frame = saturate(saturate((*d).lock - LOCK_THRESHOLD) * (LOCK_MAX - LOCK_THRESHOLD));
    let new_lock = rw_new_locks[new_lock_index(p.hr_pos)] * (1.0 - max(p.shading_change * 0.0, p.reactive));
    (*d).lock = max(0.0, min((*d).lock + new_lock, LOCK_MAX));
    let lifetime = (0.1 / u_fsr.jitter_phases) * (1.0 - decrease);
    (*d).lock = max(0.0, (*d).lock - lifetime);
    // Expect similar motion next frame; drop locks leaving the screen.
    (*d).lock *= f32(is_uv_inside(p.hr_uv - p.motion));
}

// ---- ComputeUpsampledColorAndWeight ----

fn prepared_color(s: vec2<i32>) -> vec3<f32> {
    let rgb = max(vec3<f32>(0.0), textureLoad(r_input_color, s, 0).rgb) * exposure();
    return rgb_to_ycocg(rgb);
}

fn upsample(p: Params, d: ptr<function, Data>) {
    let dst = vec2<f32>(p.hr_pos) + 0.5;
    let src = dst * u_fsr.downscale;
    let src_i = vec2<i32>(floor(src));
    let unjittered = vec2<f32>(src_i) + 0.5 - jitter();
    let base_offset = unjittered - src;
    let flip_col = unjittered.x > src.x;
    let flip_row = unjittered.y > src.y;
    let offset_tl = vec2<i32>(select(-1, -2, flip_col), select(-1, -2, flip_row));
    let initial = p.accumulation == 0.0;
    var samples: array<vec3<f32>, 9>;
    var k = 0;
    for (var row = 0; row < 3; row++) {
        for (var col = 0; col < 3; col++) {
            let cr = vec2<i32>(select(col, 3 - col, flip_col), select(row, 3 - row, flip_row));
            let sp = src_i + offset_tl + cr;
            samples[k] = prepared_color(clamp_load(sp, vec2<i32>(0), render_size()));
            k++;
        }
    }
    let kmax = min(1.99, 1.0 + (1.0 / u_fsr.downscale.x - 1.0));
    let kmin = max(1.0, (1.0 + kmax) * 0.3);
    let kweight = min(1.0 - p.disocclusion * 0.5, min(1.0 - p.shading_change, saturate((*d).history_weight * 5.0)));
    let kbias = mix(kmin, kmax, kweight);
    var color = vec3<f32>(0.0);
    var weight = 0.0;
    var b: Box;
    k = 0;
    for (var row = 0; row < 3; row++) {
        for (var col = 0; col < 3; col++) {
            let cr = vec2<i32>(select(col, 3 - col, flip_col), select(row, 3 - row, flip_row));
            let off = base_offset + vec2<f32>(offset_tl + cr);
            let sp = src_i + offset_tl + cr;
            let on_screen = f32(is_on_screen(sp, render_size()));
            if (!initial) {
                let ob = off * kbias;
                let w = on_screen * lanczos2_approx_sq(dot(ob, ob));
                color += samples[k] * w;
                weight += w;
            }
            // Rectification box.
            let bw = exp(-2.3 * dot(off, off)) * on_screen;
            let ws = samples[k] * bw;
            if (row == 0 && col == 0) {
                b.aabb_min = samples[k];
                b.aabb_max = samples[k];
                b.center = ws;
                b.vec = samples[k] * ws;
                b.center_weight = bw;
            } else {
                b.aabb_min = min(b.aabb_min, samples[k]);
                b.aabb_max = max(b.aabb_max, samples[k]);
                b.center += ws;
                b.vec += samples[k] * ws;
                b.center_weight += bw;
            }
            k++;
        }
    }
    // RectificationBoxComputeVarianceBoxData.
    b.center_weight = select(1.0, b.center_weight, abs(b.center_weight) > FSR3_FP32_MIN);
    b.center /= b.center_weight;
    b.vec /= b.center_weight;
    b.vec = sqrt(abs(b.vec - b.center * b.center));
    (*d).clip = b;
    weight *= f32(weight > FSR3_EPSILON);
    if (weight > FSR3_EPSILON) {
        color /= weight;
        weight *= AVERAGE_LANCZOS_WEIGHT_PER_FRAME;
        color = clamp(color, b.aabb_min, b.aabb_max);
    }
    (*d).upsampled = color;
    (*d).upsampled_weight = weight;
    if (initial) {
        (*d).upsampled = b.center;
        (*d).upsampled_weight = 1.0;
        (*d).history_weight = 0.0;
    }
}

// ---- RectifyHistory and Accumulate ----

fn rectify(p: Params, d: ptr<function, Data>) {
    let velocity_factor = saturate(p.velocity_4k / 20.0);
    let distance_factor = saturate(0.75 - p.farthest_m / 20.0);
    let accumulation_factor = 1.0 - p.accumulation;
    let reactive_factor = pow(p.reactive, 1.0 / 2.0);
    let t = max(velocity_factor, max(distance_factor, max(accumulation_factor, max(reactive_factor, p.shading_change))));
    let scale = mix(3.0, 1.0, t);
    let scaled = (*d).clip.vec * vec3<f32>(1.7, 1.0, 1.0) * scale;
    let clamped = max(scaled, vec3<f32>(1.193e-7));
    let transformed = ((*d).history - (*d).clip.center) / clamped;
    if (length(transformed) > 1.0) {
        let final_clamped = normalize(transformed) * scaled + (*d).clip.center;
        let contribution = max(p.luma_instability, (*d).lock_this_frame) * p.accumulation * (1.0 - p.disocclusion);
        (*d).history = mix(final_clamped, (*d).history, saturate(contribution));
    }
}

fn accumulate(d: ptr<function, Data>) {
    (*d).history_weight *= f32((*d).history_weight > FSR3_FP16_MIN);
    (*d).history_weight = max(FSR3_EPSILON, (*d).history_weight + (*d).upsampled_weight);
    let alpha = saturate((*d).upsampled_weight / (*d).history_weight);
    (*d).history = ycocg_to_rgb(mix((*d).history, (*d).upsampled, alpha));
}

@compute @workgroup_size(8, 8)
fn accumulate_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let hr = vec2<i32>(gid.xy);
    if (!is_on_screen(hr, upscale_size())) {
        return;
    }
    let p = init_params(hr);
    var d: Data;
    d.upsampled = vec3<f32>(0.0);
    d.history = vec3<f32>(0.0);
    d.history_weight = 1.0;
    d.upsampled_weight = 0.0;
    d.lock = 0.0;
    d.lock_this_frame = 0.0;
    if (p.existing && !p.new_sample) {
        let h = history_sample(p.reprojected_uv, u_fsr.prev_upscale_size);
        d.history = rgb_to_ycocg(h.rgb * u_fsr.delta_pre_exposure * exposure());
        d.lock = h.w;
    }
    update_lock(p, &d);
    // ComputeBaseAccumulationWeight.
    var base = p.accumulation;
    base = min(base, mix(base, 0.15, saturate(max(0.0, p.velocity_4k * u_fsr.velocity_factor / 0.5))));
    d.history_weight = base;
    upsample(p, &d);
    rectify(p, &d);
    accumulate(&d);
    let c = max(d.history / exposure(), vec3<f32>(0.0));
    textureStore(rw_history, hr, vec4<f32>(c, d.lock));
    rw_new_locks[new_lock_index(hr)] = 0.0;
}
