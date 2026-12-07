// smoke_view.wgsl: fire's smoke volume seen from the camera (`[smoke]`;
// lighting-math "Smoke"). Rust twin: lithium_render::passes::smoke
// (`record_view`, `smoke/view.rs`). Like the cloud view, two entries
// (half resolution, then a depth-aware resolve):
//
// - smoke_view, one thread per 2x2 internal pixels: the primary ray of
//   the nearest of them, clipped to its G-buffer depth, walks level 0's
//   window and then level 1's past it, each only
// across its occupied box of bricks (smoke_step.wgsl); bricks whose
// densest cell is under the cutoff are skipped whole, the rest stepped
// cell by cell. A cell at or over the cutoff is a uniform medium of
// `density` times its density per metre: lit by the sun through its
// light field cell and the sky's ambient. The froxel
// fog in front of the first cell applies to the smoke's light.
//
// Into the half-resolution smoke (rgb light, a transmittance) and the
//   depth it was clipped to.
// - smoke_resolve, one thread per internal pixel: its four nearest
//   half-resolution samples, bilinear weights times a Gaussian in their
//   depth's relative difference from the pixel's (the one nearest in
//   depth alone when none is near), over this frame's resolved clouds
//   into GBuffer::clouds (rgb light, a transmittance; without
//   SKY_FLAG_CLOUDS over none), which shade.wgsl composites
//   (behind_clouds). A pixel whose samples all hold no smoke keeps the
//   clouds' exact value.
//
// Group 1 the frame, group 2 below, group 3 the sky.

#include "common.wgsl"
#include "frame.wgsl"
#include "sky.wgsl"

@group(2) @binding(0) var sv_depth: texture_2d<f32>;
// Integrated froxel fog (fog.wgsl).
@group(2) @binding(1) var sv_fog: texture_3d<f32>;
// This frame's resolved clouds (cloud_view.wgsl's history; read with
// SKY_FLAG_CLOUDS).
@group(2) @binding(2) var sv_clouds: texture_2d<f32>;
@group(2) @binding(3) var sv_out: texture_storage_2d<rgba16float, write>;
// smoke_step.wgsl's cells, bricks and meta (read only).
@group(2) @binding(4) var<storage, read> sv_cells: array<u32>;
@group(2) @binding(5) var<storage, read> sv_bricks: array<vec4<u32>>;
@group(2) @binding(6) var<storage, read> sv_meta: array<u32, 32>;
// The half-resolution smoke and depth: written by smoke_view, read by
// smoke_resolve.
@group(2) @binding(7) var sv_half_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(8) var sv_half_depth_out: texture_storage_2d<r32float, write>;
@group(2) @binding(9) var sv_half: texture_2d<f32>;
@group(2) @binding(10) var sv_half_depth: texture_2d<f32>;

// smoke_step.wgsl SMOKE_META_BOX and SMOKE_BIAS.
const SV_META_BOX: u32 = 0u;
const SV_BIAS: i32 = 1073741824;
// Most bricks and cells one pixel crosses per level.
const SV_BRICKS: u32 = 48u;
const SV_CELLS: u32 = 256u;
// Transmittance under which the walk stops.
const SV_OPAQUE: f32 = 0.01;
// Henyey-Greenstein asymmetry of smoke (a little forward).
const SV_PHASE_G: f32 = 0.2;
// Depth the resolve compares at most (the sky's 3e38 and far surfaces
// alike).
const SV_FAR_DEPTH: f32 = 1e5;
// Relative depth difference of a half-resolution sample at which its
// resolve weight falls to 1/e.
const SV_DEPTH_SIGMA: f32 = 0.05;

// The half-resolution size (Rust twin: passes::smoke::view::half_size).
fn sv_half_size() -> vec2<u32> {
    return (u_frame.internal_size + 1u) / 2u;
}

struct SmokeAccum {
    transmittance: f32,
    light: vec3<f32>,
    first: f32,
    cells: u32,
}

fn sv_hg(c: f32, g: f32) -> f32 {
    let d = 1.0 + g * g - 2.0 * g * c;
    return (1.0 - g * g) / (4.0 * PI * d * sqrt(d));
}

// The ray parameters `o + d t` enters and leaves box [lo, hi] (t0 > t1:
// a miss).
fn sv_box(o: vec3<f32>, d: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>) -> vec2<f32> {
    let inv = 1.0 / select(vec3<f32>(1e-9), d, abs(d) > vec3<f32>(1e-9));
    let a = (lo - o) * inv;
    let b = (hi - o) * inv;
    let n = min(a, b);
    let f = max(a, b);
    return vec2<f32>(max(max(n.x, n.y), n.z), min(min(f.x, f.y), f.z));
}

