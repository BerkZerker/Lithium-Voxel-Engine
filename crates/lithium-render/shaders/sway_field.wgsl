// sway_field.wgsl: the foliage sway's per-frame field (lithium_core::sway,
// docs/systems/wind-math.md §8-§10), for levels 0 and 1:
//
// - `ground`: per brick corner (level-local corner (cx, cz), 0..=dims * 8),
//   the ground of the corner's voxel column, the highest occupied voxel of
//   no sway class in the level window (Rust: World::sway_ground), into
//   `ground_raw`;
// - `field`: per brick column (0..dims * 8), the highest of its four
//   corners' grounds and the packed amplitudes at its centre column
//   (Rust: World::sway_column, SwayParams::amplitudes), held against last
//   frame's field where it covers the column (Rust:
//   sway::hold_amplitudes), into `field_out`, which the tracing passes
//   read as `sway_field` (world.wgsl); and into `column_state` the
//   column's leaf flutter and whether its displacements or flutter
//   changed since last frame (the rewrite's check skips the bricks around
//   which nothing changed; the rewrite compares each row with last
//   frame's field).
//
// Integer arithmetic only, the Rust twins' line for line: the CPU raycast
// computes the same fresh field from the same SwayParams (u_sway); the
// hold is the GPU's alone (the tests' twin: gpu_sway.rs Held).
//
// Group 0 is the world without its sway bindings (GpuWorld::
// base_layout: this pass writes them); group 2 (Rust twin:
// lithium_render::passes::sway): the field, the raw ground and the column
// states, written; last frame's field and where it lies, read.

#include "common.wgsl"
#include "trace.wgsl"

@group(2) @binding(0) var<storage, read_write> field_out: array<vec2<u32>>;
@group(2) @binding(1) var<storage, read_write> ground_raw: array<i32>;
// Last frame's field (world.wgsl sway_field_prev), in last frame's window.
@group(2) @binding(2) var<storage, read> field_prev: array<vec2<u32>>;

// Where last frame's field lies (Rust twin: passes::sway::SwayHold).
struct SwayHold {
    // Per level, this frame's window origin minus last frame's, in brick
    // columns (x, z): last frame's index of a column is its index plus this.
    shift: array<vec4<i32>, 2>,
    // 1: field_prev holds last frame's swayed field in windows of this
    // frame's size; 0: none (the fresh amplitudes stand).
    valid: u32,
    // 1: every column counts as changed (no usable field_prev at the same
    // indices, or the displacement's parameters changed).
    all: u32,
    _pad0: u32,
    _pad1: u32,
}
@group(2) @binding(3) var<uniform> u_hold: SwayHold;
// Per brick column (sway_column_index): its leaf flutter + 1 (bits 0-1),
// COLUMN_FRESH, last frame's flutter + 1 (bits 4-5), COLUMN_BLADE and
// COLUMN_TREE (sway_rewrite.wgsl column_state).
@group(2) @binding(4) var<storage, read_write> column_state: array<u32>;

// field_prev holds no last frame's field of the column at its index:
// every row around it counts as changed (sway_rewrite.wgsl COLUMN_FRESH).
const COLUMN_FRESH: u32 = 8u;
// The column's blade or tree displacements differ from last frame's at
// some height (a new ground: both; sway_rewrite.wgsl).
const COLUMN_BLADE: u32 = 64u;
const COLUMN_TREE: u32 = 128u;

// Held amplitudes `prev` moved towards the fresh `fresh`, each byte by as
// little as keeps it within SWAY_HOLD_Q4 of the fresh one (Rust:
// sway::hold_amplitudes).
fn sway_hold(prev: u32, fresh: u32) -> u32 {
    var out = 0u;
    for (var s = 0u; s < 32u; s += 8u) {
        let f = sway_byte(fresh, s);
        let h = clamp(sway_byte(prev, s), f - SWAY_HOLD_Q4, f + SWAY_HOLD_Q4);
        out |= (bitcast<u32>(h) & 0xFFu) << s;
    }
    return out;
}

