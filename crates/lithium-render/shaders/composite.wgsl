// composite.wgsl: fullscreen triangle; the lit HDR colour (shade.wgsl),
// exposure (auto, from exposure.wgsl, or manual) and compensation, the
// display transform (tonemap.wgsl: AgX with the look's grade),
// sRGB encode, debug views, crosshair (ARCHITECTURE §7 step 4). Bind
// group 2 (Rust twin: lithium_render::passes::composite): G-buffer and
// lighting textures (bindings 0..=3 declared by shade.wgsl), sampled
// with textureLoad, and the exposure uniform and state.

#include "shade.wgsl"
#include "tonemap.wgsl"

@group(2) @binding(5) var t_debug: texture_2d<u32>;
// This frame's raw lighting (debug views).
@group(2) @binding(6) var t_direct_raw: texture_2d<f32>;
@group(2) @binding(7) var t_indirect_raw: texture_2d<f32>;
// (indirect history length, luminance mean, luminance^2 mean, direct
// history length).
@group(2) @binding(8) var t_moments: texture_2d<f32>;
@group(2) @binding(9) var t_motion: texture_2d<f32>;
// This frame's indirect history (alpha: luminance variance).
@group(2) @binding(10) var t_indirect_history: texture_2d<f32>;
@group(2) @binding(11) var<uniform> u_exposure: ExposureUniform;
// Written by exposure.wgsl `adapt` earlier in the frame.
@group(2) @binding(12) var<storage, read> exposure_state: ExposureState;
// This frame's TAA output (taa.wgsl), shown when FRAME_FLAG_TAA is set.
@group(2) @binding(13) var t_taa: texture_2d<f32>;
// Particles (spray.wgsl: spray, falling remnants, leaves, dust): per
// internal pixel the winning point + 1 (0 none) with its sun and sky
// shares, and per point its sunlit and sky-lit colours.
@group(2) @binding(14) var<storage, read> spray_index: array<u32>;
@group(2) @binding(15) var<storage, read> spray_color: array<vec4<f32>>;
// The bloom's glow (bloom_blur.wgsl's finest sum).
@group(2) @binding(24) var t_bloom: texture_2d<f32>;

// The bloom's glow at pixel `src` (bloom.wgsl, bloom_blur.wgsl),
// exposed, scaled by its intensity over the chain's total weight.
fn bloom_glow(src: vec2<u32>) -> vec3<f32> {
    let uv = (vec2<f32>(src) + 0.5) * u_camera.inv_resolution;
    return textureSampleLevel(t_bloom, sky_sampler, uv, 0.0).rgb * u_frame.look.bloom_intensity;
}

// History length shown as the hottest colour of the history view.
const HISTORY_VIEW_MAX: f32 = 32.0;
// Motion (pixels per frame) shown at full brightness in the motion view.
const MOTION_VIEW_MAX_PX: f32 = 8.0;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    // One triangle covering the screen: (-1,-1), (3,-1), (-1,3).
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    return out;
}