// Level `k`'s occupied box (render-relative metres), or an empty one.
fn sv_occupied(k: u32, l: SmokeLevel) -> array<vec3<f32>, 2> {
    let m = SV_META_BOX + 6u * k;
    let lo = vec3<i32>(bitcast<vec3<i32>>(vec3<u32>(sv_meta[m], sv_meta[m + 1u], sv_meta[m + 2u])) - SV_BIAS);
    let hi = vec3<i32>(bitcast<vec3<i32>>(vec3<u32>(sv_meta[m + 3u], sv_meta[m + 4u], sv_meta[m + 5u])) - SV_BIAS);
    let o = l.origin_cell;
    let a = l.corner + vec3<f32>(lo * 8 - o) * l.cell_m;
    let b = l.corner + vec3<f32>((hi + 1) * 8 - o) * l.cell_m;
    return array<vec3<f32>, 2>(a, b);
}

// The light smoke at window-local cell-space point `q` (in cell `w`) of
// level `k` scatters towards the camera along `d`.
fn sv_shade(k: u32, w: vec3<i32>, q: vec3<f32>, d: vec3<f32>) -> vec3<f32> {
    let f = u_sky.smoke;
    let sun = u_frame.sun_color * (u_frame.sun_intensity * PI) * sv_hg(dot(u_frame.sun_dir, d), SV_PHASE_G)
        * smoke_light_at(k, w, q);
    let ambient = 0.5 * (sky_ambient(vec3<f32>(0.0, 1.0, 0.0)) + sky_ambient(vec3<f32>(0.0, -1.0, 0.0)));
    return f.albedo * (sun + ambient);
}

// Walk level `k` along `o + d t` for t in `span` into `acc`.
fn sv_walk(k: u32, o: vec3<f32>, d: vec3<f32>, span: vec2<f32>, accp: ptr<function, SmokeAccum>) {
    var acc = *accp;
    let f = u_sky.smoke;
    let l = f.levels[k];
    // Cell space: p(t) = q + e t.
    let q = (o - l.corner) * l.inv_cell;
    let e = d * l.inv_cell;
    let step = vec3<i32>(sign(e));
    // Positive: an axis the ray does not move along is never crossed.
    let inv = 1.0 / max(abs(e), vec3<f32>(1e-9));
    let base = f.copy * 2u * SMOKE_LEVEL_WORDS + k * SMOKE_LEVEL_WORDS;
    var t = span.x;
    for (var i = 0u; i < SV_BRICKS && t < span.y && acc.transmittance >= SV_OPAQUE; i++) {
        var c = vec3<i32>(floor(q + e * t));
        if (!smoke_in_window(c)) {
            break;
        }
        let wb = c >> vec3<u32>(3u);
        let lo = vec3<f32>(wb * 8);
        let far = select(q - lo, lo + 8.0 - q, e > vec3<f32>(0.0)) * inv;
        let t_out = min(min(min(far.x, far.y), far.z), span.y);
        let b = k * SMOKE_LEVEL_BRICKS + smoke_brick_of(smoke_slot(l, wb * 8));
        if (bitcast<f32>(sv_bricks[b].x) >= f.cutoff) {
            let cf = vec3<f32>(c);
            var tmax = select(q - cf, cf + 1.0 - q, e > vec3<f32>(0.0)) * inv;
            loop {
                let te = min(min(min(tmax.x, tmax.y), tmax.z), t_out);
                let ci = smoke_cell_of(smoke_slot(l, c));
                let v = unpack2x16float(sv_cells[base + ci / 2u])[ci & 1u];
                if (v >= f.cutoff && te > t) {
                    let tr = exp(-v * f.density * (te - t));
                    acc.light += acc.transmittance * (1.0 - tr) * sv_shade(k, c, q + e * (0.5 * (t + te)), d);
                    acc.transmittance *= tr;
                    if (acc.first < 0.0) {
                        acc.first = t;
                    }
                }
                t = te;
                acc.cells += 1u;
                if (te >= t_out || acc.transmittance < SV_OPAQUE || acc.cells >= SV_CELLS) {
                    break;
                }
                if (tmax.x <= tmax.y && tmax.x <= tmax.z) {
                    c.x += step.x;
                    tmax.x += inv.x;
                } else if (tmax.y <= tmax.z) {
                    c.y += step.y;
                    tmax.y += inv.y;
                } else {
                    c.z += step.z;
                    tmax.z += inv.z;
                }
            }
            if (acc.cells >= SV_CELLS) {
                break;
            }
        }
        // A hair past the brick (its wall's rounding would find it again).
        t = t_out + 1e-3 * l.cell_m;
    }
    *accp = acc;
}

