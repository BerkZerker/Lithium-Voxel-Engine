// fog_emissive.wgsl: emitters light the froxel fog (lighting-math
// "Emitters in the fog"). Caves and enclosed spaces fill with the colour
// of their local emitters; the froxel fog otherwise sees only the key
// light and the sky.
//
// Entry `fog_emissive` (one thread per froxel of every u_fog.emit_step-th
// slice), before fog_light: at the froxel's point (the slice group's
// middle, jittered like fog_light's), resampled importance sampling over
// FOG_EMIT_CANDIDATES lights from this frame's presampled subsets of the
// emissive light list (ReSTIR DI's, emissive.wgsl: drawn by power and
// nearness, the held torch by its share) with the unshadowed in-scatter as target
// (emission over distance squared times the phase function, faded to
// nothing at u_fog.emit_range), then one shadow ray to the chosen point
// (trace_to_point, LOD-stepped, crossing translucent voxels with their
// tint; a flame's ray passes its own flame voxels). The
// medium's scattering times that light goes to fog_emit; fog_light adds
// it to the froxel before the temporal blend, which averages the one
// sample per froxel over frames. One writer per texel, no atomics.
//
// With [fog] sky_occlusion (FOG_FLAG_SKY) the same pass also
// traces one coarse ray per froxel towards the sky (cosine about up) and
// stores whether it escaped in the texel's alpha: fog_light scales the
// froxel's sky ambient by it, so the air in a closed room or a cave is
// not lit by the whole sky.
//
// The sky grid (passes::fog::sky_grid) caches that answer: the
// world is static, so how much sky a metre of air sees is traced once.
// A 1 m cell of a 128 x 64 x 128 m window round the camera (toroidal,
// tagged with its wrap) holds the share of SKY_CELL_RAYS rays from it
// that escape; a froxel reads its cell (jittered by up to half a cell,
// which the fog's temporal blend smooths) and traces its own ray only
// while the cell is unknown, bidding for it. The cells fall into
// SKY_BUCKETS buckets (the slot's low bits), and each frame a bucket's
// unknown cell with the highest bid (a hash of the slot and the frame)
// wins: a maximum is the same whatever order the froxels bid in, so the
// cells traced, and the frames, repeat deterministically across runs (a
// first-come queue would choose cells by GPU timing). Entry
// `fog_sky_update` traces last frame's winners and empties their buckets;
// `fog_sky_invalidate` forgets the cells near changed bricks.
//
// Bind group 2: Rust twin lithium_render::passes::fog::emitters; the
// light list buffers are passes::emissive's.

#include "common.wgsl"
#include "trace.wgsl"
#include "secondary.wgsl"
#include "frame.wgsl"
#include "fog_medium.wgsl"
#include "light_list.wgsl"

@group(2) @binding(8) var<storage, read> lights: array<GpuLight>;
// (index, draw probability bits) per entry (emissive.wgsl).
@group(2) @binding(9) var<storage, read> light_subsets: array<vec2<u32>>;
@group(2) @binding(10) var<uniform> u_lights: LightParams;
@group(2) @binding(11) var fog_emit_out: texture_storage_3d<rgba16float, write>;

// The sky grid (passes::fog::sky_grid; Rust twins named there).
const SKY_GRID_X: u32 = 128u; // sky_grid::GRID.x
const SKY_GRID_Y: u32 = 64u;  // sky_grid::GRID.y
const SKY_GRID_Z: u32 = 128u; // sky_grid::GRID.z
const SKY_CELLS: u32 = 1048576u; // sky_grid::CELLS
const SKY_BUCKETS: u32 = 16384u; // sky_grid::BUCKETS
// log2(SKY_BUCKETS): a bid keeps the slot's bits above the bucket's.
const SKY_BUCKET_BITS: u32 = 14u;
const SKY_SWEEP: u32 = 4096u; // sky_grid::SWEEP
const SKY_MAX_CHANGES: u32 = 256u; // sky_grid::MAX_CHANGES
// Level 0 voxels per cell edge (1 m).
const SKY_CELL_SHIFT: u32 = 4u;
const SKY_CELL_RAYS: u32 = 8u;
const SKY_KNOWN: u32 = 0x80000000u;
// A changed brick forgets the cells this far round it (cells; rays reach
// FOG_SKY_DISTANCE up, so below reaches that far).
const SKY_FORGET_SIDE: i32 = 3;
const SKY_FORGET_BELOW: i32 = 32;
const SKY_FORGET_ABOVE: i32 = 3;

