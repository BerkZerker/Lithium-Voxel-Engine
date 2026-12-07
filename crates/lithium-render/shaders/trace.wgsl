// trace.wgsl: world traversal, the heart of the engine (ARCHITECTURE §5).
//
// The only shader that knows the world structure. It mirrors
// lithium_core::raycast line for line (same control flow, same constants);
// `cargo test -p lithium-render -- --ignored` checks that the two agree.
//
// Coordinates: rays come in metres relative to the render origin. Each
// level traces in *level-local voxel space*: origin at the level window's
// min corner, scaled by voxels_per_m, so every float stays small. `t` is in
// units of the world-space direction at every level.
//
// Translucent voxels (Rust: TraceSkips::translucent): with
// TRACE_TRANSLUCENT, a ray whose trace_skip_translucent is set crosses
// voxels of translucent materials instead of stopping at them and adds
// the path inside them to trace_translucent_t and its optical depth to
// trace_optical_depth (the caller clears both before the ray, trace_translucent_begin). The chunk, brick and voxel walks are
// untouched: they stop at a translucent cell as at any other, and
// trace_world records the cell (a uniform chunk or brick whole, else the
// voxel) and traces the level on from just past it.
//
// Dynamic objects (ARCHITECTURE §4.8) are traced after the world, up to
// the world hit: each object's ray is transformed into its object voxel
// space and runs the same brick and voxel DDA (trace_chunk) over the
// object's brick table.

#include "common.wgsl"
#include "world.wgsl"
#include "trace_backend.wgsl"
#include "foliage.wgsl"

// Rust twin: lithium_core::Hit (plus `hit`, and `iterations` on a miss as
// in lithium_core::TraceResult).
struct Hit {
    hit: bool,
    // Ray parameter of the entry point.
    t: f32,
    // Outward normal of the entered face (unit axis vector, never zero).
    normal: vec3<i32>,
    material: u32,
    // Level index the hit was found in (== lod).
    level: u32,
    // Absolute level voxel coordinate of the hit voxel.
    voxel: vec3<i32>,
    // DDA steps taken; MAX_TOTAL_ITERATIONS for a capped ray.
    iterations: u32,
    // Index into `objects` of the object hit, OBJECT_NONE for the world.
    // For objects, `voxel` is the object voxel plus its voxel_origin and
    // `normal` is in object axes (hit_world_normal turns it).
    object: u32,
}

// Per-level ray state shared by the nested DDAs (Rust: raycast::LevelRay).
struct LevelRay {
    // Origin and direction in level-local voxel space.
    o: vec3<f32>,
    d: vec3<f32>,
    inv_d: vec3<f32>,
    step: vec3<i32>,
    level: u32,
    // Absolute voxel coordinate of the level-local origin.
    origin_voxel: vec3<i32>,
}

// Beam skip distance (GPU only). Primary rays set it from their tile's
// conservative beam distance (beam.wgsl): no ray of the tile can hit
// anything before it. With TRACE_RESTART each level's chunk walk starts
// at the chunk containing that point, and chunks and bricks that end before it are not descended into; those cells could only have
// returned a miss, so hits are identical and only the walk is shorter.
// Everything else leaves it at 0.
var<private> trace_skip_t: f32 = 0.0;

// The LOD hand-over blend (off by default; FRAME_FLAG_LOD_BLEND,
// traversal.md "The hand-over blend"). Only primary rays set it, from a
// per-pixel, per-frame noise in [0, 1): such a ray hands each level over
// at its trace distance less this share of LOD_BLEND_BAND of it, so
// across the band a surface shows the fine or the coarse level with a
// probability growing with its distance and the TAA averages the two
// into a ramp instead of a step. Everything else (and the CPU twin,
// raycast/levels.rs) leaves it at 0: the hand-over exactly at
// max_trace_distance.
var<private> trace_lod_cut: f32 = 0.0;

// Share of each level's trace distance the hand-over blend's band covers
// (its inner edge at (1 - LOD_BLEND_BAND) max_trace_distance).
const LOD_BLEND_BAND: f32 = 0.25;

// Where level `l` hands over to the next for this ray: its trace
// distance, brought in by the blend's cut (exactly it when the cut is 0).
fn level_reach(l: LevelInfo) -> f32 {
    return select(l.max_trace_distance * (1.0 - LOD_BLEND_BAND * trace_lod_cut), l.max_trace_distance, trace_lod_cut == 0.0);
}

// Pipeline constant (Rust: passes::primary::PRIMARY_CONSTANTS), true only
// in the primary pass: the chunk DDA computes t_next from the cell on
// every step instead of accumulating it, so a walk restarted at
// trace_skip_t produces bit-identical t values to the walk from t0. Off,
// the DDA accumulates (a little cheaper; secondary rays never restart).
override TRACE_RESTART: bool = false;

// Pipeline constant (Rust: passes::OBJECT_CONSTANT): whether this
// pipeline traces dynamic objects at all. The renderer builds the tracing
// passes both ways and binds the object variant only while the world has
// objects, so without objects the shader holds no object code (it costs
// registers and so occupancy even when skipped at run time).
override TRACE_OBJECTS: bool = false;

// Pipeline constant (Rust: passes::lighting::LIGHTING_CONSTANTS), true in
// the lighting pass: each chunk's brick walk is clipped to the chunk's
// tight brick box (chunk_boxes). Exact: the walk steps through the same
// cells with the same arithmetic and finds the same hit; it only skips
// the mask reads before the box and the cells after it. Helpful for
// secondary rays, but slower for primary rays (which already start near
// their hit at the beam distance, where the extra loop diverges), so the
// primary pass leaves it off. The GPU tests compare the walk with and
// without it bit for bit.
override TRACE_BOXES: bool = false;

// Pipeline constant (Rust: passes::primary::PRIMARY_CONSTANTS), true in
// the primary pass: the chunk walk jumps over cubes of EMPTY chunks using
// the distances the level tables carry (REF_EMPTY_FAR). Exact in both the
// accumulating and the TRACE_RESTART form: the walk's state where it
// leaves the cube is replayed with the walk's own arithmetic
// (jump_empty_cube). Helps primary rays, while short LOD-stepped
// secondary segments are faster without it, so lighting leaves it off.
// The GPU tests compare the walk with and without it bit for bit.
override TRACE_JUMPS: bool = false;

// Pipeline constant (Rust: passes::OUTSIDE_CONSTANT): whether a ray may
// start outside level min_level's window (if so, it reads each finer
// level from where it enters that level's window, `finer_entry`). Every
// renderer ray starts inside, so the renderer leaves it off to avoid the
// unused branch overhead in the primary pass; the GPU tests, whose rays
// start anywhere, turn it on.
override TRACE_OUTSIDE: bool = false;

// Pipeline constant (Rust: passes::TRANSLUCENT_CONSTANT): whether this
// pipeline handles translucent materials at all. The renderer builds the
// tracing passes both ways and binds the translucent variant only while
// the world mirror holds translucent voxels, so a world without them
// renders the same bytes at the same cost (as TRACE_OBJECTS).
override TRACE_TRANSLUCENT: bool = false;

