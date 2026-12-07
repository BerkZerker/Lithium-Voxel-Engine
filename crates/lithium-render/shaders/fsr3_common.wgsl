// fsr3_common.wgsl: shared code of the FSR 3.1 upscaler port (the
// fsr3_*.wgsl passes; Rust twin lithium_render::upscale::fsr3). Ported to
// WGSL from AMD's FidelityFX SDK 2.3.0 FSR 3.1 upscaler,
// `ffx_fsr3upscaler_common.h`, `ffx_fsr3upscaler_callbacks_hlsl.h` and
// `ffx_fsr3upscaler_sample.h` (files listed under the SDK's MIT terms).
// docs/systems/upscaling.md §3; upscaling-math §7.
//
// The permutation ported: LDR colour input (HDR_COLOR_INPUT 0, the
// engine hands display-referred colour), render-resolution motion
// vectors (LOW_RESOLUTION_MOTION_VECTORS 1), unjittered motion
// (JITTERED_MOTION_VECTORS 0), inverted infinite depth (INVERTED_DEPTH
// 1), sharpening by a separate RCAS pass (APPLY_SHARPENING 1), exposure
// 1 (no auto exposure: the input is already exposed), the reference
// Lanczos for the history reprojection and the approximate one for the
// upsample (the SDK's choices without the LUT). Differences from the
// HLSL, all for WebGPU and Metal compatibility: the reconstructed previous
// depth is a storage buffer of atomic u32 (no texture atomics); the new
// locks
// are a storage buffer of f32; single-channel textures the HLSL samples
// bilinearly are r32float read with a 4-tap bilinear here (no float32
// filtering in core WebGPU); 8-bit unorm targets are rgba16float or
// r32float with the stored values rounded to 8 bits, as the SDK's
// formats would; SPD's single-pass downsamples become one dispatch per
// mip (WGSL has no cross-workgroup coherence for SPD's last-group step),
// computing only the mips the passes read.
//
// ---- AMD's licence (applies to the ported code in the fsr3_*.wgsl files) ----
// This file is part of the FidelityFX SDK.
//
// Copyright (C) 2026 Advanced Micro Devices, Inc.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files(the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and /or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions :
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

// cbFSR3Upscaler. Rust twin: lithium_render::upscale::fsr3::Fsr3Constants.
// The render-size resources are exactly the render size, so
// MaxRenderSize() is RenderSize().
struct Fsr3Constants {
    render_size: vec2<i32>,
    prev_render_size: vec2<i32>,
    upscale_size: vec2<i32>,
    prev_upscale_size: vec2<i32>,
    device_to_view: vec4<f32>,
    jitter: vec2<f32>,
    prev_jitter: vec2<f32>,
    downscale: vec2<f32>,
    tan_half_fov: f32,
    jitter_phases: f32,
    delta_time: f32,
    delta_pre_exposure: f32,
    view_to_meters: f32,
    frame_index: f32,
    velocity_factor: f32,
    reactiveness_scale: f32,
    shading_change_scale: f32,
    accumulation_per_frame: f32,
    min_disocclusion_accumulation: f32,
    rcas_sharp: f32,
    pad0: f32,
    pad1: f32,
}

@group(0) @binding(0) var<uniform> u_fsr: Fsr3Constants;

const FSR3_FP16_MIN: f32 = 6.10e-05;
const FSR3_FP16_MAX: f32 = 65504.0;
const FSR3_EPSILON: f32 = FSR3_FP16_MIN;
const FSR3_FP32_MAX: f32 = 3.402823466e+38;
const FSR3_FP32_MIN: f32 = 1.175494351e-38;
const RECONSTRUCTED_DEPTH_BILINEAR_WEIGHT_THRESHOLD: f32 = FSR3_EPSILON * 10.0;
const UPSAMPLE_LANCZOS_WEIGHT_SCALE: f32 = 1.0 / 16.0;
const AVERAGE_LANCZOS_WEIGHT_PER_FRAME: f32 = 0.74 * UPSAMPLE_LANCZOS_WEIGHT_SCALE;
const SHADING_CHANGE_MIP_START: i32 = 0;
const LOCK_THRESHOLD: f32 = 1.0;
const LOCK_MAX: f32 = 2.0;
const PI_F: f32 = 3.141592653589793;

fn render_size() -> vec2<i32> {
    return u_fsr.render_size;
}

fn upscale_size() -> vec2<i32> {
    return u_fsr.upscale_size;
}

fn jitter() -> vec2<f32> {
    return u_fsr.jitter;
}

// Exposure(): the engine's colour arrives exposed (1).
fn exposure() -> f32 {
    return 1.0;
}

fn saturate(x: f32) -> f32 {
    return clamp(x, 0.0, 1.0);
}

// The value an 8-bit unorm target would hold.
fn unorm8(x: f32) -> f32 {
    return round(saturate(x) * 255.0) / 255.0;
}

