// fsr3_rcas.wgsl: FSR 3.1's RCAS pass (`ffx_fsr3upscaler_rcas.h`;
// licence and changes in fsr3_common.wgsl): the accumulated history,
// sharpened (fsr_rcas.wgsl), into the output. One thread per output
// pixel (the HLSL's 64 threads per 16x16 tile shade the same pixels).
// Rust twin: lithium_render::upscale::fsr3 (the `RCAS` bindings).

#include "fsr3_common.wgsl"
#include "fsr_rcas.wgsl"

@group(0) @binding(1) var r_rcas_input: texture_2d<f32>;
@group(0) @binding(2) var rw_output: texture_storage_2d<rgba16float, write>;

// FsrRcasLoadF with the exposure applied.
fn rcas_load(p: vec2<i32>, size: vec2<i32>) -> vec3<f32> {
    return textureLoad(r_rcas_input, clamp(p, vec2<i32>(0), size - 1), 0).rgb * exposure();
}

@compute @workgroup_size(8, 8)
fn rcas(@builtin(global_invocation_id) gid: vec3<u32>) {
    let p = vec2<i32>(gid.xy);
    let size = upscale_size();
    if (!is_on_screen(p, size)) {
        return;
    }
    let c = fsr_rcas(p, size, u_fsr.rcas_sharp) / exposure();
    textureStore(rw_output, p, vec4<f32>(c, 1.0));
}