// Whether sway class `kind`'s displacements (1 blade, 2 tree) of a level
// `lod` brick column are the same at every height under packed amplitudes
// `a` and `b` over the same ground. SwayParams::displacement depends on the
// height above the ground alone, is zero at or under it, and constant from
// the profile top and the max up, so the heights below both are compared.
fn sway_rows_same(kind: u32, lod: u32, a: u32, b: u32) -> bool {
    let shift = select(0u, 16u, kind == 2u);
    if ((((a ^ b) >> shift) & 0xFFFFu) == 0u) {
        return true;
    }
    let p = u_sway;
    var r = select(p.blade_height_r, p.tree_height_r, kind == 2u);
    var top = select(p.blade_height_q6, p.tree_height_q6, kind == 2u);
    let mx = select(p.blade_max, p.tree_max, kind == 2u);
    let curve = select(p.blade_curve, p.tree_curve, kind == 2u);
    if (lod == 1u) {
        r = select(p.blade_height1_r, p.tree_height1_r, kind == 2u);
        top = select(p.blade_height1_q6, p.tree_height1_q6, kind == 2u);
    }
    let mxl = (mx + (1 << lod) - 1) >> lod;
    let h = max((top + (64 << lod) - 1) >> (6u + lod), mxl);
    let amp = vec4<i32>(sway_byte(a, shift), sway_byte(a, shift + 8u), sway_byte(b, shift), sway_byte(b, shift + 8u)) * 64;
    let half = 1 << (21u + lod);
    let sh = vec4<u32>(22u + lod);
    for (var t = 1; t <= h; t++) {
        let hn = (min(t << (6u + lod), top) * r) >> 16u;
        let wq = select(hn, (hn * hn) >> 12u, curve != 0u);
        let m = vec4<i32>(min(mxl, t));
        let d = clamp((amp * wq + half) >> sh, -m, m);
        if (any(d.xy != d.zw)) {
            return false;
        }
    }
    return true;
}

// The phase jitter of the level `lod` brick column centred on level 0
// voxel column (x, z), Q12: the jitter lattice blended over it and its
// eight neighbours (1 2 1 per axis), the spread scaled back by 8/3 (Rust:
// SwayParams::jitter_blend).
fn sway_jitter(x: i32, z: i32, lod: u32) -> u32 {
    let s = i32(8) << lod;
    var sum = 0;
    for (var dz = -1; dz <= 1; dz++) {
        for (var dx = -1; dx <= 1; dx++) {
            let w = (2 - dx * dx) * (2 - dz * dz);
            sum += w * sway_lattice(u_sway.jitter_seed, x + dx * s, z + dz * s);
        }
    }
    // (sum / 16 - 2048) * 8 / 3, as (sum - 16 * 2048) / 6.
    let dev = sum - 16 * 2048;
    return u32(clamp(2048 + ((dev * 683) >> 12u), 0, 4095));
}

// SwayEmitter.kind (Rust: lithium_core::sway::GUST_*).
const SWAY_GUST_BLAST: u32 = 0u;
const SWAY_GUST_VORTEX: u32 = 1u;
const SWAY_GUST_DIRECTIONAL: u32 = 2u;

// What emitter `e` adds to the amplitudes (blade x, z, tree x, z, Q4
// voxels) of the brick column centred on level 0 voxel column (x, z):
// the falloff (1 - rho^2)^2 times 4 rho along the radial (blast) or
// tangential (vortex) direction, or the fan's direction (Rust:
// SwayEmitter::push, bit for bit).
fn sway_gust(e: SwayEmitter, x: i32, z: i32) -> vec4<i32> {
    let dx = x - e.cx;
    let dz = z - e.cz;
    let r = u32(e.radius);
    if (u32(abs(dx)) >= r || u32(abs(dz)) >= r) {
        return vec4<i32>(0);
    }
    let rr = u32(dx * dx + dz * dz);
    let r2 = r * r;
    if (rr >= r2) {
        return vec4<i32>(0);
    }
    let rho2 = i32((rr << 12u) / r2);
    let one = 4096 - rho2;
    let fall = (one * one) >> 12u;
    var v = vec2<i32>(e.dir_x, e.dir_z);
    if (e.kind == SWAY_GUST_BLAST) {
        v = vec2<i32>(dx * 16384 / e.radius, dz * 16384 / e.radius);
    } else if (e.kind == SWAY_GUST_VORTEX) {
        v = vec2<i32>(-dz * 16384 / e.radius, dx * 16384 / e.radius);
    }
    let b = (e.blade * fall) >> 12u;
    let t = (e.tree * fall) >> 12u;
    return vec4<i32>((b * v.x) >> 12u, (b * v.y) >> 12u, (t * v.x) >> 12u, (t * v.y) >> 12u);
}