@compute @workgroup_size(8, 8, 1)
fn smoke_view(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (any(gid.xy >= sv_half_size())) {
        return;
    }
    // The nearest of the 2x2 pixels: the smoke in front of a foreground
    // edge; the pixels behind it take a neighbour of their depth.
    var pixel = gid.xy * 2u;
    var depth = textureLoad(sv_depth, pixel, 0).x;
    for (var i = 1u; i < 4u; i++) {
        let p = min(gid.xy * 2u + vec2<u32>(i & 1u, i >> 1u), size - 1u);
        let dp = textureLoad(sv_depth, p, 0).x;
        if (dp < depth) {
            pixel = p;
            depth = dp;
        }
    }
    textureStore(sv_half_depth_out, gid.xy, vec4<f32>(min(depth, SV_FAR_DEPTH), 0.0, 0.0, 0.0));
    let f = u_sky.smoke;
    let o = u_camera.position;
    let d = camera_ray_dir(pixel);
    var acc: SmokeAccum;
    acc.transmittance = 1.0;
    acc.light = vec3<f32>(0.0);
    acc.first = -1.0;
    acc.cells = 0u;
    var near = 0.0;
    for (var k = 0u; k < f.count && acc.transmittance >= SV_OPAQUE; k++) {
        let l = f.levels[k];
        let window = sv_box(o, d, l.corner, l.corner + vec3<f32>(SMOKE_DIMS) * l.cell_m);
        let start = max(near, max(window.x, 0.0));
        // Level k + 1 takes over where this window ends.
        near = max(near, window.y);
        let m = SV_META_BOX + 6u * k;
        if (sv_meta[m] > sv_meta[m + 3u]) {
            // No brick of this level holds smoke over the cutoff.
            continue;
        }
        let occupied = sv_occupied(k, l);
        let span = sv_box(o, d, occupied[0], occupied[1]);
        let a = max(span.x, start);
        let b = min(min(span.y, window.y), depth);
        acc.cells = 0u;
        if (a < b) {
            sv_walk(k, o, d, vec2<f32>(a, b), &acc);
        }
    }
    if (acc.first < 0.0) {
        textureStore(sv_half_out, gid.xy, vec4<f32>(0.0, 0.0, 0.0, 1.0));
        return;
    }
    var light = acc.light;
    if ((u_frame.flags & FRAME_FLAG_FOG) != 0u) {
        // The froxel fog in front of the first cell (cloud_view.wgsl
        // cloud_seen, the same way).
        let uv = (vec2<f32>(pixel) + 0.5) * u_camera.inv_resolution;
        let kf = fog_distance_slice(min(acc.first, FOG_FAR)) - 1.0;
        let nz = f32(FOG_SIZE_Z);
        let w = clamp((kf + 0.5) / nz, 0.5 / nz, 1.0 - 0.5 / nz);
        let fog = textureSampleLevel(sv_fog, sky_sampler, vec3<f32>(uv, w), 0.0);
        light = light * fog.a + (1.0 - acc.transmittance) * fog.rgb;
    }
    textureStore(sv_half_out, gid.xy, vec4<f32>(light, acc.transmittance));
}

@compute @workgroup_size(8, 8, 1)
fn smoke_resolve(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (any(gid.xy >= size)) {
        return;
    }
    let pixel = gid.xy;
    var behind = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if ((u_sky.flags & SKY_FLAG_CLOUDS) != 0u) {
        behind = textureLoad(sv_clouds, pixel, 0);
    }
    let depth = min(textureLoad(sv_depth, pixel, 0).x, SV_FAR_DEPTH);
    let half = vec2<i32>(sv_half_size());
    // Half-resolution sample centres sit at 2h + 0.5 (internal pixels).
    let at = (vec2<f32>(pixel) + 0.5) * 0.5 - 0.5;
    let base = vec2<i32>(floor(at));
    let fr = at - vec2<f32>(base);
    var sum = vec4<f32>(0.0);
    var weight = 0.0;
    var best = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    var best_rel = 3e38;
    var empty = true;
    for (var i = 0u; i < 4u; i++) {
        let o = vec2<u32>(i & 1u, i >> 1u);
        let h = clamp(base + vec2<i32>(o), vec2<i32>(0), half - 1);
        let s = textureLoad(sv_half, h, 0);
        let hd = textureLoad(sv_half_depth, h, 0).x;
        empty = empty && s.a == 1.0 && all(s.rgb == vec3<f32>(0.0));
        let rel = abs(hd - depth) / max(min(hd, depth), 0.1);
        let x = rel / SV_DEPTH_SIGMA;
        let b = select(1.0 - fr, fr, o == vec2<u32>(1u));
        let w = b.x * b.y * exp(-x * x);
        sum += s * w;
        weight += w;
        if (rel < best_rel) {
            best_rel = rel;
            best = s;
        }
    }
    if (empty) {
        textureStore(sv_out, pixel, behind);
        return;
    }
    var s = best;
    if (weight > 1e-6) {
        s = sum / weight;
    }
    textureStore(sv_out, pixel, vec4<f32>(s.rgb + s.a * behind.rgb, s.a * behind.a));
}
