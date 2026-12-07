// fsr_rcas.wgsl: AMD FidelityFX RCAS (robust contrast-adaptive
// sharpening), `FsrRcasF` of the FidelityFX SDK's `ffx_fsr1.h` (FSR 3
// upscaler kit, SDK 2.3.0, MIT; licence text in fsr1.wgsl, which applies
// here too), with FSR_RCAS_DENOISE as FSR 3.1 builds it. Included by
// fsr1.wgsl and fsr3_rcas.wgsl, which define
// `rcas_load(p: vec2<i32>, size: vec2<i32>) -> vec3<f32>` (the input,
// clamped to the image). Exact reciprocals replace AMD's approximations.

// FSR_RCAS_LIMIT: the strongest negative lobe before results turn
// unnatural.
const FSR_RCAS_LIMIT: f32 = 0.25 - 1.0 / 16.0;

// The sharpened colour at pixel `sp` of a `size` image; `sharp` is
// FsrRcasCon's con.x (exp2(-stops), 1 the sharpest).
fn fsr_rcas(sp: vec2<i32>, size: vec2<i32>, sharp: f32) -> vec3<f32> {
    //    b
    //  d e f
    //    h
    let b = rcas_load(sp + vec2<i32>(0, -1), size);
    let d = rcas_load(sp + vec2<i32>(-1, 0), size);
    let e = rcas_load(sp, size);
    let f = rcas_load(sp + vec2<i32>(1, 0), size);
    let h = rcas_load(sp + vec2<i32>(0, 1), size);
    // Luma times 2.
    let bL = b.b * 0.5 + (b.r * 0.5 + b.g);
    let dL = d.b * 0.5 + (d.r * 0.5 + d.g);
    let eL = e.b * 0.5 + (e.r * 0.5 + e.g);
    let fL = f.b * 0.5 + (f.r * 0.5 + f.g);
    let hL = h.b * 0.5 + (h.r * 0.5 + h.g);
    // Noise detection.
    var nz = 0.25 * bL + 0.25 * dL + 0.25 * fL + 0.25 * hL - eL;
    let range = max(max(max(bL, dL), max(eL, fL)), hL) - min(min(min(bL, dL), min(eL, fL)), hL);
    nz = clamp(abs(nz) / max(range, 1e-20), 0.0, 1.0);
    nz = -0.5 * nz + 1.0;
    // Min and max of the ring.
    let mn4 = min(min(min(b, d), f), h);
    let mx4 = max(max(max(b, d), f), h);
    let peak = vec2<f32>(1.0, -4.0);
    // Limiters.
    let lower = clamp(eL / max(min(min(min(bL, dL), fL), hL), 1e-20), 0.0, 1.0);
    let hit_min = mn4 / max(4.0 * mx4, vec3<f32>(1e-20)) * lower;
    let den = 4.0 * mn4 + peak.y;
    let hit_max = (peak.x - mx4) / select(den, vec3<f32>(-1e-20), den == vec3<f32>(0.0));
    let lobe3 = max(-hit_min, hit_max);
    var lobe = max(-FSR_RCAS_LIMIT, min(max(max(lobe3.r, lobe3.g), lobe3.b), 0.0)) * sharp;
    lobe *= nz;
    let rcp = 1.0 / (4.0 * lobe + 1.0);
    return max((lobe * b + lobe * d + lobe * h + lobe * f + e) * rcp, vec3<f32>(0.0));
}
