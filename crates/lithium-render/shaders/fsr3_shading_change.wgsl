// fsr3_shading_change.wgsl: FSR 3.1's shading-change pass
// (`ffx_fsr3upscaler_shading_change.h`; licence and changes in
// fsr3_common.wgsl). At half the render resolution, the largest
// |difference x sign| over the pyramid's first three mips: where the
// shading changed without the geometry moving (a light switched on, a
// flicker), so the accumulation restarts there. Rust twin:
// lithium_render::upscale::fsr3 (the `SHADING_CHANGE` bindings).

#include "fsr3_common.wgsl"

@group(0) @binding(1) var r_spd_mips: texture_2d<f32>;
@group(0) @binding(2) var s_linear_clamp: sampler;
@group(0) @binding(3) var rw_shading_change: texture_storage_2d<r32float, write>;

const MIP_LEVELS_TO_USE: i32 = 3;

@compute @workgroup_size(8, 8)
fn shading_change(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    let size = shading_change_render_size();
    if (!is_on_screen(p, size)) {
        return;
    }
    let uv = (vec2<f32>(p) + 0.5) / vec2<f32>(size);
    let uvj = uv + jitter() / vec2<f32>(render_size());
    let mip_uv = clamp_uv(uvj, size, vec2<i32>(textureDimensions(r_spd_mips, 0)));
    var change = 0.0;
    for (var m = SHADING_CHANGE_MIP_START; m < MIP_LEVELS_TO_USE; m++) {
        let s = textureSampleLevel(r_spd_mips, s_linear_clamp, mip_uv, f32(m)).xy;
        let v = abs(s.x * s.y);
        if (v > 0.0) {
            change = max(change, v);
        }
    }
    textureStore(rw_shading_change, p, vec4<f32>(unorm8(change), 0.0, 0.0, 0.0));
}
