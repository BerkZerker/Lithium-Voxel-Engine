// emissive.wgsl: ReSTIR DI for emissive voxels (Bitterli et al. 2020,
// Wyman and Panteleev 2021; lighting-math "ReSTIR weights").
//
// The light list (Rust: lithium_render::lights) holds the emissive voxels
// of the level 0 window with an open face, and their draw weights (power
// and nearness to the camera). Entry `emissive_presample` (one thread per
// subset entry) draws LightParams.subsets subsets of
// LightParams.subset_size lights by it.
// Entry `emissive_di` (one thread per pixel): every 8x8 tile reads one
// subset; the pixel draws LightParams.candidates lights from it, a random
// open face of each and a point on the face, and keeps one by resampled
// importance sampling with the unshadowed contribution as target; merges
// it with its reservoir of last frame (motion vectors, geometry test, M
// clamped to DI_TEMPORAL_M); traces one shadow ray to the chosen point,
// crossing translucent voxels and taking their tint, and writes the light
// per unit albedo to its own texture, which the temporal pass adds to the
// direct light. An occluded sample is not carried to the next frame
// (visibility reuse).
//
// A pixel of a dynamic object, or of a static face whose bake a mover
// drops, runs in face mode: it shades its voxel face's centre with the
// face's random numbers and light subset, and merges the reservoir stored
// at the pixel where the face's centre was last frame, so every pixel of
// the face computes the same light.
//
// A FLAG_FLAME light (a torch's head) is a glowing volume, not a lit
// surface: its point lies anywhere inside the voxel, it shines equally in
// every direction (a quarter of a face's radiance times the surface's
// cosine: the same flux as its open faces), and its shadow ray passes the
// other flame voxels, so the whole head lights the scene and the stick
// under it throws a soft shadow.
//
// Entry `cache_emissive` gives the light pages' samples the same
// next-event estimate: one light of the list per queued sample, so baked
// faces near a lamp learn its light smoothly instead of from the rare
// bounce rays that hit it.
//
// Knows no world structure: trace functions and the level 0 window's
// placement in WorldUniform only. Bind group 2: Rust twin
// lithium_render::passes::emissive.

#include "common.wgsl"
#include "trace.wgsl"
#include "secondary.wgsl"
#include "frame.wgsl"
#include "cache.wgsl"
#include "cache_sample.wgsl"
#include "light_sway.wgsl"
#include "voxel_face.wgsl"
#include "light_list.wgsl"

override WG_X: u32 = 8u;
override WG_Y: u32 = 8u;

// Largest M a reservoir carries to the next frame, and the most frames a
// sample lives (a lamp that went out stops lighting within that).
const DI_TEMPORAL_M: f32 = 20.0;
const DI_MAX_AGE: u32 = 30u;
// Share of a pixel's candidates that are the held light where it reaches
// and the list's lights still add light: every other one, so the
// candidate count (LightParams.candidates) must be even.
const HELD_PICK: f32 = 0.5;
// Squared distances below this many squared level 0 voxels count as
// that (a lamp face touching the surface would otherwise be a firefly).
const DI_MIN_DIST2_VOXELS: f32 = 1.0;

// Rust twin: lithium_render::passes::emissive::DiReservoir (24 bytes).
struct DiReservoir {
    vx: i32,
    vy: i32,
    vz: i32,
    // Material (8 bits), face (3), u (10), v (10) on the face; a flame's
    // "face" is its depth slot (of 8) inside the voxel.
    packed: u32,
    w: f32,
    // M (low 16 bits) and age in frames (high 16 bits).
    m_age: u32,
}

@group(2) @binding(0) var em_depth: texture_2d<f32>;
@group(2) @binding(1) var em_normal_material: texture_2d<u32>;
@group(2) @binding(2) var em_motion: texture_2d<f32>;
// Last frame's geometry (denoise.wgsl's geometry texels).
@group(2) @binding(3) var em_prev_geometry: texture_2d<u32>;
// Emitted light per unit albedo (Rust: gbuffer::LIGHT_FORMAT).
@group(2) @binding(4) var em_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(5) var<storage, read> lights: array<GpuLight>;
// Per light: its cumulative draw weight and its own
// (lights::LightList::draw). This buffer and `lights` hold two lists of
// lights::MAX_LIGHTS, the live one from u_lights.light_base.
@group(2) @binding(6) var<storage, read> light_draw: array<vec2<f32>>;
// Per subset entry: the light's index (the held light: count) and its
// draw probability's bits, so a candidate's pdf is read with its index
// (a lookup in light_draw per candidate cost 0.08 ms).
@group(2) @binding(7) var<storage, read_write> light_subsets: array<vec2<u32>>;
@group(2) @binding(8) var<uniform> u_lights: LightParams;
@group(2) @binding(9) var<storage, read> di_prev: array<DiReservoir>;
@group(2) @binding(10) var<storage, read_write> di_cur: array<DiReservoir>;

