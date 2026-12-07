// bloom.wgsl: the bloom's bright-pass (lighting-math "Bloom"). Rust twin:
// lithium_render::passes::bloom.
// Entry `bloom_prefilter`, per texel of the chain's first level (a
// quarter of the internal resolution, 4x4 texels a workgroup): the exposed scene
// (shade.wgsl scene_hdr, emitters as they are, so they glow, as the
// exposure pass wrote it to t_scene) of its 4x4
// pixels, averaged with Karis's 1 / (1 + luma) weights (a lone sun-disc
// pixel cannot flicker the glow), through a soft knee around the
// threshold (Unity's curve: quadratic over [t - k, t + k], linear past
// it). bloom_blur.wgsl blurs the result into a wide glow that the TAA and
// the composite add before the tone map. Exposed values: the threshold
// follows the exposure, so a cave's torch blooms like noon's sun.
//
// Spray and flame points (spray.wgsl) stand in for the scene where they
// won the pixel, as in the composite, so fire's flames glow.
//
// Group 2: shade.wgsl's bindings, the exposure uniform and state (11,
// 12), the spray's index and colour (14, 15) and the output (30); group
// 3 the sky.

#include "shade.wgsl"
#include "tonemap.wgsl"

@group(2) @binding(11) var<uniform> u_exposure: ExposureUniform;
@group(2) @binding(12) var<storage, read> exposure_state: ExposureState;
@group(2) @binding(14) var<storage, read> spray_index: array<u32>;
@group(2) @binding(15) var<storage, read> spray_color: array<vec4<f32>>;
@group(2) @binding(30) var bloom_out: texture_storage_2d<rgba16float, write>;
// The running average: last frame's, and this frame's out.
@group(2) @binding(31) var bloom_prev: texture_2d<f32>;
@group(2) @binding(32) var bloom_history_out: texture_storage_2d<rgba16float, write>;

// This frame's share of the bright-pass's running average.
const BLOOM_HISTORY_NEW: f32 = 0.33;

fn frame_exposure() -> f32 {
    var e = u_frame.exposure;
    if ((u_exposure.flags & EXPOSURE_FLAG_AUTO) != 0u && exposure_state.exposure > 0.0) {
        e = exposure_state.exposure;
    }
    return e * u_exposure.compensation;
}

// The exposed colour (rgb) and Karis weight (a) of each pixel of a 16x16
// block, whose 4x4 output texels sum them (one pixel per thread instead
// of 16 in series, keeping the same sums in the same order).
var<workgroup> prefilter_px: array<vec4<f32>, 256>;

@compute @workgroup_size(16, 16)
fn bloom_prefilter(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) li: u32,
) {
    let size = u_frame.internal_size;
    let out_size = (size + 3u) / 4u;
    let exposure = frame_exposure();
    {
        let p = min(wid.xy * 16u + lid.xy, size - 1u);
        let sp = spray_index[p.x + p.y * size.x];
        let point = (sp & SPRAY_INDEX_MASK) != 0u;
        var c: vec3<f32>;
        if (point) {
            // A point (matching the composite's decode): its sunlit colour
            // by the sun's share, its sky-lit colour by the sky's.
            let i = 2u * ((sp & SPRAY_INDEX_MASK) - 1u);
            let sh = spray_word_shares(sp);
            c = (spray_color[i].rgb * sh.x + spray_color[i + 1u].rgb * sh.y) * exposure;
        } else {
            c = textureLoad(t_scene, p, 0).rgb * exposure;
        }
        prefilter_px[li] = vec4<f32>(c, 1.0 / (1.0 + luminance(c)));
    }
    workgroupBarrier();
    if (li >= 16u) {
        return;
    }
    let o = wid.xy * 4u + vec2<u32>(li & 3u, li >> 2u);
    if (any(o >= out_size)) {
        return;
    }
    let first = (li & 3u) * 4u + (li >> 2u) * 64u;
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < 16u; i++) {
        let v = prefilter_px[first + (i & 3u) + (i >> 2u) * 16u];
        let c = v.rgb;
        let w = v.a;
        sum += c * w;
        weight += w;
    }
    let c = sum / weight;
    // Soft knee (threshold t, knee k): the share of `c` above it.
    let t = u_frame.look.bloom_threshold;
    let k = max(u_frame.look.bloom_knee, 1e-4);
    let b = max(c.r, max(c.g, c.b));
    let soft = clamp(b - t + k, 0.0, 2.0 * k);
    let over = max(soft * soft / (4.0 * k), b - t) / max(b, 1e-4);
    var v = c * over;
    // The running average: last frame's at this texel's centre pixel's
    // surface, reprojected.
    if ((u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        let px = min(o * 4u + 2u, size - 1u);
        let depth = min(textureLoad(t_depth, px, 0).x, 1.0e6);
        let off = camera_ray_dir(px) * depth;
        let clip = u_camera.prev_view_proj * vec4<f32>(off + u_camera.position - u_camera.prev_position, 1.0);
        if (clip.w > 0.0) {
            let puv = clip_to_uv(clip);
            if (all(puv >= vec2<f32>(0.0)) && all(puv <= vec2<f32>(1.0))) {
                let h = textureSampleLevel(bloom_prev, sky_sampler, puv, 0.0).rgb;
                v = mix(h, v, BLOOM_HISTORY_NEW);
            }
        }
    }
    textureStore(bloom_out, o, vec4<f32>(v, 1.0));
    textureStore(bloom_history_out, o, vec4<f32>(v, 1.0));
}