// Per-ray translucency state (Rust: TraceSkips::translucent and
// TraceResult::transmission). Set trace_skip_translucent and clear the two
// sums before a ray that should cross translucent voxels.
var<private> trace_skip_translucent: bool = false;
// Path length inside translucent voxels (units of the ray direction).
var<private> trace_translucent_t: f32 = 0.0;
// Optical depth per channel: sum of material_extinction * length.
var<private> trace_optical_depth: vec3<f32> = vec3<f32>(0.0);

// Whether material `m` is translucent (the uniform's mask: a uniform read
// instead of a palette load).
fn is_translucent(m: u32) -> bool {
    return ((u_world.translucent[m >> 7u][(m >> 5u) & 3u] >> (m & 31u)) & 1u) != 0u;
}

// Largest gap between two crossings, in voxels of their level, that
// continues one run (Rust: raycast::CROSS_RUN_GAP).
const CROSS_RUN_GAP: f32 = 0.01;
// The first this many voxels of a run's path at a coarse level count as
// a thin pane (Rust: raycast::CROSS_THIN_VOXELS; sqrt 3, the longest path
// through one voxel).
const CROSS_THIN_VOXELS: f32 = 1.7320508;
// Where the last crossing ended and the path length of its run (Rust:
// Transmission::cross_end, cross_run).
var<private> trace_cross_end: f32 = 0.0;
var<private> trace_cross_run: f32 = 0.0;

// The first liquid a crossing ray entered from the air (not through a
// pane lying on it, nor starting in it), for the view rays that draw its
// surface there (water_view.wgsl): the ray parameter (below zero: none),
// the material (low 16 bits) and the level (above them), and what the ray
// had crossed before it (optical depth, then path). No Rust twin: the CPU
// has no view rays. Noted only in pipelines built with TRACE_LIQUID_ENTRY
// (Rust: passes::lighting::LIGHTING_CONSTANTS; omitted from the primary
// pass to save work).
override TRACE_LIQUID_ENTRY: bool = false;
var<private> trace_liquid_t: f32 = -1.0;
var<private> trace_liquid_at: u32 = 0u;
var<private> trace_liquid_before: vec4<f32> = vec4<f32>(0.0);
// A liquid crossed within this many voxels of its level from the ray's
// start is the one the ray starts in.
const LIQUID_ENTRY_MIN: f32 = 0.25;

// The first two runs of translucent voxels a crossing ray went through
// (start and end of each, ray parameter; below zero: none) and how many
// runs began, for the view from under water, which leaves the world's
// water where a run ends (primary.wgsl). Only in pipelines built with
// TRACE_RUNS (Rust: passes::primary, the moving water's).
override TRACE_RUNS: bool = false;
var<private> trace_runs: vec4<f32> = vec4<f32>(-1.0);
var<private> trace_run_count: u32 = 0u;

// Record a crossing of material `m` from t0 to t1 at level `level` (Rust:
// Transmission::cross). At a coarse level the first CROSS_THIN_VOXELS
// voxels of a run of solid translucent cells count 2^-level of their
// length (the any-rule makes a one-voxel pane a whole coarse voxel thick,
// so without scaling its tint would compound 2^level times); the rest of
// a run (a thick block) and liquids count whole.
fn cross_translucent(m: u32, t0: f32, t1: f32, level: u32) {
    let len = t1 - t0;
    let vs = lod_voxel_size(level);
    let fresh = !(trace_translucent_t > 0.0 && t0 <= trace_cross_end + CROSS_RUN_GAP * vs);
    if (fresh) {
        trace_cross_run = 0.0;
    }
    if (TRACE_RUNS) {
        if (fresh) {
            trace_run_count += 1u;
            if (trace_run_count == 1u) {
                trace_runs.x = t0;
            } else if (trace_run_count == 2u) {
                trace_runs.z = t0;
            }
        }
        if (trace_run_count == 1u) {
            trace_runs.y = t1;
        } else if (trace_run_count == 2u) {
            trace_runs.w = t1;
        }
    }
    // A solid at a coarse level. Two shapes of one test: each avoids
    // extra register pressure and flag reads in the pass where it runs.
    var coarse_solid = false;
    if (TRACE_LIQUID_ENTRY) {
        let liquid = (materials[m].flags & FLAG_LIQUID) != 0u;
        if (fresh && liquid && trace_liquid_t < 0.0 && t0 > LIQUID_ENTRY_MIN * vs) {
            trace_liquid_t = t0;
            trace_liquid_at = m | (level << 16u);
            trace_liquid_before = vec4<f32>(trace_optical_depth, trace_translucent_t);
        }
        coarse_solid = level > 0u && !liquid;
    } else {
        coarse_solid = level > 0u && (materials[m].flags & FLAG_LIQUID) == 0u;
    }
    var eff = len;
    if (coarse_solid) {
        let thin = max(min(CROSS_THIN_VOXELS * vs - trace_cross_run, len), 0.0);
        eff = len - thin + thin * ldexp(1.0, -i32(level));
    }
    trace_cross_run += len;
    trace_translucent_t += len;
    trace_optical_depth += material_extinction(materials[m]) * eff;
    trace_cross_end = t1;
}

// Start a ray that crosses translucent voxels (skip) or stops at them.
fn trace_translucent_begin(skip: bool) {
    trace_skip_translucent = skip;
    if (TRACE_LIQUID_ENTRY) {
        trace_liquid_t = -1.0;
    }
    if (TRACE_RUNS) {
        trace_runs = vec4<f32>(-1.0);
        trace_run_count = 0u;
    }
    trace_translucent_t = 0.0;
    trace_optical_depth = vec3<f32>(0.0);
}

// Transmittance of what the last ray crossed: exp(-optical depth).
fn trace_transmittance() -> vec3<f32> {
    return exp(-trace_optical_depth);
}

fn miss(iterations: u32) -> Hit {
    return Hit(false, INF, vec3<i32>(0), 0u, 0u, vec3<i32>(0), iterations, OBJECT_NONE);
}

// Replace exactly-zero components by +-MIN_DIR_COMPONENT, sign preserved.
fn safe_dir(d: vec3<f32>) -> vec3<f32> {
    let bits = bitcast<vec3<u32>>(d) & vec3<u32>(0x80000000u);
    let tiny = bitcast<vec3<f32>>(bits | vec3<u32>(bitcast<u32>(MIN_DIR_COMPONENT)));
    return select(d, tiny, d == vec3<f32>(0.0));
}

fn min_component(v: vec3<f32>) -> f32 {
    return min(v.x, min(v.y, v.z));
}

fn max_component(v: vec3<f32>) -> f32 {
    return max(v.x, max(v.y, v.z));
}

// Ray parameter where the ray leaves box [lo, hi].
fn ray_box_exit(o: vec3<f32>, inv_d: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>) -> f32 {
    let t_lo = (lo - o) * inv_d;
    let t_hi = (hi - o) * inv_d;
    return min_component(max(t_lo, t_hi));
}

// t of the next boundary crossing per axis for a cell of edge `size`
// whose min corner is `cell_min`.
fn first_t_next(o: vec3<f32>, inv_d: vec3<f32>, step: vec3<i32>, cell_min: vec3<f32>, size: f32) -> vec3<f32> {
    let far = select(vec3<f32>(0.0), vec3<f32>(size), step > vec3<i32>(0));
    return (cell_min + far - o) * inv_d;
}

