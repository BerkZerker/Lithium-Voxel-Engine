// fsr3_reactivity.wgsl: FSR 3.1's prepare-reactivity pass
// (`ffx_fsr3upscaler_prepare_reactivity.h`; licence and changes in
// fsr3_common.wgsl). One thread per render pixel: disocclusion against
// the reconstructed previous depth, the dilated reactive mask (the
// engine's, upscale_inputs.wgsl) against the shading change, motion
// divergence and the transparency mask into the dilated reactive masks;
// the accumulation counter for the next frame; and new locks on thin
// features (one-pixel ridges, such as grass blades and voxel edges) at
// the output pixel they land on. Rust twin:
// lithium_render::upscale::fsr3 (the `REACTIVITY` bindings).

#include "fsr3_common.wgsl"

@group(0) @binding(1) var<storage, read> r_recon_depth: array<u32>;
@group(0) @binding(2) var r_dilated_motion: texture_2d<f32>;
@group(0) @binding(3) var r_dilated_depth: texture_2d<f32>;
// The engine's masks: r reactive, g transparency and composition.
@group(0) @binding(4) var r_masks: texture_2d<f32>;
@group(0) @binding(5) var s_linear_clamp: sampler;
@group(0) @binding(6) var r_accumulation: texture_2d<f32>;
@group(0) @binding(7) var r_shading_change: texture_2d<f32>;
@group(0) @binding(8) var r_current_luma: texture_2d<f32>;
@group(0) @binding(9) var rw_dilated_reactive: texture_storage_2d<rgba16float, write>;
@group(0) @binding(10) var<storage, read_write> rw_new_locks: array<f32>;
@group(0) @binding(11) var rw_accumulation: texture_storage_2d<r32float, write>;

const REACTIVE: i32 = 0;

fn load_recon_depth(p: vec2<i32>) -> f32 {
    return bitcast<f32>(r_recon_depth[u32(p.x) + u32(p.y) * u32(render_size().x)]);
}

fn compute_disocclusions(uv: vec2<f32>, mv_in: vec2<f32>, depth_vs: f32) -> f32 {
    let nearest_m = min(depth_vs * u_fsr.view_to_meters, FSR3_FP16_MAX);
    let threshold = reconstructed_depth_mv_px_threshold(nearest_m);
    let mv = mv_in * f32(get_4k_velocity(mv_in) > threshold);
    let bi = bilinear_data(uv + mv, render_size());
    var disocclusion = 0.0;
    var weight_sum = 0.0;
    var potential = true;
    for (var i = 0; i < 4 && potential; i++) {
        let s = clamp_load(bi.base, bilinear_offset(i), render_size());
        if (is_on_screen(s, render_size())) {
            let w = bi.weights[i];
            if (w > RECONSTRUCTED_DEPTH_BILINEAR_WEIGHT_THRESHOLD) {
                let prev_vs = view_space_depth(load_recon_depth(s));
                let diff = depth_vs - prev_vs;
                potential = potential && diff > FSR3_FP32_MIN;
                if (potential) {
                    let half_viewport = length(vec2<f32>(render_size()) * 0.5);
                    let depth_threshold = max(depth_vs, prev_vs);
                    let ksep = 1.37e-05;
                    let required = ksep * half_viewport * depth_threshold;
                    disocclusion += saturate(required / diff) * w;
                    weight_sum += w;
                }
            }
        }
    }
    return select(0.0, saturate(1.0 - disocclusion / weight_sum), potential && weight_sum > 0.0);
}

fn compute_motion_divergence(uv: vec2<f32>, mv: vec2<f32>, depth: f32) -> f32 {
    let rp = vec2<i32>((uv + mv) * vec2<f32>(render_size()));
    // The HLSL loads 0 outside the image.
    var rdepth = 0.0;
    var rmv = vec2<f32>(0.0);
    if (is_on_screen(rp, render_size())) {
        rdepth = textureLoad(r_dilated_depth, rp, 0).x;
        rmv = textureLoad(r_dilated_motion, rp, 0).xy;
    }
    let rvel = get_4k_velocity(rmv);
    let vel = get_4k_velocity(mv);
    if (vel <= 0.0) {
        // The HLSL's saturate(x / 0) times a zero velocity factor.
        return 0.0;
    }
    let nucleus_m = view_space_depth_m(rdepth);
    let current_m = view_space_depth_m(depth);
    let distance_factor = min_divided_by_max(nucleus_m, current_m, 0.0);
    let velocity_factor = saturate(vel / 10.0);
    return (1.0 - saturate(rvel / vel)) * distance_factor * velocity_factor;
}

fn dilate_reactive_masks(p: vec2<i32>) -> f32 {
    var m = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let s = clamp_load(p, vec2<i32>(x, y), render_size());
            m = max(m, textureLoad(r_masks, s, 0).x * u_fsr.reactiveness_scale);
        }
    }
    return m;
}

