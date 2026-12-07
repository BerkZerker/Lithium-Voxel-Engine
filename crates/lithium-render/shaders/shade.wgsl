// shade.wgsl: the lit HDR colour of an internal-resolution pixel,
// albedo * (direct + indirect) + emission seen through the aerial
// perspective, or the sky. Shared by the composite (what is shown) and
// the exposure pass (what is metered), so both see the same scene.
// Declares group 2 bindings 0..=4 and 20..=23, which the composite,
// exposure, TAA and bloom layouts all hold (Rust twins: passes::composite,
// passes::exposure, passes::taa, passes::bloom; gbuffer::shade_entries),
// and 25, the scene colour (only its readers bind it), and needs the sky
// group 3.

#include "common.wgsl"
#include "world.wgsl"
#include "frame.wgsl"
#include "sky.wgsl"
#include "ggx.wgsl"
#include "caustics.wgsl"

@group(2) @binding(0) var t_albedo: texture_2d<f32>;
// Denoised direct and indirect light.
@group(2) @binding(1) var t_direct: texture_2d<f32>;
@group(2) @binding(2) var t_indirect: texture_2d<f32>;
@group(2) @binding(3) var t_normal_material: texture_2d<u32>;
@group(2) @binding(4) var t_depth: texture_2d<f32>;
// Integrated froxel fog (fog.wgsl): rgb in-scattered light, a
// transmittance, at each slice's far boundary.
@group(2) @binding(20) var t_fog: texture_3d<f32>;
// Resolved specular light before Fresnel (specular.wgsl).
@group(2) @binding(21) var t_specular: texture_2d<f32>;
// The voxel clouds in front of each pixel (cloud_view.wgsl) with fire's
// smoke over them (smoke_view.wgsl): rgb their light through the air and
// fog, a their transmittance.
@group(2) @binding(22) var t_clouds: texture_2d<f32>;
// The resolved short-range ambient occlusion (ao.wgsl).
@group(2) @binding(23) var t_ao: texture_2d<f32>;
// The scene colour the exposure pass wrote (scene_main): scene_hdr(p,
// 0.0) and the peak of the pixel's emission. Bound only in the passes
// that read it (bloom, TAA, the upscalers' inputs; Rust twin:
// gbuffer::SCENE_BINDING).
@group(2) @binding(25) var t_scene: texture_2d<f32>;

// The denoised indirect light of pixel `src` as shown: with
// LookUniform.shadow_tint below 1 its colour moves towards the key
// light's hue at the same luminance (0: all of it), so open shade keeps
// the albedo's hue or warms it, as bounce from sunlit ground does,
// instead of turning sky-blue; then darkened by the short-range ambient
// occlusion.
fn shown_indirect(indirect: vec3<f32>, src: vec2<u32>) -> vec3<f32> {
    var c = indirect;
    let tint = u_frame.look.shadow_tint;
    if (tint != 1.0) {
        let s = u_frame.sun_color;
        let hue = s / max(luminance(s), 1e-6);
        c = max(mix(luminance(c) * hue, c, tint), vec3<f32>(0.0));
    }
    let k = u_frame.look.ao_strength;
    if (k > 0.0) {
        c *= 1.0 - k + k * textureLoad(t_ao, src, 0).x;
    }
    return c;
}

// The light on a surface (direct plus indirect, per unit albedo)
// quantized to LookUniform.light_levels brightness steps (0: unchanged):
// its exposed luminance mapped to [0, 1) by x / (1 + x), moved to the
// middle of its band of n, mapped back; the colour is kept. Gives a
// discrete, stepped lighting look.
fn stepped_light(c: vec3<f32>, exposure: f32) -> vec3<f32> {
    let n = u_frame.look.light_levels;
    let y = luminance(c) * exposure;
    if (n == 0u || y <= 0.0) {
        return c;
    }
    let v = y / (1.0 + y);
    let q = (floor(v * f32(n)) + 0.5) / f32(n);
    return c * (q / (1.0 - q) / y);
}

// `color` (the scene behind, fogged) seen through the voxel clouds and
// fire's smoke in front of pixel `src` (SKY_FLAG_CLOUDS, SKY_FLAG_SMOKE:
// smoke_view.wgsl composites the smoke over the clouds).
fn behind_clouds(color: vec3<f32>, src: vec2<u32>) -> vec3<f32> {
    if ((u_sky.flags & (SKY_FLAG_CLOUDS | SKY_FLAG_SMOKE)) == 0u) {
        return color;
    }
    let c = textureLoad(t_clouds, src, 0);
    return color * c.a + c.rgb;
}

