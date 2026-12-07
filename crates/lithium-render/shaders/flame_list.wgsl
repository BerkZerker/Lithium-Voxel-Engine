// flame_list.wgsl: lists this frame's flame units for the spray pass
// (lighting.md "Fire"; levels and columns in flame_column.wgsl). `tiles` keeps each depth tile's farthest
// G-buffer depth; `count` gives every light in view and not hidden
// behind those depths the budget
// steps at which its level is the one drawn for its 16-voxel cell and
// sums the units each step would draw (a light's cubes and sparks, an
// upper bound); `emit` takes the first step within the budget (past the
// last, it thins the lights evenly), walks each chosen light's column
// once and lists the units on screen, a light's in one run of slots,
// and lists the big ones again for a workgroup each; `args` writes the
// spray pass's indirect dispatches. Bind group 2 (Rust twin:
// passes::spray::flames::FlameDraw).

#include "flame_column.wgsl"

@group(2) @binding(0) var<uniform> u_spray: SprayUniform;
@group(2) @binding(1) var<storage, read> flame_lights: array<FlameLight>;
// Per light: bit b set when it is drawn at budget step b.
@group(2) @binding(2) var<storage, read_write> flame_steps: array<u32>;
// FLAME_HEAD words (see flame_column.wgsl), then the big units' slots.
@group(2) @binding(3) var<storage, read_write> flame_list: array<atomic<u32>>;
// The units (FlameBox's list form), `flame_slots` of them.
@group(2) @binding(4) var<storage, read_write> flame_units: array<vec4<u32>>;
// The small and the big kernels' dispatches (x, y, z each).
@group(2) @binding(5) var<storage, read_write> flame_args: array<u32>;
@group(2) @binding(6) var gbuffer_depth: texture_2d<f32>;
// Per FLAME_TILE square of pixels, row by row: its farthest depth's bits.
@group(2) @binding(7) var<storage, read_write> flame_tiles: array<u32>;

override WG: u32 = 64u;

var<workgroup> step_units: array<atomic<u32>, FLAME_BIASES>;
var<workgroup> tile_far: atomic<u32>;

// Depth tiles a row.
fn flame_tile_row() -> u32 {
    return (u_frame.internal_size.x + FLAME_TILE - 1u) / FLAME_TILE;
}

// One workgroup per tile, a thread per 2 x 2 pixels (depths are
// non-negative, so their bits order as they do).
@compute @workgroup_size(8, 8)
fn tiles(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) li: u32,
) {
    if (li == 0u) {
        atomicStore(&tile_far, 0u);
    }
    workgroupBarrier();
    let size = u_frame.internal_size;
    let base = wid.xy * FLAME_TILE + lid.xy * 2u;
    var far = 0.0;
    for (var k = 0u; k < 4u; k++) {
        let p = base + vec2<u32>(k & 1u, k >> 1u);
        if (all(p < size)) {
            far = max(far, textureLoad(gbuffer_depth, p, 0).x);
        }
    }
    atomicMax(&tile_far, bitcast<u32>(far));
    workgroupBarrier();
    if (li == 0u) {
        flame_tiles[wid.x + wid.y * flame_tile_row()] = atomicLoad(&tile_far);
    }
}

// Whether sphere `sp` (flame_sphere) lies behind the G-buffer's depth
// everywhere it may cover: the rectangle of its box's corners, over the
// tiles' farthest depths.
fn flame_hidden(sp: vec4<f32>) -> bool {
    let near = length(sp.xyz) - sp.w;
    if (near <= u_camera.near) {
        return false;
    }
    let size = vec2<f32>(u_frame.internal_size);
    var lo = vec2<f32>(3.0e38);
    var hi = vec2<f32>(-3.0e38);
    for (var k = 0u; k < 8u; k++) {
        let o = select(vec3<f32>(-sp.w), vec3<f32>(sp.w), (vec3<u32>(k) & vec3<u32>(1u, 2u, 4u)) != vec3<u32>(0u));
        let c = u_camera.view_proj * vec4<f32>(sp.xyz + o, 1.0);
        if (c.w <= u_camera.near) {
            return false;
        }
        let px = clip_to_uv(c) * size;
        lo = min(lo, px);
        hi = max(hi, px);
    }
    let top = vec2<f32>(u_frame.internal_size - vec2<u32>(1u));
    let t0 = vec2<u32>(clamp(lo, vec2<f32>(0.0), top)) / FLAME_TILE;
    let t1 = vec2<u32>(clamp(hi, vec2<f32>(0.0), top)) / FLAME_TILE;
    let span = t1 - t0 + vec2<u32>(1u);
    if (span.x * span.y > FLAME_HIDE_TILES) {
        return false;
    }
    let row = flame_tile_row();
    for (var y = t0.y; y <= t1.y; y++) {
        for (var x = t0.x; x <= t1.x; x++) {
            if (bitcast<f32>(flame_tiles[x + y * row]) >= near) {
                return false;
            }
        }
    }
    return true;
}