// One-hot mask of the smallest component of `v` (ties: x, then y, then z;
// Rust: raycast::argmin). The DDA steps with selects on this mask instead
// of indexing vectors with a dynamic axis, which compiled to branches and
// was substantially slower for primary rays.
fn argmin_mask(v: vec3<f32>) -> vec3<bool> {
    let mx = v.x <= v.y && v.x <= v.z;
    let my = !mx && v.y <= v.z;
    return vec3<bool>(mx, my, !mx && !my);
}

// Face the ray entered the current cell through when no step told us:
// the axis whose previous crossing (t_next - t_delta) is latest.
fn entry_face(t_next: vec3<f32>, t_delta: vec3<f32>, step: vec3<i32>) -> vec3<i32> {
    let prev = t_next - t_delta;
    var axis = 2u;
    if (prev.x >= prev.y && prev.x >= prev.z) {
        axis = 0u;
    } else if (prev.y >= prev.z) {
        axis = 1u;
    }
    var n = vec3<i32>(0);
    n[axis] = -step[axis];
    return n;
}

// Bit `i` (x + y*8 + z*64) of an 8^3 occupancy mask, given the mask's
// word for z = i / 64. Masks are never copied into a local array: naga
// keeps a dynamically indexed function-scope array in memory, and loading
// the word from the storage buffer (L1 cached) is significantly faster
// for primary rays.
fn word_bit(w: vec2<u32>, i: u32) -> bool {
    let b = i & 63u;
    let word = select(w.y, w.x, b < 32u);
    return ((word >> (b & 31u)) & 1u) != 0u;
}

// Finest level >= min_level whose window contains `p` (render-relative
// metres) and whose trace distance (level_reach) reaches `t`; -1 if none.
fn select_level(p: vec3<f32>, t: f32, min_level: u32) -> i32 {
    for (var i = min_level; i < u_world.level_count; i++) {
        let l = u_world.levels[i];
        if (level_reach(l) >= t && all(p >= l.base_rel_m) && all(p < l.base_rel_m + l.extent_m)) {
            return i32(i);
        }
    }
    return -1;
}

// Whether `origin` lies outside level `min_level`'s window: the windows
// nest, so a ray from inside it never enters a finer window after leaving
// it and needs no `finer_entry` (the renderer's rays all start inside;
// Rust: the `outside` of raycast::levels trace_world_with).
fn starts_outside(origin: vec3<f32>, min_level: u32) -> bool {
    if (min_level >= u_world.level_count) {
        return false;
    }
    let l = u_world.levels[min_level];
    return !(all(origin >= l.base_rel_m) && all(origin < l.base_rel_m + l.extent_m));
}

// The t after `t` at which the ray enters level `f`'s window within its
// reach, or INF (Rust: raycast::levels trace_world_with). The windows
// nest, so from a coarser level the next finer window a ray enters is the
// one just finer: a level's span ends there so the finest level
// containing each point is read.
fn finer_entry(origin: vec3<f32>, inv_d: vec3<f32>, t: f32, f: u32) -> f32 {
    let l = u_world.levels[f];
    let t_lo = (l.base_rel_m - origin) * inv_d;
    let t_hi = (l.base_rel_m + l.extent_m - origin) * inv_d;
    let near = max_component(min(t_lo, t_hi));
    if (near > t && near <= min_component(max(t_lo, t_hi)) && level_reach(l) >= near) {
        return near;
    }
    return INF;
}

// Hit on a fully solid cell (uniform chunk or uniform brick) of edge `size`
// voxels whose min voxel is `cell_min` (level-local), entered at `t_enter`
// through `normal` (zero if the trace started inside the cell).
fn uniform_cell_hit(r: LevelRay, cell_min: vec3<i32>, size: i32, t_enter: f32, normal: vec3<i32>, material: u32, iterations: u32) -> Hit {
    let pe = r.o + r.d * t_enter - vec3<f32>(cell_min);
    let v = clamp(vec3<i32>(floor(pe)), vec3<i32>(0), vec3<i32>(size - 1));
    var n = normal;
    if (all(n == vec3<i32>(0))) {
        let vmin = vec3<f32>(cell_min + v);
        let tn = first_t_next(r.o, r.inv_d, r.step, vmin, 1.0);
        n = entry_face(tn, abs(r.inv_d), r.step);
    }
    return Hit(true, t_enter, n, material, r.level, cell_min + v + r.origin_voxel, iterations, OBJECT_NONE);
}

// Tight brick box (Rust: raycast::bounds::BrickBox) of a chunk, packed
// as in pack_brick_box: lowest and highest non-empty brick cell per axis.
fn unpack_box_lo(b: u32) -> vec3<i32> {
    return vec3<i32>((vec3<u32>(b) >> vec3<u32>(0u, 3u, 6u)) & vec3<u32>(7u));
}

fn unpack_box_hi(b: u32) -> vec3<i32> {
    return vec3<i32>((vec3<u32>(b) >> vec3<u32>(9u, 12u, 15u)) & vec3<u32>(7u));
}

// Voxel DDA inside brick pool entry `pi` whose min voxel is `brick_min`.
// Holds the occupancy word of the current z slice in a register (reloaded
// only on z steps) and reads the material byte only on a hit.
fn trace_brick(r: LevelRay, pi: u32, brick_min: vec3<i32>, t0: f32, t1: f32, entry_normal: vec3<i32>, it: ptr<function, u32>) -> Hit {
    let bmin = vec3<f32>(brick_min);
    let p = r.o + r.d * t0 - bmin;
    var cell = clamp(vec3<i32>(floor(p)), vec3<i32>(0), vec3<i32>(7));
    var t_next = first_t_next(r.o, r.inv_d, r.step, bmin + vec3<f32>(cell), 1.0);
    let t_delta = abs(r.inv_d);
    var t_enter = t0;
    var normal = entry_normal;
    var word = bricks[pi].occupancy[cell.z];
    for (var n_step = 0u; n_step < MAX_VOXEL_STEPS; n_step++) {
        if (t_enter > t1 || *it >= MAX_TOTAL_ITERATIONS) {
            break;
        }
        *it += 1u;
        let i = u32(cell.x + cell.y * 8 + cell.z * 64);
        if (word_bit(word, i)) {
            var n = normal;
            if (all(n == vec3<i32>(0))) {
                n = entry_face(t_next, t_delta, r.step);
            }
            let material = (bricks[pi].voxels[i >> 2u] >> ((i & 3u) * 8u)) & 0xFFu;
            return Hit(true, t_enter, n, material, r.level, brick_min + cell + r.origin_voxel, *it, OBJECT_NONE);
        }
        let m = argmin_mask(t_next);
        t_enter = min_component(t_next);
        cell += select(vec3<i32>(0), r.step, m);
        t_next += select(vec3<f32>(0.0), t_delta, m);
        normal = select(vec3<i32>(0), -r.step, m);
        if (any(cell < vec3<i32>(0)) || any(cell > vec3<i32>(7))) {
            break;
        }
        if (m.z) {
            word = bricks[pi].occupancy[cell.z];
        }
    }
    return miss(*it);
}

