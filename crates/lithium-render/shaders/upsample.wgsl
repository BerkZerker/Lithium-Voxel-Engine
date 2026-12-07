// upsample.wgsl: half-resolution lighting's upsample (lighting-math
// "Half-resolution lighting"). Rust twin: lithium_render::passes::light_res
// (the `upsample` layout). The primary pass fills the lighting G-buffer
// (primary.wgsl store_gbuffer).
//
// One thread per internal pixel, bound with the internal frame group: the
// filtered light of the 3x3 lighting pixels around it, weighted by a tent
// over their distance and by how well their surface matches this pixel's
// (same normal, on its plane, same material), into the internal-size
// finals shade.wgsl reads. A pixel no neighbour matches takes the best
// match alone. An 8x8 tile of pixels reads the 6x6 lighting pixels it
// needs once into workgroup memory. Only the texels the composite reads
// are written: none for sky, specular only for glossy surfaces while the
// specular pass runs, AO only while AO is on.

#include "common.wgsl"
#include "world.wgsl"
#include "frame.wgsl"
#include "ggx.wgsl"

// The internal G-buffer.
@group(2) @binding(0) var full_depth: texture_2d<f32>;
@group(2) @binding(1) var full_normal_material: texture_2d<u32>;
// The lighting G-buffer and finals.
@group(2) @binding(2) var light_depth: texture_2d<f32>;
@group(2) @binding(3) var light_normal_material: texture_2d<u32>;
@group(2) @binding(4) var light_direct: texture_2d<f32>;
@group(2) @binding(5) var light_indirect: texture_2d<f32>;
@group(2) @binding(6) var light_specular: texture_2d<f32>;
@group(2) @binding(7) var light_ao: texture_2d<f32>;
// The internal finals.
@group(2) @binding(8) var up_direct: texture_storage_2d<rgba16float, write>;
@group(2) @binding(9) var up_indirect: texture_storage_2d<rgba16float, write>;
@group(2) @binding(10) var up_specular: texture_storage_2d<rgba16float, write>;
@group(2) @binding(11) var up_ao: texture_storage_2d<r32float, write>;
// The internal raw direct light: the full-resolution sun under
// FRAME_FLAG_DIRECT_FULL (lighting.wgsl main_full).
@group(2) @binding(12) var full_sun: texture_2d<f32>;

// Internal pixel whose ray lighting pixel `lp` traces (clamped at the
// far edge of an odd-sized image).
fn source_pixel(lp: vec2<u32>, full: vec2<u32>) -> vec2<u32> {
    return min(lp * 2u, full - 1u);
}

// Plane distance (in units of the tolerance) below which a lighting
// pixel counts as this pixel's surface: Gaussian falloff.
const UP_PLANE_VOXELS: f32 = 1.5;
// Weight of a neighbour of another material on the same surface.
const UP_OTHER_MATERIAL: f32 = 0.25;
// Least tent weight: every pixel of the 3x3 can stand in when the near
// ones belong to other surfaces.
const UP_TENT_FLOOR: f32 = 0.05;

// The edge-aware upsample: a range weight against the light of the
// pixel's own lighting pixel, Gaussian in the luminance difference over
// UP_EDGE_SIGMA of it (plus UP_EDGE_FLOOR, so near-black light does not
// split on noise).
const UP_EDGE_SIGMA: f32 = 0.3;
const UP_EDGE_FLOOR: f32 = 0.02;