// Rust twin: sky_grid::SkyGridParams.
struct SkyGridParams {
    // The window's min cell (absolute, 1 m); w: changed bricks listed.
    origin: vec4<i32>,
    // x: the first slot of this frame's sweep.
    sweep: vec4<u32>,
    // Changed level 0 bricks (absolute brick coordinates).
    changes: array<vec4<i32>, 256>,
}

// Cells, then the buckets' bids (0: none).
@group(2) @binding(13) var<storage, read_write> sky_grid: array<atomic<u32>>;
@group(2) @binding(14) var<uniform> u_sky_grid: SkyGridParams;

// The absolute cell of render-relative `p`.
fn sky_cell_of(p: vec3<f32>) -> vec3<i32> {
    let lv = u_world.levels[0];
    let v = vec3<i32>(floor((p - lv.base_rel_m) * lv.voxels_per_m)) + lv.origin_chunk * CHUNK_SIZE;
    return v >> vec3<u32>(SKY_CELL_SHIFT);
}

// Whether absolute cell `c` is inside the window.
fn sky_cell_inside(c: vec3<i32>) -> bool {
    let r = c - u_sky_grid.origin.xyz;
    return all(r >= vec3<i32>(0)) && all(r < vec3<i32>(i32(SKY_GRID_X), i32(SKY_GRID_Y), i32(SKY_GRID_Z)));
}

// The slot of absolute cell `c` (toroidal) and its wrap tag (bits 8..27).
fn sky_slot(c: vec3<i32>) -> u32 {
    let s = vec3<u32>(c & vec3<i32>(i32(SKY_GRID_X) - 1, i32(SKY_GRID_Y) - 1, i32(SKY_GRID_Z) - 1));
    return s.x + SKY_GRID_X * (s.y + SKY_GRID_Y * s.z);
}
fn sky_tag(c: vec3<i32>) -> u32 {
    let g = vec3<u32>(c >> vec3<u32>(7u, 6u, 7u));
    return ((g.x & 127u) | ((g.y & 63u) << 7u) | ((g.z & 127u) << 13u)) << 8u;
}

// The bid of slot `slot` this frame: never 0, the slot's bits above
// its bucket's in the low six, a hash of slot and frame above them (so
// every cell of a bucket wins in turn).
fn sky_bid(slot: u32) -> u32 {
    let h = pcg_hash(slot ^ pcg_hash(u_frame.frame ^ 0x9E3779B9u));
    return 0x80000000u | ((h & 0x1FFFFFFu) << 6u) | (slot >> SKY_BUCKET_BITS);
}

// The sky a froxel at `p` sees, from its cell, or traced (and the cell
// bid for) while unknown.
fn fog_sky_cached(p: vec3<f32>, z: f32, rng: ptr<function, u32>) -> f32 {
    let j = vec3<f32>(rand(rng), rand(rng), rand(rng)) - 0.5;
    let c = sky_cell_of(p + j);
    if (!sky_cell_inside(c)) {
        return fog_sky_visible(p, z, rng);
    }
    let slot = sky_slot(c);
    let tag = sky_tag(c);
    let v = atomicLoad(&sky_grid[slot]);
    if ((v & 0x0FFFFF00u) == tag && (v & SKY_KNOWN) != 0u) {
        return f32(v & 255u) / 255.0;
    }
    let bid = sky_bid(slot);
    let at = SKY_CELLS + (slot & (SKY_BUCKETS - 1u));
    if (atomicLoad(&sky_grid[at]) < bid) {
        atomicMax(&sky_grid[at], bid);
    }
    return fog_sky_visible(p, z, rng);
}

