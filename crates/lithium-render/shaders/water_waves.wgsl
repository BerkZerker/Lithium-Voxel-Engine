// water_waves.wgsl: still water's surface under the waves, a height over
// its columns with a smooth normal (water.md "Waves", water-math §14).
// Included by primary.wgsl after water_surface.wgsl, whose water uniform
// (water_common.wgsl) it reads. Presentation only.
//
// The wave maps (wave_map.wgsl) hold, per level with waves, the surface's
// height at every column's corner: the open water's surface moved by the
// ocean's height there. Over a column the surface is the bilinear patch
// between its four corners. A primary ray walks each level's map over
// the level's ring of the view, down the pyramid to the columns whose
// patches it may meet and back up past them, and stops where it first
// meets a patch. Past the levels with maps the water stays flat and is
// shaded as the waves there would be (wave_far) (CPU twin, tested against a marched ray: lithium_render::
// water::walk). The world holds the water as whole voxels up to its flat
// surface: a crest stands in voxels the world holds as air, and under a
// trough the ray runs on through voxels the world holds as water.

#include "wave_texels.wgsl"

// The wave maps and their pyramids (level l: squares of 2^(l+1)
// columns), a layer per level with them; the water columns (the flat
// surface, the depth, the openness) of every level with waves; the
// ocean's fields. Rust: lithium_render::water::WaveMap.
@group(2) @binding(14) var wave_maps: texture_2d_array<u32>;
@group(2) @binding(15) var wave_max: texture_2d_array<u32>;
@group(2) @binding(16) var wave_rest: texture_2d_array<u32>;
@group(2) @binding(17) var ocean_field: texture_2d_array<f32>;
@group(2) @binding(18) var ocean_sampler: sampler;

#include "ocean_sample.wgsl"

// The foam of white water: lit on its own face with the sun's shadow
// (translucent.wgsl, foam of half and more), and the map's foam from
// which a surface starts to whiten and is white.
const WAVE_CREST_FOAM: f32 = 0.9;
const WAVE_FOAM_EDGE: vec2<f32> = vec2<f32>(0.3, 0.8);
// Most steps a walk takes in a level (squares and columns together; Rust
// twin: walk::STEPS).
const WAVE_STEPS: u32 = 160u;
// How far under a patch a ray entering its column still counts as on it,
// level voxels (the step past a column's side lands a little inside the
// next; Rust twin: walk::ON).
const WAVE_ON: f32 = 0.02;
// The step past a column's or a square's side, level voxels.
const WAVE_EPS: f32 = 1e-3;

// What the wave walk found: the hit; where `curved`, the surface's normal
// there (the hit's own is the axis `up`); how much water the world holds
// over a point in a trough, which the view sees as air, in level voxels
// as trough_steps (its reflection ray starts over it: primary.wgsl
// TROUGH_ALBEDO_ALPHA, translucent.wgsl); the foam.
struct WaveHit {
    h: Hit,
    normal: vec3<f32>,
    curved: bool,
    trough: u32,
    foam: f32,
}

// The bilinear patch of corner values `h` (x: the low corner, y: the next
// along x, z: along z, w: along both) at `f`.
fn wave_patch(h: vec4<f32>, f: vec2<f32>) -> f32 {
    return mix(mix(h.x, h.y, f.x), mix(h.z, h.w, f.x), f.y);
}

// The texel of level `li`'s column `c`.
fn wave_at(li: u32, c: vec2<i32>) -> u32 {
    return textureLoad(wave_maps, wave_texel(c), li, 0).x;
}

// The height of texel `v` from level y `base`, `other` without one.
fn wave_height_or(v: u32, base: i32, other: f32) -> f32 {
    if ((v & WAVE_CORNER) == 0u) {
        return other;
    }
    return wave_height(v, base);
}

// The first root in [0, 1] of the quadratic through (0, g0), (0.5, gm)
// and (1, g1), g0 > 0; -1 without one. Along a ray the height over a
// bilinear patch is a quadratic (Rust twin: walk::first_root).
fn wave_first_root(g0: f32, gm: f32, g1: f32) -> f32 {
    let qa = 2.0 * (g0 + g1 - 2.0 * gm);
    let qb = 4.0 * gm - 3.0 * g0 - g1;
    if (abs(qa) < 1e-6 * (abs(g0) + abs(g1) + abs(gm))) {
        return select(-1.0, g0 / (g0 - g1), g1 < 0.0);
    }
    let disc = qb * qb - 4.0 * qa * g0;
    if (disc < 0.0) {
        return -1.0;
    }
    // The stable pair of roots; their product is g0 / qa.
    let q = -0.5 * (qb + select(-1.0, 1.0, qb >= 0.0) * sqrt(disc));
    let r0 = q / qa;
    var r1 = 1e30;
    if (q != 0.0) {
        r1 = g0 / q;
    }
    let lo = min(r0, r1);
    let hi = max(r0, r1);
    if (lo >= 0.0 && lo <= 1.0) {
        return lo;
    }
    if (lo < 0.0 && hi >= 0.0 && hi <= 1.0) {
        return hi;
    }
    return -1.0;
}