// The budget step drawn this frame: the first within the budget, else
// the last.
fn flame_step() -> u32 {
    for (var b = 0u; b < FLAME_BIASES; b++) {
        if (atomicLoad(&flame_list[b]) <= u_spray.flame_budget) {
            return b;
        }
    }
    return FLAME_BIASES - 1u;
}

// One thread per light (rows of workgroups past passes::spray::ROW_GROUPS).
@compute @workgroup_size(WG)
fn count(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    if (lid < FLAME_BIASES) {
        atomicStore(&step_units[lid], 0u);
    }
    workgroupBarrier();
    let i = gid.x + gid.y * groups.x * WG;
    if (i < u_spray.flame_lights) {
        let l = flame_lights[i];
        var steps = 0u;
        let sp = flame_sphere(l);
        if (flame_in_view(sp) && !(u_spray.flame_hide != 0u && flame_hidden(sp))) {
            let level = flame_level(l);
            let units = flame_expected(l) + flame_sparks_flying(flame_cell(l), flame_salt(level));
            let dist = flame_cell_distance(l);
            let scale = flame_pixel_scale();
            for (var b = 0u; b < FLAME_BIASES; b++) {
                if (flame_lod(dist, scale, b) == level) {
                    steps |= 1u << b;
                    atomicAdd(&step_units[b], units);
                }
            }
        }
        flame_steps[i] = steps;
    }
    workgroupBarrier();
    if (lid < FLAME_BIASES) {
        let n = atomicLoad(&step_units[lid]);
        if (n > 0u) {
            atomicAdd(&flame_list[lid], n);
        }
    }
}

// List unit `u` (camera-relative centre `pos`, word `w`, half edge
// `half` metres) in slot `at`, or leave the slot empty when it is off
// screen.
fn flame_put(at: u32, pos: vec3<f32>, half: f32, w: u32) {
    let s = flame_rect(pos, half);
    var word = w;
    if (!s.visible) {
        word = FLAME_UNIT_NONE;
    } else if (rect_pixels(s) > FLAME_SMALL_PIXELS) {
        let k = atomicAdd(&flame_list[FLAME_BIG], 1u);
        if (k < FLAME_BIG_CAP) {
            atomicStore(&flame_list[FLAME_HEAD + k], at);
            word |= FLAME_UNIT_BIG;
        }
    }
    flame_units[at] = vec4<u32>(bitcast<vec3<u32>>(pos), word);
}