// The sky probe's reach (m) and LOD segment (fog_sky_visible).
const FOG_SKY_DISTANCE: f32 = 32.0;
const FOG_SKY_LEVELS_UP: u32 = 2u;
const FOG_SKY_SEGMENT_VOXELS: f32 = 4.0;
// Candidates per froxel (lighting-math "Emitters in the fog"); even, so
// every other one can be the held light (FOG_HELD_PICK).
const FOG_EMIT_CANDIDATES: u32 = 4u;
// Share of a froxel's candidates that are the held light within its
// reach (matching emissive.wgsl's HELD_PICK): every other one.
const FOG_HELD_PICK: f32 = 0.5;
// No point of the medium is nearer a light than this many level 0
// voxels (a flame's glow radius is larger and wins).
const FOG_EMIT_MIN_DIST_VOXELS: f32 = 1.0;

// A random open face (a flame: a depth slot) and point of light `light`.
fn fog_light_sample(light: GpuLight, rng: ptr<function, u32>) -> LightSample {
    let faces = (light.packed >> 8u) & 63u;
    var pick = min(u32(rand(rng) * f32(countOneBits(faces))), countOneBits(faces) - 1u);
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
        s.face = min(u32(rand(rng) * 8.0), 7u);
    }
    s.uv = vec2<f32>(rand(rng), rand(rng));
    return s;
}

// Unshadowed light of sample `s` arriving at medium point `x` per unit
// solid-angle-free measure (emission times the face's cosine over the
// squared distance, as emissive.wgsl's `contribution` without a
// receiving surface), times the phase function for view direction
// `view`: rgb, and its luminance in w (the RIS target).
fn fog_emit_contribution(s: LightSample, x: vec3<f32>, view: vec3<f32>) -> vec4<f32> {
    let lp = light_point(s);
    if (!lp.ok) {
        return vec4<f32>(0.0);
    }
    let d = lp.p - x;
    let dd = dot(d, d);
    var range = u_fog.emit_range;
    if (s.voxel.x == HELD_VOXEL) {
        range = min(range, u_lights.held_range);
    }
    if (dd > range * range) {
        return vec4<f32>(0.0);
    }
    let vs = lod_voxel_size(0u);
    let r = select(FOG_EMIT_MIN_DIST_VOXELS, 0.5 + u_lights.flame_glow, is_flame(s));
    let d2 = max(dd, r * r * vs * vs);
    let dir = d * inverseSqrt(max(dd, 1e-12));
    let emit = select(max(-dot(lp.n, dir), 0.0), 0.25, is_flame(s));
    // Faded to nothing at the range, (1 - (d / range)^4)^2: a hard cut
    // would draw a visible lit sphere round each torch in dense cave fog.
    let k = dd / (range * range);
    let fade = (1.0 - k * k) * (1.0 - k * k);
    var c = materials[s.material].emission * (emit / d2 * fade) * hg_phase(dot(dir, view), u_fog.anisotropy);
    if ((materials[s.material].flags & FLAG_FLICKER) != 0u) {
        c *= flicker(s);
    }
    return vec4<f32>(c, luminance(c));
}

