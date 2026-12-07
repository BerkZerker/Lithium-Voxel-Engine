// fsr3_farthest.wgsl: what FSR 3.1's luma pyramid pass
// (`ffx_fsr3upscaler_luma_pyramid.h`, an SPD downsample; licence and
// changes in fsr3_common.wgsl) produces that this port reads: the
// farthest depth in metres averaged over 2x2 blocks (SPD's first mip).
// The pyramid's other outputs feed only FSR's auto exposure, which the
// engine does not use (its colour arrives exposed). Rust twin:
// lithium_render::upscale::fsr3 (the `FARTHEST` bindings).

#include "fsr3_common.wgsl"

@group(0) @binding(1) var r_farthest_depth: texture_2d<f32>;
@group(0) @binding(2) var rw_farthest_mip1: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn farthest_mip1(@builtin(global_invocation_id) gid: vec3<u32>) {
    let half = vec2<i32>(textureDimensions(rw_farthest_mip1));
    let p = vec2<i32>(gid.xy);
    if (!is_on_screen(p, half)) {
        return;
    }
    var sum = 0.0;
    for (var i = 0; i < 4; i++) {
        let s = clamp_load(2 * p, bilinear_offset(i), render_size());
        sum += textureLoad(r_farthest_depth, s, 0).x;
    }
    textureStore(rw_farthest_mip1, p, vec4<f32>(sum * 0.25, 0.0, 0.0, 0.0));
}
