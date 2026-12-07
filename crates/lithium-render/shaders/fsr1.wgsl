// fsr1.wgsl: AMD FidelityFX Super Resolution 1 (EASU + RCAS), ported to
// WGSL from the FidelityFX SDK's `ffx_fsr1.h` (FSR 3 upscaler kit, SDK
// 2.3.0, file listed under the SDK's MIT terms), 32-bit float paths only.
// Rust twin: lithium_render::upscale::fsr1 (`Fsr1Uniform`, the layout).
// docs/systems/upscaling.md §3; upscaling-math §6.
//
// Changes from the HLSL: AMD's approximate reciprocals and square roots
// (bit tricks) are exact WGSL operations; RCAS clamps its taps to the
// image (HLSL relies on out-of-bounds loads returning 0); the colour is
// filtered in a gamma-2 perceptual space (sqrt on input, square on
// output), as AMD recommends for linear input.
//
// ---- AMD's licence (applies to the ported code below) ----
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

#include "fsr_rcas.wgsl"

// Rust twin: lithium_render::upscale::fsr1::Fsr1Uniform. con0..con3 are
// ffxFsrPopulateEasuConstants' values as floats (the HLSL stores their
// bits in uints).
struct Fsr1Uniform {
    con0: vec4<f32>,
    con1: vec4<f32>,
    con2: vec4<f32>,
    con3: vec4<f32>,
    // x: RCAS sharpness (linear, FsrRcasCon's con.x); yzw unused.
    rcas: vec4<f32>,
    // xy: output size; zw: input size.
    sizes: vec4<u32>,
}

@group(0) @binding(0) var fsr_input: texture_2d<f32>;
@group(0) @binding(1) var fsr_sampler: sampler;
@group(0) @binding(2) var fsr_output: texture_storage_2d<rgba16float, write>;
@group(0) @binding(3) var<uniform> u_fsr: Fsr1Uniform;

// The input in the gamma-2 space EASU filters in.
fn easu_gather(p: vec2<f32>, c: u32) -> vec4<f32> {
    var g: vec4<f32>;
    switch c {
        case 0u: { g = textureGather(0, fsr_input, fsr_sampler, p); }
        case 1u: { g = textureGather(1, fsr_input, fsr_sampler, p); }
        default: { g = textureGather(2, fsr_input, fsr_sampler, p); }
    }
    return sqrt(max(g, vec4<f32>(0.0)));
}

// fsrEasuTapFloat.
fn easu_tap(
    acc: ptr<function, vec4<f32>>,
    off: vec2<f32>,
    dir: vec2<f32>,
    len: vec2<f32>,
    lob: f32,
    clp: f32,
    c: vec3<f32>,
) {
    var v = vec2<f32>(off.x * dir.x + off.y * dir.y, off.x * (-dir.y) + off.y * dir.x);
    v *= len;
    let d2 = min(v.x * v.x + v.y * v.y, clp);
    var wb = 2.0 / 5.0 * d2 - 1.0;
    var wa = lob * d2 - 1.0;
    wb *= wb;
    wa *= wa;
    wb = 25.0 / 16.0 * wb - (25.0 / 16.0 - 1.0);
    let w = wb * wa;
    *acc += vec4<f32>(c * w, w);
}

// fsrEasuSetFloat: one bilinear corner's direction and length.
fn easu_set(
    dir: ptr<function, vec2<f32>>,
    len: ptr<function, f32>,
    w: f32,
    la: f32,
    lb: f32,
    lc: f32,
    ld: f32,
    le: f32,
) {
    let dc = ld - lc;
    let cb = lc - lb;
    var lx = max(abs(dc), abs(cb));
    lx = select(1.0 / lx, 0.0, lx == 0.0);
    let dx = ld - lb;
    (*dir).x += dx * w;
    lx = clamp(abs(dx) * lx, 0.0, 1.0);
    lx *= lx;
    *len += lx * w;
    let ec = le - lc;
    let ca = lc - la;
    var ly = max(abs(ec), abs(ca));
    ly = select(1.0 / ly, 0.0, ly == 0.0);
    let dy = le - la;
    (*dir).y += dy * w;
    ly = clamp(abs(dy) * ly, 0.0, 1.0);
    ly *= ly;
    *len += ly * w;
}