// The emitters' in-scattered light per metre at froxel point `p` (view
// direction `view`, distance `z` from the camera, scattering
// `scattering`), from one resampled light and one shadow ray.
fn fog_emitters_at(gid: vec3<u32>, p: vec3<f32>, view: vec3<f32>, z: f32, scattering: vec3<f32>, rng: ptr<function, u32>) -> vec3<f32> {
    if (all(scattering <= vec3<f32>(0.0)) || (u_lights.count == 0u && u_lights.held_material == 0u)) {
        return vec3<f32>(0.0);
    }
    let subset = pcg_hash((gid.x >> 2u) ^ pcg_hash((gid.y >> 2u) ^ pcg_hash(u_frame.frame))) % u_lights.subsets;
    // Source pdf of a point (emissive.wgsl): the held light's lum(Le) /
    // (total_power * face_area), a list light's light_inv_pdf.
    let inv_p_scale = u_lights.total_power * u_lights.face_area;
    // Within the held light's reach every other candidate is the held
    // light itself (as in ReSTIR DI): through the subsets alone it came up
    // by its share of the list's power, a few in a thousand underground, so
    // a froxel found it in one frame of dozens at a huge weight, and the
    // fog round the player boiled in blotches the temporal blend could not
    // average. The weights take the pdf of the two draws mixed (balance
    // heuristic): unbiased; out of reach, or without a held light or list
    // lights, both factors are 1.
    let d_held = u_lights.held_pos - p;
    var q_held = 0.0;
    if (u_lights.count > 0u && u_lights.held_material != 0u && dot(d_held, d_held) <= u_lights.held_range * u_lights.held_range) {
        q_held = FOG_HELD_PICK;
    }
    let held_scale = select(1.0, u_lights.held_share / (q_held + (1.0 - q_held) * u_lights.held_share), q_held > 0.0);
    let list_scale = (1.0 - q_held) * (1.0 - u_lights.held_share);
    var w_sum = 0.0;
    var chosen: LightSample;
    var chosen_f = vec4<f32>(0.0);
    for (var c = 0u; c < FOG_EMIT_CANDIDATES; c++) {
        let k = min(u32(rand(rng) * f32(u_lights.subset_size)), u_lights.subset_size - 1u);
        var entry = light_subsets[subset * u_lights.subset_size + k];
        if (q_held > 0.0 && (c & 1u) == 1u) {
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
        let s = fog_light_sample(light, rng);
        let le = luminance(materials[s.material].emission);
        let f = fog_emit_contribution(s, p, view);
        var inv_pdf = inv_p_scale / le * held_scale;
        if (index < u_lights.count) {
            inv_pdf = light_inv_pdf(light, list_scale * bitcast<f32>(entry.y));
        }
        let w = select(0.0, f.w * inv_pdf, le > 0.0);
        w_sum += w;
        if (w > 0.0 && rand(rng) * w_sum < w) {
            chosen = s;
            chosen_f = f;
        }
    }
    if (w_sum <= 0.0 || chosen_f.w <= 0.0) {
        return vec3<f32>(0.0);
    }
    // Unbiased contribution weight W = w_sum / (M p^(chosen)).
    let weight = w_sum / (f32(FOG_EMIT_CANDIDATES) * chosen_f.w);
    let lp = light_point(chosen);
    let to = lp.p - p;
    let dist = length(to);
    let level = min(u32(max(log2(z * 0.25), 0.0)), u_world.level_count - 1u);
    if (TRACE_TRANSLUCENT) {
        trace_translucent_begin(true);
    }
    // Stop short of the light's face (the voxel itself is solid).
    let h = trace_to_point(p, to / max(dist, 1e-6), max(dist - 0.25 * lod_voxel_size(0u), 0.0), level);
    var tint = vec3<f32>(1.0);
    if (TRACE_TRANSLUCENT) {
        tint = trace_transmittance();
        trace_translucent_begin(false);
    }
    if (light_blocked(chosen, h)) {
        return vec3<f32>(0.0);
    }
    return scattering * chosen_f.rgb * weight * tint;
}

// Whether the sky is seen from `p` along one cosine-distributed
// direction about straight up (the froxel's ambient light is the sky's;
// the temporal blend averages the hits into the open fraction).
fn fog_sky_visible(p: vec3<f32>, z: f32, rng: ptr<function, u32>) -> f32 {
    let u = vec2<f32>(rand(rng), rand(rng));
    let r = sqrt(u.x);
    let phi = 6.2831853 * u.y;
    let dir = vec3<f32>(r * cos(phi), sqrt(max(1.0 - u.x, 0.0)), r * sin(phi));
    // Two levels coarser than the froxel's: the open fraction is smooth.
    let level = min(u32(max(log2(z * 0.25), 0.0)) + FOG_SKY_LEVELS_UP, u_world.level_count - 1u);
    if (TRACE_TRANSLUCENT) {
        // Glass lets the sky in: crossing, untinted (the haze's ambient
        // is grey enough that a tint would not show).
        trace_translucent_begin(true);
    }
    let h = trace_secondary(p, dir, FOG_SKY_DISTANCE, level, FOG_SKY_SEGMENT_VOXELS);
    if (TRACE_TRANSLUCENT) {
        trace_translucent_begin(false);
    }
    return select(0.0, 1.0, fog_sky_escapes(h, p, dir));
}

// Whether probe ray `dir` from `p` (its first FOG_SKY_DISTANCE traced as
// `h`) reaches the sky: unblocked that far, it goes on at the coarsest
// level (secondary.wgsl trace_escapes). Counted open after 32 m alone,
// slanted rays in a cave wider than that would light its air with sky in
// patches of 1 m cells.
fn fog_sky_escapes(h: Hit, p: vec3<f32>, dir: vec3<f32>) -> bool {
    return !h.hit && trace_escapes(p + dir * FOG_SKY_DISTANCE, dir);
}

@compute @workgroup_size(4, 4, 4)
fn fog_emissive(@builtin(global_invocation_id) gid: vec3<u32>) {
    let step = max(u_fog.emit_step, 1u);
    let slices = (FOG_SIZE_Z + step - 1u) / step;
    if (gid.x >= FOG_SIZE_X || gid.y >= FOG_SIZE_Y || gid.z >= slices) {
        return;
    }
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(f32(FOG_SIZE_X), f32(FOG_SIZE_Y));
    let view = uv_ray_dir(uv);
    let z = fog_slice_distance(f32(gid.z * step) + 0.5 * f32(step) + u_fog.jitter);
    let p = u_camera.position + view * z;
    let sigma_fog = fog_density(p.y + u_fog.camera_height - u_camera.position.y);
    let scattering = sigma_fog * u_fog.albedo;
    var rng = pcg_hash(gid.x ^ pcg_hash(gid.y ^ pcg_hash(gid.z ^ pcg_hash(u_frame.frame * 5u + 3u))));
    var sky = 1.0;
    if ((u_fog.flags & FOG_FLAG_SKY) != 0u && sigma_fog > 0.0) {
        sky = fog_sky_cached(p, z, &rng);
    }
    var light = vec3<f32>(0.0);
    if ((u_fog.flags & FOG_FLAG_EMITTERS) != 0u) {
        light = fog_emitters_at(gid, p, view, z, scattering, &rng);
    }
    textureStore(fog_emit_out, gid, vec4<f32>(light, sky));
}

// Entry `fog_sky_update`, one thread per bucket (its winner of last
// frame, if any), then SKY_SWEEP threads re-tracing known slots in turn:
// the share of
// SKY_CELL_RAYS rays (from the cell's eight octant centres, cosine about
// up, the probe's reach and LOD) that escape.
@compute @workgroup_size(64)
fn fog_sky_update(@builtin(global_invocation_id) gid: vec3<u32>) {
    var slot: u32;
    if (gid.x < SKY_BUCKETS) {
        let bid = atomicExchange(&sky_grid[SKY_CELLS + gid.x], 0u);
        if (bid == 0u) {
            return;
        }
        slot = ((bid & 63u) << SKY_BUCKET_BITS) | gid.x;
    } else if (gid.x < SKY_BUCKETS + SKY_SWEEP) {
        slot = (u_sky_grid.sweep.x + gid.x - SKY_BUCKETS) % SKY_CELLS;
        if ((atomicLoad(&sky_grid[slot]) & SKY_KNOWN) == 0u) {
            return;
        }
    } else {
        return;
    }
    let s = vec3<i32>(vec3<u32>(slot % SKY_GRID_X, (slot / SKY_GRID_X) % SKY_GRID_Y, slot / (SKY_GRID_X * SKY_GRID_Y)));
    let o = u_sky_grid.origin.xyz;
    let dims = vec3<i32>(i32(SKY_GRID_X), i32(SKY_GRID_Y), i32(SKY_GRID_Z));
    // The window's one cell in this slot.
    let c = o + ((s - o) & (dims - vec3<i32>(1)));
    let lv = u_world.levels[0];
    let corner = vec3<f32>((c << vec3<u32>(SKY_CELL_SHIFT)) - lv.origin_chunk * CHUNK_SIZE);
    let cell_voxels = f32(1u << SKY_CELL_SHIFT);
    let level = min(FOG_SKY_LEVELS_UP, u_world.level_count - 1u);
    var rng = pcg_hash(slot ^ 0x5C3A11u);
    var open = 0u;
    if (TRACE_TRANSLUCENT) {
        trace_translucent_begin(true);
    }
    for (var k = 0u; k < SKY_CELL_RAYS; k++) {
        let octant = vec3<f32>(f32(k & 1u), f32((k >> 1u) & 1u), f32((k >> 2u) & 1u));
        let p = lv.base_rel_m + (corner + (octant * 0.5 + 0.25) * cell_voxels) / lv.voxels_per_m;
        // Stratified about up: ring k of SKY_CELL_RAYS, a random turn.
        let u = (f32(k) + rand(&rng)) / f32(SKY_CELL_RAYS);
        let phi = 6.2831853 * (f32(k) * 0.618034 + rand(&rng));
        let r = sqrt(u);
        let dir = vec3<f32>(r * cos(phi), sqrt(max(1.0 - u, 0.0)), r * sin(phi));
        let h = trace_secondary(p, dir, FOG_SKY_DISTANCE, level, FOG_SKY_SEGMENT_VOXELS);
        open += select(0u, 1u, fog_sky_escapes(h, p, dir));
    }
    if (TRACE_TRANSLUCENT) {
        trace_translucent_begin(false);
    }
    let value = u32(round(f32(open) * 255.0 / f32(SKY_CELL_RAYS)));
    atomicStore(&sky_grid[slot], SKY_KNOWN | sky_tag(c) | value);
}

// Entry `fog_sky_invalidate`: a thread per changed brick and cell of the
// box round it; the cell is forgotten (bid for again when a froxel
// reads it).
@compute @workgroup_size(64)
fn fog_sky_invalidate(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u32(2 * SKY_FORGET_SIDE + 1);
    let hgt = u32(SKY_FORGET_BELOW + SKY_FORGET_ABOVE + 1);
    let per = w * w * hgt;
    let k = gid.x / per;
    if (k >= min(u32(u_sky_grid.origin.w), SKY_MAX_CHANGES)) {
        return;
    }
    let i = gid.x % per;
    let d = vec3<i32>(i32(i % w), i32((i / w) % hgt), i32(i / (w * hgt))) - vec3<i32>(SKY_FORGET_SIDE, SKY_FORGET_BELOW, SKY_FORGET_SIDE);
    // A brick is 8 voxels: its cell, then the box.
    let c = ((u_sky_grid.changes[k].xyz << vec3<u32>(3u)) >> vec3<u32>(SKY_CELL_SHIFT)) + d;
    if (sky_cell_inside(c)) {
        atomicStore(&sky_grid[sky_slot(c)], 0u);
    }
}