// Brick DDA inside chunk pool entry `ci` at level-local chunk cell `chunk`.
// Empty cells are skipped from the chunk's brick mask alone. With
// TRACE_BOXES only the cells of the chunk's tight brick box are read: the
// cells before it (all empty) are stepped over with the same arithmetic
// but without a mask read or an iteration, and the walk ends once it is
// past the box on any axis, so the cells, t values and hit are those of
// the walk over the whole chunk.
fn trace_chunk(r: LevelRay, ci: u32, chunk: vec3<i32>, t0: f32, t1: f32, entry_normal: vec3<i32>, it: ptr<function, u32>) -> Hit {
    let base = chunk * CHUNK_SIZE;
    let p = r.o + r.d * t0 - vec3<f32>(base);
    var cell = clamp(vec3<i32>(floor(p / 8.0)), vec3<i32>(0), vec3<i32>(7));
    var t_next = first_t_next(r.o, r.inv_d, r.step, vec3<f32>(base + cell * BRICK_SIZE), 8.0);
    let t_delta = abs(8.0 * r.inv_d);
    var t_enter = t0;
    var normal = entry_normal;
    // The walk ends at the first cell outside [lo_end, hi_end]: the
    // chunk, or with TRACE_BOXES past the box in the walk's direction
    // (the walk never crosses the box backwards).
    var lo_end = vec3<i32>(0);
    var hi_end = vec3<i32>(7);
    if (TRACE_BOXES) {
        let bx = chunk_boxes[ci];
        let lo = unpack_box_lo(bx);
        let hi = unpack_box_hi(bx);
        let fwd = r.step > vec3<i32>(0);
        lo_end = select(lo, vec3<i32>(0), fwd);
        hi_end = select(vec3<i32>(7), hi, fwd);
        if (any(cell < lo_end) || any(cell > hi_end)) {
            return miss(*it);
        }
        // Step over the cells before the box (on any axis).
        let first = select(hi, lo, fwd);
        for (var n_step = 0u; n_step < MAX_BRICK_STEPS; n_step++) {
            if (!any((cell - first) * r.step < vec3<i32>(0)) || t_enter > t1) {
                break;
            }
            let m = argmin_mask(t_next);
            t_enter = min_component(t_next);
            cell += select(vec3<i32>(0), r.step, m);
            t_next += select(vec3<f32>(0.0), t_delta, m);
            normal = select(vec3<i32>(0), -r.step, m);
            if (any(cell < lo_end) || any(cell > hi_end)) {
                return miss(*it);
            }
        }
    }
    for (var n_step = 0u; n_step < MAX_BRICK_STEPS; n_step++) {
        if (t_enter > t1 || *it >= MAX_TOTAL_ITERATIONS) {
            break;
        }
        *it += 1u;
        let bi = u32(cell.x + cell.y * 8 + cell.z * 64);
        // With TRACE_BOXES (the secondary-ray passes) the brick's ref is
        // loaded with its mask word, not after it: the two loads overlap
        // (primary rays are faster without it).
        var bref = 0u;
        if (TRACE_BOXES) {
            bref = chunks[ci].bricks[bi];
        }
        if (word_bit(chunks[ci].brick_occupancy[cell.z], bi)) {
            let brick_min = base + cell * BRICK_SIZE;
            if (!TRACE_BOXES) {
                bref = chunks[ci].bricks[bi];
            }
            if ((bref & REF_UNIFORM_FLAG) != 0u && bref != REF_EMPTY) {
                // Uniform brick: hit at the brick entry face.
                return uniform_cell_hit(r, brick_min, BRICK_SIZE, t_enter, normal, bref & 0xFFu, *it);
            }
            if (bref != REF_EMPTY) {
                let t_cell_exit = min(min_component(t_next), t1);
                if (t_cell_exit >= trace_skip_t) {
                    let h = trace_brick(r, bref, brick_min, t_enter, t_cell_exit, normal, it);
                    if (h.hit) {
                        return h;
                    }
                }
            }
        }
        let m = argmin_mask(t_next);
        t_enter = min_component(t_next);
        cell += select(vec3<i32>(0), r.step, m);
        t_next += select(vec3<f32>(0.0), t_delta, m);
        normal = select(vec3<i32>(0), -r.step, m);
        if (any(cell < lo_end) || any(cell > hi_end)) {
            break;
        }
    }
    return miss(*it);
}

// The chunk walk's state after a Chebyshev jump (Rust: the tuple returned
// by raycast::jump_empty_cube).
struct Jump {
    cell: vec3<i32>,
    t_next: vec3<f32>,
    t_enter: f32,
    normal: vec3<i32>,
}

// Where the chunk walk leaves the cube of empty cells within k - 1 of
// `cell` (k >= 2): it leaves with its k-th step on some axis. The t of
// each axis's k-th crossing is computed in the walk's own arithmetic
// (accumulated, or from the cell under TRACE_RESTART), the smallest one
// (ties x, y, z, as argmin_mask) is the exit, and each axis is advanced by
// its crossings up to the exit in the walk's order. The result is bit for
// bit the state the step-by-step walk reaches there (traversal-math §12).
fn jump_empty_cube(r: LevelRay, cell: vec3<i32>, t_next: vec3<f32>, t_delta: vec3<f32>, far: vec3<f32>, k: u32) -> Jump {
    var tk = t_next;
    if (TRACE_RESTART) {
        tk = (vec3<f32>((cell + r.step * i32(k - 1u)) * CHUNK_SIZE) + far - r.o) * r.inv_d;
    } else {
        for (var j = 1u; j < k; j++) {
            tk += t_delta;
        }
    }
    let mx = argmin_mask(tk);
    let exit = min_component(tk);
    // Axes at or before the exit axis in the tie order.
    let le = vec3<bool>(true, !mx.x, mx.z);
    var n = vec3<i32>(0);
    var tn = t_next;
    for (var j = 0u; j < k; j++) {
        let c = (tn < vec3<f32>(exit)) | ((tn == vec3<f32>(exit)) & le);
        if (!any(c)) {
            break;
        }
        n += select(vec3<i32>(0), vec3<i32>(1), c);
        if (TRACE_RESTART) {
            tn = select(tn, (vec3<f32>((cell + r.step * n) * CHUNK_SIZE) + far - r.o) * r.inv_d, c);
        } else {
            tn += select(vec3<f32>(0.0), t_delta, c);
        }
    }
    return Jump(cell + r.step * n, tn, exit, select(vec3<i32>(0), -r.step, mx));
}