// What flat water shows of the ocean's waves at the point `t` metres
// along the ray `o + d t`, on level `li`'s column `c` (past the levels
// with wave maps the surface stays flat and is shaded as the waves would
// be): the slope there (x, y: rise over run along x and z), the height
// over the flat surface (z, level voxels) and the foam (w, as the wave
// maps'). Zero without open water there.
fn wave_far(o: vec3<f32>, d: vec3<f32>, t: f32, li: u32, c: vec2<i32>) -> vec4<f32> {
    if ((u_water.flags & WATER_FLAG_WAVES) == 0u || li >= textureNumLayers(wave_rest)) {
        return vec4<f32>(0.0);
    }
    let b = textureLoad(wave_rest, wave_texel(c), li, 0).x;
    if (columns_depth(b) == 0u || columns_tag(b) != wave_tag(c)) {
        return vec4<f32>(0.0);
    }
    let l = u_world.levels[li];
    let scale = 1 << li;
    let sf = f32(scale);
    // As the wave maps weigh, displace and cap the cascades
    // (wave_map.wgsl column_top).
    let bands = vec3<f32>((vec3<u32>(u_water.wave_bands >> (li * 3u)) >> vec3<u32>(0u, 1u, 2u)) & vec3<u32>(1u));
    let depth = f32(columns_depth(b)) * sf;
    let amp = min(depth / max(u_water.wave_look.y, 1.0), 1.0);
    let w = columns_open(b) * amp * bands;
    // The point in level 0 columns.
    let a = (o + d * t - l.base_rel_m) * l.voxels_per_m;
    let local = clamp(a.xz - vec2<f32>(c - l.origin_chunk.xz * 64), vec2<f32>(0.0), vec2<f32>(1.0)) * sf;
    let mip = f32(li);
    let g = local - ocean_sample(c * scale + vec2<i32>(floor(local)), fract(local), mip, w).yz;
    let p = c * scale + vec2<i32>(floor(g));
    let f = fract(g);
    let s = ocean_sample(p, f, mip, w);
    let hx = ocean_sample(p + vec2<i32>(scale, 0), f, mip, w).x;
    let hz = ocean_sample(p + vec2<i32>(0, scale), f, mip, w).x;
    let cap = u_water.wave_look.x * depth;
    var foam = 0.0;
    if (s.x > 0.0) {
        foam = clamp((u_water.wave_look.z - (1.0 + s.w)) * 4.0, 0.0, 1.0);
        if (s.x > 0.8 * cap) {
            foam = 1.0;
        }
        foam *= u_water.wave_look.w;
    }
    let h = clamp(max(min(s.x, cap), sf - depth), -u_water.wave_reach, u_water.wave_reach);
    return vec4<f32>(vec2<f32>(hx - s.x, hz - s.x) / sf, h / sf, foam);
}

// The surface's slope (rise over run along x and z) at `f` of level
// `li`'s column `c`, whose corners stand at `h` (from level y `base`):
// the corners' slopes, each across the two corners beside it, between
// them as the patch is. A corner without a neighbour slopes from itself.
fn wave_gradient(li: u32, c: vec2<i32>, h: vec4<f32>, f: vec2<f32>, base: i32) -> vec2<f32> {
    let xa = wave_height_or(wave_at(li, c + vec2<i32>(-1, 0)), base, h.x);
    let xb = wave_height_or(wave_at(li, c + vec2<i32>(2, 0)), base, h.y);
    let xc = wave_height_or(wave_at(li, c + vec2<i32>(-1, 1)), base, h.z);
    let xd = wave_height_or(wave_at(li, c + vec2<i32>(2, 1)), base, h.w);
    let za = wave_height_or(wave_at(li, c + vec2<i32>(0, -1)), base, h.x);
    let zb = wave_height_or(wave_at(li, c + vec2<i32>(1, -1)), base, h.y);
    let zc = wave_height_or(wave_at(li, c + vec2<i32>(0, 2)), base, h.z);
    let zd = wave_height_or(wave_at(li, c + vec2<i32>(1, 2)), base, h.w);
    let gx = wave_patch(vec4<f32>(h.y - xa, xb - h.x, h.w - xc, xd - h.z), f) * 0.5;
    let gz = wave_patch(vec4<f32>(h.z - za, h.w - zb, zc - h.x, zd - h.y), f) * 0.5;
    return vec2<f32>(gx, gz);
}

