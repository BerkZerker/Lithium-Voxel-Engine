// ggx.wgsl: the GGX microfacet specular lobe (Walter et al. 2007, Heitz
// 2018; lighting-math "GGX specular"). Functions only (is_glossy reads u_frame's look);
// included by lighting.wgsl (the reflection rays), specular.wgsl (the
// resolve), shade.wgsl (the composite's split of diffuse and specular),
// primary.wgsl and upsample.wgsl.
// Smallest GGX alpha (perceptual roughness squared): keeps the sun's
// highlight finite on near-mirror surfaces.
const GGX_MIN_ALPHA: f32 = 0.02;

// Whether material `m` takes the specular path: opaque, with a perceptual
// roughness below look.toml [specular] max_roughness (0.5 by default).
// Rougher ones stay Lambertian, so frames change only where a glossy material is seen.
fn is_glossy(m: GpuMaterial) -> bool {
    return m.roughness < u_frame.look.specular_max_roughness && (m.flags & FLAG_TRANSLUCENT) == 0u;
}

fn ggx_alpha(roughness: f32) -> f32 {
    return max(roughness * roughness, GGX_MIN_ALPHA);
}

// GGX normal distribution at cos(n, h) = `nh`.
fn ggx_d(nh: f32, a: f32) -> f32 {
    let a2 = a * a;
    let d = nh * nh * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

// Smith masking G1 for a direction at cosine `nx` to the normal.
fn smith_g1(nx: f32, a: f32) -> f32 {
    let c = max(nx, 1e-4);
    return 2.0 * c / (c + sqrt(a * a + (1.0 - a * a) * c * c));
}

// A visible-normal sample (Heitz 2018) for view direction `ve` in the
// tangent frame (z = normal), alpha `a`, uniforms `u`.
fn sample_vndf(ve: vec3<f32>, a: f32, u: vec2<f32>) -> vec3<f32> {
    let vh = normalize(vec3<f32>(a * ve.x, a * ve.y, ve.z));
    let lensq = vh.x * vh.x + vh.y * vh.y;
    var t1 = vec3<f32>(1.0, 0.0, 0.0);
    if (lensq > 0.0) {
        t1 = vec3<f32>(-vh.y, vh.x, 0.0) * inverseSqrt(lensq);
    }
    let t2 = cross(vh, t1);
    let r = sqrt(u.x);
    let phi = 2.0 * PI * u.y;
    let p1 = r * cos(phi);
    let s = 0.5 * (1.0 + vh.z);
    let p2 = (1.0 - s) * sqrt(max(1.0 - p1 * p1, 0.0)) + s * r * sin(phi);
    let nh = p1 * t1 + p2 * t2 + sqrt(max(1.0 - p1 * p1 - p2 * p2, 0.0)) * vh;
    return normalize(vec3<f32>(a * nh.x, a * nh.y, max(nh.z, 0.0)));
}

// The pre-integrated specular reflectance (BRDF times cosine over the
// hemisphere) for normal reflectance `f0` (Karis's analytic fit of the
// split-sum table).
fn env_brdf(f0: vec3<f32>, roughness: f32, nv: f32) -> vec3<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}
