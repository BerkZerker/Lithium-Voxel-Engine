// fog_medium.wgsl: the froxel fog's medium, shared by fog.wgsl and
// fog_emissive.wgsl: the uniform (group 2, binding 0), the height fog's
// extinction, the Henyey-Greenstein phase function and the froxel ray
// directions (fire's smoke is its own volume: smoke_step.wgsl).

// Rust twin: lithium_render::passes::fog::FogUniform (64 bytes).
struct FogUniform {
    // Extinction per metre at and below the base height.
    density: f32,
    // Absolute height (m) below which the fog is densest.
    base_height: f32,
    // Height over which the density falls by e above the base (m).
    falloff: f32,
    // Henyey-Greenstein g (forward scattering > 0).
    anisotropy: f32,
    // Single-scattering albedo of the fog (linear).
    albedo: vec3<f32>,
    // Absolute height of the camera (m): render-relative heights plus it.
    camera_height: f32,
    // Weight of this frame's light in the temporal blend (1: no history).
    history: f32,
    // Depth jitter of this frame in slices, [-0.5, 0.5).
    jitter: f32,
    // Longest froxel shadow ray (m).
    shadow_distance: f32,
    // Always 0: fog_light turns it into a run-time 1.0.
    _pad0: u32,
    // fog_emissive's volume: 0 off, else the froxel slices per texel it
    // writes (1 to 4).
    emit_step: u32,
    // Farthest emitter that lights a froxel (m).
    emit_range: f32,
    // FOG_FLAG_EMITTERS | FOG_FLAG_SKY: what fog_emissive computes;
    // FOG_FLAG_SHAFTS: fog_light traces the sun's shafts.
    flags: u32,
    _pad1: u32,
}

// Rust twins: passes::fog::FOG_FLAG_EMITTERS, FOG_FLAG_SKY,
// FOG_FLAG_SHAFTS.
const FOG_FLAG_EMITTERS: u32 = 1u;
const FOG_FLAG_SKY: u32 = 2u;
const FOG_FLAG_SHAFTS: u32 = 4u;

@group(2) @binding(0) var<uniform> u_fog: FogUniform;

// Unit direction of the ray through screen uv (y down).
fn uv_ray_dir(uv: vec2<f32>) -> vec3<f32> {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let p = u_camera.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    return normalize(p.xyz / p.w);
}

// Medium extinction per metre at absolute height `y`.
fn fog_density(y: f32) -> f32 {
    return u_fog.density * exp(-max(y - u_fog.base_height, 0.0) / max(u_fog.falloff, 1e-3));
}

fn hg_phase(cos_theta: f32, g: f32) -> f32 {
    let d = 1.0 + g * g - 2.0 * g * cos_theta;
    return (1.0 - g * g) / (4.0 * PI * d * sqrt(max(d, 1e-6)));
}