// Chunk DDA over level `li`'s window between t0 and t1. `o` and `d` are
// the render-relative ray (d already zero-fixed). A run of unloaded chunks
// (unless this is the coarsest level, where unloaded reads as air) stops
// the trace with a miss and `*run = (run entry t, run exit t)` for the
// next coarser level to cover (Rust: raycast::LevelTrace::Unloaded);
// otherwise `*run` is left at INF.
fn trace_level(li: u32, o: vec3<f32>, d: vec3<f32>, t0: f32, t1: f32, it: ptr<function, u32>, run: ptr<function, vec2<f32>>) -> Hit {
    let can_fall_back = li + 1u < u_world.level_count;
    let l = u_world.levels[li];
    let s = l.voxels_per_m;
    var r: LevelRay;
    r.o = (o - l.base_rel_m) * s;
    r.d = d * s;
    r.inv_d = 1.0 / r.d;
    r.step = vec3<i32>(sign(r.d));
    r.level = li;
    r.origin_voxel = l.origin_chunk * CHUNK_SIZE;
    let dims = vec3<i32>(l.dims);
    // Cells of the traced box (a simulation margin's chunks are never
    // read).
    let hi = level_traced_dims(l) - vec3<i32>(1);
    let origin_mod = l.origin_mod;
    // Primary rays start at their beam distance (trace_skip_t) when it
    // lies past t0: the chunk containing that point, entered at its entry
    // planes, exactly as the walk from t0 would have entered it.
    let ts = select(t0, max(t0, trace_skip_t), TRACE_RESTART);
    if (ts > t1) {
        return miss(*it);
    }
    let p = r.o + r.d * ts;
    var cell = clamp(vec3<i32>(floor(p / 64.0)), vec3<i32>(0), hi);
    // Boundary offsets of a chunk for the next crossing and for the entry.
    let far = select(vec3<f32>(0.0), vec3<f32>(64.0), r.step > vec3<i32>(0));
    let near = vec3<f32>(64.0) - far;
    // With TRACE_RESTART t_next is computed from the cell on every step,
    // never accumulated, so it does not depend on where the walk started
    // (same expression as first_t_next; the CPU tracer accumulates, equal
    // up to rounding).
    var t_next = (vec3<f32>(cell * CHUNK_SIZE) + far - r.o) * r.inv_d;
    let t_delta = abs(64.0 * r.inv_d);
    var t_enter = t0;
    if (ts > t0) {
        let entry = (vec3<f32>(cell * CHUNK_SIZE) + near - r.o) * r.inv_d;
        t_enter = max(t0, max(entry.x, max(entry.y, entry.z)));
    }
    var normal = vec3<i32>(0); // unknown until the first step
    // Entry t of the current run of unloaded chunks; INF when not in one.
    var run_start = INF;
    for (var n_step = 0u; n_step < MAX_CHUNK_STEPS; n_step++) {
        if (t_enter > t1 || *it >= MAX_TOTAL_ITERATIONS) {
            break;
        }
        *it += 1u;
        let cref = level_tables[l.table_offset + toroidal_slot(cell, origin_mod, dims)];
        if (can_fall_back && cref == REF_UNLOADED) {
            run_start = min(run_start, t_enter);
        } else if (run_start < INF) {
            *run = vec2<f32>(run_start, t_enter);
            return miss(*it);
        } else if (cref < REF_EMPTY_FAR) {
            if ((cref & REF_UNIFORM_FLAG) != 0u) {
                // Uniform chunk: hit at the chunk entry face.
                return uniform_cell_hit(r, cell * CHUNK_SIZE, CHUNK_SIZE, t_enter, normal, cref & 0xFFu, *it);
            }
            let t_cell_exit = min(min_component(t_next), t1);
            if (t_cell_exit >= trace_skip_t) {
                let h = trace_chunk(r, cref, cell, t_enter, t_cell_exit, normal, it);
                if (h.hit) {
                    return h;
                }
            }
        } else if (TRACE_JUMPS && cref < REF_UNLOADED && cref != REF_EMPTY) {
            // An EMPTY chunk at distance k >= 2: every cell within k - 1
            // of it is empty. Continue where the walk leaves that cube.
            let j = jump_empty_cube(r, cell, t_next, t_delta, far, cref & 0xFFu);
            cell = j.cell;
            t_next = j.t_next;
            t_enter = j.t_enter;
            normal = j.normal;
            if (any(cell < vec3<i32>(0)) || any(cell > hi)) {
                break;
            }
            continue;
        }
        let m = argmin_mask(t_next);
        t_enter = min_component(t_next);
        cell += select(vec3<i32>(0), r.step, m);
        if (TRACE_RESTART) {
            t_next = select(t_next, (vec3<f32>(cell * CHUNK_SIZE) + far - r.o) * r.inv_d, m);
        } else {
            t_next += select(vec3<f32>(0.0), t_delta, m);
        }
        normal = select(vec3<i32>(0), -r.step, m);
        if (any(cell < vec3<i32>(0)) || any(cell > hi)) {
            break;
        }
    }
    if (run_start < INF) {
        *run = vec2<f32>(run_start, min(t_enter, t1));
    }
    return miss(*it);
}

// The cell of level `li` that translucent hit `h` of the ray `o + d t`
// stopped in (Rust: World::translucent_cell_exit): the uniform chunk or
// brick holding its voxel, else the run of voxels of its material the ray
// crosses in its brick (stepping one crossing per voxel ran a grazing
// view under a surface out of MAX_RAY_CROSSINGS); returns the t where the
// ray leaves it (x) and the t of a CROSS_RESUME of a voxel along its exit
// axis (y; the slowest of the axes an edge or corner exit meets), the
// margin a restart needs to land past the exit plane.
fn translucent_cell_exit(li: u32, o: vec3<f32>, d: vec3<f32>, h: Hit) -> vec2<f32> {
    let l = u_world.levels[li];
    let s = l.voxels_per_m;
    let lo = (o - l.base_rel_m) * s;
    let inv = 1.0 / (d * s);
    let step = vec3<i32>(sign(d));
    let v = h.voxel - l.origin_chunk * CHUNK_SIZE;
    // log2 of the cell edge: 6 a uniform chunk, 3 a uniform brick, else 0.
    // (Shifts, not an integer vector division: the NVIDIA 595 compiler
    // crashed on `v / size` here.)
    var shift = 0u;
    // The pool brick holding a voxel cell (REF_EMPTY: none).
    var pool = REF_EMPTY;
    let cref = level_tables[l.table_offset + toroidal_slot(v >> vec3<u32>(6u), l.origin_mod, vec3<i32>(l.dims))];
    if (cref < REF_UNIFORM_FLAG) {
        let b = (v >> vec3<u32>(3u)) & vec3<i32>(7);
        let bref = chunks[cref].bricks[u32(b.x + b.y * 8 + b.z * 64)];
        if ((bref & REF_UNIFORM_FLAG) != 0u && bref != REF_EMPTY) {
            shift = 3u;
        } else if ((bref & REF_UNIFORM_FLAG) == 0u) {
            pool = bref;
        }
    } else if (cref < REF_EMPTY_FAR) {
        shift = 6u;
    }
    var cell = (v >> vec3<u32>(shift)) << vec3<u32>(shift);
    var tn = first_t_next(lo, inv, step, vec3<f32>(cell), f32(1u << shift));
    if (pool != REF_EMPTY) {
        // The run: on through the brick's voxels of the same material, one
        // axis at a time (an edge or corner tie ends it: the rule below).
        for (var k = 0u; k < RUN_STEPS; k++) {
            let t = min_component(tn);
            let tie = tn <= vec3<f32>(t + CORNER_TIE * max(abs(t), 1.0));
            if (u32(tie.x) + u32(tie.y) + u32(tie.z) > 1u) {
                break;
            }
            let next = cell + select(vec3<i32>(0), step, argmin_mask(tn));
            if (any((next >> vec3<u32>(3u)) != (cell >> vec3<u32>(3u)))) {
                break;
            }
            let q = next & vec3<i32>(7);
            let i = u32(q.x + q.y * 8 + q.z * 64);
            if (!word_bit(brick_occupancy(pool, q.z), i) || brick_material(pool, i) != h.material) {
                break;
            }
            cell = next;
            tn = first_t_next(lo, inv, step, vec3<f32>(cell), 1.0);
        }
    }
    // An exit through an edge or a corner clears every axis whose plane
    // it meets (preventing a camera on a voxel edge from seeing a wall of
    // water).
    let t_out = min_component(tn);
    let corner = tn <= vec3<f32>(t_out + CORNER_TIE * max(abs(t_out), 1.0));
    let a = select(vec3<f32>(0.0), abs(inv), corner);
    return vec2<f32>(t_out, CROSS_RESUME * max(a.x, max(a.y, a.z)));
}