// The waves at point `p` (metres, render-relative) of still water's rest
// surface at level `li`: the surface's normal (xyz) and its foam (w),
// flat and none where the level draws no waves.
fn wave_surface_at(li: u32, p: vec3<f32>) -> vec4<f32> {
    let level_up = vec4<f32>(0.0, 1.0, 0.0, 0.0);
    if (li >= u_water.wave_levels) {
        return level_up;
    }
    let l = u_world.levels[li];
    let origin = l.origin_chunk * 64;
    let a = (p - l.base_rel_m) * l.voxels_per_m;
    let cl = floor(a.xz);
    let c = vec2<i32>(cl) + origin.xz;
    let v = wave_at(li, c);
    if ((v & WAVE_WET) == 0u) {
        return level_up;
    }
    let v10 = wave_at(li, c + vec2<i32>(1, 0));
    let v01 = wave_at(li, c + vec2<i32>(0, 1));
    let v11 = wave_at(li, c + vec2<i32>(1, 1));
    let h0 = wave_height(v, origin.y);
    let corners = vec4<f32>(h0, wave_height_or(v10, origin.y, h0), wave_height_or(v01, origin.y, h0),
        wave_height_or(v11, origin.y, h0));
    let f = a.xz - cl;
    let slope = wave_gradient(li, c, corners, f, origin.y);
    let white = wave_patch(vec4<f32>(wave_foam(v), wave_foam(v10), wave_foam(v01), wave_foam(v11)), f);
    let foam = WAVE_CREST_FOAM * smoothstep(WAVE_FOAM_EDGE.x, WAVE_FOAM_EDGE.y, white);
    return vec4<f32>(normalize(vec3<f32>(-slope.x, 1.0, -slope.y)), foam);
}

// The face a ray along `d` entered the column at `cl` by (level voxels
// from `a`, `inv` the direction's inverse): its normal.
fn wave_entry(cl: vec2<f32>, a: vec3<f32>, d: vec3<f32>, inv: vec3<f32>) -> vec3<i32> {
    let near = cl + select(vec2<f32>(1.0), vec2<f32>(0.0), inv.xz > vec2<f32>(0.0));
    let tn = (near - a.xz) * inv.xz;
    if (tn.x >= tn.y) {
        return vec3<i32>(select(1, -1, d.x > 0.0), 0, 0);
    }
    return vec3<i32>(0, 0, select(1, -1, d.z > 0.0));
}

