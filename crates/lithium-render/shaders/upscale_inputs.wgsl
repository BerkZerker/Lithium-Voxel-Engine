// upscale_inputs.wgsl: the inputs every temporal upscaler reads
// (docs/systems/upscaling.md "Inputs"; upscaling-math "Conventions"), one
// thread per internal pixel, after the exposure and bloom passes, only
// while an upscaler other than the engine's TAA runs:
//
// - colour: this frame's display-referred colour (scene_hdr through the
//   exposure, bloom and the graded tone map, before the sRGB encode; the
//   same value taa.wgsl `current` computes, in RGB), jittered;
// - depth: reverse-Z device depth of an infinite projection, near / z
//   (z the view-space depth along the camera's forward axis), 0 for sky;
// - motion: uv offset from this pixel to where its surface was last
//   frame, without jitter (FSR's and DLSS's "current to previous");
// - masks: r the reactive mask (how much of this frame's colour to take
//   over the history: animated foliage, water, flickering emitters,
//   fire), g the transparency-and-composition mask (translucent
//   surfaces, whose colour mixes what lies behind them), b 1 on foliage
//   and grass blades (bench statistics), a 0.
//
// Bind group 2: Rust twin lithium_render::upscale::inputs (shade.wgsl's
// bindings 0..=4 and 20..=23, the bloom 24, the exposure 11 and 12, the
// motion 13, the outputs 30..=33 and the uniform 34); group 3 the sky.

#include "shade.wgsl"
#include "tonemap.wgsl"

// Rust twin: lithium_render::upscale::inputs::UpscaleUniform.
struct UpscaleUniform {
    // The camera's forward axis (unit, world space).
    forward: vec3<f32>,
    // The camera's near plane, metres.
    near: f32,
    // Reactive mask values per kind of surface (UpscaleMasks).
    foliage: f32,
    liquid: f32,
    translucent: f32,
    flicker: f32,
    fire: f32,
    emissive: f32,
    sky: f32,
    // UPSCALE_FLAG_* bits.
    flags: u32,
}

// UpscaleUniform.flags bit: the foliage sways this frame
// (lithium_render::upscale::inputs::UPSCALE_FLAG_SWAY).
const UPSCALE_FLAG_SWAY: u32 = 1u;

@group(2) @binding(11) var<uniform> u_exposure: ExposureUniform;
@group(2) @binding(12) var<storage, read> exposure_state: ExposureState;
@group(2) @binding(13) var t_motion: texture_2d<f32>;
@group(2) @binding(24) var t_bloom: texture_2d<f32>;
@group(2) @binding(30) var out_color: texture_storage_2d<rgba16float, write>;
@group(2) @binding(31) var out_depth: texture_storage_2d<r32float, write>;
@group(2) @binding(32) var out_motion: texture_storage_2d<rg32float, write>;
@group(2) @binding(33) var out_masks: texture_storage_2d<rgba16float, write>;
@group(2) @binding(34) var<uniform> u_up: UpscaleUniform;
// DLSS Ray Reconstruction's guides (entry `upscale_guides`, only while it
// runs): world normal and roughness, specular albedo, diffuse albedo.
@group(2) @binding(35) var out_normal_roughness: texture_storage_2d<rgba16float, write>;
@group(2) @binding(36) var out_specular_albedo: texture_storage_2d<rgba16float, write>;
@group(2) @binding(37) var out_diffuse_albedo: texture_storage_2d<rgba16float, write>;