// Luminance of a tile pixel's direct and indirect light.
fn up_light(ti: i32) -> f32 {
    return dot(tile_direct[ti].rgb + tile_indirect[ti].rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Edge of the lighting neighbourhood of an 8x8 tile: its 4x4 lighting
// pixels and a ring of one.
const UP_TILE: i32 = 6;
// tile_material bits above the material id.
const UP_SKY: u32 = 0x10000u;
const UP_TRANSLUCENT: u32 = 0x20000u;

// The tile's lighting pixels, row-major from the ring's top-left corner.
// Surface point relative to the camera.
var<workgroup> tile_there: array<vec3<f32>, 36>;
var<workgroup> tile_normal: array<vec3<f32>, 36>;
// Material id | UP_SKY | UP_TRANSLUCENT.
var<workgroup> tile_material: array<u32, 36>;
var<workgroup> tile_direct: array<vec4<f32>, 36>;
var<workgroup> tile_indirect: array<vec4<f32>, 36>;
var<workgroup> tile_specular: array<vec4<f32>, 36>;
var<workgroup> tile_ao: array<f32, 36>;

@compute @workgroup_size(8, 8)
fn upsample(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_index) li: u32,
) {
    let size = u_frame.internal_size;
    let specular = (u_frame.flags & FRAME_FLAG_SPECULAR) != 0u;
    let ao = u_frame.look.ao_strength > 0.0;
    let lsize = vec2<i32>(textureDimensions(light_depth));
    let base = vec2<i32>(wid.xy * 4u) - 1;
    if (li < 36u) {
        let k = clamp(base + vec2<i32>(i32(li % 6u), i32(li / 6u)), vec2<i32>(0), lsize - 1);
        let knm = textureLoad(light_normal_material, k, 0);
        var m = knm.b;
        if (knm.a == SKY_LEVEL) {
            m |= UP_SKY;
        } else {
            if ((materials[knm.b].flags & FLAG_TRANSLUCENT) != 0u) {
                m |= UP_TRANSLUCENT;
            }
            let q = source_pixel(vec2<u32>(k), size);
            tile_there[li] = camera_ray_dir(q) * textureLoad(light_depth, k, 0).x;
            tile_normal[li] = gbuffer_normal_decode(knm.xy);
        }
        tile_material[li] = m;
        tile_direct[li] = textureLoad(light_direct, k, 0);
        tile_indirect[li] = textureLoad(light_indirect, k, 0);
        if (specular) {
            tile_specular[li] = textureLoad(light_specular, k, 0);
        }
        if (ao) {
            tile_ao[li] = textureLoad(light_ao, k, 0).x;
        }
    }
    workgroupBarrier();
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let p = gid.xy;
    let nm = textureLoad(full_normal_material, p, 0);
    if (nm.a == SKY_LEVEL) {
        return;
    }
    let t = textureLoad(full_depth, p, 0).x;
    let n = gbuffer_normal_decode(nm.xy);
    let dir = camera_ray_dir(p);
    let here = dir * t;
    // One lighting pixel spans two internal ones: the plane tolerance is
    // a voxel and a half plus that footprint.
    let footprint = 2.0 * t * length(camera_ray_dir(p + vec2<u32>(1u, 0u)) - dir);
    let tol = UP_PLANE_VOXELS * lod_voxel_size(nm.a) + footprint;
    let mat = materials[nm.b];
    let translucent = (mat.flags & FLAG_TRANSLUCENT) != 0u;
    let glossy = specular && is_glossy(mat);
    let k0 = vec2<i32>(p / 2u);
    // The edge mode's reference: the own lighting pixel's light, if it
    // lies on this pixel's surface.
    var edge_ref = -1.0;
    {
        let e0 = k0 - base;
        let t0 = e0.x + e0.y * UP_TILE;
        let m0 = tile_material[t0];
        let d0 = dot(n, tile_there[t0] - here) / tol;
        if ((m0 & UP_SKY) == 0u && ((m0 & UP_TRANSLUCENT) != 0u) == translucent
            && (m0 & 0xFFFFu) == nm.b && abs(d0) < 1.0 && dot(n, tile_normal[t0]) > 0.9) {
            edge_ref = up_light(t0);
        }
    }
    var sum_d = vec4<f32>(0.0);
    var sum_i = vec4<f32>(0.0);
    var sum_s = vec4<f32>(0.0);
    var sum_ao = 0.0;
    var sum_w = 0.0;
    var best_w = -1.0;
    var best = k0 - base;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let k = clamp(k0 + vec2<i32>(i, j), vec2<i32>(0), lsize - 1);
            let e = k - base;
            let ti = e.x + e.y * UP_TILE;
            let km = tile_material[ti];
            if ((km & UP_SKY) != 0u) {
                continue;
            }
            if (((km & UP_TRANSLUCENT) != 0u) != translucent) {
                continue;
            }
            let q = source_pixel(vec2<u32>(k), size);
            let d = dot(n, tile_there[ti] - here) / tol;
            var g = exp(-d * d) * pow(max(dot(n, tile_normal[ti]), 0.0), 16.0);
            g *= select(UP_OTHER_MATERIAL, 1.0, (km & 0xFFFFu) == nm.b);
            let o = abs(vec2<f32>(q) - vec2<f32>(p));
            let tent = max(vec2<f32>(1.0) - o / 2.5, vec2<f32>(UP_TENT_FLOOR));
            var w = g * tent.x * tent.y;
            if (edge_ref >= 0.0) {
                let r = (up_light(ti) - edge_ref) / (UP_EDGE_SIGMA * edge_ref + UP_EDGE_FLOOR);
                w *= exp(-r * r);
            }
            if (g > best_w) {
                best_w = g;
                best = e;
            }
            if (w > 0.0) {
                sum_d += w * tile_direct[ti];
                sum_i += w * tile_indirect[ti];
                if (glossy) {
                    sum_s += w * tile_specular[ti];
                }
                if (ao) {
                    sum_ao += w * tile_ao[ti];
                }
                sum_w += w;
            }
        }
    }
    if (sum_w < 1e-4) {
        // Nothing matches (a blade thinner than a lighting pixel, a
        // corner): the closest surface alone.
        let ti = best.x + best.y * UP_TILE;
        sum_d = tile_direct[ti];
        sum_i = tile_indirect[ti];
        sum_s = tile_specular[ti];
        sum_ao = tile_ao[ti];
        sum_w = 1.0;
    }
    let r = 1.0 / sum_w;
    var direct = sum_d * r;
    if ((u_frame.flags & FRAME_FLAG_DIRECT_FULL) != 0u) {
        direct += vec4<f32>(textureLoad(full_sun, p, 0).rgb, 0.0);
    }
    textureStore(up_direct, p, direct);
    textureStore(up_indirect, p, sum_i * r);
    if (glossy) {
        textureStore(up_specular, p, sum_s * r);
    }
    if (ao) {
        textureStore(up_ao, p, vec4<f32>(sum_ao * r));
    }
}

