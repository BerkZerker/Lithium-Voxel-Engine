// tonemap.wgsl: exposure state and the display transform (ARCHITECTURE
// §7 step 4). No bindings: composite.wgsl and exposure.wgsl bind the
// structs below at their own slots.

// Rust twin: lithium_render::passes::exposure::ExposureUniform (64 bytes).
struct ExposureUniform {
    // Reserved padding.
    _pad0: u32,
    // EXPOSURE_FLAG_* bits.
    flags: u32,
    // 2^compensation EV, applied after auto or manual exposure.
    compensation: f32,
    // Adaptation rate (1/s): the exposure covers 1 - e^-1 of the way to
    // its target in 1 / speed seconds.
    speed: f32,
    // Seconds since the previous frame.
    dt: f32,
    // Bounds of the auto exposure multiplier.
    min_exposure: f32,
    max_exposure: f32,
    // Exposure of a scene metering `reference_log2`.
    key: f32,
    // Fractions of the weighted histogram left out at the dark and
    // bright ends before averaging.
    low_fraction: f32,
    high_fraction: f32,
    // How much of a metering difference the exposure follows (1: all,
    // so every scene ends up equally bright; 0: none).
    strength: f32,
    // log2 of the reference scene luminance.
    reference_log2: f32,
    // The darkest metered mean (log2) the exposure adapts to (sky.toml
    // [exposure] floor_ev): night and caves below it are shown darker
    // instead of being brightened further.
    floor_log2: f32,
    // The tone curve's grade (look.toml [tone]): contrast (a power in
    // AgX's encoded domain), saturation, warmth (red up and blue down
    // before the curve).
    grade_contrast: f32,
    grade_saturation: f32,
    grade_warmth: f32,
}

// ExposureUniform's grade as one vector (contrast, saturation, warmth).
fn exposure_grade(u: ExposureUniform) -> vec3<f32> {
    return vec3<f32>(u.grade_contrast, u.grade_saturation, u.grade_warmth);
}

// Rust twin: lithium_render::passes::exposure::EXPOSURE_STATE_BYTES (16
// bytes, GPU only). Persists across frames.
struct ExposureState {
    // Current auto exposure multiplier (0 before the first frame).
    exposure: f32,
    // Metered mean log2 luminance of the last frame.
    mean_log2: f32,
    // Exposure the adaptation is heading for.
    target_exposure: f32,
    _pad: f32,
}

// passes::exposure::EXPOSURE_FLAG_*
const EXPOSURE_FLAG_AUTO: u32 = 1u;
const EXPOSURE_FLAG_SNAP: u32 = 2u;

// Histogram of log2 luminance (passes::exposure::HISTOGRAM_BINS and the
// range below): bin 0 also takes everything darker, the last bin
// everything brighter.
const HISTOGRAM_BINS: u32 = 128u;
const HISTOGRAM_MIN_LOG2: f32 = -14.0;
const HISTOGRAM_MAX_LOG2: f32 = 8.0;

// AgX (Troy Sobotka's display transform as in Blender 4), in the minimal
// form of Benjamin Wrensch (iolite, 2023): an inset matrix, a log2
// encoding between -12.47 and +4.03 EV around middle grey, a sixth-order
// polynomial fit of the default contrast sigmoid, the outset matrix and a
// 2.2 power back to linear. Matrices are column-major, as in the source.
const AGX_INSET: mat3x3<f32> = mat3x3<f32>(
    vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
    vec3<f32>(0.0784335999999992, 0.878468636469772, 0.0784336),
    vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
);
const AGX_OUTSET: mat3x3<f32> = mat3x3<f32>(
    vec3<f32>(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
    vec3<f32>(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
    vec3<f32>(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
);
const AGX_MIN_EV: f32 = -12.47393;
const AGX_MAX_EV: f32 = 4.026069;

fn agx_contrast(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}

// AgX with the look's grade (look.toml [tone]): `grade` (power,
// saturation) in the encoded domain before the outset. A grade of (1, 1)
// is plain AgX.
fn agx_graded(c: vec3<f32>, grade: vec2<f32>) -> vec3<f32> {
    let v = AGX_INSET * max(c, vec3<f32>(1e-10));
    let e = (clamp(log2(v), vec3<f32>(AGX_MIN_EV), vec3<f32>(AGX_MAX_EV)) - AGX_MIN_EV) / (AGX_MAX_EV - AGX_MIN_EV);
    var k = agx_contrast(e);
    let p = pow(max(k, vec3<f32>(0.0)), vec3<f32>(grade.x));
    let luma = luminance(p);
    k = luma + grade.y * (p - luma);
    let d = AGX_OUTSET * k;
    return pow(max(d, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// Exposed scene-linear colour to display-linear [0, 1] using graded AgX;
// `grade` is ExposureUniform's (contrast, saturation, warmth): the white
// balance before the curve, then the grade inside it.
fn tonemap_graded(x: vec3<f32>, grade: vec3<f32>) -> vec3<f32> {
    let w = x * vec3<f32>(1.0 + grade.z, 1.0, 1.0 - grade.z);
    return clamp(agx_graded(w, grade.xy), vec3<f32>(0.0), vec3<f32>(1.0));
}