// `color` seen through the froxel fog over ray distance `t` at screen
// uv `uv` (FRAME_FLAG_FOG; the fog ends at FOG_FAR).
fn apply_fog(color: vec3<f32>, uv: vec2<f32>, t: f32) -> vec3<f32> {
    if ((u_frame.flags & FRAME_FLAG_FOG) == 0u) {
        return color;
    }
    // Integrated texel k holds slice k's far boundary, slice k + 1.
    let k = fog_distance_slice(min(t, FOG_FAR)) - 1.0;
    let n = f32(FOG_SIZE_Z);
    let w = clamp((k + 0.5) / n, 0.5 / n, 1.0 - 0.5 / n);
    let f = textureSampleLevel(t_fog, sky_sampler, vec3<f32>(uv, w), 0.0);
    return color * f.a + f.rgb;
}

// Exposed brightest channel where an emitter's colour starts to roll off,
// the white it approaches (below AgX's top, +4 EV over middle grey,
// tonemap.wgsl, where every channel clips to white), and the power its
// chromaticity is raised to on the way (AgX desaturates bright colours:
// an orange flame would show tan).
const EMITTER_KNEE: f32 = 0.6;
const EMITTER_WHITE: f32 = 1.6;
const EMITTER_SATURATION: f32 = 2.0;

// Emitted radiance `e` as the camera shows it at `exposure` (0: as it
// is, for metering): a bright emitter's brightest channel rolls off
// towards EMITTER_WHITE once exposed and its colour saturates as it does,
// so a torch's head reads as an orange flame round a yellow core at any
// exposure instead of clipping to a white square. Only what the camera
// sees: the light emitters cast (ReSTIR DI, bounces, the light pages) is
// untouched.
fn emission_seen(e: vec3<f32>, exposure: f32) -> vec3<f32> {
    let peak = max(e.r, max(e.g, e.b));
    let m = peak * exposure;
    if (m <= EMITTER_KNEE) {
        return e;
    }
    let span = EMITTER_WHITE - EMITTER_KNEE;
    let r = EMITTER_KNEE + span * (1.0 - exp((EMITTER_KNEE - m) / span));
    let hue = e / peak;
    let deep = pow(hue, vec3<f32>(EMITTER_SATURATION));
    return mix(hue, deep, (r - EMITTER_KNEE) / span) * (r / exposure);
}

