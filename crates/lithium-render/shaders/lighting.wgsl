// lighting.wgsl: per-pixel raw direct and indirect light (ARCHITECTURE §7
// step 2): one sun shadow ray jittered inside the sun disc (soft shadows)
// and one cosine-weighted diffuse bounce (one-bounce GI: sky radiance on a
// miss; on a hit, the hit's albedo times its own sun shadow ray, plus
// its emission; the sky each face sees is baked in its light page and
// added whole, lighting_bounce.wgsl). Entry `main` traces the sun ray for
// every pixel; entry `bounce` traces the bounce for one pixel per block
// of FrameUniform.gi_interleave pixels, rotating per frame; entry
// `cache_update` traces the light pages' samples (cache.wgsl). The
// temporal and à-trous passes (denoise.wgsl) turn these samples into a
// clean image.
//
// Every light term is "radiance per unit albedo" (irradiance / pi), so
// composite shades with albedo * (direct + indirect) + emission.
// Knows nothing about the world structure: it only calls trace() (with a
// level to start at), reads the level count to clamp LOD stepping, and
// turns page entries' voxels into positions through cache.wgsl.
// Translucent materials (with TRACE_TRANSLUCENT): shadow and bounce rays
// cross them and take their tint, and translucent pixels are shaded whole
// by translucent.wgsl.
// Deferred translucency (DEFER_TRANSLUCENT): in a world with translucent
// voxels `main` and `bounce` are built without TRACE_TRANSLUCENT, which
// halves their registers; a pixel that needs it (a translucent surface,
// or a ray whose plain walk stops at a translucent voxel) is queued and
// lit by `deferred` (on Metal its two halves, `deferred_direct` and
// `deferred_bounce`), the same code built with TRACE_TRANSLUCENT, over
// the queues after both dispatches. The crossing walk equals the plain
// walk up to the first translucent voxel, so every pixel gets the same
// bytes.
// Bind group 2 (Rust twin: lithium_render::passes::lighting), with the
// cache's bindings 48, 49 and 53; group 3 is the sky.
//
// One module in seven files (each a part of this module, included once,
// using this file's bindings, overrides and helpers):
//   lighting.wgsl         bindings, pipeline constants, the per-pixel
//                         random numbers, sample directions, the G-buffer
//                         surface and the output texel stores
//   lighting_defer.wgsl   the deferral and sun queues, trace_lighting
//   lighting_sun.wgsl     sun light: shadow rays, transmission, page direct
//   lighting_direct.wgsl  entries `main`, `main_sun` and the deferred ones
//   lighting_bounce.wgsl  entry `bounce`: the diffuse bounce
//   lighting_cache.wgsl   entry `cache_update`: light page samples
//   lighting_ao.wgsl      entry `ao`: short-range ambient occlusion
//   reflect.wgsl          entry `specular`: glossy reflections
// WGSL does not care about declaration order, but naga lays the module
// out in source order: the parts are included in their original order so
// every pipeline compiles to the same layout. Moving a declaration
// earlier changes the compiled module's layout, not its meaning.

#include "common.wgsl"
#include "trace.wgsl"
#include "secondary.wgsl"
#include "frame.wgsl"
#include "sky.wgsl"
#include "material.wgsl"
#include "cache.wgsl"
#include "cache_sample.wgsl"
#include "light_sway.wgsl"
#include "voxel_face.wgsl"
#include "caustics.wgsl"
#include "wave_texels.wgsl"
#include "water_surface.wgsl"
#include "water_waves.wgsl"
#include "water_falls.wgsl"
#include "water_moving.wgsl"
#include "water_view.wgsl"

#include "translucent.wgsl"
#include "ggx.wgsl"
#include "reflect.wgsl"

