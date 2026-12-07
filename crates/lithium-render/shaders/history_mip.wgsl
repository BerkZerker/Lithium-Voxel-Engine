// history_mip.wgsl: a three-level mip chain of this frame's raw indirect
// light with depth (ReBLUR's hierarchical history reconstruction). Level
// k averages the bounce samples of a 2^k x 2^k pixel block (4, 16 and 64 samples), skipping sky pixels and
// pixels without a sample this frame (gi_interleave > 1). The temporal
// pass (denoise.wgsl) upsamples a coarse level with depth weights for
// pixels whose history is shorter than 4 frames, instead of showing their
// single noisy sample.
//
// One dispatch: each 8x8 workgroup covers 16x16 pixels and reduces them to
// 8x8 level 1, 4x4 level 2 and 2x2 level 3 texels in workgroup memory.
// Bind group 2 (Rust twin: lithium_render::passes::history_mip).

#include "common.wgsl"
#include "frame.wgsl"

@group(2) @binding(0) var hm_depth: texture_2d<f32>;
@group(2) @binding(1) var hm_normal_material: texture_2d<u32>;
// Raw indirect (lighting.wgsl out_indirect): alpha -1 marks "no sample".
@group(2) @binding(2) var hm_indirect: texture_2d<f32>;
// Levels 1..3: rgb mean radiance, a mean hit distance t (0: no sample).
@group(2) @binding(3) var hm_mip1: texture_storage_2d<rgba16float, write>;
@group(2) @binding(4) var hm_mip2: texture_storage_2d<rgba16float, write>;
@group(2) @binding(5) var hm_mip3: texture_storage_2d<rgba16float, write>;
// Level 2's mean squared luminance (spatial variance of young pixels).
@group(2) @binding(6) var hm_mip2_moment: texture_storage_2d<r32float, write>;

// The workgroup is fixed at 8x8 (HISTORY_MIP_GROUP in the Rust twin):
// the reduction below assumes it.
const GROUP: u32 = 8u;

// Per level 1 texel of the workgroup: (rgb sum, sample count) and
// (t sum, luminance^2 sum).
var<workgroup> wg_color: array<vec4<f32>, 64>;
var<workgroup> wg_extra: array<vec2<f32>, 64>;

fn store_level(tex: u32, texel: vec2<u32>, color: vec4<f32>, extra: vec2<f32>) {
    var v = vec4<f32>(0.0);
    if (color.w > 0.0) {
        v = vec4<f32>(color.rgb / color.w, extra.x / color.w);
    }
    switch tex {
        case 1u: { textureStore(hm_mip1, texel, v); }
        case 2u: { textureStore(hm_mip2, texel, v); }
        default: { textureStore(hm_mip3, texel, v); }
    }
}

@compute @workgroup_size(8, 8)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let size = u_frame.internal_size;
    let li = lid.x + lid.y * GROUP;
    // Level 1 texel of this thread, and its 2x2 pixels.
    let t1 = wg.xy * GROUP + lid.xy;
    var color = vec4<f32>(0.0);
    var extra = vec2<f32>(0.0);
    for (var j = 0u; j < 4u; j++) {
        let p = t1 * 2u + vec2<u32>(j & 1u, j >> 1u);
        if (any(p >= size)) {
            continue;
        }
        let c = textureLoad(hm_indirect, p, 0);
        if (c.a < 0.0 || textureLoad(hm_normal_material, p, 0).a == SKY_LEVEL) {
            continue;
        }
        let l = luminance(c.rgb);
        color += vec4<f32>(c.rgb, 1.0);
        extra += vec2<f32>(textureLoad(hm_depth, p, 0).x, l * l);
    }
    let s1 = (size + 1u) / 2u;
    if (all(t1 < s1)) {
        store_level(1u, t1, color, extra);
    }
    wg_color[li] = color;
    wg_extra[li] = extra;
    workgroupBarrier();

    // Level 2: threads (0..4, 0..4) sum 2x2 level 1 texels.
    let s2 = (size + 3u) / 4u;
    let l2 = all(lid.xy < vec2<u32>(4u));
    var c2 = vec4<f32>(0.0);
    var e2 = vec2<f32>(0.0);
    if (l2) {
        for (var j = 0u; j < 4u; j++) {
            let q = lid.xy * 2u + vec2<u32>(j & 1u, j >> 1u);
            c2 += wg_color[q.x + q.y * GROUP];
            e2 += wg_extra[q.x + q.y * GROUP];
        }
        let t2 = wg.xy * 4u + lid.xy;
        if (all(t2 < s2)) {
            store_level(2u, t2, c2, e2);
            var m = 0.0;
            if (c2.w > 0.0) {
                m = e2.y / c2.w;
            }
            textureStore(hm_mip2_moment, t2, vec4<f32>(m, 0.0, 0.0, 0.0));
        }
    }
    // Level 2 sums go to the first 16 slots once every level 1 read is done.
    workgroupBarrier();
    if (l2) {
        wg_color[lid.x + lid.y * 4u] = c2;
        wg_extra[lid.x + lid.y * 4u] = e2;
    }
    workgroupBarrier();

    // Level 3: threads (0..2, 0..2) sum 2x2 level 2 texels.
    if (all(lid.xy < vec2<u32>(2u))) {
        var c3 = vec4<f32>(0.0);
        var e3 = vec2<f32>(0.0);
        for (var j = 0u; j < 4u; j++) {
            let q = lid.xy * 2u + vec2<u32>(j & 1u, j >> 1u);
            c3 += wg_color[q.x + q.y * 4u];
            e3 += wg_extra[q.x + q.y * 4u];
        }
        let t3 = wg.xy * 2u + lid.xy;
        if (all(t3 < (size + 7u) / 8u)) {
            store_level(3u, t3, c3, e3);
        }
    }
}