// trace_level for pipelines with TRACE_TRANSLUCENT (Rust: World::
// trace_level then World::cross_level): while a crossing ray stops at a
// translucent cell, record it and trace the level on from just past it.
// A restart that starts inside the next cell entered it at the exit
// plane: its hit, or its crossing, starts there (no gaps, and opaque hits
// keep their exact t). trace_world calls this or plain trace_level by the
// override, so a world without translucent voxels runs the plain opaque
// walk.
fn trace_level_crossing(li: u32, o: vec3<f32>, d: vec3<f32>, t0: f32, t1: f32, it: ptr<function, u32>, run: ptr<function, vec2<f32>>) -> Hit {
    var t = t0;
    var h = miss(*it);
    var prev_out = -1.0;
    var resumed = -1.0;
    for (var k = 0u; k <= MAX_RAY_CROSSINGS; k++) {
        h = trace_level(li, o, d, t, t1, it, run);
        if (h.hit && h.t == resumed) {
            h.t = prev_out;
        }
        if (k == MAX_RAY_CROSSINGS || !(h.hit && trace_skip_translucent && is_translucent(h.material))) {
            break;
        }
        let x = translucent_cell_exit(li, o, d, h);
        let t_out = min(x.x, t1);
        cross_translucent(h.material, h.t, t_out, li);
        prev_out = t_out;
        if (t_out >= t1) {
            return miss(*it);
        }
        resumed = t_out + x.y;
        t = resumed;
        *run = vec2<f32>(INF);
    }
    return h;
}

// The multi-level world trace without objects (Rust: World::trace_world)
// by the compute DDA. `origin` is in metres relative to the render origin.
// Secondary rays leaving a hit found at level L must pass min_level = L
// (ARCHITECTURE §5). Callers use trace_world, which the trace backend
// file included at the end defines (trace_backend.wgsl: this walk;
// trace_rq.wgsl: hardware ray queries).
fn trace_world_dda(origin: vec3<f32>, dir: vec3<f32>, t_min: f32, t_max: f32, min_level: u32) -> Hit {
    let d = safe_dir(dir);
    let inv_d = 1.0 / d;
    var it = 0u;
    var t = t_min;
    // While falling back over unloaded chunks: the finest level allowed and
    // the t at which the trace drops back to min_level.
    var floor_level = min_level;
    var resume_t = INF;
    let outside = TRACE_OUTSIDE && starts_outside(origin, min_level);
    for (var n_step = 0u; n_step < MAX_LEVEL_SWITCHES; n_step++) {
        if (t > t_max) {
            break;
        }
        if (t >= resume_t) {
            floor_level = min_level;
            resume_t = INF;
        }
        let li = select_level(origin + d * t, t, floor_level);
        if (li < 0) {
            if (resume_t == INF) {
                break;
            }
            // No coarser level covers the unloaded run: it is air.
            t = resume_t;
            continue;
        }
        let l = u_world.levels[li];
        let t_window = ray_box_exit(origin, inv_d, l.base_rel_m, l.base_rel_m + l.extent_m);
        var t_exit = min(min(min(t_max, t_window), level_reach(l)), resume_t);
        if (outside && u32(li) > floor_level) {
            t_exit = min(t_exit, finer_entry(origin, inv_d, t, u32(li) - 1u));
        }
        let eps = LEVEL_SWITCH_EPS_VOXELS / l.voxels_per_m;
        // An upward ray above the level's highest non-empty chunk row only
        // crosses empty chunks until t_exit: end the chunk DDA there (plus
        // eps against rounding) and go straight on to the next level.
        // Exact; the CPU tracer walks those empty chunks instead.
        var t_dda = t_exit;
        if (d.y > 0.0) {
            t_dda = min(t_exit, (l.solid_top_m - origin.y) * inv_d.y + eps);
        }
        var run = vec2<f32>(INF);
        if (TRACE_TRANSLUCENT) {
            if (t <= t_dda) {
                let h = trace_level_crossing(u32(li), origin, d, t, t_dda, &it, &run);
                if (h.hit) {
                    return h;
                }
            }
        } else if (t <= t_dda) {
            let h = trace_level(u32(li), origin, d, t, t_dda, &it, &run);
            if (h.hit) {
                return h;
            }
        }
        if (run.x < INF) {
            floor_level = u32(li) + 1u;
            resume_t = min(resume_t, run.y + eps);
            t = run.x + eps;
        } else {
            t = t_exit + eps;
        }
        if (it >= MAX_TOTAL_ITERATIONS) {
            break;
        }
    }
    return miss(it);
}

// trace_objects' ray, shared by its per-object test.
struct ObjectRay {
    origin: vec3<f32>,
    d: vec3<f32>,
    inv_d: vec3<f32>,
    t_min: f32,
}

// Object `i` against the ray up to `t_best` (trace_objects; Rust:
// World::trace_object): a padded world box cull, which also leaves the
// object to another cell of the object grid when the ray enters its box
// outside `window` (from, to), then the ray in object voxel space against
// the solid voxel bounds and the brick and voxel DDA of trace_chunk over
// the object's brick table. A miss when culled.
fn trace_object(ray: ObjectRay, i: u32, t_best: f32, window: vec2<f32>, it: ptr<function, u32>) -> Hit {
    let wa = (objects[i].world_min - ray.origin) * ray.inv_d;
    let wb = (objects[i].world_max - ray.origin) * ray.inv_d;
    let te = max(max_component(min(wa, wb)), ray.t_min);
    if (te < window.x || te > window.y || te > min(min_component(max(wa, wb)), t_best)) {
        return miss(0u);
    }
    let m = objects[i].world_to_local;
    var r: LevelRay;
    r.o = (m * vec4<f32>(ray.origin, 1.0)).xyz;
    r.d = safe_dir((m * vec4<f32>(ray.d, 0.0)).xyz);
    r.inv_d = 1.0 / r.d;
    r.step = vec3<i32>(sign(r.d));
    r.level = 0u;
    r.origin_voxel = objects[i].voxel_origin;
    let la = (objects[i].aabb_min - r.o) * r.inv_d;
    let lb = (objects[i].aabb_max - r.o) * r.inv_d;
    let t0 = max(max_component(min(la, lb)), ray.t_min);
    let t1 = min(min_component(max(la, lb)), t_best);
    if (t0 > t1) {
        return miss(0u);
    }
    return trace_chunk(r, objects[i].chunk, vec3<i32>(0), t0, t1, vec3<i32>(0), it);
}