fn unorm8_4(x: vec4<f32>) -> vec4<f32> {
    return round(clamp(x, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0) / 255.0;
}

fn shading_change_render_size() -> vec2<i32> {
    return vec2<i32>(vec2<f32>(render_size()) * 0.5);
}

fn reconstructed_depth_mv_px_threshold(nearest_depth_m: f32) -> f32 {
    return mix(0.25, 0.75, saturate(nearest_depth_m / 100.0));
}

fn get_4k_velocity(mv: vec2<f32>) -> f32 {
    return length(mv * vec2<f32>(3840.0, 2160.0));
}

fn min_divided_by_max(v0: f32, v1: f32, on_zero: f32) -> f32 {
    let m = max(v0, v1);
    return select(on_zero, min(v0, v1) / m, m != 0.0);
}

fn ycocg_to_rgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

fn rgb_to_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        0.25 * c.r + 0.5 * c.g + 0.25 * c.b,
        0.5 * c.r - 0.5 * c.b,
        -0.25 * c.r + 0.5 * c.g - 0.25 * c.b,
    );
}

fn rgb_to_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn is_uv_inside(uv: vec2<f32>) -> bool {
    return uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0;
}

fn clamp_load(p: vec2<i32>, off: vec2<i32>, size: vec2<i32>) -> vec2<i32> {
    return clamp(p + off, vec2<i32>(0), size - 1);
}

// ClampUv: keep a sample half a texel inside an image of `size` texels
// stored in a resource of `resource` texels.
fn clamp_uv(uv: vec2<f32>, size: vec2<i32>, res: vec2<i32>) -> vec2<f32> {
    let loc = uv * vec2<f32>(size);
    let c = max(vec2<f32>(0.5), min(loc, vec2<f32>(size) - 0.5));
    return c / vec2<f32>(res);
}

fn is_on_screen(p: vec2<i32>, size: vec2<i32>) -> bool {
    return all(vec2<u32>(p) < vec2<u32>(size));
}

fn compute_hr_pos_from_lr_pos(lr: vec2<i32>) -> vec2<i32> {
    let src = vec2<f32>(lr) + 0.5 - jitter();
    let hr = src / vec2<f32>(render_size()) * vec2<f32>(upscale_size());
    return vec2<i32>(floor(hr));
}

fn view_space_depth(device_depth: f32) -> f32 {
    let d = u_fsr.device_to_view;
    return d.y / (device_depth - d.x);
}

fn view_space_depth_m(device_depth: f32) -> f32 {
    return view_space_depth(device_depth) * u_fsr.view_to_meters;
}

struct BilinearData {
    base: vec2<i32>,
    weights: vec4<f32>,
}

// GetBilinearSamplingData; offsets (0,0), (1,0), (0,1), (1,1).
fn bilinear_data(uv: vec2<f32>, size: vec2<i32>) -> BilinearData {
    let px = uv * vec2<f32>(size) - 0.5;
    let base = vec2<i32>(floor(px));
    let f = fract(px);
    var d: BilinearData;
    d.base = base;
    d.weights = vec4<f32>(
        (1.0 - f.x) * (1.0 - f.y),
        f.x * (1.0 - f.y),
        (1.0 - f.x) * f.y,
        f.x * f.y,
    );
    return d;
}

fn bilinear_offset(i: i32) -> vec2<i32> {
    return vec2<i32>(i & 1, i >> 1);
}

// A hardware bilinear sample with clamp addressing of a single-channel
// r32float texture (four loads).
fn sample_r(t: texture_2d<f32>, uv: vec2<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(t));
    let px = uv * vec2<f32>(size) - 0.5;
    let b = vec2<i32>(floor(px));
    let f = fract(px);
    let hi = size - 1;
    let a = textureLoad(t, clamp(b, vec2<i32>(0), hi), 0).x;
    let c = textureLoad(t, clamp(b + vec2<i32>(1, 0), vec2<i32>(0), hi), 0).x;
    let d = textureLoad(t, clamp(b + vec2<i32>(0, 1), vec2<i32>(0), hi), 0).x;
    let e = textureLoad(t, clamp(b + vec2<i32>(1, 1), vec2<i32>(0), hi), 0).x;
    return mix(mix(a, c, f.x), mix(d, e, f.x), f.y);
}

// Lanczos2 (reference) and its FSR 1 approximation.
fn lanczos2_no_clamp(x: f32) -> f32 {
    if (abs(x) < FSR3_EPSILON) {
        return 1.0;
    }
    return (sin(PI_F * x) / (PI_F * x)) * (sin(0.5 * PI_F * x) / (0.5 * PI_F * x));
}

fn lanczos2(x: f32) -> f32 {
    return lanczos2_no_clamp(min(abs(x), 2.0));
}

fn lanczos2_approx_sq(x2_in: f32) -> f32 {
    let x2 = min(x2_in, 4.0);
    let a = (2.0 / 5.0) * x2 - 1.0;
    let b = (1.0 / 4.0) * x2 - 1.0;
    return ((25.0 / 16.0) * a * a - (25.0 / 16.0 - 1.0)) * (b * b);
}