// The specular albedo is ggx.wgsl's `env_brdf` (Karis's split-sum fit).
@compute @workgroup_size(8, 8)
fn upscale_guides(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let p = gid.xy;
    let nm = textureLoad(t_normal_material, p, 0);
    if (nm.a == SKY_LEVEL) {
        textureStore(out_normal_roughness, p, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        textureStore(out_specular_albedo, p, vec4<f32>(0.0));
        textureStore(out_diffuse_albedo, p, vec4<f32>(1.0));
        return;
    }
    let m = materials[nm.b];
    let n = gbuffer_normal_decode(nm.xy);
    let albedo = textureLoad(t_albedo, p, 0).rgb;
    // Dielectrics without a reflectance of their own: F0 0.04.
    let f0 = mix(vec3<f32>(select(0.04, m.reflectance, m.reflectance > 0.0)), albedo, m.metallic);
    let nov = clamp(dot(n, -camera_ray_dir(p)), 0.0, 1.0);
    textureStore(out_normal_roughness, p, vec4<f32>(n, m.roughness));
    textureStore(out_specular_albedo, p, vec4<f32>(env_brdf(f0, m.roughness, nov), 1.0));
    textureStore(out_diffuse_albedo, p, vec4<f32>(albedo * (1.0 - m.metallic), 1.0));
}

// As taa.wgsl `frame_exposure` (keep in step).
fn up_exposure() -> f32 {
    var e = u_frame.exposure;
    if ((u_exposure.flags & EXPOSURE_FLAG_AUTO) != 0u && exposure_state.exposure > 0.0) {
        e = exposure_state.exposure;
    }
    return e * u_exposure.compensation;
}

// As taa.wgsl `current`, in RGB (keep in step).
fn up_color(q: vec2<u32>, exposure: f32) -> vec3<f32> {
    var c = scene_seen(q, exposure) * exposure;
    if (u_frame.look.bloom_intensity > 0.0) {
        let uv = (vec2<f32>(q) + 0.5) * u_camera.inv_resolution;
        c += textureSampleLevel(t_bloom, sky_sampler, uv, 0.0).rgb * u_frame.look.bloom_intensity;
    }
    return max(tonemap_graded(c, exposure_grade(u_exposure)), vec3<f32>(0.0));
}

@compute @workgroup_size(8, 8)
fn upscale_inputs(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let p = gid.xy;
    textureStore(out_color, p, vec4<f32>(up_color(p, up_exposure()), 1.0));

    let nm = textureLoad(t_normal_material, p, 0);
    let sky = nm.a == SKY_LEVEL;
    var device = 0.0;
    if (!sky) {
        let t = textureLoad(t_depth, p, 0).x;
        let z = t * dot(camera_ray_dir(p), u_up.forward);
        device = u_up.near / max(z, u_up.near);
    }
    textureStore(out_depth, p, vec4<f32>(device, 0.0, 0.0, 0.0));

    // The motion texture holds the jittered centres' difference, current
    // minus previous (taa.wgsl removes the jitter the same way).
    let m = textureLoad(t_motion, p, 0).xy - u_camera.jitter + u_camera.prev_jitter;
    textureStore(out_motion, p, vec4<f32>(-m, 0.0, 0.0));

    var reactive = 0.0;
    var composition = 0.0;
    var foliage = 0.0;
    if (sky) {
        reactive = u_up.sky;
    } else {
        let f = materials[nm.b].flags;
        if ((f & (FLAG_FOLIAGE | FLAG_BLADE)) != 0u) {
            foliage = 1.0;
            if ((u_up.flags & UPSCALE_FLAG_SWAY) != 0u) {
                reactive = max(reactive, u_up.foliage);
            }
        }
        if ((f & FLAG_LIQUID) != 0u) {
            reactive = max(reactive, u_up.liquid);
        }
        if ((f & (FLAG_FLICKER | FLAG_FLAME)) != 0u) {
            reactive = max(reactive, u_up.flicker);
        }
        if ((f & FLAG_FIRE) != 0u) {
            reactive = max(reactive, u_up.fire);
        }
        if ((f & FLAG_EMISSIVE) != 0u) {
            reactive = max(reactive, u_up.emissive);
        }
        if ((f & FLAG_TRANSLUCENT) != 0u) {
            composition = u_up.translucent;
        }
    }
    textureStore(out_masks, p, vec4<f32>(reactive, composition, foliage, 0.0));
}