// The packed amplitudes at level 0 voxel column (x, z) for a brick column
// of level `lod` (Rust: SwayParams::amplitudes).
fn sway_amplitudes(x: i32, z: i32, lod: u32) -> u32 {
    let p = u_sway;
    let g = sway_octave(p.gust_seed, x, z, i32(p.gust_scale), vec2<i32>(p.gust_cell_x, p.gust_cell_z), vec2<i32>(p.gust_frac_x, p.gust_frac_z));
    let tcell = vec2<i32>(p.turb_cell_x, p.turb_cell_z);
    let tfrac = vec2<i32>(p.turb_frac_x, p.turb_frac_z);
    let ts = i32(p.turb_scale);
    let t1 = sway_octave(p.turb_seed, x, z, ts, tcell, tfrac);
    let half = ts >> 1u;
    let t2 = sway_octave(p.turb_seed2, x + half, z + half, ts, tcell, tfrac);
    let jit = sway_jitter(x, z, lod);
    let jq = select(p.jitter, p.jitter1, lod == 1u);
    let osc_b = sway_swing(p.phase_seed, x, z, p.blade_phase, p.blade_phase_scale, (jit * (jq & 0xFFFFu)) >> 8u);
    let osc_t = sway_swing(p.phase_seed, x, z, p.tree_phase, p.tree_phase_scale, (jit * (jq >> 16u)) >> 8u);
    let along_b = ((p.blade_gust * g) >> 12u) + ((p.blade_swing * osc_b) >> 12u);
    let along_t = ((p.tree_gust * g) >> 12u) + ((p.tree_swing * osc_t) >> 12u);
    let bx = ((along_b * p.dir_x) >> 14u) + ((p.blade_turb * t1) >> 12u);
    let bz = ((along_b * p.dir_z) >> 14u) + ((p.blade_turb * t2) >> 12u);
    let tx = ((along_t * p.dir_x) >> 14u) + ((p.tree_turb * t1) >> 12u);
    let tz = ((along_t * p.dir_z) >> 14u) + ((p.tree_turb * t2) >> 12u);
    var a = vec4<i32>(bx, bz, tx, tz);
    for (var k = 0u; k < min(p.emitter_count, 4u); k++) {
        a += sway_gust(p.emitters[k], x, z);
    }
    if (lod == 1u) {
        // Level 1's gains (Q4; 16 leaves the amplitude as it is).
        let gb = i32(p.level1_gain & 0xFFFFu);
        let gt = i32(p.level1_gain >> 16u);
        a = (a * vec4<i32>(gb, gb, gt, gt)) >> vec4<u32>(4u);
    }
    let c = clamp(a, vec4<i32>(-127), vec4<i32>(127));
    let b = bitcast<vec4<u32>>(c) & vec4<u32>(0xFFu);
    return b.x | (b.y << 8u) | (b.z << 16u) | (b.w << 24u);
}

// Whether material `m` is solid and stays where it is (Rust:
// World::sway_still).
fn sway_still(m: u32) -> bool {
    return m != 0u && (materials[m].flags & SWAY_FLAGS) == 0u;
}

// The raw ground of level `li`'s level-local voxel column (x, z), x and z
// multiples of 8 (a brick corner): level-local y (Rust:
// World::sway_ground).
fn sway_column_ground(li: u32, x: i32, z: i32) -> i32 {
    let l = u_world.levels[li];
    let dims = vec3<i32>(l.dims);
    if (x < 0 || z < 0 || x >= dims.x * CHUNK_SIZE || z >= dims.z * CHUNK_SIZE) {
        return SWAY_GROUND_NONE;
    }
    let bx = (x >> 3u) & 7;
    let bz = (z >> 3u) & 7;
    for (var cy = dims.y - 1; cy >= 0; cy--) {
        let cref = level_tables[l.table_offset + toroidal_slot(vec3<i32>(x >> 6u, cy, z >> 6u), l.origin_mod, dims)];
        if (cref >= REF_EMPTY_FAR) {
            continue; // empty (plain or with a distance) or unloaded
        }
        if ((cref & REF_UNIFORM_FLAG) != 0u) {
            if (sway_still(cref & 0xFFu)) {
                return cy * 64 + 63;
            }
            continue;
        }
        for (var by = 7; by >= 0; by--) {
            let bref = chunks[cref].bricks[u32(bx + by * 8 + bz * 64)];
            if (bref == REF_EMPTY) {
                continue;
            }
            if ((bref & REF_UNIFORM_FLAG) != 0u) {
                if (sway_still(bref & 0xFFu)) {
                    return cy * 64 + by * 8 + 7;
                }
                continue;
            }
            // Column (0, 0) of the brick: voxel index y * 8.
            for (var vy = 7; vy >= 0; vy--) {
                let i = u32(vy * 8);
                let m = brick_material(bref, i);
                if (sway_still(m)) {
                    return cy * 64 + by * 8 + vy;
                }
            }
        }
    }
    return SWAY_GROUND_NONE;
}

