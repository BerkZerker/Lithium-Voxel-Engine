// translucent.wgsl: how the camera sees translucent surfaces (water-math
// §15, lighting-math "Translucent optics"): water, glass, ice and stained glass, each by
// its material's optics (GpuMaterial tint, absorption, ior, reflectance).
// Included by lighting.wgsl after cache.wgsl and, like it, knows no world
// structure: it calls trace functions and reads the translucency sums
// trace.wgsl keeps per ray. Only pipelines built with TRACE_TRANSLUCENT
// reach it.
//
// A translucent pixel's light, all of it written to the direct texture
// (its G-buffer albedo is 1 and its indirect 0):
//
//   L = F L_refl + (1 - F) (T L_trans + (1 - T_s) C_body E_amb)
//
// (on a liquid, L_trans is lit 1 + shallow e^(-d / SHALLOW_METRES)
// times over a transmitted path of d metres, brightening shallow beds)
// and, on a voxel of moving water, foam over it (and its transmitted ray
// crosses moving water from the surface to what it hits, which the world
// does not hold):
//
//   L' = mix(L, C_foam (E_sun + E_sky(n)), foam)
//
// with the sun through a shadow ray from the voxel's face and the sky's
// ambient on that face (foam: G-buffer albedo alpha, 1 - foam).
//
// F: Schlick Fresnel with F0 = reflectance; L_refl: one reflection ray
// (sky with the sun disc on a miss, the sun and sky ambient at a hit);
// L_trans: one transmitted ray crossing translucent voxels: refracted by
// Snell's law for liquids, straight through solids (a pane bends light in
// and out again; the thin-slab approximation); the light at its hit is the
// hit's own sun shadow ray (crossing translucent voxels too, so a lake bed
// gets attenuated sunlight and a floor behind stained glass coloured
// light) plus the cache's indirect light; T = exp(-optical depth) of the
// transmitted ray (absorption, scattering and tint of everything it
// crossed); the last term is single scattering of ambient light by the
// medium: T_s = exp(-sigma_s d) over the ray's path d inside translucent
// voxels with the surface material's scattering sigma_s and body colour
// C_body (water's milky blue-teal; zero for clear glass, which scatters
// nothing).

// Most light a reflection carries, as luminance: a sun glint stays a
// glint instead of a firefly that takes many frames to fade.
const MAX_REFLECTION_LUMINANCE: f32 = 64.0;
// Depth scale of a liquid's shallow-bed gain (metres along the
// transmitted ray; Rust twin: GpuMaterial::shallow's doc).
const SHALLOW_METRES: f32 = 1.4;
// Longest transmitted ray (metres): past it the water is opaque anyway.
const TRANSMIT_DISTANCE: f32 = 96.0;
// Optical depth of water a still surface's side face looks into (a
// wave's side; e^-4: under 2 % of what lies beyond shows): it looks
// across the water's body, not down to its bed, so its transmitted ray
// is not traced.
const TRANSMIT_DEPTH: f32 = 4.0;
// The least cosine between the view and still water's surface under the
// waves (a smooth normal between the map's corners can turn a little past
// the view at a crest's edge), and the least rise of its reflection: a
// face turned further down mirrors the horizon.
const WAVE_GRAZE: f32 = 0.02;
// How far round a wave's face the sun's light wraps: a face turned away
// from the sun still takes some in (light scattered through the crest).
const WAVE_SUN_WRAP: f32 = 0.25;
// Longest reflection ray (metres; trace_view's coarse levels far out
// keep long rays as cheap as the camera's own).
const REFLECT_DISTANCE: f32 = 2048.0;

// Whether the last translucent_light_at with its own sun ray saw the
// sun (0 or 1; 1 when it did not trace one): the water above a shaded
// bed is shaded too, so its scattered light drops the sun (so canopy
// shadows show on water), unless the surface above it sees the sun
// (shade cast by the bed's own steps).
var<private> translucent_sun_seen: f32 = 1.0;
// Whether the last translucent_light_at point saw any of the sun (its
// own shadow ray; 0 or 1).
var<private> translucent_hit_sun: f32 = 1.0;