// The exposure multiplier of this frame: auto (exposure.wgsl) or the
// manual FrameUniform.exposure, times the compensation.
fn frame_exposure() -> f32 {
    var e = u_frame.exposure;
    if ((u_exposure.flags & EXPOSURE_FLAG_AUTO) != 0u && exposure_state.exposure > 0.0) {
        e = exposure_state.exposure;
    }
    return e * u_exposure.compensation;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Blue -> cyan -> green -> yellow -> red for x in [0, 1].
fn heat(x: f32) -> vec3<f32> {
    let t = clamp(x, 0.0, 1.0);
    let r = clamp(1.5 - abs(4.0 * t - 3.0), 0.0, 1.0);
    let g = clamp(1.5 - abs(4.0 * t - 2.0), 0.0, 1.0);
    let b = clamp(1.5 - abs(4.0 * t - 1.0), 0.0, 1.0);
    return vec3<f32>(r, g, b);
}

fn hash_color(v: u32) -> vec3<f32> {
    let h = pcg_hash(v + 1u);
    return vec3<f32>(f32(h & 255u), f32((h >> 8u) & 255u), f32((h >> 16u) & 255u)) / 255.0;
}

fn level_color(level: u32) -> vec3<f32> {
    switch level {
        case 0u: { return vec3<f32>(0.90, 0.25, 0.20); }
        case 1u: { return vec3<f32>(0.25, 0.75, 0.25); }
        case 2u: { return vec3<f32>(0.25, 0.45, 0.95); }
        case 3u: { return vec3<f32>(0.95, 0.80, 0.20); }
        case 4u: { return vec3<f32>(0.80, 0.30, 0.90); }
        default: { return vec3<f32>(0.30, 0.90, 0.90); }
    }
}

// Display-referred (already tonemapped, sRGB-encoded) colour of a pixel.
// The output pixel being shaded (fs_main).
var<private> out_px: vec2<u32>;

// The TAA output at pixel `o` of a `size` image, sharpened by
// FrameUniform.taau_sharpen: the centre pushed away from the mean of its
// four neighbours, limited to their range so edges do not ring (a
// contrast-limited form of AMD's RCAS), at every resolution scale while
// TAA runs.
fn taa_sharpened(o: vec2<u32>, size: vec2<u32>) -> vec3<f32> {
    let c = textureLoad(t_taa, o, 0).rgb;
    let k = u_frame.taau_sharpen;
    if (k <= 0.0) {
        return c;
    }
    let hi = vec2<i32>(size) - 1;
    let p = vec2<i32>(o);
    let n = textureLoad(t_taa, vec2<u32>(clamp(p - vec2<i32>(0, 1), vec2<i32>(0), hi)), 0).rgb;
    let s = textureLoad(t_taa, vec2<u32>(clamp(p + vec2<i32>(0, 1), vec2<i32>(0), hi)), 0).rgb;
    let w = textureLoad(t_taa, vec2<u32>(clamp(p - vec2<i32>(1, 0), vec2<i32>(0), hi)), 0).rgb;
    let e = textureLoad(t_taa, vec2<u32>(clamp(p + vec2<i32>(1, 0), vec2<i32>(0), hi)), 0).rgb;
    let lo = min(min(min(n, s), min(w, e)), c);
    let up = max(max(max(n, s), max(w, e)), c);
    return clamp(c + k * (c - 0.25 * (n + s + w + e)), lo, up);
}

// The lighting pixel of internal pixel `src` for the debug views of the
// raw and history textures: half its coordinates while lighting runs at
// half resolution (passes::light_res), else `src`.
fn light_src(src: vec2<u32>) -> vec2<u32> {
    let l = textureDimensions(t_moments);
    if (all(l == textureDimensions(t_depth))) {
        return src;
    }
    return min(src / 2u, l - 1u);
}

fn shade(src: vec2<u32>) -> vec3<f32> {
    let nm = textureLoad(t_normal_material, src, 0);
    let sky = nm.a == SKY_LEVEL;
    let view = u_frame.debug_view;
    if (view == DEBUG_ITERATIONS) {
        let it = f32(textureLoad(t_debug, src, 0).x);
        return heat(it / u_frame.heatmap_max);
    }
    if (view == DEBUG_ALBEDO) {
        return linear_to_srgb(textureLoad(t_albedo, src, 0).rgb);
    }
    if (view == DEBUG_AO) {
        // Sky: open (the half-resolution upsample writes no sky texels).
        return vec3<f32>(select(textureLoad(t_ao, src, 0).x, 1.0, sky));
    }
    if (view == DEBUG_MOTION) {
        // Hue: direction; brightness: length (sky included: rotation only).
        let m = textureLoad(t_motion, src, 0).xy * u_camera.resolution;
        let hue = atan2(m.y, m.x) / (2.0 * PI) + 0.5;
        let rgb = clamp(abs(fract(hue + vec3<f32>(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0, vec3<f32>(0.0), vec3<f32>(1.0));
        return rgb * min(length(m) / MOTION_VIEW_MAX_PX, 1.0);
    }
    if (sky && view != DEBUG_NONE) {
        return vec3<f32>(0.05, 0.05, 0.08);
    }
    if (view == DEBUG_NORMALS) {
        return oct_decode(vec2<f32>(nm.xy) / 65535.0) * 0.5 + 0.5;
    }
    if (view == DEBUG_DEPTH) {
        let t = textureLoad(t_depth, src, 0).x;
        return vec3<f32>(1.0 - log2(1.0 + t) / log2(2049.0));
    }
    if (view == DEBUG_LEVEL) {
        let n = oct_decode(vec2<f32>(nm.xy) / 65535.0);
        return level_color(nm.a) * (0.6 + 0.4 * abs(n.y));
    }
    if (view == DEBUG_MATERIAL) {
        return hash_color(nm.b);
    }
    if (view == DEBUG_HISTORY) {
        return heat(textureLoad(t_moments, light_src(src), 0).x / HISTORY_VIEW_MAX);
    }
    if (view == DEBUG_VARIANCE) {
        // Relative standard deviation of the indirect luminance.
        let m = textureLoad(t_moments, light_src(src), 0);
        let variance = textureLoad(t_indirect_history, light_src(src), 0).a;
        return heat(sqrt(variance) / (m.y + 0.05) * 0.5);
    }
    // Light-only views show what a white surface would receive, with the
    // sun halved so it does not saturate.
    var hdr: vec3<f32>;
    switch view {
        case DEBUG_DIRECT_ONLY: { hdr = textureLoad(t_direct, src, 0).rgb * 0.5; }
        case DEBUG_DIRECT_RAW: { hdr = textureLoad(t_direct_raw, light_src(src), 0).rgb * 0.5; }
        case DEBUG_INDIRECT_ONLY: { hdr = textureLoad(t_indirect, src, 0).rgb; }
        case DEBUG_INDIRECT_RAW, DEBUG_PAGES: { hdr = textureLoad(t_indirect_raw, light_src(src), 0).rgb; }
        default: {
            let sp = spray_index[src.x + src.y * u_frame.internal_size.x];
            if ((sp & SPRAY_INDEX_MASK) != 0u) {
                // A particle in front of the scene: its sunlit colour by
                // the sun's share, its sky-lit colour by the sky's.
                let i = 2u * ((sp & SPRAY_INDEX_MASK) - 1u);
                let sh = spray_word_shares(sp);
                let c = spray_color[i].rgb * sh.x + spray_color[i + 1u].rgb * sh.y;
                return linear_to_srgb(tonemap_graded(c * frame_exposure(), exposure_grade(u_exposure)));
            }
            var out: vec3<f32>;
            if ((u_frame.flags & FRAME_FLAG_TAAU) != 0u) {
                // The upscaling TAA's output-size history.
                out = linear_to_srgb(taa_sharpened(out_px, u_frame.output_size));
            } else if ((u_frame.flags & FRAME_FLAG_TAA) != 0u) {
                // Already exposed and tone mapped (taa.wgsl).
                out = linear_to_srgb(taa_sharpened(src, u_frame.internal_size));
            } else {
                hdr = scene_hdr(src, frame_exposure());
                if (u_frame.look.bloom_intensity > 0.0) {
                    hdr += bloom_glow(src) / max(frame_exposure(), 1e-9);
                }
                out = linear_to_srgb(tonemap_graded(hdr * frame_exposure(), exposure_grade(u_exposure)));
            }
            return out;
        }
    }
    return linear_to_srgb(tonemap_graded(hdr * frame_exposure(), exposure_grade(u_exposure)));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    out_px = vec2<u32>(in.pos.xy);
    let scale = vec2<f32>(u_frame.internal_size) / vec2<f32>(u_frame.output_size);
    let src = min(vec2<u32>(in.pos.xy * scale), u_frame.internal_size - vec2<u32>(1u));
    var c = shade(src);
    if ((u_frame.flags & FRAME_FLAG_CROSSHAIR) != 0u) {
        let d = abs(vec2<i32>(out_px) - vec2<i32>(u_frame.output_size / 2u));
        if ((d.x <= 8 && d.y == 0) || (d.y <= 8 && d.x == 0)) {
            c = vec3<f32>(1.0) - c;
        }
    }
    if ((u_frame.flags & FRAME_FLAG_ENCODE_SRGB) == 0u) {
        // The target is an *Srgb format; hand it linear values.
        c = srgb_to_linear(c);
    } else {
        // +-0.5 LSB of 8-bit dither: the smooth sky gradient around the
        // sun otherwise bands into visible arcs.
        let h = f32(pcg_hash(out_px.x ^ pcg_hash(out_px.y)) & 0xFFFFu) / 65535.0;
        c += (h - 0.5) / 255.0;
    }
    return vec4<f32>(c, 1.0);
}