// The nearest object hit within [t_min, t_max), exclusive at t_max so the
// world wins a tie (Rust: World::trace_objects): the lowest (t, index)
// over the objects. Candidates: the objects of the object grid's cells
// along the ray, cell by cell up to the best hit so far, each object
// once, a tie going to the lower index; only objects whose box the ray
// cannot meet are left out, so the hit is the one the loop over every
// object found. The beam skip distance is a world-only bound (beam.wgsl
// does not see objects), so it is cleared while objects are traced. With
// no objects nothing is read.
fn trace_objects(origin: vec3<f32>, dir: vec3<f32>, t_min: f32, t_max: f32) -> Hit {
    var best = miss(0u);
    let n = select(0u, u_world.object_count, TRACE_OBJECTS);
    if (n == 0u) {
        return best;
    }
    let saved_skip = trace_skip_t;
    trace_skip_t = 0.0;
    // Translucent object voxels are always hits (Rust: object/trace.rs).
    let saved_translucent = trace_skip_translucent;
    trace_skip_translucent = false;
    let d = safe_dir(dir);
    let ray = ObjectRay(origin, d, 1.0 / d, t_min);
    var it = 0u;
    best = trace_object_grid(ray, t_max, &it);
    trace_skip_t = saved_skip;
    trace_skip_translucent = saved_translucent;
    best.iterations = it;
    return best;
}

// trace_objects over the object grid (u_world.object_grid; Rust:
// CullGrid::walk): the ray is clipped to the grid's box and walks its
// cells in order; each cell's objects are tested in index order, each only
// in the cell where the ray enters its box (trace_object's window: the
// cell's stretch of the ray widened by OBJECT_SKIP_CELLS, open-ended at
// the first and last cells), so an object spanning many cells costs one
// test. The walk ends after the cell that holds the best hit (later cells
// start beyond it).
fn trace_object_grid(ray: ObjectRay, t_max: f32, it: ptr<function, u32>) -> Hit {
    var best = miss(0u);
    let g = u_world.object_grid;
    let dims = vec3<i32>(g.dims);
    let lo = g.min;
    let size = 1.0 / g.inv_cell;
    // The box clip is widened by a thousandth of a cell against rounding
    // (cells outside are clamped to the grid).
    let margin = size * 1e-3;
    let ga = (lo - margin - ray.origin) * ray.inv_d;
    let gb = (lo + vec3<f32>(g.dims) * size + margin - ray.origin) * ray.inv_d;
    let ta = max(max_component(min(ga, gb)), ray.t_min);
    let tb = min(min_component(max(ga, gb)), t_max);
    if (ta > tb) {
        return best;
    }
    let step = vec3<i32>(sign(ray.d));
    let p = (ray.origin + ray.d * ta - lo) * g.inv_cell;
    var cell = clamp(vec3<i32>(floor(p)), vec3<i32>(0), dims - 1);
    // Ray distance to the next cell boundary on each axis, and per cell.
    let next_face = lo + vec3<f32>(cell + max(step, vec3<i32>(0))) * size;
    var t_next = (next_face - ray.origin) * ray.inv_d;
    let t_delta = abs(size * ray.inv_d);
    let eps = OBJECT_SKIP_CELLS * min_component(size) / length(ray.d);
    var t_from = -INF;
    var t_best = t_max;
    let n_cells = u32(dims.x + dims.y + dims.z);
    let items = g.base + g.items;
    for (var s = 0u; s < n_cells; s++) {
        let c = g.base + u32(cell.x + dims.x * (cell.y + dims.y * cell.z));
        let t_exit = min_component(t_next);
        let t_to = select(t_exit + eps, INF, t_exit >= tb);
        let end = chunk_boxes[c + 1u];
        for (var k = chunk_boxes[c]; k < end && *it < MAX_TOTAL_ITERATIONS; k++) {
            let i = chunk_boxes[items + k];
            let h = trace_object(ray, i, t_best, vec2<f32>(t_from, t_to), it);
            if (h.hit && (h.t < t_best || (best.hit && h.t == t_best && i < best.object))) {
                best = h;
                best.object = i;
                t_best = h.t;
            }
        }
        if (t_exit > t_best || t_exit >= tb) {
            break;
        }
        let m = argmin_mask(t_next);
        cell += select(vec3<i32>(0), step, m);
        t_next += select(vec3<f32>(0.0), t_delta, m);
        if (any(cell < vec3<i32>(0)) || any(cell >= dims)) {
            break;
        }
        t_from = t_exit - eps;
    }
    return best;
}

// Whether traced object `i`'s world box widened by `pad` metres holds `p`.
fn object_box_holds(i: u32, p: vec3<f32>, pad: f32) -> bool {
    return all(p >= objects[i].world_min - vec3<f32>(pad)) && all(p <= objects[i].world_max + vec3<f32>(pad));
}

// Whether a traced object's world box widened by `pad` metres (at most
// OBJECT_GRID_PAD) holds `p`: the objects listed in p's mover grid cell
// (u_world.mover_grid lists boxes widened by OBJECT_GRID_PAD). With no
// objects nothing is read.
fn object_boxes_hold(p: vec3<f32>, pad: f32) -> bool {
    if (!TRACE_OBJECTS || u_world.object_count == 0u) {
        return false;
    }
    let g = u_world.mover_grid;
    let q = (p - g.min) * g.inv_cell;
    if (any(q < vec3<f32>(0.0)) || any(q >= vec3<f32>(g.dims))) {
        return false;
    }
    let cell = min(vec3<u32>(q), g.dims - 1u);
    let c = g.base + cell.x + g.dims.x * (cell.y + g.dims.y * cell.z);
    let items = g.base + g.items;
    let end = chunk_boxes[c + 1u];
    for (var k = chunk_boxes[c]; k < end; k++) {
        if (object_box_holds(chunk_boxes[items + k], p, pad)) {
            return true;
        }
    }
    return false;
}

// Whether a traced object's world box widened by `pad` metres (at most
// OBJECT_GRID_PAD) holds `p` or lies along the ray from `p` along `l`
// (t >= 0): the mover grid's cells along the ray, until a listed box
// meets it. With no objects nothing is read.
fn object_boxes_meet_ray(p: vec3<f32>, l: vec3<f32>, pad: f32) -> bool {
    if (!TRACE_OBJECTS || u_world.object_count == 0u) {
        return false;
    }
    let g = u_world.mover_grid;
    let dims = vec3<i32>(g.dims);
    let d = safe_dir(l);
    let inv_d = 1.0 / d;
    let size = 1.0 / g.inv_cell;
    let margin = size * 1e-3;
    let ga = (g.min - margin - p) * inv_d;
    let gb = (g.min + vec3<f32>(g.dims) * size + margin - p) * inv_d;
    let ta = max(max_component(min(ga, gb)), 0.0);
    let tb = min_component(max(ga, gb));
    if (ta > tb) {
        return false;
    }
    let step = vec3<i32>(sign(d));
    var cell = clamp(vec3<i32>(floor((p + d * ta - g.min) * g.inv_cell)), vec3<i32>(0), dims - 1);
    var t_next = (g.min + vec3<f32>(cell + max(step, vec3<i32>(0))) * size - p) * inv_d;
    let t_delta = abs(size * inv_d);
    let items = g.base + g.items;
    let pv = vec3<f32>(pad);
    for (var s = 0; s < dims.x + dims.y + dims.z; s++) {
        let c = g.base + u32(cell.x + dims.x * (cell.y + dims.y * cell.z));
        let end = chunk_boxes[c + 1u];
        for (var k = chunk_boxes[c]; k < end; k++) {
            let i = chunk_boxes[items + k];
            let a = (objects[i].world_min - pv - p) * inv_d;
            let b = (objects[i].world_max + pv - p) * inv_d;
            let t1 = min_component(max(a, b));
            if (max_component(min(a, b)) <= t1 && t1 >= 0.0) {
                return true;
            }
        }
        if (min_component(t_next) >= tb) {
            break;
        }
        let m = argmin_mask(t_next);
        cell += select(vec3<i32>(0), step, m);
        t_next += select(vec3<f32>(0.0), t_delta, m);
        if (any(cell < vec3<i32>(0)) || any(cell >= dims)) {
            break;
        }
    }
    return false;
}