@group(2) @binding(0) var g_depth: texture_2d<f32>;
@group(2) @binding(1) var g_normal_material: texture_2d<u32>;
@group(2) @binding(2) var out_direct: texture_storage_2d<rgba16float, write>;
// rgb: bounce radiance; a: bounce hit distance (gi_distance on a miss).
@group(2) @binding(3) var out_indirect: texture_storage_2d<rgba16float, write>;
// Blue-noise ranks in (0, 1) (lithium_render::blue_noise).
@group(2) @binding(4) var t_noise: texture_2d<f32>;
// Entry `specular`: the glossy pixels' specular light before Fresnel
// (rgb) and the reflection's hit distance (a; -1 for other pixels).
@group(2) @binding(5) var out_specular: texture_storage_2d<rgba16float, write>;
// The queued pixels (Rust: passes::lighting::DeferQueue): [DEFER_MAIN]
// and [DEFER_BOUNCE] the deferral queue lengths, [DEFER_TOTAL] their sum,
// [DEFER_SUN] the sun queue's length, then from DEFER_HEADER the `main`
// deferral queue, the `bounce` deferral queue and the sun queue,
// internal_size.x * .y items each: pixel x | y << 16.
@group(2) @binding(20) var<storage, read_write> defer_queue: array<atomic<u32>>;
// Indirect dispatch arguments of the deferred entries, which see a dummy buffer
// here.
@group(2) @binding(21) var<storage, read_write> defer_args: array<atomic<u32>, 3>;
// Indirect dispatch arguments of `main_sun`, which sees a dummy buffer
// here.
@group(2) @binding(22) var<storage, read_write> sun_args: array<atomic<u32>, 3>;
// The G-buffer albedo: alpha is 1 - the foam of a moving water voxel
// and the marks of moving water, a wave trough's floor (or an object
// floating in one: load_surface) or a view from inside a medium
// (primary.wgsl; translucent.wgsl reads it). Rust:
// passes::lighting::ALBEDO_BINDING.
@group(2) @binding(10) var g_albedo: texture_2d<f32>;
// Entry `ao`: this frame's raw ambient occlusion, the open share of the
// pixel's short rays (Rust: gbuffer::AO_FORMAT).
@group(2) @binding(11) var out_ao: texture_storage_2d<r32float, write>;

// Pipeline constant (Rust: passes::lighting::DEFER_CONSTANT), set in the
// `main` and `bounce` pipelines of the variants without
// TRACE_TRANSLUCENT that a world with translucent voxels uses.
override DEFER_TRANSLUCENT: bool = false;

// Pipeline constant (Rust: passes::lighting::ONE_RAY_CONSTANT): the bounce
// pipelines used with FrameUniform.gi_rays 1 (the default) set it to 1,
// the others leave it 0 (rays from the uniform). With the count known the
// ray loop and its sums vanish, reducing register pressure and improving
// bounce throughput.
override GI_RAYS: u32 = 0u;

// Pipeline constant (Rust: passes::lighting::TRANSMISSION_CONSTANT): sun
// light through materials with `transmission` (backlit leaves), set in
// the `main`, `main_sun`, `bounce`, `cache_update` and deferred pipelines
// only while the palette has such a material, since the pass-through loop
// adds significant register pressure to `main`. `specular` never sets it
// (the sun at its reflections' hits skips the pass-through).
override TRANSMISSION: bool = false;

// Most transmitting voxels a transmitting surface's sun ray passes
// besides its own (the leaves in front of a leaf).
const TRANSMISSION_LAYERS: u32 = 3u;

override WG_X: u32 = 8u;
override WG_Y: u32 = 8u;

// The deferral queues and the lighting rays' trace (lighting_defer.wgsl).
#include "lighting_defer.wgsl"

// Shared by the entries: constants, random numbers, sample directions,
// the G-buffer surface (the output stores close the file).

// Edge of the blue-noise map (blue_noise::NOISE_SIZE).
const NOISE_SIZE: u32 = 64u;

// Bounce hits do not trace their own sky visibility; their sky ambient
// is scaled by this average openness instead.
const SECONDARY_AMBIENT: f32 = 0.55;

// The openness assumed for a face whose own is not known yet: an open
// sky's SECONDARY_AMBIENT, scaled by how much sky the camera's
// surroundings see (fog::CameraSky). A face just dug or revealed is near
// the camera, so in a cave it sees no sky either; at 0.55 a freshly dug
// tunnel would light up sky-blue until its faces baked.
fn unknown_openness() -> f32 {
    return SECONDARY_AMBIENT * u_atmosphere.aerial_open;
}
// Bounce samples brighter than this luminance are scaled down (fireflies
// from small emitters would otherwise take many frames to average out).
const MAX_BOUNCE_LUMINANCE: f32 = 24.0;

// Longest bounce ray of a light page sample (metres): the far field
// comes from the entries it hits.
const CACHE_BOUNCE_DISTANCE: f32 = 32.0;