// The list light at draw `u` in [0, 1): a binary search of the live
// list's cumulative draw weights.
fn draw_light(u: f32) -> u32 {
    let base = u_lights.light_base;
    let goal = u * u_lights.draw_total;
    var lo = 0u;
    var hi = u_lights.count - 1u;
    while (lo < hi) {
        let mid = (lo + hi) / 2u;
        if (light_draw[base + mid].x > goal) {
            hi = mid;
        } else {
            lo = mid + 1u;
        }
    }
    return lo;
}

// The probability the draw picks list light `i`.
fn light_prob(i: u32) -> f32 {
    return light_draw[u_lights.light_base + i].y / u_lights.draw_total;
}

// Entry `emissive_presample`: subset entry gid.x is a light drawn by
// the list's draw (draw_light).
@compute @workgroup_size(64)
fn emissive_presample(@builtin(global_invocation_id) gid: vec3<u32>) {
    let total = u_lights.subsets * u_lights.subset_size;
    if (gid.x >= total || (u_lights.count == 0u && u_lights.held_material == 0u)) {
        return;
    }
    var rng = pcg_hash(gid.x ^ pcg_hash(u_frame.frame * 7919u + 13u));
    var u = rand(&rng);
    // The held light by its share of the power (index `count`), the
    // list by its cumulative draw in the rest (held_share 0: exactly the
    // list's draw).
    if (u < u_lights.held_share) {
        light_subsets[gid.x] = vec2<u32>(u_lights.count, 0u);
        return;
    }
    u = (u - u_lights.held_share) / (1.0 - u_lights.held_share);
    let i = draw_light(u);
    light_subsets[gid.x] = vec2<u32>(i, bitcast<u32>(light_prob(i)));
}

fn pack_sample(s: LightSample) -> u32 {
    let q = vec2<u32>(clamp(s.uv, vec2<f32>(0.0), vec2<f32>(1.0)) * 1023.0 + 0.5);
    return s.material | (s.face << 8u) | (q.x << 11u) | (q.y << 21u);
}

fn unpack_sample(r: DiReservoir) -> LightSample {
    var s: LightSample;
    s.voxel = vec3<i32>(r.vx, r.vy, r.vz);
    s.material = r.packed & 0xFFu;
    s.face = (r.packed >> 8u) & 7u;
    s.uv = vec2<f32>(vec2<u32>((r.packed >> 11u) & 1023u, (r.packed >> 21u) & 1023u)) / 1023.0;
    return s;
}

// Unshadowed contribution (per unit albedo, times pi) of sample `s` at
// surface point `x` with normal `n`: rgb, and its luminance in w.
fn contribution(s: LightSample, x: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    return contribution_flicker(s, x, n, true);
}

// contribution, with the flicker only when `flick` (the light store bakes
// its light without, and applies its dominant emitter's when read).
fn contribution_flicker(s: LightSample, x: vec3<f32>, n: vec3<f32>, flick: bool) -> vec4<f32> {
    let lp = light_point(s);
    if (!lp.ok) {
        return vec4<f32>(0.0);
    }
    let d = lp.p - x;
    if (s.voxel.x == HELD_VOXEL && dot(d, d) > u_lights.held_range * u_lights.held_range) {
        return vec4<f32>(0.0);
    }
    let vs = lod_voxel_size(0u);
    // A flame's light comes from a glow (flame_local) of radius 0.5 +
    // flame_glow voxels: nothing is nearer to it than that radius (else a
    // wall beside a torch gathers several times the light a surface
    // touching a glowing volume can).
    let r = select(1.0, 0.5 + u_lights.flame_glow, is_flame(s));
    // Past LightParams.range a list light lights no surface: uses the
    // fog's window, (1 - (d / range)^4)^2.
    var window = 1.0;
    if (s.voxel.x != HELD_VOXEL && u_lights.range > 0.0) {
        let q = dot(d, d) / (u_lights.range * u_lights.range);
        if (q >= 1.0) {
            return vec4<f32>(0.0);
        }
        window = (1.0 - q * q) * (1.0 - q * q);
    }
    let d2 = max(dot(d, d), max(DI_MIN_DIST2_VOXELS, r * r) * vs * vs);
    let dir = d * inverseSqrt(max(dot(d, d), 1e-12));
    // A face is Lambertian; a flame shines a quarter of that radiance
    // in every direction (the mean projected area of a convex body is a
    // quarter of its surface: the same flux).
    let emit = select(max(-dot(lp.n, dir), 0.0), 0.25, is_flame(s));
    let g = max(dot(n, dir), 0.0) * emit / d2;
    var c = materials[s.material].emission * (g * window);
    if (flick && (materials[s.material].flags & FLAG_FLICKER) != 0u) {
        c *= flicker(s);
    }
    return vec4<f32>(c, luminance(c));
}