// The full trace (Rust: World::trace_from_level): the world, then the
// objects up to the world hit; the nearer hit wins, the world on a tie.
// World first: an object behind the terrain, or behind the grass a
// secondary ray meets first, is culled by its box test instead of being
// walked. With no objects this is exactly trace_world. Secondary rays that
// trace the world in several segments call trace_world per segment and
// trace_objects once (lighting.wgsl).
fn trace(origin: vec3<f32>, dir: vec3<f32>, t_min: f32, t_max: f32, min_level: u32) -> Hit {
    if (!TRACE_OBJECTS) {
        return trace_world(origin, dir, t_min, t_max, min_level);
    }
    var w = trace_world(origin, dir, t_min, t_max, min_level);
    if (u_world.object_count == 0u) {
        return w;
    }
    var o = trace_objects(origin, dir, t_min, select(t_max, w.t, w.hit));
    if (o.hit) {
        o.iterations += w.iterations;
        return o;
    }
    w.iterations += o.iterations;
    return w;
}

// World-space unit normal of a hit: world normals as they are, object
// normals turned out of object axes.
fn hit_world_normal(h: Hit) -> vec3<f32> {
    if (!TRACE_OBJECTS || h.object == OBJECT_NONE) {
        return vec3<f32>(h.normal);
    }
    return normalize((objects[h.object].local_to_world * vec4<f32>(vec3<f32>(h.normal), 0.0)).xyz);
}

// Where the surface point `p` (render-relative metres) of object `object`
// was last frame (relative to the current render origin), for motion
// vectors; `p` itself for the world.
fn hit_prev_point(object: u32, p: vec3<f32>) -> vec3<f32> {
    if (!TRACE_OBJECTS || object == OBJECT_NONE) {
        return p;
    }
    let local = objects[object].world_to_local * vec4<f32>(p, 1.0);
    return (objects[object].prev_local_to_world * local).xyz;
}

// ---- point queries (the derived wind weight) ----

// Water display attribute of absolute level 0 voxel `v` (water.md
// "Rendering"; Rust: World::water_levels): bits 0-7 the liquid
// level (q / 256 of the voxel, 0 full), bits 8-23 the river flow; 0
// when there is no water layer yet or the brick has no attribute page
// (uniform or empty).
fn liquid_attribute(v: vec3<i32>) -> u32 {
    if (u_world.water_layer == ATTR_NONE) {
        return 0u;
    }
    let bref = brick_ref_at(0u, v);
    if (bref == REF_EMPTY || (bref & REF_UNIFORM_FLAG) != 0u) {
        return 0u;
    }
    let q = v & vec3<i32>(7);
    return attr_value(bref, u32(q.x + q.y * 8 + q.z * 64), u_world.water_layer, 0u);
}

// Wear value of absolute level 0 voxel `v`: its share of its toughness
// 0..255 and the style bit 8 (Rust: destruct::wear_value, the layer
// WorldUniform::wear_layer); 0 when nothing was ever worn or its brick
// has no attribute page.
fn wear_attribute(v: vec3<i32>) -> u32 {
    if (u_world.wear_layer == ATTR_NONE) {
        return 0u;
    }
    let bref = brick_ref_at(0u, v);
    if (bref == REF_EMPTY || (bref & REF_UNIFORM_FLAG) != 0u) {
        return 0u;
    }
    let q = v & vec3<i32>(7);
    return attr_value(bref, u32(q.x + q.y * 8 + q.z * 64), u_world.wear_layer, 0u) & 0x1FFu;
}

// Absolute level 0 voxel holding point `p` (metres, relative to the
// render origin).
fn level0_voxel_at(p: vec3<f32>) -> vec3<i32> {
    let l = u_world.levels[0];
    return l.origin_chunk * 64 + vec3<i32>(floor((p - l.base_rel_m) * l.voxels_per_m));
}

// Ground clearance of absolute level voxel `v` of level `li`: how many
// voxels of air or foliage lie straight below it before a voxel that is
// solid and not foliage, up to `max_steps` (max_steps + 1 when there is
// none). Per brick crossed (at most three): one brick reference and one
// occupancy word, then a material byte only for the occupied voxels of
// the column, found by bit scans. The derived wind weight (wind-math §7):
// measured from the ground below rather than the blade's own foot, so it
// is continuous across brick borders and needs no memory.
fn foliage_clearance(li: u32, v: vec3<i32>, max_steps: u32) -> u32 {
    var p = v - vec3<i32>(0, 1, 0);
    var n = 0u;
    for (var b = 0u; b < 3u && n <= max_steps; b++) {
        let bref = brick_ref_at(li, p);
        let q = p & vec3<i32>(7);
        let rows = u32(q.y) + 1u;
        if (bref != REF_EMPTY) {
            if ((bref & REF_UNIFORM_FLAG) != 0u) {
                if ((materials[bref & 0xFFu].flags & FLAG_FOLIAGE) == 0u) {
                    return n;
                }
            } else {
                // Column (q.x, q.z) of the brick as 8 bits, bit y = voxel y,
                // limited to the rows at or below p.
                let w = brick_occupancy(bref, q.z);
                let lo = w.x >> u32(q.x);
                let hi = w.y >> u32(q.x);
                let col = (lo & 1u) | ((lo >> 7u) & 2u) | ((lo >> 14u) & 4u) | ((lo >> 21u) & 8u)
                    | ((hi << 4u) & 16u) | ((hi >> 3u) & 32u) | ((hi >> 10u) & 64u) | ((hi >> 17u) & 128u);
                var mask = col & ((2u << u32(q.y)) - 1u);
                while (mask != 0u) {
                    let y = firstLeadingBit(mask);
                    let i = u32(q.x) + y * 8u + u32(q.z) * 64u;
                    let m = brick_material(bref, i);
                    if ((materials[m].flags & FLAG_FOLIAGE) == 0u) {
                        return min(n + u32(q.y) - y, max_steps + 1u);
                    }
                    mask ^= 1u << y;
                }
            }
        }
        n += rows;
        p.y -= i32(rows);
    }
    return max_steps + 1u;
}
