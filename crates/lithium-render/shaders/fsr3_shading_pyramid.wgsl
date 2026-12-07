// fsr3_shading_pyramid.wgsl: FSR 3.1's shading-change pyramid
// (`ffx_fsr3upscaler_shading_change_pyramid.h`, an SPD downsample;
// licence and changes in fsr3_common.wgsl). Per render pixel, the
// smallest signed relative difference between its 5-tap luma set this
// frame and last frame's reprojected set; averaged into the three mips
// the shading-change pass samples (half, quarter and eighth resolution):
// x the difference, y the sign. Entry `scp_mip0` builds mip 0 from the
// render pixels, `scp_down` each further mip from the one before. Rust
// twin: lithium_render::upscale::fsr3 (the `SCP_*` bindings).

#include "fsr3_common.wgsl"

@group(0) @binding(1) var r_current_luma: texture_2d<f32>;
@group(0) @binding(2) var r_previous_luma: texture_2d<f32>;
@group(0) @binding(3) var r_dilated_motion: texture_2d<f32>;
@group(0) @binding(4) var rw_mip0: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var r_mip_src: texture_2d<f32>;
@group(0) @binding(6) var rw_mip_dst: texture_storage_2d<rgba16float, write>;

// SortSet's network for five samples.
fn sort5(s: ptr<function, array<f32, 5>>) {
    let pairs = array<vec2<i32>, 9>(
        vec2<i32>(0, 3), vec2<i32>(1, 4), vec2<i32>(0, 2), vec2<i32>(1, 3), vec2<i32>(0, 1),
        vec2<i32>(2, 4), vec2<i32>(1, 2), vec2<i32>(3, 4), vec2<i32>(2, 3),
    );
    for (var k = 0; k < 9; k++) {
        let p = pairs[k];
        let lo = min((*s)[p.x], (*s)[p.y]);
        (*s)[p.y] = max((*s)[p.x], (*s)[p.y]);
        (*s)[p.x] = lo;
    }
}

fn compute_minimum_difference(set0_in: array<f32, 5>, set1_in: array<f32, 5>) -> f32 {
    var s0 = set0_in;
    var s1 = set1_in;
    var min_diff = FSR3_FP16_MAX - 1.0;
    var a = 0;
    var b = 0;
    sort5(&s0);
    sort5(&s1);
    let fmax = min(s0[4], s1[4]);
    if (fmax > FSR3_FP32_MIN) {
        for (var i = 0; i < 5 && min_diff < FSR3_FP16_MAX; i++) {
            var diff = s0[min(a, 4)] - s1[min(b, 4)];
            if (abs(diff) > FSR3_FP16_MIN) {
                diff = sign(diff) * (1.0 - min_divided_by_max(s0[min(a, 4)], s1[min(b, 4)], 0.0));
                min_diff = select(min_diff, diff, abs(diff) < abs(min_diff));
                a += i32(s0[min(a, 4)] < s1[min(b, 4)]);
                b += i32(s0[min(a, 4)] >= s1[min(b, 4)]);
            } else {
                min_diff = FSR3_FP16_MAX;
            }
        }
    }
    return min_diff * f32(min_diff < FSR3_FP16_MAX - 1.0);
}

fn sample_offset(i: i32) -> vec2<i32> {
    let o = array<vec2<i32>, 5>(
        vec2<i32>(0, 0), vec2<i32>(-1, 0), vec2<i32>(1, 0), vec2<i32>(0, -1), vec2<i32>(0, 1),
    );
    return o[i];
}

fn compute_diff(uv: vec2<f32>, mv: vec2<f32>) -> f32 {
    let rs = render_size();
    let uvj = uv + jitter() / vec2<f32>(rs);
    let base = vec2<i32>(floor(uvj * vec2<f32>(rs)));
    var cur: array<f32, 5>;
    for (var i = 0; i < 5; i++) {
        let s = clamp_load(base, sample_offset(i), rs);
        cur[i] = max(textureLoad(r_current_luma, s, 0).x * exposure(), FSR3_EPSILON);
    }
    let prs = u_fsr.prev_render_size;
    let reproj = uv + u_fsr.prev_jitter / vec2<f32>(prs) + mv;
    if (!is_uv_inside(reproj) || u_fsr.frame_index == 0.0) {
        return 0.0;
    }
    let pbase = vec2<i32>(floor(reproj * vec2<f32>(prs)));
    var prev: array<f32, 5>;
    for (var i = 0; i < 5; i++) {
        let s = clamp_load(pbase, sample_offset(i), prs);
        prev[i] = max(
            textureLoad(r_previous_luma, s, 0).x * u_fsr.delta_pre_exposure * exposure(),
            FSR3_EPSILON,
        );
    }
    return compute_minimum_difference(cur, prev);
}

// SpdLoadSourceImage: one render pixel's (difference, sign).
fn source(p: vec2<i32>) -> vec2<f32> {
    let s = clamp_load(p, vec2<i32>(0), render_size());
    let mv = textureLoad(r_dilated_motion, s, 0).xy;
    let uv = (vec2<f32>(s) + 0.5) / vec2<f32>(render_size());
    let d = compute_diff(uv, mv);
    return vec2<f32>(d, select(0.0, sign(d), d != 0.0));
}

@compute @workgroup_size(8, 8)
fn scp_mip0(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = vec2<i32>(textureDimensions(rw_mip0));
    let p = vec2<i32>(gid.xy);
    if (!is_on_screen(p, size)) {
        return;
    }
    var sum = vec2<f32>(0.0);
    for (var i = 0; i < 4; i++) {
        sum += source(2 * p + bilinear_offset(i));
    }
    textureStore(rw_mip0, p, vec4<f32>(sum * 0.25, 0.0, 0.0));
}

@compute @workgroup_size(8, 8)
fn scp_down(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = vec2<i32>(textureDimensions(rw_mip_dst));
    let p = vec2<i32>(gid.xy);
    if (!is_on_screen(p, size)) {
        return;
    }
    let src = vec2<i32>(textureDimensions(r_mip_src));
    var sum = vec2<f32>(0.0);
    for (var i = 0; i < 4; i++) {
        sum += textureLoad(r_mip_src, clamp_load(2 * p, bilinear_offset(i), src), 0).xy;
    }
    textureStore(rw_mip_dst, p, vec4<f32>(sum * 0.25, 0.0, 0.0));
}