// Scene-linear radiance of pixel `src` before exposure; `exposure` is the
// multiplier the caller will apply (emitters roll off under it,
// emission_seen; 0 shows them as they are).
fn scene_hdr(src: vec2<u32>, exposure: f32) -> vec3<f32> {
    let nm = textureLoad(t_normal_material, src, 0);
    let uv = (vec2<f32>(src) + 0.5) * u_camera.inv_resolution;
    if (nm.a == SKY_LEVEL) {
        if ((u_sky.flags & SKY_FLAG_UNKNOWN) != 0u) {
            // The camera is where no level has loaded the world: a miss
            // says nothing, so draw no sky through it.
            return vec3<f32>(0.0);
        }
        let sky = sky_radiance(camera_ray_dir(src));
        return behind_clouds(apply_fog(sky, uv, FOG_FAR), src);
    }
    let albedo_a = textureLoad(t_albedo, src, 0);
    let albedo = albedo_a.rgb;
    var direct = textureLoad(t_direct, src, 0).rgb;
    let indirect = shown_indirect(textureLoad(t_indirect, src, 0).rgb, src);
    let m = materials[nm.b];
    var emission = emission_seen(m.emission, exposure);
    if ((m.flags & FLAG_FLICKER) != 0u && u_frame.look.flicker > 0.0) {
        // A torch's head pulses with the light it casts (light_list.wgsl
        // flicker), its bloom with it: after the roll-off, which would
        // flatten the pulse of a head near white.
        let p = u_camera.position + camera_ray_dir(src) * textureLoad(t_depth, src, 0).x - gbuffer_normal_decode(nm.xy) * 0.01;
        let lv = u_world.levels[0];
        let v = vec3<i32>(floor((p - lv.base_rel_m) * lv.voxels_per_m)) + lv.origin_chunk * CHUNK_SIZE;
        // Its head's seed (world.wgsl flicker_anchor); a head drawn from a
        // coarser level, whose level 0 voxel here is not the head, takes
        // its metre's (one seed for its few pixels).
        var seed = flicker_seed(v >> vec3<u32>(3u));
        if ((materials[material_at(0u, v)].flags & FLAG_FLICKER) != 0u) {
            seed = flicker_seed(flicker_anchor(v));
        }
        emission *= flicker_wave(seed, u_frame.look.flicker_time, u_frame.look.flicker);
    }
    let light = stepped_light(direct + indirect, exposure);
    var lit = albedo * light + emission;
    if ((u_frame.flags & FRAME_FLAG_SPECULAR) != 0u && is_glossy(m)) {
        // GGX: the specular light times the mean Fresnel of the lobe; the
        // diffuse share is what neither the metal nor the specular
        // reflection takes.
        let n = gbuffer_normal_decode(nm.xy);
        let nv = max(dot(n, -camera_ray_dir(src)), 1e-4);
        let f0 = mix(vec3<f32>(0.04), albedo, m.metallic);
        let env = env_brdf(f0, m.roughness, nv);
        let env1 = env_brdf(vec3<f32>(1.0), m.roughness, nv);
        let spec = textureLoad(t_specular, src, 0).rgb * env / max(env1, vec3<f32>(1e-4));
        let kd = (1.0 - m.metallic) * (vec3<f32>(1.0) - env);
        lit = albedo * kd * light + spec + emission;
    }
    let t = textureLoad(t_depth, src, 0).x;
    if (albedo_a.a < 0.0 && (m.flags & FLAG_TRANSLUCENT) == 0u && u_frame.look.water_depth > 0.0) {
        // A surface seen from under water takes the caustics of the
        // water above it, at its depth under the camera's surface
        // (caustics.wgsl; the light is re-lit, not re-traced).
        let p = u_camera.position + camera_ray_dir(src) * t;
        let depth = u_camera.position.y + u_frame.look.water_depth - p.y;
        let n = gbuffer_normal_decode(nm.xy);
        let g = caustic_gain(p, depth, n);
        lit += albedo * direct * (g - 1.0);
    }
    if (albedo_a.a < 0.0) {
        // The camera is inside a translucent medium (albedo alpha: minus
        // its material, primary.wgsl): the view to this pixel is all
        // medium, whose transmittance the albedo carries. Add the ambient
        // light it scatters along the view (translucent.wgsl's
        // single-scattering term); no air, fog or clouds before it.
        return lit + water_veil(materials[u32(-albedo_a.a)], t, camera_ray_dir(src));
    }
    return behind_clouds(apply_fog(aerial_perspective(lit, uv, t), uv, t), src);
}

// scene_hdr(src, exposure) from the scene colour (t_scene): the same
// value in half floats, but where the exposure changes it (an emitter it
// rolls off, emission_seen; light_levels) it is computed again.
fn scene_seen(src: vec2<u32>, exposure: f32) -> vec3<f32> {
    let s = textureLoad(t_scene, src, 0);
    if (u_frame.look.light_levels != 0u || s.a * exposure > EMITTER_KNEE) {
        return scene_hdr(src, exposure);
    }
    return s.rgb;
}

// Light that medium `w` scatters toward the camera over `t` metres of
// it along `d`, the camera `z` under the surface: single scattering,
// isotropic. The sky's irradiance E (its radiance over the upper
// upper hemisphere) scatters E / (2 pi) a metre per unit of scattering,
// the sun's E_sun / (4 pi); both reach the point at distance s along the
// view from its depth z - s d.y, and the view keeps e^(-k s) of it:
//   L = sigma (E / 2pi + E_sun / 4pi) e^(-k z) (1 - e^(-a t)) / a,
//   a = k (1 - d.y).
// No body gain (that is the look from above): the colour is the
// extinction's (water-math §15b).
fn water_veil(w: GpuMaterial, t: f32, d: vec3<f32>) -> vec3<f32> {
    let sun_up = u_frame.sun_color * (u_frame.sun_intensity * step(0.0, u_frame.sun_dir.y));
    let k = material_extinction(w);
    let z = u_frame.look.water_depth;
    let j = w.scattering * (sky_ambient(vec3<f32>(0.0, 1.0, 0.0)) * (0.5 / PI) + sun_up * (0.25 / PI));
    let a = k * (1.0 - d.y);
    let safe = max(a, vec3<f32>(1e-4));
    return j * exp(-k * z) * (vec3<f32>(1.0) - exp(-safe * t)) / safe;
}