struct Reservoir {
    s: LightSample,
    w_sum: f32,
    m: f32,
    age: u32,
}

fn stream(r: ptr<function, Reservoir>, s: LightSample, w: f32, m: f32, age: u32, rng: ptr<function, u32>) {
    (*r).w_sum += w;
    (*r).m += m;
    if (w > 0.0 && rand(rng) * (*r).w_sum < w) {
        (*r).s = s;
        (*r).age = age;
    }
}

fn store(index: u32, s: LightSample, w: f32, m: f32, age: u32) {
    var r: DiReservoir;
    r.vx = s.voxel.x;
    r.vy = s.voxel.y;
    r.vz = s.voxel.z;
    r.packed = pack_sample(s);
    r.w = w;
    r.m_age = u32(clamp(m, 0.0, 65535.0)) | (min(age, 65535u) << 16u);
    di_cur[index] = r;
}

// Whether the segment from `a` to `a + 1 / inv` crosses dynamic object
// `j`'s box padded by LPAGE_MOVER_PAD.
fn mover_crosses(a: vec3<f32>, inv: vec3<f32>, j: u32) -> bool {
    let lo = (objects[j].world_min - vec3<f32>(LPAGE_MOVER_PAD) - a) * inv;
    let hi = (objects[j].world_max + vec3<f32>(LPAGE_MOVER_PAD) - a) * inv;
    let t0 = max(max_component(min(lo, hi)), 0.0);
    let t1 = min(min_component(max(lo, hi)), 1.0);
    return t0 <= t1;
}

// Cluster `cl`'s light at face centre `c` (normal `n`), unshadowed and
// steady, in the units of a face's baked light: contribution() summed
// over its open faces, as if they all sat at its centre, over pi (the
// bake's weight, cache_emissive).
fn cluster_light(cl: LightCluster, c: vec3<f32>, n: vec3<f32>) -> f32 {
    let d = cl.centre - c;
    let d2 = dot(d, d);
    var window = 1.0;
    if (u_lights.range > 0.0) {
        let q = d2 / (u_lights.range * u_lights.range);
        if (q >= 1.0) {
            return 0.0;
        }
        window = (1.0 - q * q) * (1.0 - q * q);
    }
    let vs = lod_voxel_size(0u);
    let r = select(1.0, 0.5 + u_lights.flame_glow, (cl.flags & CLUSTER_FLAME) != 0u);
    let cos_n = max(dot(n, d), 0.0) * inverseSqrt(max(d2, 1e-12));
    return cl.power * cos_n * window / (PI * max(d2, max(DI_MIN_DIST2_VOXELS, r * r) * vs * vs));
}

// Samples from which a face's baked emitter light fades in over the live
// light, and at which it alone is shown: a bake of a few dozen samples is
// still a speckle of lucky faces, so a face that is still baking shows
// ReSTIR DI's live, denoised light (the held torch's look) and
// cross-fades to its bake as it fills.
const LPAGE_SETTLE_FROM: f32 = 32.0;
const LPAGE_SETTLE_TO: f32 = 128.0;

// Shares of a face's baked light its torches' clusters may add up to
// before some of them count as hidden from it (a torch behind a wall
// lights the face's side through the rock in cluster_light), and at
// which the face's dominant emitter alone gives the flicker.
const CLUSTER_HIDDEN_FROM: f32 = 1.25;
const CLUSTER_HIDDEN_TO: f32 = 2.0;
// A cluster's share at which a dynamic object in its way leaves the face
// in full shadow: the bake's own light is an estimate a few percent off,
// and without the margin a shadow from one light would keep that
// remainder as a speckle of faces.
const CLUSTER_SHADOW_FULL: f32 = 0.9;
// The least share a cluster must give a face for a dynamic object to
// shadow it there: a far torch's shadow among many (16 torches round a
// heap of balls) darkens by a few percent, and tracing it cost more
// than the rest of the shadows together.
const CLUSTER_SHADOW_MIN: f32 = 0.1;

// baked_emitters' result.
struct Baked {
    // In w the share of the emitters' own light the bake gives (1: all of
    // it, settled; between 0 and 1: still baking, ReSTIR DI gives the
    // rest; 0: it must be traced), or -1 with no entry yet; rgb the baked
    // own light times that share plus the emitters' bounces, with the
    // torches' flicker and the dynamic objects' shadows.
    light: vec4<f32>,
}