// Least relative light difference across a pair in the edge-directed fill.
const CHECKER_EDGE_FLOOR: f32 = 0.02;

// The factors on the horizontal and the
// vertical pair of untraced internal pixel `p`'s traced neighbours: the
// pair across which the light changes less is the one along an edge
// (a shadow's, a contact's), so it weighs more (edge-directed
// interpolation, as checkerboard rendering's resolve does). (1, 1) at
// the image border.
fn checker_edge_weights(p: vec2<u32>, size: vec2<u32>, lsize: vec2<i32>) -> vec2<f32> {
    if (p.x == 0u || p.y == 0u || p.x + 1u >= size.x || p.y + 1u >= size.y) {
        return vec2<f32>(1.0);
    }
    let q = vec2<i32>(p);
    let w = vec2<i32>((q.x - 1) / 2, q.y);
    let e = vec2<i32>((q.x + 1) / 2, q.y);
    let n = vec2<i32>(q.x / 2, q.y - 1);
    let s = vec2<i32>(q.x / 2, q.y + 1);
    if (any(e >= lsize) || any(n >= lsize) || any(s >= lsize)) {
        return vec2<f32>(1.0);
    }
    let lw = checker_light(w);
    let le = checker_light(e);
    let ln = checker_light(n);
    let ls = checker_light(s);
    let rh = abs(lw - le) / (lw + le + 1e-4);
    let rv = abs(ln - ls) / (ln + ls + 1e-4);
    let total = rh + rv + 2.0 * CHECKER_EDGE_FLOOR;
    return vec2<f32>(rv + CHECKER_EDGE_FLOOR, rh + CHECKER_EDGE_FLOOR) / total;
}

