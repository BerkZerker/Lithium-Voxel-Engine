// fog.wgsl: froxel volumetric fog and god rays (Wronski 2014, Hillaire
// 2015; lighting-math "Froxel fog").
//
// A camera-aligned volume of FOG_SIZE froxels (common.wgsl) whose slices
// are spaced exponentially in ray distance from FOG_NEAR to FOG_FAR. The
// medium is a height fog: extinction density * exp(-(y - base) / falloff)
// above `base` (absolute metres), density below it, scattering with the
// fog's albedo.
//
// Entry `fog_light` (one thread per froxel): the medium at a point of the
// froxel jittered along its ray (a new depth every frame), lit by the sun
// through one shadow ray (LOD-stepped from a level matched to the
// froxel's size, crossing translucent voxels with their tint) with the
// Henyey-Greenstein phase function, plus the sky's ambient light;
// blended with last frame's value at the same world point (reprojected
// through the previous camera) by FogUniform.history (exponential
// average). Shafts through canopies come from the per-froxel shadow rays.
// Entry `fog_integrate` (one thread per froxel column): front to back,
// the energy-conserving integral of each slice (Hillaire 2015) into
// in-scattered light and transmittance at each slice's far boundary.
// shade.wgsl applies the result over the aerial perspective.
//
// Deferred translucency (as in lighting.wgsl): in a world with
// translucent voxels `fog_light` is built without TRACE_TRANSLUCENT
// (reducing register usage) and with DEFER_TRANSLUCENT; a froxel whose
// shadow ray stops at a translucent voxel is queued and lit by
// `fog_light_deferred`, the same code with TRACE_TRANSLUCENT. The
// crossing walk equals the plain walk up to the first translucent voxel,
// so every froxel gets the same bytes.
//
// Emitters (`[fog] emitters`): fog_emissive.wgsl lights the froxels from
// the emissive light list before this pass; fog_light adds its texel to the froxel's in-scatter ahead of the temporal blend.
//
// Bind group 2: Rust twin lithium_render::passes::fog; group 3 the sky.

#include "common.wgsl"
#include "trace.wgsl"
#include "secondary.wgsl"
#include "frame.wgsl"
#include "sky.wgsl"
#include "fog_medium.wgsl"

// rgb: in-scattered radiance per metre; a: extinction per metre.
@group(2) @binding(1) var fog_prev: texture_3d<f32>;
@group(2) @binding(2) var fog_out: texture_storage_3d<rgba16float, write>;
// The deferred froxels (Rust: passes::fog, the deferral queue): x | y << 8
// | z << 16 each.
@group(2) @binding(5) var<storage, read_write> fog_queue: array<atomic<u32>>;
// [0..3) the indirect dispatch arguments of `fog_light_deferred` (which
// sees a dummy buffer here), [3] the queue length. Cleared every frame.
@group(2) @binding(6) var<storage, read_write> fog_args: array<atomic<u32>, 4>;

// Pipeline constant (Rust: passes::lighting::DEFER_CONSTANT): set in the
// `fog_light` pipelines without TRACE_TRANSLUCENT that a world with
// translucent voxels uses.
override DEFER_TRANSLUCENT: bool = false;
// fog_emissive.wgsl's output: the emitters' in-scattered light per metre
// (rgb) and the sky's visibility (a), one texel per u_fog.emit_step slices; a 1x1x1 dummy while emit_step is 0.
@group(2) @binding(12) var fog_emit: texture_3d<f32>;
// fog_integrate's input (this frame's fog_out) and output.
@group(2) @binding(3) var fog_scatter: texture_3d<f32>;
@group(2) @binding(4) var fog_integrated: texture_storage_3d<rgba16float, write>;

// Froxel shadow rays go coarse after this many voxels of their level.
const FOG_SEGMENT_VOXELS: f32 = 4.0;

@compute @workgroup_size(4, 4, 4)
fn fog_light(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = vec3<u32>(FOG_SIZE_X, FOG_SIZE_Y, FOG_SIZE_Z);
    if (any(gid >= size)) {
        return;
    }
    fog_light_at(gid);
}

// Entry `fog_light_deferred` (with TRACE_TRANSLUCENT), one thread per
// deferred froxel. A thread past the queue's end (at most 63; it cannot
// read the length, which lives in its own arguments) relights a froxel
// an earlier frame queued, with the bytes `fog_light` gave it: the two
// variants agree wherever no translucent voxel is crossed (the frames
// are byte-identical with deferral on and off).
@compute @workgroup_size(64)
fn fog_light_deferred(@builtin(global_invocation_id) gid: vec3<u32>) {
    let item = atomicLoad(&fog_queue[gid.x]);
    fog_light_at(vec3<u32>(item & 0xFFu, (item >> 8u) & 0xFFu, item >> 16u));
}

// Queue froxel `gid` for `fog_light_deferred` and grow its dispatch.
fn fog_defer(gid: vec3<u32>) {
    let i = atomicAdd(&fog_args[3], 1u);
    atomicStore(&fog_queue[i], gid.x | (gid.y << 8u) | (gid.z << 16u));
    if (i % 64u == 0u) {
        atomicMax(&fog_args[0], i / 64u + 1u);
        atomicStore(&fog_args[1], 1u);
        atomicStore(&fog_args[2], 1u);
    }
}

