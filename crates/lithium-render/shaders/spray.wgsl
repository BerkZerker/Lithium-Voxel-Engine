// spray.wgsl: presentation-only particles (water.md "Spray";
// destruction.md "Falling remnants"; water-math §14).
// The particle system (Rust: lithium_sim::particles, uploaded by
// lithium_render::passes::spray) hands one list of points, every one a
// box: falling voxels, dust and steam as turned cubes, leaves as turned
// plates. After the primary pass, `light` lights each point (sky ambient
// plus the sun, with one shadow ray from its centre), `splat`
// writes the pixels whose ray meets it (ray-box per pixel) into a
// per-pixel depth buffer with atomicMax on the inverted distance bits (a
// u32 buffer, no texture or 64-bit atomics: Metal-safe), in front of the
// G-buffer's depth, and `resolve` writes the winning point's index and
// the facing of the face the pixel sees; composite.wgsl draws it.
// Fire's flames and sparks are emissive cubes the GPU grows from the
// burning lights (flame_list.wgsl, spray_flames.wgsl); the water's GPU
// drops are drawn as voxels by the kernels of spray_water.wgsl. Both are
// included at the end.
// Bind group 2 (Rust twin: passes::spray::SprayPass).

#include "common.wgsl"
#include "trace.wgsl"
#include "frame.wgsl"
#include "sky.wgsl"
#include "flame_column.wgsl"

@group(2) @binding(0) var<uniform> u_spray: SprayUniform;
// Four words per point: x | y << 16, z | size << 16 | shape << 24,
// colour, rotation (positions in 1/8 voxel from the origin, size in 1/32
// voxel; colour: the linear albedo's square root as r | g << 8 | b << 16; rotation: a quaternion as four
// snorm8, x | y << 8 | z << 16 | w << 24).
@group(2) @binding(1) var<storage, read> spray_points: array<vec4<u32>>;
// Two per colour slot: the sunlit colour (rgb) and the distance to the
// camera (a, -1 when hidden), then the sky-lit colour (rgb). The CPU
// points', the flame ramp's (FLAME_SLOT_BASE, written by the CPU), then
// the water drops'.
@group(2) @binding(2) var<storage, read_write> spray_color: array<vec4<f32>>;
// Per internal pixel: the nearest point's inverted distance bits (0 none).
@group(2) @binding(3) var<storage, read_write> spray_depth: array<atomic<u32>>;
// Per internal pixel: the index word (`spray_word` in common.wgsl: the
// nearest point's colour slot + 1, 0 none, and the face's sun and sky
// shares). Atomic so points tied on depth resolve the same way every
// frame (atomicMax).
@group(2) @binding(4) var<storage, read_write> spray_index: array<atomic<u32>>;
@group(2) @binding(5) var gbuffer_depth: texture_2d<f32>;
// The flame units flame_list.wgsl listed, and its counts and big units.
@group(2) @binding(7) var<storage, read> flame_units: array<vec4<u32>>;
@group(2) @binding(8) var<storage, read> flame_list: array<u32>;

// Sun shadow rays of particles reach this far (metres).
const SPRAY_SHADOW_DISTANCE: f32 = 64.0;
// Point shapes (Rust twin: lithium_core::particle::ParticleShape, packed
// by passes::spray; 0 was the removed water spray shape, 1 the removed
// camera-facing square, 4 the CPU's flames).
const SHAPE_CUBE: u32 = 2u;
const SHAPE_PLATE: u32 = 3u;
// Share of the sunlight the ground under a particle bounces up (the
// sky-lit term's estimate; the world's faces get theirs from their
// bounce rays).
const BOUNCE_ALBEDO: f32 = 0.25;
// A plate's thickness over its edge (lithium_sim::particles PLATE_THICKNESS).
const PLATE_THICKNESS: f32 = 0.25;

override WG: u32 = 64u;

// Render-relative position (metres) of point `i`.
fn spray_position(i: u32) -> vec3<f32> {
    let w = spray_points[i];
    let q = vec3<f32>(f32(w.x & 0xFFFFu), f32(w.x >> 16u), f32(w.y & 0xFFFFu)) / 8.0;
    let l = u_world.levels[0];
    let origin = u_spray.origin - l.origin_chunk * 64;
    return l.base_rel_m + (vec3<f32>(origin) + q) / l.voxels_per_m;
}

fn spray_size_m(i: u32) -> f32 {
    return f32((spray_points[i].y >> 16u) & 0xFFu) / 32.0 / u_world.levels[0].voxels_per_m;
}

fn spray_shape(i: u32) -> u32 {
    return (spray_points[i].y >> 24u) & 7u;
}

// Half extents (metres) of point `i`: a plate is thin along its y.
fn box_half(i: u32, shape: u32) -> vec3<f32> {
    let h = spray_size_m(i) * 0.5;
    return vec3<f32>(h, select(h, h * PLATE_THICKNESS, shape == SHAPE_PLATE), h);
}

