// fsr3_prepare_inputs.wgsl: FSR 3.1's prepare-inputs pass
// (`ffx_fsr3upscaler_prepare_inputs.h`; licence and changes in
// fsr3_common.wgsl). One thread per render pixel: the nearest depth of
// the 3x3 and its motion (dilation), the previous frame's nearest depth
// reconstructed by scattering it along the motion, the farthest depth in
// metres and this frame's luma. Rust twin: lithium_render::upscale::fsr3
// (the `PREPARE_INPUTS` bindings).

#include "fsr3_common.wgsl"

@group(0) @binding(1) var r_input_depth: texture_2d<f32>;
@group(0) @binding(2) var r_input_motion: texture_2d<f32>;
@group(0) @binding(3) var r_input_color: texture_2d<f32>;
@group(0) @binding(4) var rw_dilated_motion: texture_storage_2d<rg32float, write>;
@group(0) @binding(5) var rw_dilated_depth: texture_storage_2d<r32float, write>;
// Reconstructed previous nearest depth, as float bits (atomicMax: the
// nearest under inverted depth). Rust: the `recon_depth` buffer.
@group(0) @binding(6) var<storage, read_write> rw_recon_depth: array<atomic<u32>>;
@group(0) @binding(7) var rw_farthest_depth: texture_storage_2d<r32float, write>;
@group(0) @binding(8) var rw_current_luma: texture_storage_2d<r32float, write>;

fn load_input_depth(p: vec2<i32>) -> f32 {
    return textureLoad(r_input_depth, clamp(p, vec2<i32>(0), render_size() - 1), 0).x;
}

fn store_reconstructed_depth(p: vec2<i32>, depth: f32) {
    let i = u32(p.x) + u32(p.y) * u32(render_size().x);
    atomicMax(&rw_recon_depth[i], bitcast<u32>(depth));
}

fn reconstruct_prev_depth(px: vec2<i32>, depth: f32, mv_in: vec2<f32>) {
    let nearest_m = min(view_space_depth_m(depth), FSR3_FP16_MAX);
    let threshold = reconstructed_depth_mv_px_threshold(nearest_m);
    // Discard small motion.
    let mv = mv_in * f32(get_4k_velocity(mv_in) > threshold);
    let uv = (vec2<f32>(px) + 0.5) / vec2<f32>(render_size());
    let bi = bilinear_data(uv + mv, render_size());
    for (var i = 0; i < 4; i++) {
        if (bi.weights[i] > RECONSTRUCTED_DEPTH_BILINEAR_WEIGHT_THRESHOLD) {
            let s = bi.base + bilinear_offset(i);
            if (is_on_screen(s, render_size())) {
                store_reconstructed_depth(s, depth);
            }
        }
    }
}

@compute @workgroup_size(8, 8)
fn prepare_inputs(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = vec2<i32>(gid.xy);
    if (!is_on_screen(px, render_size())) {
        return;
    }
    // FindDepthExtents.
    var offsets = array<vec2<i32>, 9>(
        vec2<i32>(0, 0), vec2<i32>(1, 0), vec2<i32>(0, 1), vec2<i32>(0, -1), vec2<i32>(-1, 0),
        vec2<i32>(-1, 1), vec2<i32>(1, 1), vec2<i32>(-1, -1), vec2<i32>(1, -1),
    );
    var nearest = load_input_depth(px);
    var farthest = nearest;
    var nearest_coord = px;
    for (var i = 1; i < 9; i++) {
        let p = px + offsets[i];
        if (is_on_screen(p, render_size())) {
            let d = load_input_depth(p);
            // Inverted depth: larger is nearer.
            if (d > nearest) {
                farthest = min(farthest, d);
                nearest_coord = p;
                nearest = d;
            }
        }
    }
    // DilateMotionVector (render-resolution motion vectors).
    let mv = textureLoad(r_input_motion, nearest_coord, 0).xy;
    reconstruct_prev_depth(px, nearest, mv);
    textureStore(rw_dilated_motion, px, vec4<f32>(mv, 0.0, 0.0));
    textureStore(rw_dilated_depth, px, vec4<f32>(nearest, 0.0, 0.0, 0.0));
    let farthest_m = min(view_space_depth_m(farthest), FSR3_FP16_MAX);
    textureStore(rw_farthest_depth, px, vec4<f32>(farthest_m, 0.0, 0.0, 0.0));
    let rgb = max(vec3<f32>(0.0), textureLoad(r_input_color, px, 0).rgb);
    textureStore(rw_current_luma, px, vec4<f32>(rgb_to_luma(rgb), 0.0, 0.0, 0.0));
}