// Luminance of lighting pixel `lp`'s direct and indirect light.
fn checker_light(lp: vec2<i32>) -> f32 {
    let l = textureLoad(light_direct, lp, 0).rgb + textureLoad(light_indirect, lp, 0).rgb;
    return dot(l, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Entry `upsample_checker` (checkerboard lighting): one thread per
// internal pixel, without the tile. A traced pixel (x + y even) takes its
// lighting pixel (x / 2, y); an untraced one blends its
// four neighbours, all traced, weighted by how well their surface
// matches its own (as `upsample`), or takes the best match alone.
@compute @workgroup_size(8, 8)
fn upsample_checker(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let specular = (u_frame.flags & FRAME_FLAG_SPECULAR) != 0u;
    let ao = u_frame.look.ao_strength > 0.0;
    let lsize = vec2<i32>(textureDimensions(light_depth));
    let p = gid.xy;
    let nm = textureLoad(full_normal_material, p, 0);
    if (nm.a == SKY_LEVEL) {
        return;
    }
    let mat = materials[nm.b];
    let glossy = specular && is_glossy(mat);
    var sum_d = vec4<f32>(0.0);
    var sum_i = vec4<f32>(0.0);
    var sum_s = vec4<f32>(0.0);
    var sum_ao = 0.0;
    var sum_w = 0.0;
    if (((p.x + p.y) & 1u) == 0u) {
        let lp = vec2<i32>(i32(p.x / 2u), i32(p.y));
        sum_d = textureLoad(light_direct, lp, 0);
        sum_i = textureLoad(light_indirect, lp, 0);
        if (glossy) {
            sum_s = textureLoad(light_specular, lp, 0);
        }
        if (ao) {
            sum_ao = textureLoad(light_ao, lp, 0).x;
        }
        sum_w = 1.0;
    } else {
        let t = textureLoad(full_depth, p, 0).x;
        let n = gbuffer_normal_decode(nm.xy);
        let dir = camera_ray_dir(p);
        let here = dir * t;
        let footprint = t * length(camera_ray_dir(p + vec2<u32>(1u, 0u)) - dir);
        let tol = UP_PLANE_VOXELS * lod_voxel_size(nm.a) + footprint;
        let translucent = (mat.flags & FLAG_TRANSLUCENT) != 0u;
        var best_w = -1.0;
        var best = vec2<i32>(-1);
        let offs = array<vec2<i32>, 4>(vec2<i32>(-1, 0), vec2<i32>(1, 0), vec2<i32>(0, -1), vec2<i32>(0, 1));
        let along = checker_edge_weights(p, size, lsize);
        for (var k = 0; k < 4; k++) {
            let q = vec2<i32>(p) + offs[k];
            if (any(q < vec2<i32>(0)) || any(q >= vec2<i32>(size))) {
                continue;
            }
            let lp = vec2<i32>(q.x / 2, q.y);
            if (any(lp >= lsize)) {
                continue;
            }
            let knm = textureLoad(light_normal_material, lp, 0);
            if (knm.a == SKY_LEVEL) {
                continue;
            }
            if (((materials[knm.b].flags & FLAG_TRANSLUCENT) != 0u) != translucent) {
                continue;
            }
            let there = camera_ray_dir(vec2<u32>(q)) * textureLoad(light_depth, lp, 0).x;
            let d = dot(n, there - here) / tol;
            var g = exp(-d * d) * pow(max(dot(n, gbuffer_normal_decode(knm.xy)), 0.0), 16.0);
            g *= select(UP_OTHER_MATERIAL, 1.0, knm.b == nm.b);
            if (g > best_w) {
                best_w = g;
                best = lp;
            }
            g *= select(along.y, along.x, k < 2);
            if (g > 0.0) {
                sum_d += g * textureLoad(light_direct, lp, 0);
                sum_i += g * textureLoad(light_indirect, lp, 0);
                if (glossy) {
                    sum_s += g * textureLoad(light_specular, lp, 0);
                }
                if (ao) {
                    sum_ao += g * textureLoad(light_ao, lp, 0).x;
                }
                sum_w += g;
            }
        }
        if (sum_w < 1e-4) {
            if (best.x < 0) {
                return;
            }
            sum_d = textureLoad(light_direct, best, 0);
            sum_i = textureLoad(light_indirect, best, 0);
            sum_s = textureLoad(light_specular, best, 0);
            sum_ao = textureLoad(light_ao, best, 0).x;
            sum_w = 1.0;
        }
    }
    let r = 1.0 / sum_w;
    var direct = sum_d * r;
    if ((u_frame.flags & FRAME_FLAG_DIRECT_FULL) != 0u) {
        direct += vec4<f32>(textureLoad(full_sun, p, 0).rgb, 0.0);
    }
    textureStore(up_direct, p, direct);
    textureStore(up_indirect, p, sum_i * r);
    if (glossy) {
        textureStore(up_specular, p, sum_s * r);
    }
    if (ao) {
        textureStore(up_ao, p, vec4<f32>(sum_ao * r));
    }
}