// The rotation of point `i` (unit quaternion xyzw).
fn spray_rotation(i: u32) -> vec4<f32> {
    let w = spray_points[i].w;
    let q = vec4<f32>(
        f32(i32(w << 24u) >> 24u),
        f32(i32(w << 16u) >> 24u),
        f32(i32(w << 8u) >> 24u),
        f32(i32(w) >> 24u),
    );
    let l = length(q);
    return select(vec4<f32>(0.0, 0.0, 0.0, 1.0), q / l, l > 0.0);
}

// The albedo of point `i` (linear).
fn spray_albedo(i: u32) -> vec3<f32> {
    let c = spray_points[i].z;
    let s = vec3<f32>(f32(c & 0xFFu), f32((c >> 8u) & 0xFFu), f32((c >> 16u) & 0xFFu)) / 255.0;
    return s * s;
}

// The pixel rectangle point `i` covers, its distance, and whether any of
// it is in front of the screen.
fn spray_splat(i: u32) -> Splat {
    let p = spray_position(i) - u_camera.position;
    return box_rect(p, length(box_half(i, spray_shape(i))));
}

// The points' light: one thread per point (the shadow rays run 64 to a
// workgroup, not one).
@compute @workgroup_size(WG)
fn light(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u_spray.count) {
        return;
    }
    let s = spray_splat(i);
    if (!s.visible) {
        spray_color[2u * i] = vec4<f32>(0.0, 0.0, 0.0, -1.0);
        return;
    }
    let pos = spray_position(i);
    let sun = u_frame.sun_dir;
    var vis = 0.0;
    if (sun.y > 0.0) {
        let h = trace(pos, sun, 0.0, SPRAY_SHADOW_DISTANCE, 0u);
        vis = select(1.0, 0.0, h.hit);
    }
    let albedo = spray_albedo(i);
    let sunlight = u_frame.sun_color * (u_frame.sun_intensity * vis);
    let sky = sky_ambient(vec3<f32>(0.0, 1.0, 0.0));
    // The sky term also carries an estimate of the sunlight the ground
    // bounces back (a lit meadow of albedo ~0.25), so a face turned from
    // the sun reads like the world's shaded faces, not sky-blue.
    let bounce = u_frame.sun_color * (u_frame.sun_intensity * max(sun.y, 0.0) * BOUNCE_ALBEDO);
    spray_color[2u * i] = vec4<f32>(albedo * sunlight, s.dist);
    spray_color[2u * i + 1u] = vec4<f32>(albedo * (sky + bounce), 0.0);
}

// The points' pixels: one workgroup per point (rows of workgroups past
// passes::spray::ROW_GROUPS), every thread taking every WG-th pixel of
// its rectangle.
@compute @workgroup_size(WG)
fn splat(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let i = wid.x + wid.y * groups.x;
    if (i >= u_spray.count || spray_color[2u * i].a < 0.0) {
        return;
    }
    let s = spray_splat(i);
    let shape = spray_shape(i);
    let p = spray_position(i) - u_camera.position;
    let q = spray_rotation(i);
    let half = box_half(i, shape);
    let w = i32(u_frame.internal_size.x);
    let n = rect_pixels(s);
    for (var k = lid; k < n; k += WG) {
        let px = rect_pixel(s, k);
        let h = box_hit(p, q, half, px);
        if (h.x < 0.0) {
            continue;
        }
        let depth = textureLoad(gbuffer_depth, px, 0).x;
        if (h.x < depth) {
            atomicMax(&spray_depth[u32(px.x + px.y * w)], ~bitcast<u32>(h.x));
        }
    }
}

@compute @workgroup_size(WG)
fn resolve(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let i = wid.x + wid.y * groups.x;
    if (i >= u_spray.count || spray_color[2u * i].a < 0.0) {
        return;
    }
    let s = spray_splat(i);
    let shape = spray_shape(i);
    let p = spray_position(i) - u_camera.position;
    let q = spray_rotation(i);
    let half = box_half(i, shape);
    let sun = u_frame.sun_dir;
    let w = i32(u_frame.internal_size.x);
    let n = rect_pixels(s);
    for (var k = lid; k < n; k += WG) {
        let px = rect_pixel(s, k);
        let h = box_hit(p, q, half, px);
        if (h.x < 0.0) {
            continue;
        }
        let at = u32(px.x + px.y * w);
        // The two passes may round the hit differently (separate
        // pipelines may fuse differently): a tolerance, not equality.
        let best = bitcast<f32>(~atomicLoad(&spray_depth[at]));
        if (abs(best - h.x) <= h.x * 1e-5) {
            let nrm = h.yzw;
            let ndl = max(dot(nrm, sun), 0.0);
            // Up faces see the whole sky, down faces a little.
            let amb = 0.35 + 0.65 * (nrm.y * 0.5 + 0.5);
            // Atomic max, as the water's drops: a pixel two boxes tie on
            // (a shared edge) resolves the same way every frame.
            atomicMax(&spray_index[at], spray_word(i, ndl, amb));
        }
    }
}

#include "spray_flames.wgsl"
#include "spray_water.wgsl"