@compute @workgroup_size(WG)
fn emit(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let i = gid.x + gid.y * groups.x * WG;
    if (i >= u_spray.flame_lights) {
        return;
    }
    let b = flame_step();
    if (((flame_steps[i] >> b) & 1u) == 0u) {
        return;
    }
    let fl = flame_lights[i];
    let v = fl.voxel;
    let level = flame_level(fl);
    let budget = u_spray.flame_budget;
    let units = atomicLoad(&flame_list[b]);
    if (units > budget) {
        // Past the coarsest step: keep an even share of the lights.
        let keep = u32(f32(budget) / f32(units) * 65536.0);
        if ((flame_hash_voxel(v, 0x3C6EF372u ^ level) & 0xFFFFu) >= keep) {
            return;
        }
    }
    let s = 1u << level;
    let si = i32(s);
    let sf = f32(s);
    let tall = flame_tall(fl);
    let cubes = flame_cubes(fl);
    let cv = flame_cell(fl);
    let lsalt = flame_salt(level);
    // This instant's height, shared by a 2x2 group of cells so the
    // columns gather into tongues: mostly low, now and then the full
    // height, one cell more or less per column.
    let step = u_spray.flame_step;
    let salt = (step * 0x632BE5ABu) ^ lsalt;
    let cell = vec3<i32>(flame_half_floor(cv.x), cv.y, flame_half_floor(cv.z));
    let h = f32(flame_hash_voxel(cell, salt) & 0xFFFFu) / 65535.0;
    let jitter = flame_hash_voxel(cv, salt ^ 0x2545F491u) % 3u;
    let top = clamp(u32(round(h * h * f32(cubes - 1u))) + jitter, 1u, cubes);
    let sparks = flame_sparks_flying(cv, lsalt);
    let n = top + sparks;
    let at = atomicAdd(&flame_list[FLAME_TAKEN], n);
    let slots = u_spray.flame_slots;
    if (at + n > slots) {
        // Only when the units drawn outran the expected by more than
        // the slots' slack: the rest of the slots stay empty.
        for (var k = at; k < slots; k++) {
            flame_units[k] = vec4<u32>(0u, 0u, 0u, FLAME_UNIT_NONE);
        }
        return;
    }
    let w = u_world.levels[0];
    let origin = w.origin_chunk * 64;
    let vpm = w.voxels_per_m;
    // The column, walked once: sideways steps and holes grow towards
    // the tip.
    var x = vec3<i32>(0);
    for (var k = 1u; k <= top; k++) {
        let r = flame_hash_voxel(cv + vec3<i32>(0, i32(k), 0), (step ^ 0x5BD1E995u) ^ lsalt);
        if (k >= 3u && r % 4u == 0u) {
            x.x += i32((r >> 4u) % 3u) - 1;
            x.z += i32((r >> 8u) % 3u) - 1;
        }
        let frac = f32(k - 1u) / f32(max(cubes, 2u) - 1u);
        let slot = at + k - 1u;
        if (k > 1u && ((r >> 12u) & 255u) < u32(frac * 140.0)) {
            flame_units[slot] = vec4<u32>(0u, 0u, 0u, FLAME_UNIT_NONE);
            continue;
        }
        let off = vec3<f32>(v + x * si + vec3<i32>(0, 1 + i32(k - 1u) * si, 0) - origin) + 0.5 * sf;
        let code = u32(round(frac * 254.0));
        flame_put(slot, flame_at(off), (0.5 * sf) / vpm, code | (level << 8u));
    }
    var put = 0u;
    for (var sp = 0u; sp < u_spray.flame_sparks; sp++) {
        let seed = flame_spark_seed(cv, sp, lsalt);
        if (!flame_spark_flies(cv, seed)) {
            continue;
        }
        let f = u_spray.spark_t + f32(seed & 0xFFFFu) / 65536.0;
        let phase = fract(f);
        let r = flame_hash_voxel(cv, seed ^ (u_spray.spark_life + u32(f >= 1.0)));
        let drift = vec3<f32>(
            (f32(r & 255u) / 255.0 - 0.5) * 4.0,
            0.0,
            (f32((r >> 8u) & 255u) / 255.0 - 0.5) * 4.0,
        );
        let rise = phase * SPARK_RISE * f32(tall);
        let axis = normalize(vec3<f32>(
            f32((r >> 16u) & 255u) - 127.5,
            f32(r >> 24u) - 127.5,
            f32((seed >> 16u) & 255u) - 127.5,
        ));
        let angle = (phase * SPARK_TURNS + f32(seed >> 24u) / 256.0) * 6.2831853;
        let q = vec4<f32>(axis * sin(angle * 0.5), cos(angle * 0.5));
        let off = vec3<f32>(v - origin) + vec3<f32>(0.5 * sf, 1.0 + 0.5 * sf + rise, 0.5 * sf)
            + drift * phase * sf;
        flame_put(at + top + put, flame_at(off), (SPARK_HALF * sf) / vpm, flame_spark_word(q, level));
        put++;
    }
}

@compute @workgroup_size(1)
fn args() {
    let n = min(atomicLoad(&flame_list[FLAME_TAKEN]), u_spray.flame_slots);
    flame_args[0] = (n + WG - 1u) / WG;
    flame_args[1] = 1u;
    flame_args[2] = 1u;
    flame_args[3] = min(atomicLoad(&flame_list[FLAME_BIG]), FLAME_BIG_CAP);
    flame_args[4] = 1u;
    flame_args[5] = 1u;
}