// What the primary ray `o + d t` (metres, render-relative) sees of still
// water's surface under the waves before or in place of `first`, its hit
// on the world (which holds the water flat): the nearest of the surface
// from above, the side of a crest that stands beside a column without
// water, and, past the flat surface in a trough, the world's voxel of
// such a column (the bed, or water under a cover); `first` when none.
fn wave_hit(o: vec3<f32>, d: vec3<f32>, first: Hit) -> WaveHit {
    var out = WaveHit(first, vec3<f32>(0.0, 1.0, 0.0), false, 0u, 0.0);
    if (u_water.wave_levels == 0u) {
        return out;
    }
    // Past the flat world's water the ray is in a trough.
    let on_water = first.hit && first.object == OBJECT_NONE
        && (materials[first.material].flags & FLAG_LIQUID) != 0u;
    let inv = 1.0 / safe_dir(d);
    let pos = inv.xz > vec2<f32>(0.0);
    var steps = 0u;
    for (var li = 0u; li < u_water.wave_levels; li++) {
        let l = u_world.levels[li];
        let vpm = l.voxels_per_m;
        // The level's ring of the view, level voxels along the ray.
        var ta = 0.0;
        if (li > 0u) {
            ta = level_reach(u_world.levels[li - 1u]) * vpm;
        }
        var tb = level_reach(l) * vpm;
        if (first.hit && !on_water) {
            tb = min(tb, first.t * vpm);
        }
        let top = textureLoad(wave_max, vec2<i32>(0), li, WAVE_PYRAMID - 1).x;
        if (top == 0u || ta >= tb) {
            continue;
        }
        let origin = l.origin_chunk * 64;
        let base = origin.y;
        // Level voxels along the ray from the traced box's corner.
        let a = (o - l.base_rel_m) * vpm;
        // The camera inside a crest sees out of it.
        var under = false;
        if (li == 0u && a.y < wave_key_hi(top, base)) {
            let c = vec2<i32>(floor(a.xz)) + origin.xz;
            let v = wave_at(li, c);
            if ((v & WAVE_WET) != 0u) {
                let h0 = wave_height(v, base);
                let h = vec4<f32>(h0, wave_height_or(wave_at(li, c + vec2<i32>(1, 0)), base, h0),
                    wave_height_or(wave_at(li, c + vec2<i32>(0, 1)), base, h0),
                    wave_height_or(wave_at(li, c + vec2<i32>(1, 1)), base, h0));
                under = a.y < wave_patch(h, fract(a.xz));
            }
        }
        // The part of the ring where the ray is between the level's
        // highest and lowest surface.
        let t_hi = (wave_key_hi(top, base) - a.y) * inv.y;
        let t_lo = (wave_key_lo(top, base) - 1.0 - a.y) * inv.y;
        ta = max(ta, min(t_hi, t_lo));
        tb = min(tb, max(t_hi, t_lo));
        if (ta >= tb) {
            continue;
        }
        var flat = -1.0;
        if (on_water) {
            flat = first.t * vpm;
        }
        let top_level = WAVE_PYRAMID - 1;
        // The walk starts at the squares the ray's way from the highest
        // surface to the lowest about spans, not at the map's one.
        let run = min(tb - ta, (wave_key_hi(top, base) - wave_key_lo(top, base)) * abs(inv.y)) * max(abs(d.x), abs(d.z));
        var lvl = clamp(i32(ceil(log2(max(run, 1.0)))) - 1, 0, top_level);
        var t = ta;
        for (var k = 0u; k < WAVE_STEPS; k++) {
            if (t >= tb) {
                break;
            }
            steps++;
            let q = (a + d * t).xz;
            // The column the ray is in, a point on a column's side counted
            // in the one it moves into.
            let cl = select(ceil(q) - 1.0, floor(q), pos);
            if (lvl < 0) {
                // A column.
                let c = vec2<i32>(cl) + origin.xz;
                let te = min(min_component(vec3<f32>((cl + select(vec2<f32>(0.0), vec2<f32>(1.0), pos) - a.xz) * inv.xz, 1e30)), tb);
                let y = a.y + d.y * t;
                let v = wave_at(li, c);
                if ((v & WAVE_WET) != 0u) {
                    let v10 = wave_at(li, c + vec2<i32>(1, 0));
                    let v01 = wave_at(li, c + vec2<i32>(0, 1));
                    let v11 = wave_at(li, c + vec2<i32>(1, 1));
                    let h0 = wave_height(v, base);
                    let h = vec4<f32>(h0, wave_height_or(v10, base, h0), wave_height_or(v01, base, h0),
                        wave_height_or(v11, base, h0));
                    let f_in = clamp(q - cl, vec2<f32>(0.0), vec2<f32>(1.0));
                    let f_out = clamp((a + d * te).xz - cl, vec2<f32>(0.0), vec2<f32>(1.0));
                    let g_in = y - wave_patch(h, f_in);
                    let g_out = a.y + d.y * te - wave_patch(h, f_out);
                    if (g_in < -WAVE_ON) {
                        if (under) {
                            under = g_out < 0.0;
                        } else {
                            // Into the water's side: a crest's, over the
                            // flat surface, or the body's own.
                            let rest = columns_surface_from(textureLoad(wave_rest, wave_texel(c), li, 0).x, base);
                            var u = vec3<i32>(c.x, i32(floor(y)) + base, c.y);
                            var m = material_at(li, vec3<i32>(c.x, min(u.y, rest + base - 1), c.y));
                            if ((materials[m].flags & FLAG_LIQUID) != 0u) {
                                let n = wave_entry(cl, a, d, inv);
                                out.h = Hit(true, t / vpm, n, m, li, u, first.iterations + steps, OBJECT_NONE);
                                out.normal = vec3<f32>(n);
                                return out;
                            }
                        }
                    } else {
                        under = false;
                        var s = 0.0;
                        if (g_in > 0.0) {
                            let t_mid = 0.5 * (t + te);
                            let f_mid = clamp((a + d * t_mid).xz - cl, vec2<f32>(0.0), vec2<f32>(1.0));
                            s = wave_first_root(g_in, a.y + d.y * t_mid - wave_patch(h, f_mid), g_out);
                        }
                        if (s >= 0.0) {
                            let th = t + (te - t) * s;
                            let p = a + d * th;
                            let f = clamp(p.xz - cl, vec2<f32>(0.0), vec2<f32>(1.0));
                            let rest = columns_surface_from(textureLoad(wave_rest, wave_texel(c), li, 0).x, base);
                            var m = material_at(li, vec3<i32>(c.x, rest + base - 1, c.y));
                            if ((materials[m].flags & FLAG_LIQUID) == 0u) {
                                m = u_water.liquid;
                            }
                            let u = vec3<i32>(c.x, i32(floor(p.y - WAVE_EPS)) + base, c.y);
                            out.h = Hit(true, th / vpm, vec3<i32>(0, 1, 0), m, li, u, first.iterations + steps, OBJECT_NONE);
                            var slope = wave_gradient(li, c, h, f, base);
                            var deep = max(f32(rest) - p.y, 0.0);
                            if (li + 1u == u_water.wave_levels) {
                                // The last level's waves come down to
                                // flat water: its shading keeps them.
                                let reach = l.max_trace_distance;
                                let fade = clamp((reach - th / vpm) / (WAVE_FADE * reach), 0.0, 1.0);
                                if (fade < 1.0) {
                                    let far = wave_far(o, d, th / vpm, li, c);
                                    slope += (1.0 - fade) * far.xy;
                                    deep += (1.0 - fade) * max(-far.z, 0.0);
                                }
                            }
                            out.normal = normalize(vec3<f32>(-slope.x, 1.0, -slope.y));
                            out.curved = true;
                            out.trough = trough_steps(deep);
                            let white = wave_patch(vec4<f32>(wave_foam(v), wave_foam(v10), wave_foam(v01), wave_foam(v11)), f);
                            out.foam = WAVE_CREST_FOAM * smoothstep(WAVE_FOAM_EDGE.x, WAVE_FOAM_EDGE.y, white);
                            return out;
                        }
                    }
                } else {
                    under = false;
                    if (flat >= 0.0 && t > flat) {
                        // In a trough, out of the water: the world's
                        // voxel here (the bed, or water under a cover).
                        let u = vec3<i32>(c.x, i32(floor(y)) + base, c.y);
                        let m = material_at(li, u);
                        if (m != 0u) {
                            let n = wave_entry(cl, a, d, inv);
                            out.h = Hit(true, t / vpm, n, m, li, u, first.iterations + steps, OBJECT_NONE);
                            out.normal = vec3<f32>(n);
                            return out;
                        }
                    }
                }
                t = te + WAVE_EPS;
                lvl = 0;
                continue;
            }
            // A square of the pyramid: pass it when the ray stays over
            // its highest corner or under its lowest (in a trough only a
            // square that is all water), else look at its quarters.
            let shift = u32(lvl + 1);
            let side = f32(1 << shift);
            let s = (vec2<i32>(cl) + origin.xz) >> vec2<u32>(shift);
            let sl = vec2<f32>((s << vec2<u32>(shift)) - origin.xz);
            let tx = min(min_component(vec3<f32>((sl + select(vec2<f32>(0.0), vec2<f32>(side), pos) - a.xz) * inv.xz, 1e30)), tb);
            let key = textureLoad(wave_max, s & vec2<i32>((WAVE_MAP_SIZE >> shift) - 1), li, lvl).x;
            let y0 = a.y + d.y * t;
            let y1 = a.y + d.y * tx;
            let trough = flat >= 0.0 && tx > flat;
            var skip = !trough;
            if (key != 0u) {
                skip = !(trough && (key & WAVE_KEY_DRY) != 0u)
                    && (min(y0, y1) >= wave_key_hi(key, base) || max(y0, y1) < wave_key_lo(key, base) - WAVE_ON);
            }
            if (skip) {
                t = tx + WAVE_EPS;
                lvl = min(lvl + 1, top_level);
            } else {
                lvl -= 1;
            }
        }
    }
    if (on_water && first.normal.y > 0) {
        // Flat water past the wave maps: shaded as the waves would be.
        let far = wave_far(o, d, first.t, first.level, first.voxel.xz);
        if (any(far != vec4<f32>(0.0))) {
            out.normal = normalize(vec3<f32>(-far.x, 1.0, -far.y));
            out.curved = true;
            out.trough = trough_steps(max(-far.z, 0.0));
            out.foam = WAVE_CREST_FOAM * smoothstep(WAVE_FOAM_EDGE.x, WAVE_FOAM_EDGE.y, far.w);
        }
    }
    return out;
}