// ffxFsrEasuFloat, one thread per output pixel.
@compute @workgroup_size(8, 8)
fn easu(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= u_fsr.sizes.x || gid.y >= u_fsr.sizes.y) {
        return;
    }
    var pp = vec2<f32>(gid.xy) * u_fsr.con0.xy + u_fsr.con0.zw;
    let fp = floor(pp);
    pp -= fp;
    let p0 = fp * u_fsr.con1.xy + u_fsr.con1.zw;
    let p1 = p0 + u_fsr.con2.xy;
    let p2 = p0 + u_fsr.con2.zw;
    let p3 = p0 + u_fsr.con3.xy;
    let bczzR = easu_gather(p0, 0u);
    let bczzG = easu_gather(p0, 1u);
    let bczzB = easu_gather(p0, 2u);
    let ijfeR = easu_gather(p1, 0u);
    let ijfeG = easu_gather(p1, 1u);
    let ijfeB = easu_gather(p1, 2u);
    let klhgR = easu_gather(p2, 0u);
    let klhgG = easu_gather(p2, 1u);
    let klhgB = easu_gather(p2, 2u);
    let zzonR = easu_gather(p3, 0u);
    let zzonG = easu_gather(p3, 1u);
    let zzonB = easu_gather(p3, 2u);
    // Luma times 2.
    let bczzL = bczzB * 0.5 + (bczzR * 0.5 + bczzG);
    let ijfeL = ijfeB * 0.5 + (ijfeR * 0.5 + ijfeG);
    let klhgL = klhgB * 0.5 + (klhgR * 0.5 + klhgG);
    let zzonL = zzonB * 0.5 + (zzonR * 0.5 + zzonG);
    let bL = bczzL.x;
    let cL = bczzL.y;
    let iL = ijfeL.x;
    let jL = ijfeL.y;
    let fL = ijfeL.z;
    let eL = ijfeL.w;
    let kL = klhgL.x;
    let lL = klhgL.y;
    let hL = klhgL.z;
    let gL = klhgL.w;
    let oL = zzonL.z;
    let nL = zzonL.w;
    var dir = vec2<f32>(0.0);
    var len = 0.0;
    easu_set(&dir, &len, (1.0 - pp.x) * (1.0 - pp.y), bL, eL, fL, gL, jL);
    easu_set(&dir, &len, pp.x * (1.0 - pp.y), cL, fL, gL, hL, kL);
    easu_set(&dir, &len, (1.0 - pp.x) * pp.y, fL, iL, jL, kL, nL);
    easu_set(&dir, &len, pp.x * pp.y, gL, jL, kL, lL, oL);
    let dir2 = dir * dir;
    var dirR = dir2.x + dir2.y;
    let zro = dirR < 1.0 / 32768.0;
    dirR = select(inverseSqrt(max(dirR, 1e-30)), 1.0, zro);
    dir.x = select(dir.x, 1.0, zro);
    dir *= dirR;
    len = len * 0.5;
    len *= len;
    let stretch = (dir.x * dir.x + dir.y * dir.y) / max(abs(dir.x), abs(dir.y));
    let len2 = vec2<f32>(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    let lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    let clp = 1.0 / lob;
    let f = vec3<f32>(ijfeR.z, ijfeG.z, ijfeB.z);
    let g = vec3<f32>(klhgR.w, klhgG.w, klhgB.w);
    let j = vec3<f32>(ijfeR.y, ijfeG.y, ijfeB.y);
    let k = vec3<f32>(klhgR.x, klhgG.x, klhgB.x);
    let min4 = min(min(min(f, g), j), k);
    let max4 = max(max(max(f, g), j), k);
    var acc = vec4<f32>(0.0);
    easu_tap(&acc, vec2<f32>(0.0, -1.0) - pp, dir, len2, lob, clp, vec3<f32>(bczzR.x, bczzG.x, bczzB.x));
    easu_tap(&acc, vec2<f32>(1.0, -1.0) - pp, dir, len2, lob, clp, vec3<f32>(bczzR.y, bczzG.y, bczzB.y));
    easu_tap(&acc, vec2<f32>(-1.0, 1.0) - pp, dir, len2, lob, clp, vec3<f32>(ijfeR.x, ijfeG.x, ijfeB.x));
    easu_tap(&acc, vec2<f32>(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    easu_tap(&acc, vec2<f32>(0.0, 0.0) - pp, dir, len2, lob, clp, f);
    easu_tap(&acc, vec2<f32>(-1.0, 0.0) - pp, dir, len2, lob, clp, vec3<f32>(ijfeR.w, ijfeG.w, ijfeB.w));
    easu_tap(&acc, vec2<f32>(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    easu_tap(&acc, vec2<f32>(2.0, 1.0) - pp, dir, len2, lob, clp, vec3<f32>(klhgR.y, klhgG.y, klhgB.y));
    easu_tap(&acc, vec2<f32>(2.0, 0.0) - pp, dir, len2, lob, clp, vec3<f32>(klhgR.z, klhgG.z, klhgB.z));
    easu_tap(&acc, vec2<f32>(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    easu_tap(&acc, vec2<f32>(1.0, 2.0) - pp, dir, len2, lob, clp, vec3<f32>(zzonR.z, zzonG.z, zzonB.z));
    easu_tap(&acc, vec2<f32>(0.0, 2.0) - pp, dir, len2, lob, clp, vec3<f32>(zzonR.w, zzonG.w, zzonB.w));
    let pix = min(max4, max(min4, acc.rgb / acc.w));
    // Stays in the gamma-2 space for RCAS.
    textureStore(fsr_output, gid.xy, vec4<f32>(pix, 1.0));
}

// RCAS over EASU's gamma-2 output, back to linear.
@compute @workgroup_size(8, 8)
fn rcas(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_fsr.sizes.xy;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let c = fsr_rcas(vec2<i32>(gid.xy), vec2<i32>(size), u_fsr.rcas.x);
    textureStore(fsr_output, gid.xy, vec4<f32>(c * c, 1.0));
}

// RCAS's tap: the input clamped to the image.
fn rcas_load(p: vec2<i32>, size: vec2<i32>) -> vec3<f32> {
    return textureLoad(fsr_input, clamp(p, vec2<i32>(0), size - 1), 0).rgb;
}
