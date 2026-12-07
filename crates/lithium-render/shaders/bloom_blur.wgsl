// bloom_blur.wgsl: the bloom's blur (Jimenez, "Next Generation Post
// Processing in Call of Duty: Advanced Warfare", 2014; lighting-math
// "Bloom"). Rust twin: lithium_render::passes::bloom.
// Entry `bloom_down`: level k + 1 of the chain from level k with the
// 13-tap filter (four overlapping 4x4 box averages and the centre's,
// bilinear taps). Entry `bloom_up`: from the coarsest level up, each
// level's sum is its own downsampled light plus the 3x3 tent upsample of
// the sum below, weighted by LookUniform.bloom_spread; the finest sum,
// normalised by the total weight, is the glow (passes::bloom::glow_scale
// folds the normalisation into the composite's intensity). No world.
//
// Group 2: the source level (0, filtered), a sampler (1), the finer
// level of the down chain (2, `bloom_up` only) and the output (3).

#include "common.wgsl"
#include "frame.wgsl"

@group(2) @binding(0) var bloom_src: texture_2d<f32>;
@group(2) @binding(1) var bloom_sampler: sampler;
@group(2) @binding(2) var bloom_level: texture_2d<f32>;
@group(2) @binding(3) var bloom_dst: texture_storage_2d<rgba16float, write>;

fn tap(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(bloom_src, bloom_sampler, uv, 0.0).rgb;
}

@compute @workgroup_size(8, 8)
fn bloom_down(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = textureDimensions(bloom_dst);
    if (any(gid.xy >= size)) {
        return;
    }
    let src = vec2<f32>(textureDimensions(bloom_src));
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(size);
    let px = 1.0 / src;
    let a = tap(uv + px * vec2<f32>(-2.0, -2.0));
    let b = tap(uv + px * vec2<f32>(0.0, -2.0));
    let c = tap(uv + px * vec2<f32>(2.0, -2.0));
    let d = tap(uv + px * vec2<f32>(-1.0, -1.0));
    let e = tap(uv + px * vec2<f32>(1.0, -1.0));
    let f = tap(uv + px * vec2<f32>(-2.0, 0.0));
    let g = tap(uv);
    let h = tap(uv + px * vec2<f32>(2.0, 0.0));
    let i = tap(uv + px * vec2<f32>(-1.0, 1.0));
    let j = tap(uv + px * vec2<f32>(1.0, 1.0));
    let k = tap(uv + px * vec2<f32>(-2.0, 2.0));
    let l = tap(uv + px * vec2<f32>(0.0, 2.0));
    let m = tap(uv + px * vec2<f32>(2.0, 2.0));
    var o = (d + e + i + j) * 0.125;
    o += (a + b + f + g) * 0.03125;
    o += (b + c + g + h) * 0.03125;
    o += (f + g + k + l) * 0.03125;
    o += (g + h + l + m) * 0.03125;
    textureStore(bloom_dst, gid.xy, vec4<f32>(o, 1.0));
}

@compute @workgroup_size(8, 8)
fn bloom_up(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = textureDimensions(bloom_dst);
    if (any(gid.xy >= size)) {
        return;
    }
    let src = vec2<f32>(textureDimensions(bloom_src));
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(size);
    let px = 1.0 / src;
    var s = tap(uv) * 4.0;
    s += (tap(uv + px * vec2<f32>(-1.0, 0.0)) + tap(uv + px * vec2<f32>(1.0, 0.0))
        + tap(uv + px * vec2<f32>(0.0, -1.0)) + tap(uv + px * vec2<f32>(0.0, 1.0))) * 2.0;
    s += tap(uv + px * vec2<f32>(-1.0, -1.0)) + tap(uv + px * vec2<f32>(1.0, -1.0))
        + tap(uv + px * vec2<f32>(-1.0, 1.0)) + tap(uv + px * vec2<f32>(1.0, 1.0));
    let own = textureLoad(bloom_level, gid.xy, 0).rgb;
    textureStore(bloom_dst, gid.xy, vec4<f32>(own + u_frame.look.bloom_spread * s / 16.0, 1.0));
}
