// fsr3_instability.wgsl: FSR 3.1's luma-instability pass
// (`ffx_fsr3upscaler_luma_instability.h`; licence and changes in
// fsr3_common.wgsl). One thread per render pixel: the reprojected luma
// of the last four frames, and whether this frame's luma swings back to
// an older value (a flicker the jitter causes on sub-pixel detail, such
// as distant voxel edges and grass), which lets the accumulation keep
// history the clipping box would reject. Rust twin:
// lithium_render::upscale::fsr3 (the `INSTABILITY` bindings).

#include "fsr3_common.wgsl"

@group(0) @binding(1) var r_dilated_reactive: texture_2d<f32>;
@group(0) @binding(2) var s_linear_clamp: sampler;
@group(0) @binding(3) var r_dilated_motion: texture_2d<f32>;
@group(0) @binding(4) var r_luma_history: texture_2d<f32>;
// (Binding 5 is free: the SDK samples the farthest depth here but does
// not use it.)
@group(0) @binding(6) var r_current_luma: texture_2d<f32>;
@group(0) @binding(7) var rw_luma_history: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var rw_luma_instability: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn luma_instability(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    let rs = render_size();
    if (!is_on_screen(p, rs)) {
        return;
    }
    var history = vec4<f32>(0.0);
    var instability = 0.0;
    let mv = textureLoad(r_dilated_motion, p, 0).xy;
    let uv = (vec2<f32>(p) + 0.5) / vec2<f32>(rs);
    let uv_cur = uv + jitter() / vec2<f32>(rs);
    let uv_prev = uv + u_fsr.prev_jitter / vec2<f32>(u_fsr.prev_render_size);
    let reproj = uv_prev + mv;
    if (is_uv_inside(reproj)) {
        let hw = clamp_uv(uv_cur, rs, rs);
        let masks = textureSampleLevel(r_dilated_reactive, s_linear_clamp, hw, 0.0);
        let reactive = saturate(masks.x);
        let disocclusion = saturate(masks.y);
        let shading = saturate(masks.z);
        let accumulation = saturate(masks.w);
        if (accumulation > 0.9) {
            let luma = sample_r(r_current_luma, hw) * exposure();
            if (u_fsr.frame_index > 0.0) {
                let rp = clamp_uv(reproj, u_fsr.prev_render_size, rs);
                history = textureSampleLevel(r_luma_history, s_linear_clamp, rp, 0.0)
                    * u_fsr.delta_pre_exposure * exposure();
            }
            // ComputeLumaInstabilityFactor.
            let diff0 = luma - history.x;
            let sim0 = min_divided_by_max(luma, history.x, 1.0);
            var max_sim = sim0;
            var unstable = 0.0;
            if (sim0 < 1.0) {
                for (var i = 1; i <= 3; i++) {
                    let diff1 = luma - history[i];
                    let sim1 = min_divided_by_max(luma, history[i], 0.0);
                    if (sign(diff0) == sign(diff1)) {
                        max_sim = max(max_sim, sim1);
                    }
                }
                unstable = f32(max_sim > sim0);
            }
            history = vec4<f32>(luma, history.x, history.y, history.z) / exposure();
            instability = unstable * f32(history.w != 0.0);
            let velocity_weight = 1.0 - saturate(get_4k_velocity(mv) / 20.0);
            instability *= velocity_weight * (1.0 - disocclusion) * (1.0 - reactive) * (1.0 - shading);
        }
    }
    textureStore(rw_luma_history, p, history);
    textureStore(rw_luma_instability, p, vec4<f32>(instability, 0.0, 0.0, 0.0));
}