// Index in ground_raw of level li's brick corner (cx, cz) (0..=dims * 8):
// level 0's (dims.x * 8 + 1) x (dims.z * 8 + 1) corners, then level 1's.
fn sway_corner_index(li: u32, cx: i32, cz: i32) -> u32 {
    let d0 = u_world.levels[0].dims;
    var base = 0u;
    var w = d0.x * 8u + 1u;
    if (li == 1u) {
        base = w * (d0.z * 8u + 1u);
        w = u_world.levels[1].dims.x * 8u + 1u;
    }
    return base + u32(cz) * w + u32(cx);
}

// Whether (cx, cz) is a corner of level `li`'s grid.
fn sway_in_field(li: u32, cx: i32, cz: i32) -> bool {
    let d = vec2<i32>(u_world.levels[li].dims.xz) * 8;
    return cx >= 0 && cz >= 0 && cx <= d.x && cz <= d.y;
}

@compute @workgroup_size(8, 8, 1)
fn ground(@builtin(global_invocation_id) gid: vec3<u32>) {
    let li = gid.z;
    let cx = i32(gid.x);
    let cz = i32(gid.y);
    if (li >= min(u_world.level_count, SWAY_LEVELS) || !sway_in_field(li, cx, cz)) {
        return;
    }
    ground_raw[sway_corner_index(li, cx, cz)] = sway_column_ground(li, cx * 8, cz * 8);
}

@compute @workgroup_size(8, 8, 1)
fn field(@builtin(global_invocation_id) gid: vec3<u32>) {
    let li = gid.z;
    let bx = i32(gid.x);
    let bz = i32(gid.y);
    if (li >= min(u_world.level_count, SWAY_LEVELS)) {
        return;
    }
    let l = u_world.levels[li];
    let d = vec2<i32>(l.dims.xz) * 8;
    if (bx >= d.x || bz >= d.y) {
        return;
    }
    let g = max(
        max(ground_raw[sway_corner_index(li, bx, bz)], ground_raw[sway_corner_index(li, bx + 1, bz)]),
        max(ground_raw[sway_corner_index(li, bx, bz + 1)], ground_raw[sway_corner_index(li, bx + 1, bz + 1)]),
    );
    let x0 = (l.origin_chunk.x * 64 + bx * 8 + 4) << l.lod;
    let z0 = (l.origin_chunk.z * 64 + bz * 8 + 4) << l.lod;
    let i = sway_column_index(li, bx, bz);
    // Off, the amplitudes are zero.
    var amps = 0u;
    if ((u_sway.flags & SWAY_FLAG_ON) != 0u) {
        amps = sway_amplitudes(x0, z0, l.lod);
        // Held against last frame's field where it covers the column (at
        // its index there, q).
        let q = vec2<i32>(bx, bz) + u_hold.shift[li].xy;
        if (u_hold.valid != 0u && all(q >= vec2<i32>(0)) && all(q < d)) {
            amps = sway_hold(field_prev[sway_column_index(li, q.x, q.y)].y, amps);
        }
    }
    let out = vec2<u32>(bitcast<u32>(g), amps);
    field_out[i] = out;
    // The leaf flutter (level 0; sway_rewrite.wgsl column_flutter).
    var f = 0;
    if (l.lod == 0u) {
        f = sway_flutter(u_sway, l.origin_chunk.x * 8 + bx, l.origin_chunk.z * 8 + bz);
    }
    // Without `all`, the windows did not move: field_prev holds last
    // frame's field at the same index.
    let was = column_state[i] & 3u;
    let fresh = u_hold.all != 0u;
    var classes = 0u;
    if (!fresh) {
        let prev = field_prev[i];
        if (prev.x != out.x) {
            classes = COLUMN_BLADE | COLUMN_TREE;
        } else {
            classes = select(COLUMN_BLADE, 0u, sway_rows_same(1u, l.lod, prev.y, amps)) | select(COLUMN_TREE, 0u, sway_rows_same(2u, l.lod, prev.y, amps));
        }
    }
    column_state[i] = u32(f + 1) | select(0u, COLUMN_FRESH, fresh) | (was << 4u) | classes;
}