// The light store's emitter light at a static pixel `x` (normal `n`,
// `level`), with its torches' flicker and the dynamic objects' shadows.
// Each LightCluster takes its share of the face's baked light: its
// unshadowed light at `centre` (the voxel face's centre) over the bake's
// own. The torches' shares blend their flickers, so a wall between two
// torches wavers smoothly with both instead of speckling with whichever
// one each face drew. A dynamic object between the face and a cluster
// takes that cluster's share away: one ray, objects only, to its centre,
// so the shadow is hard and a face is in it whole, and a world ray to
// make sure the cluster lit the face at all (the bake stays, nothing near
// a mover is traced live). It must be traced when swaying foliage stopped
// some of it within CacheParams.sway_near.
fn baked_emitters(x: vec3<f32>, n: vec3<f32>, level: u32, material: u32, centre: vec3<f32>) -> Baked {
    var out: Baked;
    out.light = vec4<f32>(-1.0);
    let dist = length(x - u_camera.position);
    let v = cache_voxel_at(x - n * (0.5 + SPAWN_OFFSET_VOXELS) * lod_voxel_size(level), level);
    let id = lpage_find_shown(level, v, cache_face(n), material, true);
    if (id == LPAGE_NONE) {
        return out;
    }
    let e = lpage_entry(id);
    lpage_mark(id, e, LPAGE_MAX_SAMPLES);
    if (!lpage_ready(e)) {
        return out;
    }
    let emitted = lpage_emitted(e);
    let own = luminance(emitted);
    // The torches' shares and those times their flicker, and the
    // clusters giving at least CLUSTER_SHADOW_MIN of the face's light.
    var shares = 0.0;
    var flickered = 0.0;
    var strong = 0u;
    if (own > 0.0) {
        for (var k = 0u; k < u_lights.cluster_count; k++) {
            let cl = u_lights.clusters[k];
            let s = cluster_light(cl, centre, n) / own;
            if ((cl.flags & CLUSTER_FLICKER) != 0u) {
                shares += s;
                flickered += s * cl.gain;
            }
            if (s >= CLUSTER_SHADOW_MIN) {
                strong |= 1u << k;
            }
        }
    }
    // The strong clusters a dynamic object's padded box stands between
    // the face and (pairs: the clusters the CPU found near each object,
    // sorted by cluster, so the segment's inverse is taken once a
    // cluster).
    var movers = 0u;
    if (TRACE_OBJECTS && strong != 0u) {
        var last = MAX_CLUSTERS;
        var inv = vec3<f32>(0.0);
        for (var p = 0u; p < u_lights.pair_count; p++) {
            let pair = u_lights.pairs[p >> 2u][p & 3u];
            let k = pair & 0xFFFFu;
            let j = pair >> 16u;
            if ((strong & ~movers & (1u << k)) == 0u || j >= u_world.object_count) {
                continue;
            }
            if (k != last) {
                last = k;
                inv = 1.0 / safe_dir(u_lights.clusters[k].centre - centre);
            }
            if (mover_crosses(centre, inv, j)) {
                movers |= 1u << k;
            }
        }
    }
    // The share the dynamic objects stop: a ray against the objects
    // alone, and, where the shares say the face cannot see every torch
    // they count (or one cluster alone outshines its bake), a ray through
    // the static world to make sure the cluster lit it at all.
    var shadow = 0.0;
    var m = movers;
    while (m != 0u) {
        let k = firstTrailingBit(m);
        m &= m - 1u;
        let cl = u_lights.clusters[k];
        let s = cluster_light(cl, centre, n) / own;
        if (s <= 0.0) {
            continue;
        }
        let d = cl.centre - centre;
        let len = length(d);
        let dir = d / len;
        if (!trace_objects(centre, dir, 0.0, len).hit) {
            continue;
        }
        if (shares > CLUSTER_HIDDEN_FROM || s > 1.0) {
            // A flame cluster's own flame voxels do not hide it: past 2 m
            // the ray's last stretch runs on a coarser level, whose fatter
            // flame voxels reach out of `extent`, and the bake
            // (light_blocked) passes them too.
            let o = centre + n * (SPAWN_OFFSET_VOXELS * lod_voxel_size(level));
            let h = trace_to_point_world(o, dir, max(len - cl.extent, 0.0), level);
            let own_flame = (cl.flags & CLUSTER_FLAME) != 0u && (materials[h.material].flags & FLAG_FLAME) != 0u;
            if (h.hit && !own_flame) {
                continue;
            }
        }
        shadow += min(s / CLUSTER_SHADOW_FULL, 1.0);
    }
    // Past the bake's own light the shares count torches that cannot see
    // the face, and the flicker passes to its dominant emitter's.
    var gain = select(1.0 - shares + flickered, flickered / shares, shares > 1.0);
    let hidden = smoothstep(CLUSTER_HIDDEN_FROM, CLUSTER_HIDDEN_TO, shares);
    if (hidden > 0.0) {
        var dominant = 1.0;
        let dom = e.z;
        if ((dom & (LPAGE_DOM_KNOWN | LPAGE_DOM_FLICKER)) == (LPAGE_DOM_KNOWN | LPAGE_DOM_FLICKER)) {
            dominant = flicker_cell(lpage_cell(v, level) + lpage_unpack_offset(dom));
        }
        gain = mix(gain, dominant, hidden);
    }
    let lit = max(1.0 - shadow, 0.0);
    var live = false;
    if (dist < u_cache.sway_near && ((materials[material].flags & SWAY_FLAGS) != 0u || lpage_swayed(e))) {
        // Swaying foliage, or a face some of whose emitter light it stops:
        // the shadow moves with the wind.
        live = true;
    }
    // The bake's share while it fills: a smoothstep from
    // LPAGE_SETTLE_FROM to LPAGE_SETTLE_TO samples. The bounce fades in by
    // it (nothing live stands in for it: a crater a rim shades from the
    // torch brightens as it bakes, instead of showing the few faces whose
    // first bounce rays found a lit wall).
    let ramp = clamp((f32(lpage_samples(e)) - LPAGE_SETTLE_FROM) / (LPAGE_SETTLE_TO - LPAGE_SETTLE_FROM), 0.0, 1.0);
    let settle = ramp * ramp * (3.0 - 2.0 * ramp);
    var bounce = lpage_emit_bounce(e) * gain * settle;
    if ((u_frame.flags & FRAME_FLAG_NO_EMIT_BOUNCE) != 0u) {
        bounce = vec3<f32>(0.0);
    }
    if (live) {
        out.light = vec4<f32>(bounce, 0.0);
    } else {
        out.light = vec4<f32>(emitted * gain * settle * lit + bounce, settle);
    }
    return out;
}