// The single source of per-pixel, per-frame random numbers (ARCHITECTURE
// §7): the 2D point `dim` of this pixel and frame. Screen space: blue
// noise (two decorrelated texels of the 64x64 map per dimension pair);
// over frames: the R2 low-discrepancy sequence as a Cranley-Patterson
// rotation, so each pixel's samples stratify over time as well.
fn sample2(pixel: vec2<u32>, dim: u32) -> vec2<f32> {
    let o = vec2<u32>(dim * 29u + 7u, dim * 47u + 13u);
    let pa = (pixel + o) % NOISE_SIZE;
    let pb = (pixel + o + vec2<u32>(32u, 19u)) % NOISE_SIZE;
    let bn = vec2<f32>(textureLoad(t_noise, pa, 0).x, textureLoad(t_noise, pb, 0).x);
    // R2: fract(i / plastic, i / plastic^2) in 0.32 fixed point.
    let i = u_frame.frame + dim * 7919u;
    let r2 = vec2<f32>(vec2<u32>(i * 3242174889u, i * 2447445413u) >> vec2<u32>(8u)) / 16777216.0;
    return fract(bn + r2);
}

// The shadow ray at a bounce hit only shades indirect light; it stops at
// this distance (metres) and keeps the hit's level as long as the others
// (preserving light through canopy gaps).
const BOUNCE_SHADOW_SEGMENT_VOXELS: f32 = 160.0;
const BOUNCE_SHADOW_DISTANCE: f32 = 32.0;

// Emission a bounce ray sees at world hit `h` (point `hp`): none while
// ReSTIR DI (emissive.wgsl) lights the pixel from emitters in its light
// reach, whose light list it samples; emitters elsewhere keep reaching
// pixels through the bounce.
fn bounce_emission(h: Hit, hp: vec3<f32>) -> vec3<f32> {
    let e = materials[h.material].emission;
    if ((u_frame.flags & FRAME_FLAG_EMISSIVE_DI) == 0u || h.object != OBJECT_NONE) {
        return e;
    }
    if (in_light_reach(hp)) {
        return vec3<f32>(0.0);
    }
    return e;
}

// Direction towards a uniformly chosen point of the sun disc.
fn sun_sample(u: vec2<f32>) -> vec3<f32> {
    let b = basis(u_frame.sun_dir);
    let r = sqrt(u.x) * u_frame.sun_tan_radius;
    let phi = 2.0 * PI * u.y;
    return normalize(u_frame.sun_dir + b[0] * (r * cos(phi)) + b[1] * (r * sin(phi)));
}

// Cosine-weighted direction in the hemisphere around `n`.
fn cosine_sample(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let r = sqrt(u.x);
    let phi = 2.0 * PI * u.y;
    let local = vec3<f32>(r * cos(phi), r * sin(phi), sqrt(max(1.0 - u.x, 0.0)));
    return basis(n) * local;
}

// The G-buffer surface at a pixel, ready for secondary rays.
struct Surface {
    // False for sky pixels.
    valid: bool,
    // Hit point offset off the surface, relative to the render origin.
    origin: vec3<f32>,
    n: vec3<f32>,
    level: u32,
    material: u32,
}

fn load_surface(pixel: vec2<u32>) -> Surface {
    var s: Surface;
    let nm = textureLoad(g_normal_material, pixel, 0);
    s.valid = nm.a != SKY_LEVEL;
    if (!s.valid) {
        return s;
    }
    let t = textureLoad(g_depth, pixel, 0).x;
    s.level = nm.a;
    s.material = nm.b;
    s.n = gbuffer_normal_decode(nm.xy);
    s.origin = u_camera.position + camera_ray_dir(pixel) * t + s.n * (SPAWN_OFFSET_VOXELS * lod_voxel_size(s.level));
    if (TRACE_OBJECTS && (materials[s.material].flags & FLAG_LIQUID) == 0u) {
        // What floats in a wave's trough stands in voxels the world
        // holds as water (primary.wgsl marks how many are over it): its
        // rays start over them, at the flat surface, as the trough's
        // own reflection does.
        let a = textureLoad(g_albedo, pixel, 0).a;
        if (a >= TROUGH_ALBEDO_ALPHA) {
            s.origin.y += trough_depth(floor(a / TROUGH_ALBEDO_ALPHA)) * lod_voxel_size(0u);
        }
    }
    return s;
}

// The light terms and the entries (see the file map above).
#include "lighting_sun.wgsl"
#include "lighting_direct.wgsl"
#include "lighting_bounce.wgsl"
#include "lighting_cache.wgsl"
#include "lighting_ao.wgsl"

// Write `pixel`'s direct (indirect) light texel.
fn store_direct(pixel: vec2<u32>, v: vec4<f32>) {
    textureStore(out_direct, pixel, v);
}

// Whether a surface of material `material` is lit by its own light alone
// (common.wgsl bright_emitter): no rays.
fn skip_lighting(material: u32) -> bool {
    return bright_emitter(materials[material]);
}

fn store_indirect(pixel: vec2<u32>, v: vec4<f32>) {
    textureStore(out_indirect, pixel, v);
}