// The work of `fog_light` for froxel `gid`.
fn fog_light_at(gid: vec3<u32>) {
    let size = vec3<u32>(FOG_SIZE_X, FOG_SIZE_Y, FOG_SIZE_Z);
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(size.xy);
    let dir = uv_ray_dir(uv);
    let z = fog_slice_distance(f32(gid.z) + 0.5 + u_fog.jitter);
    let offset = dir * z;
    let p = u_camera.position + offset;
    let sigma_fog = fog_density(p.y + u_fog.camera_height - u_camera.position.y);
    let sigma_t = sigma_fog;
    var scatter = vec3<f32>(0.0);
    if (sigma_t > 0.0) {
        // Sun: one shadow ray from a level whose voxels match the froxel
        // (god rays; without them the air holds only the sky's haze).
        var sun = vec3<f32>(0.0);
        if (u_frame.sun_intensity > 0.0 && u_frame.sun_dir.y > -0.05 && (u_fog.flags & FOG_FLAG_SHAFTS) != 0u) {
            let level = min(u32(max(log2(z * 0.25), 0.0)), u_world.level_count - 1u);
            if (TRACE_TRANSLUCENT) {
                trace_translucent_begin(true);
            }
            var h: Hit;
            if (DEFER_TRANSLUCENT) {
                // trace_secondary, with the world hit inspected first.
                h = trace_secondary_world(p, u_frame.sun_dir, u_fog.shadow_distance, level, FOG_SEGMENT_VOXELS);
                if (h.hit && is_translucent(h.material)) {
                    fog_defer(gid);
                    return;
                }
                if (TRACE_OBJECTS) {
                    let o = trace_objects(p, u_frame.sun_dir, 0.0, select(u_fog.shadow_distance, h.t, h.hit));
                    if (o.hit) {
                        h = o;
                    }
                }
            } else {
                h = trace_secondary(p, u_frame.sun_dir, u_fog.shadow_distance, level, FOG_SEGMENT_VOXELS);
            }
            var tint = vec3<f32>(1.0);
            if (TRACE_TRANSLUCENT) {
                tint = trace_transmittance();
                trace_translucent_begin(false);
            }
            if (DEFER_TRANSLUCENT) {
                // 1.0, but computed at run time like the crossing
                // variant's transmittance (the pad is 0): a constant 1
                // lets the compiler regroup the product below, and the
                // frames would differ in the last bit.
                tint = exp(-vec3<f32>(bitcast<f32>(u_fog._pad0)));
            }
            if (!h.hit) {
                // sun_color * sun_intensity is the sun's irradiance / pi.
                sun = u_frame.sun_color * (u_frame.sun_intensity * PI) * tint
                    * hg_phase(dot(u_frame.sun_dir, dir), u_fog.anisotropy);
                if ((u_sky.flags & SKY_FLAG_CLOUDS) != 0u) {
                    // Shafts through the gaps of the cloud layer.
                    sun *= cloud_shadow(p);
                }
                if ((u_sky.flags & SKY_FLAG_SMOKE) != 0u) {
                    // Shafts through fire's smoke.
                    sun *= smoke_shadow(p);
                }
            }
        }
        // Sky: isotropic, the mean of the up and down ambient.
        // The haze's colour is turned towards the sun's (haze_tint);
        // fog_emissive's texel carries the emitters' light (rgb) and
        // the sky's visibility (a; 1 without [fog] sky_occlusion).
        var extra = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        if (u_fog.emit_step != 0u) {
            extra = textureLoad(fog_emit, vec3<u32>(gid.xy, gid.z / u_fog.emit_step), 0);
        }
        let ambient = haze_tint(0.5 * (sky_ambient(vec3<f32>(0.0, 1.0, 0.0)) + sky_ambient(vec3<f32>(0.0, -1.0, 0.0)))) * extra.a;
        scatter = sigma_fog * u_fog.albedo * (sun + ambient);
        // Torches, lava and crystals in the air.
        scatter += extra.rgb;
    }
    var v = vec4<f32>(scatter, sigma_t);
    if (u_fog.history < 1.0 && (u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        // The same world point last frame.
        let prev_off = offset + u_camera.position - u_camera.prev_position;
        let c = u_camera.prev_view_proj * vec4<f32>(prev_off, 1.0);
        if (c.w > 0.0) {
            let puv = clip_to_uv(c);
            let ps = fog_distance_slice(length(prev_off));
            if (all(puv >= vec2<f32>(0.0)) && all(puv <= vec2<f32>(1.0)) && ps >= 0.0 && ps <= f32(FOG_SIZE_Z)) {
                let prev = textureSampleLevel(fog_prev, sky_sampler, vec3<f32>(puv, ps / f32(FOG_SIZE_Z)), 0.0);
                v = mix(prev, v, u_fog.history);
            }
        }
    }
    textureStore(fog_out, gid, v);
}

@compute @workgroup_size(8, 8)
fn fog_integrate(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= FOG_SIZE_X || gid.y >= FOG_SIZE_Y) {
        return;
    }
    var light = vec3<f32>(0.0);
    var transmittance = 1.0;
    var z0 = 0.0;
    for (var s = 0u; s < FOG_SIZE_Z; s++) {
        let z1 = fog_slice_distance(f32(s + 1u));
        let d = z1 - z0;
        let m = textureLoad(fog_scatter, vec3<u32>(gid.xy, s), 0);
        let sigma = max(m.a, 1e-7);
        let t = exp(-sigma * d);
        // The integral of the scattered light over the slice, attenuated
        // inside it: S (1 - e^{-sigma d}) / sigma.
        light += transmittance * m.rgb * ((1.0 - t) / sigma);
        transmittance *= t;
        textureStore(fog_integrated, vec3<u32>(gid.xy, s), vec4<f32>(light, transmittance));
        z0 = z1;
    }
}