fn dilate_transparency(uv: vec2<f32>) -> f32 {
    let c = clamp_uv(uv, render_size(), vec2<i32>(textureDimensions(r_masks)));
    return textureSampleLevel(r_masks, s_linear_clamp, c, 0.0).y;
}

// ComputeThinFeatureConfidence: 1 - min/max luma where the centre is a
// one-pixel ridge no 2x2 corner pattern explains.
fn thin_feature_confidence(p: vec2<i32>) -> f32 {
    let offs = array<vec2<i32>, 9>(
        vec2<i32>(0, 0), vec2<i32>(-1, -1), vec2<i32>(0, -1), vec2<i32>(1, -1), vec2<i32>(-1, 0),
        vec2<i32>(1, 0), vec2<i32>(-1, 1), vec2<i32>(0, 1), vec2<i32>(1, 1),
    );
    var s: array<f32, 9>;
    var lmin = FSR3_FP32_MAX;
    var lmax = FSR3_FP32_MIN;
    for (var i = 0; i < 9; i++) {
        s[i] = textureLoad(r_current_luma, clamp_load(p, offs[i], render_size()), 0).x * exposure();
        lmin = min(lmin, s[i]);
        lmax = max(lmax, s[i]);
    }
    if (lmax - lmin <= 0.0) {
        // A flat neighbourhood is no ridge (the HLSL's 0 / 0 compares false).
        return 0.0;
    }
    let threshold = 0.9;
    var dis_min = FSR3_FP32_MAX;
    var dis_max = 0.0;
    var pattern = 1u;
    for (var i = 1; i < 9; i++) {
        let d = abs(s[i] - s[0]) / (lmax - lmin);
        if (d < threshold) {
            pattern |= 1u << u32(i);
        } else {
            dis_min = min(dis_min, s[i]);
            dis_max = max(dis_max, s[i]);
        }
    }
    let ridge = s[0] > dis_max || s[0] < dis_min;
    if (!ridge) {
        return 0.0;
    }
    let masks = array<u32, 4>(
        (1u << 1u) | (1u << 2u) | (1u << 4u) | 1u,
        (1u << 2u) | (1u << 3u) | (1u << 5u) | 1u,
        (1u << 4u) | (1u << 6u) | (1u << 7u) | 1u,
        (1u << 5u) | (1u << 7u) | (1u << 8u) | 1u,
    );
    for (var i = 0; i < 4; i++) {
        if ((pattern & masks[i]) == masks[i]) {
            return 0.0;
        }
    }
    return 1.0 - lmin / lmax;
}

fn update_accumulation(p: vec2<i32>, uv: vec2<f32>, mv: vec2<f32>, disocclusion: f32, shading: f32) -> f32 {
    let reproj = uv + mv;
    var acc = 0.0;
    if (is_uv_inside(reproj) && u_fsr.frame_index > 0.0) {
        let c = clamp_uv(reproj, u_fsr.prev_render_size, render_size());
        acc = saturate(sample_r(r_accumulation, c));
    }
    acc = mix(acc, 0.0, shading);
    acc = mix(acc, min(u_fsr.min_disocclusion_accumulation, acc), disocclusion);
    acc *= f32(round(acc * 100.0) > 1.0);
    let next = saturate(acc + u_fsr.accumulation_per_frame);
    textureStore(rw_accumulation, p, vec4<f32>(unorm8(next), 0.0, 0.0, 0.0));
    return acc;
}

fn compute_shading_change(uv: vec2<f32>) -> f32 {
    let sc = shading_change_render_size();
    let c = clamp_uv(uv - jitter() / vec2<f32>(render_size()), sc, vec2<i32>(textureDimensions(r_shading_change)));
    return saturate(sample_r(r_shading_change, c) * u_fsr.shading_change_scale);
}

@compute @workgroup_size(8, 8)
fn prepare_reactivity(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    if (!is_on_screen(p, render_size())) {
        return;
    }
    let uv = (vec2<f32>(p) + 0.5) / vec2<f32>(render_size());
    let mv = textureLoad(r_dilated_motion, p, 0).xy;
    let depth = textureLoad(r_dilated_depth, p, 0).x;
    let disocclusion = compute_disocclusions(uv, mv, view_space_depth(depth));
    let shading = max(dilate_reactive_masks(p), compute_shading_change(uv));
    let divergence = compute_motion_divergence(uv, mv, depth);
    let reactive = max(divergence, dilate_transparency(uv));
    let acc = update_accumulation(p, uv, mv, disocclusion, shading);
    textureStore(rw_dilated_reactive, p, unorm8_4(vec4<f32>(reactive, disocclusion, shading, acc)));
    let lock = thin_feature_confidence(p);
    if (lock > 1.0 / 100.0) {
        let hr = compute_hr_pos_from_lr_pos(p);
        if (is_on_screen(hr, upscale_size())) {
            rw_new_locks[u32(hr.x) + u32(hr.y) * u32(upscale_size().x)] = unorm8(lock);
        }
    }
}