// The point ReSTIR DI lights and shadows sample `s` from: a list light's
// centre (light_centred), so the live light a face shows until its bake
// fills has the bake's hard shadows and no noise; the held light keeps
// its drawn point (its soft shadow moves with the camera). The reservoir
// keeps the drawn sample (its 3-bit slot cannot hold the centre slot).
fn live_sample(s: LightSample) -> LightSample {
    if (s.voxel.x == HELD_VOXEL) {
        return s;
    }
    return light_centred(s);
}

// ReSTIR DI's target at `x`: sample `s`'s contribution, a list light's
// times `list_share`, the share of the list's light the bake does not
// give (the held light is never baked).
fn live_contribution(s: LightSample, x: vec3<f32>, n: vec3<f32>, list_share: f32) -> vec4<f32> {
    let c = contribution(live_sample(s), x, n);
    return select(c * list_share, c, s.voxel.x == HELD_VOXEL);
}

// Whether the held light reaches `p`.
fn held_reaches(p: vec3<f32>) -> bool {
    let d = u_lights.held_pos - p;
    return dot(d, d) <= u_lights.held_range * u_lights.held_range;
}

// Entry `emissive_di`, one thread per pixel.
@compute @workgroup_size(WG_X, WG_Y)
fn emissive_di(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(workgroup_id) wg: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let pixel = gid.xy;
    let index = pixel.x + pixel.y * size.x;
    let nm = textureLoad(em_normal_material, pixel, 0);
    let bright = bright_emitter(materials[nm.b]);
    if (nm.a == SKY_LEVEL || (materials[nm.b].flags & FLAG_TRANSLUCENT) != 0u || bright) {
        // Sky, a translucent surface lit whole by translucent.wgsl, or a
        // bright emitter lit by its own light alone.
        textureStore(em_out, pixel, vec4<f32>(0.0));
        di_cur[index].m_age = 0u;
        return;
    }
    let t = textureLoad(em_depth, pixel, 0).x;
    var n = gbuffer_normal_decode(nm.xy);
    let level = nm.a;
    var x = u_camera.position + camera_ray_dir(pixel) * t + n * (SPAWN_OFFSET_VOXELS * lod_voxel_size(level));
    let motion = textureLoad(em_motion, pixel, 0);
    // Face mode: a pixel on a dynamic object shades its voxel face's
    // centre with its own samples, so every pixel of the face estimates
    // the same light, and face_light.wgsl gives the face their mean
    // before the temporal pass.
    var vface: VoxelFace;
    vface.centre = x;
    vface.seed = 0u;
    var object = OBJECT_NONE;
    if (TRACE_OBJECTS) {
        object = motion_object(motion.w);
        vface = voxel_face(x, n, level, object);
    }
    let face_mode = object != OBJECT_NONE;
    // Static baked light: a static pixel takes the emitters' light its
    // face baked (shadows of the static world, the dominant emitter's
    // flicker) and traces nothing, unless something moving may shadow it
    // or the held light (it moves) reaches it.
    var baked = vec3<f32>(0.0);
    // The share of the list lights' light DI adds to `baked`: the rest of
    // a face still baking, none of a settled one (the held light in full).
    var list_share = 1.0;
    if (lpage_on() && motion.z == 0.0) {
        let b = baked_emitters(x, n, level, nm.b, vface.centre);
        if (b.light.a >= 0.0) {
            baked = b.light.rgb;
            list_share = 1.0 - b.light.a;
            if (b.light.a >= 1.0 && !held_reaches(x)) {
                // Alpha 2: the bake alone, exact, so the temporal pass
                // shows it unblended (its flicker at full strength).
                textureStore(em_out, pixel, vec4<f32>(baked, 2.0));
                di_cur[index].m_age = 0u;
                return;
            }
        }
    }
    if (face_mode) {
        x = vface.centre;
    }
    let in_held = held_reaches(x);
    if (u_lights.count == 0u && !in_held) {
        // Only the held light, out of its reach: nothing to sample.
        textureStore(em_out, pixel, vec4<f32>(baked, 0.0));
        di_cur[index].m_age = 0u;
        return;
    }
    var rng = pcg_hash(pixel.x ^ pcg_hash(pixel.y ^ pcg_hash(u_frame.frame * 3u + 1u)));
    var r: Reservoir;
    r.w_sum = 0.0;
    r.m = 0.0;
    r.age = 0u;
    // Candidates from this tile's subset. Source pdf (area measure) of a
    // point: the held light's lum(Le) / (total_power * face_area), a list
    // light's light_inv_pdf.
    let subset = pcg_hash(wg.x ^ pcg_hash(wg.y ^ pcg_hash(u_frame.frame))) % u_lights.subsets;
    let inv_p_scale = u_lights.total_power * u_lights.face_area;
    var candidates = u_lights.candidates;
    // In the held light's reach a share q_held of the candidates (every
    // other one) are the held light itself, the rest subset entries:
    // through the subsets alone it came up by its share of the list's
    // power, a few in a thousand among the lava and glow moss
    // underground, so a pixel lit by nothing else saw it in one frame of
    // dozens, at a huge weight. Where the list's lights add nothing (a
    // settled face's bake gives them all) every candidate is the held
    // light. Each candidate's weight takes the pdf of the two draws mixed
    // (the balance heuristic), so the estimate stays unbiased.
    var q_held = 0.0;
    if (in_held && u_lights.count > 0u && u_lights.held_material != 0u) {
        q_held = select(HELD_PICK, 1.0, list_share <= 0.0);
    }
    // The draw's probabilities over the subsets' (1 without q_held): a
    // held point's, and a list light's factor.
    let held_scale = select(1.0, u_lights.held_share / (q_held + (1.0 - q_held) * u_lights.held_share), q_held > 0.0);
    let list_scale = (1.0 - q_held) * (1.0 - u_lights.held_share);
    // With only the held light the candidates differ only in the point
    // on its cube: two are plenty.
    candidates = select(candidates, min(candidates, 2u), u_lights.count == 0u || q_held >= 1.0);
    for (var c = 0u; c < candidates; c++) {
        let k = min(u32(rand(&rng) * f32(u_lights.subset_size)), u_lights.subset_size - 1u);
        var entry = light_subsets[subset * u_lights.subset_size + k];
        if (q_held >= 1.0 || (q_held > 0.0 && (c & 1u) == 1u)) {
            entry = vec2<u32>(u_lights.count, 0u);
        }
        let index = entry.x;
        var light: GpuLight;
        if (index >= u_lights.count) {
            light.voxel = vec3<i32>(HELD_VOXEL);
            light.packed = u_lights.held_material | (63u << 8u);
        } else {
            light = lights[u_lights.light_base + index];
        }
        let faces = (light.packed >> 8u) & 63u;
        var pick = min(u32(rand(&rng) * f32(countOneBits(faces))), countOneBits(faces) - 1u);
        var face = 0u;
        for (var f = 0u; f < 6u; f++) {
            if ((faces & (1u << f)) != 0u) {
                if (pick == 0u) {
                    face = f;
                    break;
                }
                pick -= 1u;
            }
        }
        var s: LightSample;
        s.voxel = light.voxel;
        s.material = light.packed & 0xFFu;
        s.face = face;
        if (is_flame(s)) {
            // A flame: a depth slot instead of a face.
            s.face = min(u32(rand(&rng) * 8.0), 7u);
        }
        s.uv = vec2<f32>(rand(&rng), rand(&rng));
        let le = luminance(materials[s.material].emission);
        let f = live_contribution(s, x, n, list_share);
        var inv_pdf = inv_p_scale / le * held_scale;
        if (index < u_lights.count) {
            inv_pdf = light_inv_pdf(light, list_scale * bitcast<f32>(entry.y));
        }
        let w = select(0.0, f.w * inv_pdf, le > 0.0);
        stream(&r, s, w, 1.0, 0u, &rng);
    }
    // Last frame's reservoir at the reprojected pixel.
    if ((u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
        let uv = pixel_uv(pixel);
        let q = uv_pixel(uv - motion.xy);
        if (all(q >= vec2<i32>(0)) && all(q < vec2<i32>(size))) {
            let p_pos = camera_ray_dir(pixel) * t;
            var expected = length(p_pos + u_camera.position - u_camera.prev_position);
            if (motion.z > 0.0) {
                expected = motion.z;
            }
            let tol = 2.0 * lod_voxel_size(level) + 0.01 * expected;
            let g = textureLoad(em_prev_geometry, q, 0).xy;
            let pn = oct_decode(unpack2x16unorm(g.y));
            let pt = bitcast<f32>(g.x & 0x7FFFFFFFu);
            if (abs(pt - expected) <= tol && dot(pn, n) >= 0.9) {
                let prev = di_prev[u32(q.x) + u32(q.y) * size.x];
                let m = min(f32(prev.m_age & 0xFFFFu), DI_TEMPORAL_M);
                let age = (prev.m_age >> 16u) + 1u;
                if (m > 0.0 && age <= DI_MAX_AGE) {
                    let s = unpack_sample(prev);
                    stream(&r, s, live_contribution(s, x, n, list_share).w * prev.w * m, m, age, &rng);
                }
            }
        }
    }
    let rs = live_sample(r.s);
    let f = live_contribution(r.s, x, n, list_share);
    if (r.m <= 0.0 || f.w <= 0.0) {
        textureStore(em_out, pixel, vec4<f32>(baked, 0.0));
        store(index, r.s, 0.0, r.m, r.age);
        return;
    }
    var w = r.w_sum / (r.m * f.w);
    // One shadow ray to the chosen point, through translucent voxels.
    let lp = light_point(rs);
    let d = lp.p - x;
    let dist = length(d);
    let dir = d / dist;
    let t_max = max(dist - 0.02 * lod_voxel_size(0u), 0.0);
    if (TRACE_TRANSLUCENT) {
        trace_translucent_begin(true);
    }
    // LOD-stepped, but back to fine levels near the lamp: a coarse
    // level's fatter voxels would stop the ray at the lamp itself.
    let h = trace_to_point(x, dir, t_max, level);
    var tint = vec3<f32>(1.0);
    if (TRACE_TRANSLUCENT) {
        tint = trace_transmittance();
        trace_translucent_begin(false);
    }
    var l = vec3<f32>(0.0);
    if (light_blocked(rs, h)) {
        w = 0.0;
    } else {
        l = f.rgb * tint * (w / PI);
    }
    store(index, r.s, w, r.m, r.age);
    textureStore(em_out, pixel, vec4<f32>(l + baked, 1.0));
}

// Candidates cache_emissive draws for each sample (resampled importance
// sampling).
const CACHE_EMIT_CANDIDATES: u32 = 8u;

// A point of a light of the list drawn by the list's draw
// (cache_emissive's candidates; never the held light), and in `inv_pdf`
// its inverse source pdf.
fn cache_emit_candidate(rng: ptr<function, u32>, inv_pdf: ptr<function, f32>) -> LightSample {
    let i = draw_light(rand(rng));
    let light = lights[u_lights.light_base + i];
    *inv_pdf = light_inv_pdf(light, light_prob(i));
    var s: LightSample;
    s.voxel = light.voxel;
    s.material = light.packed & 0xFFu;
    let faces = (light.packed >> 8u) & 63u;
    if (is_flame(s)) {
        s.face = min(u32(rand(rng) * 8.0), 7u);
    } else {
        var pick = min(u32(rand(rng) * f32(countOneBits(faces))), countOneBits(faces) - 1u);
        s.face = 0u;
        for (var f = 0u; f < 6u; f++) {
            if ((faces & (1u << f)) != 0u) {
                if (pick == 0u) {
                    s.face = f;
                    break;
                }
                pick -= 1u;
            }
        }
    }
    s.uv = vec2<f32>(rand(rng), rand(rng));
    return s;
}

// Entry `cache_emissive`, one thread per queued sample (the indirect
// arguments of cache_update, 64 samples per workgroup), after
// cache_update: the emitters' light at the sample's point, the next-event
// estimate the camera's bounce rays read back with the face's other
// light. A light page sample bakes it without flicker through the static
// world, and records the light it came from (the dominant emitter's
// candidate: its cell, whether it flickers) and whether swaying foliage
// stopped it.
@compute @workgroup_size(64)
fn cache_emissive(@builtin(global_invocation_id) gid: vec3<u32>) {
    let index = gid.x;
    if (index >= atomicLoad(&cache_words[u_cache.work_base + 0]) || u_lights.count == 0u) {
        return;
    }
    let pending = cache_pending_get(index).xy;
    if (pending.x == CACHE_NO_SAMPLE) {
        return;
    }
    let o = cache_sample_origin(index);
    if (!o.ok) {
        return;
    }
    var rng = pcg_hash(bitcast<u32>(o.unit.x) ^ pcg_hash(bitcast<u32>(o.unit.w) ^ 0x7A3Du));
    // A page sample traces from its face's centre to its light's centre
    // (light_centred): hard, voxel-snapped shadows.
    var x = o.p;
    let centre = cache_point(o.voxel, o.level, vec3<f32>(0.5) + o.n * (0.5 + SPAWN_OFFSET_VOXELS));
    if (centre.ok) {
        x = centre.p;
    }
    // Resampled importance sampling: CACHE_EMIT_CANDIDATES points of the
    // list's lights by its draw, one kept by its unshadowed contribution
    // here (a near torch among many lights is picked where it
    // matters instead of by luck). The estimate stays unbiased: the kept
    // point's light over its contribution times the candidates' mean
    // weight.
    var s: LightSample;
    var c = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var k = 0u; k < CACHE_EMIT_CANDIDATES; k++) {
        var inv_pdf = 0.0;
        let cand = light_centred(cache_emit_candidate(&rng, &inv_pdf));
        let le = luminance(materials[cand.material].emission);
        let cc = contribution_flicker(cand, x, o.n, false);
        if (le <= 0.0 || cc.w <= 0.0) {
            continue;
        }
        // The contribution over the candidate's source pdf.
        let w = cc.w * inv_pdf / PI;
        wsum += w;
        if (rand(&rng) * wsum < w) {
            s = cand;
            c = cc;
        }
    }
    if (wsum <= 0.0 || c.w <= 0.0) {
        return;
    }
    let lp = light_point(s);
    let d = lp.p - x;
    let dist = length(d);
    let dir = d / dist;
    if (TRACE_TRANSLUCENT) {
        trace_translucent_begin(true);
    }
    let t_max = max(dist - 0.02 * lod_voxel_size(0u), 0.0);
    let h = trace_to_point_world(x, dir, t_max, o.level);
    var tint = vec3<f32>(1.0);
    if (TRACE_TRANSLUCENT) {
        tint = trace_transmittance();
        trace_translucent_begin(false);
    }
    let blocked = light_blocked(s, h);
    // The kept point's light over its target (its contribution's
    // luminance) times the candidates' mean weight, per unit albedo like
    // the pixels' DI.
    let e = select(c.rgb * tint * (wsum / f32(CACHE_EMIT_CANDIDATES) / c.w), vec3<f32>(0.0), blocked);
    // Word 0 keeps the bounce's escape (bits 0..6); the candidate's
    // cell relative to the face's, when it is within reach.
    var w0 = pending.x & 127u;
    if (blocked && h.object == OBJECT_NONE && (materials[h.material].flags & SWAY_FLAGS) != 0u) {
        w0 |= LPAGE_P_SWAY;
    }
    if (!blocked) {
        let off = (s.voxel >> vec3<u32>(2u)) - lpage_cell(o.voxel, o.level);
        if (all(abs(off) <= vec3<i32>(LPAGE_DOM_REACH))) {
            w0 |= (lpage_pack_offset(off) << 8u) | LPAGE_P_KNOWN;
            if ((materials[s.material].flags & FLAG_FLICKER) != 0u) {
                w0 |= LPAGE_P_FLICKER;
            }
        }
    }
    cache_pending_set(index, 0u, w0);
    // Word 1's top bits carry part of the sample's AO (cache_update).
    cache_pending_set(index, 1u, lpage_pack_rgb8e5(e, vec3<f32>(0.5)) | (pending.y & 0xE0000000u));
}