// Where the water above a bed looks for the sun when the bed's own sun
// ray is stopped: from the surface, `test` false for none.
struct Canopy {
    test: bool,
    origin: vec3<f32>,
    n: vec3<f32>,
    level: u32,
    material: u32,
}
// A function, not a `const`: naga writes a struct constant with vec3
// members as a program-scope packed value, which Metal can only build
// with a global constructor (rejected: "llvm.global_ctors").
fn no_canopy() -> Canopy {
    return Canopy(false, vec3<f32>(0.0), vec3<f32>(0.0), 0u, 0u);
}

// Schlick's approximation of the Fresnel reflectance at incidence cosine
// `cos_i` for normal reflectance `f0`.
fn fresnel_schlick(f0: f32, cos_i: f32) -> f32 {
    let k = 1.0 - clamp(cos_i, 0.0, 1.0);
    let k2 = k * k;
    return f0 + (1.0 - f0) * k2 * k2 * k;
}

// The axis-aligned face normal closest to shading normal `n` (an
// object's face turns with it).
fn face_normal(n: vec3<f32>) -> vec3<f32> {
    let a = abs(n);
    if (a.x >= a.y && a.x >= a.z) {
        return vec3<f32>(sign(n.x), 0.0, 0.0);
    }
    if (a.y >= a.z) {
        return vec3<f32>(0.0, sign(n.y), 0.0);
    }
    return vec3<f32>(0.0, 0.0, sign(n.z));
}

// Light per unit albedo (direct + indirect) arriving at point `hp` of
// hit `h` with world normal `hn`: the sky ambient estimate bounce hits
// use, and the sun through a shadow ray of its own towards jittered sun
// point `sun_u` (sharp shadows on a lake bed, crossing the water above
// it) times `sun_gain` (a bed's caustics, caustics.wgsl). `sun_ray`: the
// ray that looks for the sun this pixel sees through the surface; when it
// is stopped, `canopy`'s ray decides translucent_sun_seen. Both rays go
// through one sun_light call site (a second call site significantly
// increased register pressure in the lighting pass).
fn translucent_light_at(hp: vec3<f32>, hn: vec3<f32>, h: Hit, sun_u: vec2<f32>, sun_ray: bool, sun_gain: vec3<f32>, canopy: Canopy) -> vec3<f32> {
    let indirect = sky_ambient(hn) * unknown_openness();
    var o = hp + hn * (SPAWN_OFFSET_VOXELS * lod_voxel_size(h.level));
    var n = hn;
    var level = h.level;
    var material = h.material;
    var direct = vec3<f32>(0.0);
    for (var i = 0u; i < 2u; i++) {
        let lit = sun_light(o, n, level, sun_u, INF, SUN_SEGMENT_VOXELS, material);
        if (i == 1u) {
            translucent_sun_seen = select(0.0, 1.0, any(lit > vec3<f32>(0.0)));
            break;
        }
        direct = lit;
        translucent_hit_sun = select(0.0, 1.0, any(direct > vec3<f32>(0.0)));
        if (!sun_ray || dot(hn, u_frame.sun_dir) <= 0.0) {
            break;
        }
        translucent_sun_seen = select(0.0, 1.0, any(direct > vec3<f32>(0.0)));
        if (translucent_sun_seen != 0.0 || !canopy.test) {
            break;
        }
        o = canopy.origin;
        n = canopy.n;
        level = canopy.level;
        material = canopy.material;
    }
    return direct * sun_gain + indirect;
}

// Light (radiance) leaving hit `w` (water_view.wgsl view_water) of a
// secondary ray from `o` along `d`: translucent_light_at times the hit's
// albedo, plus its emission. Water met from outside is shaded as water
// without a further ray (water_view.wgsl view_water_light).
fn translucent_hit_light(o: vec3<f32>, d: vec3<f32>, w: ViewWater, sun_u: vec2<f32>, sun_ray: bool) -> vec3<f32> {
    let h = w.h;
    var hn = hit_world_normal(h);
    if (w.water) {
        hn = w.normal;
    }
    let albedo = surface_albedo(h.material, h.voxel, h.level);
    let unit = translucent_light_at(o + d * h.t, hn, h, sun_u, sun_ray, vec3<f32>(1.0), no_canopy());
    var light = albedo * unit + materials[h.material].emission;
    if (w.water) {
        let m = materials[h.material];
        light = view_water_light(d, hn, m, w.foam, light, m.foam * unit);
    }
    return light;
}

// The light of translucent pixel `pixel`: G-buffer surface `s` (its
// origin pushed off the surface along the shading normal), material `m`,
// camera ray direction `v`.
fn shade_translucent(pixel: vec2<u32>, s: Surface, m: GpuMaterial, v: vec3<f32>) -> vec3<f32> {
    // Albedo alpha below zero: the camera is inside this medium and the
    // pixel is where its view leaves it (primary.wgsl): the ray comes
    // from inside, the reflection stays in the medium.
    let raw_alpha = textureLoad(g_albedo, pixel, 0).a;
    // A point of the surface in a wave's trough (primary.wgsl): the water
    // over it that the world holds and the view sees as air, level
    // voxels, in the albedo's alpha as TROUGH_ALBEDO_ALPHA per step
    // (common.wgsl trough_steps).
    let troughs = select(0.0, floor(raw_alpha / TROUGH_ALBEDO_ALPHA), raw_alpha >= TROUGH_ALBEDO_ALPHA);
    let alpha = raw_alpha - troughs * TROUGH_ALBEDO_ALPHA;
    let from_inside = alpha < 0.0;
    // Moving water: the columns' water is not in the world, so
    // the transmitted ray's trace crosses none of it.
    let moving = alpha >= MOVING_ALBEDO_ALPHA;
    // On moving water the steps are not a trough: a fall's piece gives
    // how far the view runs through it (level 0 voxels; 0 on a surface).
    let trough = select(trough_depth(troughs), 0.0, moving);
    let through = select(0.0, trough_depth(troughs) * lod_voxel_size(0u), moving);
    let liquid = (m.flags & FLAG_LIQUID) != 0u;
    // Still water (water_waves.wgsl) and moving water's surface
    // (water_moving.wgsl; its sides are level faces): the G-buffer's
    // normal is the surface's own, not a voxel face's.
    let wavy = liquid && !from_inside && s.level < min(u_world.level_count, WAVE_LEVELS)
        && (!moving || s.n.y > 0.1);
    var n = s.n;
    if (wavy) {
        n = normalize(n - v * max(WAVE_GRAZE - dot(-v, n), 0.0));
    }
    var cos_i = dot(-v, n);
    var inside = false;
    if (cos_i < 0.0) {
        // The back of the surface: shade the side the ray comes from.
        n = -n;
        cos_i = -cos_i;
        inside = true;
    }
    let in_medium = inside != from_inside;
    // The face the rays start from: under the waves the surface itself.
    var ng = face_normal(n);
    if (wavy) {
        ng = n;
    }
    let off = SPAWN_OFFSET_VOXELS * lod_voxel_size(s.level);
    let p = s.origin - s.n * off;
    var f = fresnel_schlick(m.reflectance, cos_i);

    // Transmitted ray: liquids refract by Snell's law with their ior;
    // from inside, the surface is Snell's window, the sky and clouds
    // squeezed into a 97 degree cone with total internal reflection
    // around it. Glass goes straight through.
    var t_dir = v;
    if ((m.flags & FLAG_LIQUID) != 0u) {
        let eta = select(1.0 / m.ior, m.ior, in_medium);
        t_dir = refract(v, n, eta);
        if (all(t_dir == vec3<f32>(0.0))) {
            // Total internal reflection.
            f = 1.0;
        }
    }
    var l_trans = vec3<f32>(0.0);
    var tr = vec3<f32>(1.0);
    var path = 0.0;
    // Foam of a moving water voxel (water-math §15a; primary.wgsl writes
    // 1 - foam into the albedo's alpha). Mostly white water (at least
    // half foam) is lit on the voxel's own face, the sky and the sun
    // with a shadow ray, in place of the transmitted ray (one sun ray
    // call site: registers); thinner foam by the sky and the unshadowed
    // sun on that face.
    let foam = select(1.0 - alpha + select(0.0, MOVING_ALBEDO_ALPHA, moving), 0.0, from_inside);
    let white = foam >= 0.5;
    var l_foam = vec3<f32>(0.0);
    var opaque = false;
    if (f < 1.0 || white) {
        var ht: Hit;
        // Through glass: the water beyond as the view would see it
        // (water_view.wgsl).
        var wt: ViewWater;
        var entry: LiquidEntry;
        let o = p - ng * off;
        var hp = s.origin;
        var hn = ng;
        if (white) {
            ht = Hit(true, 0.0, vec3<i32>(face_normal(ng)), s.material, s.level, level0_voxel_at(o), 0u, OBJECT_NONE);
        } else if (liquid && !moving && !from_inside && ng.y <= 0.5) {
            // A wave's side: its own water, too deep for anything beyond
            // to show.
            ht.hit = false;
            path = TRANSMIT_DEPTH / max(min_component(material_extinction(m)), 1e-3);
            tr = exp(-material_extinction(m) * path);
            opaque = true;
        } else {
            // Still water seen from above is traced only so deep
            // (look.toml [water] depth_cutoff_voxels, a depth below the
            // surface): past it the water keeps the colour it has there
            // instead of darkening on. A depth, not a path: a shallow
            // bed seen at a grazing angle is still traced.
            let depth = select(0.0, u_frame.look.water_cutoff, liquid && !moving && !from_inside);
            let cut = select(0.0, min(depth / max(-t_dir.y, 1e-3), TRANSMIT_DISTANCE), depth > 0.0);
            trace_translucent_begin(true);
            ht = trace_view(o, t_dir, select(TRANSMIT_DISTANCE, cut, cut > 0.0), s.level);
            tr = trace_transmittance();
            path = trace_translucent_t;
            entry = liquid_entry();
            trace_translucent_begin(false);
            if (!liquid) {
                wt = view_water(o, t_dir, ht);
                ht = wt.h;
            }
            if (!ht.hit && cut > 0.0 && path >= 0.5 * cut) {
                // The water goes on past the cut: nothing deeper shows.
                opaque = true;
            }
            if (through > 0.0) {
                // A piece of falling water: the view crosses that sheet
                // and no more of it, whatever lies behind (otherwise a
                // fall's clear streaks would be tinted by all the air to
                // the cliff behind them).
                tr *= exp(-material_extinction(m) * through);
                path += through;
            } else if (ht.hit && (moving || (liquid && !from_inside))) {
                // A moving surface stands on its own water down to the
                // floor (a column span draws from its floor up): what the
                // ray crossed outside the world's translucent voxels is
                // that water, so it is lit like a still lake of that depth
                // (otherwise a woken pond shows its bed as if drained).
                // The same holds for a still surface's ray that runs on
                // under moving water beside it (avoiding a seam along a
                // woken tile's edge) and for a wave's crest, a voxel the
                // world holds as air.
                let d = max(ht.t - path, 0.0);
                tr *= exp(-material_extinction(m) * d);
                path += d;
            }
            hp = o + t_dir * ht.t;
            hn = hit_world_normal(ht);
            if (wt.water) {
                hn = wt.normal;
            }
        }
        if (ht.hit) {
            // A bed seen through the surface takes the caustics of the
            // water above it (caustics.wgsl).
            var gain = vec3<f32>(1.0);
            if (!white && !from_inside && (m.flags & FLAG_LIQUID) != 0u) {
                gain = vec3<f32>(caustic_gain(hp, s.origin.y - hp.y, hn));
                if (moving && through == 0.0) {
                    // The sun on a bed under moving water crosses that
                    // water, which the world holds as air: dimmed by the
                    // depth over the bed along the sun (beds darken,
                    // falls cast no shadow).
                    let deep = max(s.origin.y - hp.y, 0.0) / max(u_frame.sun_dir.y, 0.1);
                    gain *= exp(-material_extinction(m) * deep);
                }
            }
            let canopy = Canopy(!white && !from_inside, p + ng * (2.0 * off), ng, s.level, s.material);
            let unit = translucent_light_at(hp, hn, ht, sample2(pixel, 0u), true, gain, canopy);
            if (white) {
                l_foam = m.foam * unit;
                if (liquid && !moving) {
                    // A wave's white water: a froth of bubbles scatters
                    // light many times over and gives back more than a
                    // lit face, so it reads white over the reflective
                    // sea around it (look.toml [water.waves] foam_light).
                    l_foam *= u_frame.look.wave_foam_light;
                }
            } else {
                l_trans = surface_albedo(ht.material, ht.voxel, ht.level) * unit + materials[ht.material].emission;
                if (wt.water) {
                    let mw = materials[ht.material];
                    l_trans = view_water_light(t_dir, hn, mw, wt.foam, l_trans, mw.foam * unit);
                }
                if (!from_inside) {
                    // A shallow bed is lit more: the sunlight a rippled
                    // surface focuses on it (GpuMaterial shallow).
                    l_trans *= 1.0 + m.shallow * exp(-path / SHALLOW_METRES);
                }
            }
        } else if (!opaque) {
            l_trans = sky_radiance_clouded(t_dir);
        }
        if (!liquid) {
            // Glass: still water its ray crossed shows its surface, and
            // the pane's own share of the path ends there.
            let sun = select(1.0, translucent_hit_sun, ht.hit);
            l_trans = view_through(o, t_dir, entry, select(INF, ht.t, ht.hit), l_trans, sun);
            tr = vec3<f32>(1.0);
            if (entry.t >= 0.0) {
                path = entry.before.w;
            }
        }
    }
    if (foam > 0.0 && !white) {
        // A wave's side wraps the sun round (a whitecap scatters it).
        let lit = select(max(dot(ng, u_frame.sun_dir), 0.0), 0.5 + 0.5 * dot(ng, u_frame.sun_dir), ng.y < 0.5 && !moving);
        let sun = u_frame.sun_color * (u_frame.sun_intensity * lit);
        l_foam = m.foam * (sky_ambient(ng) + sun);
    }

    // Reflected ray: stops at anything, translucent surfaces included;
    // from inside it crosses the medium it stays in.
    var r = reflect(v, n);
    if (wavy && r.y < WAVE_GRAZE) {
        // A face turned so far from the view that its mirror image would
        // dive into the water shows the horizon.
        r = normalize(vec3<f32>(r.x, WAVE_GRAZE, r.z));
    }
    var ro = p + ng * off;
    if (trough > 0.0 && r.y > 0.0) {
        // In a trough the world holds water the view sees as air: the
        // reflection starts where it rises out of it.
        ro += r * (trough * lod_voxel_size(s.level) / r.y);
    }
    var l_refl = vec3<f32>(0.0);
    trace_translucent_begin(from_inside);
    let hr = trace_view(ro, r, REFLECT_DISTANCE, s.level);
    let tr_r = trace_transmittance();
    let path_r = trace_translucent_t;
    trace_translucent_begin(false);
    // The water it meets, as the view would see it there (from inside
    // the ray stays in its medium).
    var wr = ViewWater(hr, false, vec3<f32>(0.0, 1.0, 0.0), 0.0);
    if (!from_inside) {
        wr = view_water(ro, r, hr);
    }
    if (wr.h.hit) {
        l_refl = translucent_hit_light(ro, r, wr, sample2(pixel, 3u), false);
    } else {
        l_refl = sky_radiance_clouded(r);
    }
    let lum = luminance(l_refl);
    if (lum > MAX_REFLECTION_LUMINANCE) {
        l_refl *= MAX_REFLECTION_LUMINANCE / lum;
    }

    // Single scattering of the ambient light by the medium. The sun
    // term carries no cosine: a low sun lights less of the surface per
    // area but crosses more water per metre of depth, so the light the
    // medium scatters is the sun's full irradiance while it is above the
    // horizon (water-math §15).
    let sun_up = u_frame.sun_color * (u_frame.sun_intensity * step(0.0, u_frame.sun_dir.y) * translucent_sun_seen);
    var e_amb = sky_ambient(vec3<f32>(0.0, 1.0, 0.0)) + sun_up;
    if (wavy) {
        // The sun on the wave's face: one turned to the sun takes more
        // of it in.
        let sun = u_frame.sun_dir;
        let facing = clamp((dot(n, sun) + WAVE_SUN_WRAP) / (max(sun.y, 0.0) + WAVE_SUN_WRAP), 0.0, 2.5);
        // A trough is darker: the swells around hide the low sky it
        // would mirror and shade its water.
        let low = exp(-u_frame.look.wave_trough * trough * lod_voxel_size(s.level));
        e_amb = (sky_ambient(vec3<f32>(0.0, 1.0, 0.0)) + sun_up * facing) * low;
        l_refl *= low;
    }
    let ts = exp(-m.scattering * path);
    let l_in = m.body * e_amb * (vec3<f32>(1.0) - ts);
    if (from_inside) {
        l_refl = tr_r * l_refl + m.body * e_amb * (vec3<f32>(1.0) - exp(-m.scattering * path_r));
    }
    let l = f * l_refl + (1.0 - f) * (tr * l_trans + l_in);
    if (foam <= 0.0) {
        return l;
    }
    return mix(l, l_foam, foam);
}
