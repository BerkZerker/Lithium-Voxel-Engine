// beam.wgsl: the beam pre-pass (ARCHITECTURE §7 step 0).
// One thread per BEAM_TILE x BEAM_TILE pixel tile finds a distance that no
// primary ray of the tile can hit anything before; primary.wgsl then skips
// the chunks and bricks that end before it (trace.wgsl, trace_skip_t).
//
// Conservative by construction, not by a margin: the tile's pixel rays
// all lie inside a circular cone around their mean direction (it contains
// the four corner rays, hence their convex hull). The cone is marched in
// segments; each segment's bounding box is tested against the occupancy
// of every level a primary ray could read there (chunk table, brick
// masks, voxel masks), counting unloaded and uniform cells as solid. The
// first segment that may touch a solid voxel ends the march at its start
// distance `s`. A point at axial distance s is at ray parameter t >= s,
// so every pixel ray's first hit is at t >= s.
//
// Bind group 2 (Rust twin: lithium_render::passes::beam): the tile
// texture, written.

#include "common.wgsl"
#include "trace.wgsl"
#include "frame.wgsl"

@group(2) @binding(0) var out_beam: texture_storage_2d<r32float, write>;

// Pixels per tile edge (Rust: passes::beam::BEAM_TILE).
const BEAM_TILE: u32 = 8u;
// Tests per tile; the march stops (conservatively) after them.
const BEAM_MAX_STEPS: u32 = 48u;
// Longest segment, in bricks of the finest level in use (half a chunk, so
// a segment's box spans at most BEAM_MAX_SPAN chunks per axis).
const BEAM_MAX_LEN: f32 = 4.0;
// A box spanning more chunks than this per axis counts as blocked (bounds
// the work per test; long segments then halve).
const BEAM_MAX_SPAN: i32 = 2;

// Bits x0..=x1 of each row y0..=y1 of an 8x8 slice of an occupancy mask
// (bit y*8 + x; .x holds rows 0-3, .y rows 4-7).
fn slice_mask(lo: vec2<i32>, hi: vec2<i32>) -> vec2<u32> {
    let xm = (0xFFu >> u32(7 - hi.x + lo.x)) << u32(lo.x);
    // Rows lo.y..=hi.y: a run of bytes in the 64-bit row mask.
    let rows = xm * 0x01010101u;
    let ylo = vec2<i32>(lo.y, lo.y - 4);
    let yhi = vec2<i32>(hi.y, hi.y - 4);
    let a = clamp(ylo, vec2<i32>(0), vec2<i32>(4));
    let b = clamp(yhi + 1, vec2<i32>(0), vec2<i32>(4));
    // Bytes [a, b) of each word.
    let lo_bits = vec2<u32>(a * 8);
    let n = vec2<u32>(max(b - a, vec2<i32>(0)) * 8);
    let span = select((vec2<u32>(1u) << n) - 1u, vec2<u32>(0xFFFFFFFFu), n >= vec2<u32>(32u));
    return vec2<u32>(rows) & (span << lo_bits);
}

// Whether brick pool entry `pi` has a solid voxel in the brick-local box
// [lo, hi] (inclusive, each in 0..8).
// All eight slices are loaded with a fixed trip count and no early exit,
// so the loads issue together instead of one dependent load per slice.
fn beam_brick_blocked(pi: u32, lo: vec3<i32>, hi: vec3<i32>) -> bool {
    let m = slice_mask(lo.xy, hi.xy);
    var acc = vec2<u32>(0u);
    for (var z = 0; z < 8; z++) {
        let w = brick_occupancy(pi, z);
        acc |= select(vec2<u32>(0u), w & m, z >= lo.z && z <= hi.z);
    }
    return any(acc != vec2<u32>(0u));
}

// Whether chunk pool entry `ci` may have a solid voxel in the chunk-local
// voxel box [v0, v1] (inclusive, each in 0..64): any non-empty brick in
// the box counts, or with `voxels` only bricks with a solid voxel in it.
fn beam_chunk_blocked(ci: u32, v0: vec3<i32>, v1: vec3<i32>, voxels: bool) -> bool {
    let b0 = v0 >> vec3<u32>(3u);
    let b1 = v1 >> vec3<u32>(3u);
    let m = slice_mask(b0.xy, b1.xy);
    if (!voxels) {
        // Fixed trip count, no early exit: the slice loads issue together.
        var acc = vec2<u32>(0u);
        for (var z = 0; z < 8; z++) {
            let w = chunks[ci].brick_occupancy[z];
            acc |= select(vec2<u32>(0u), w & m, z >= b0.z && z <= b1.z);
        }
        return any(acc != vec2<u32>(0u));
    }
    // Voxel granularity: at most 2x2x2 bricks (one-brick segments), with
    // a fixed trip count so their loads overlap.
    if (any(b1 - b0 > vec3<i32>(1))) {
        return true;
    }
    var blocked = false;
    for (var k = 0u; k < 8u; k++) {
        let bc = b0 + vec3<i32>(vec3<u32>(k & 1u, (k >> 1u) & 1u, k >> 2u));
        if (any(bc > b1)) {
            continue;
        }
        let bi = u32(bc.x + bc.y * 8 + bc.z * 64);
        if (!word_bit(chunks[ci].brick_occupancy[bc.z], bi)) {
            continue;
        }
        let bref = chunks[ci].bricks[bi];
        if ((bref & REF_UNIFORM_FLAG) != 0u) {
            blocked = true; // uniform brick (EMPTY ones have no mask bit)
            continue;
        }
        let b = bc * BRICK_SIZE;
        let lo = clamp(v0 - b, vec3<i32>(0), vec3<i32>(7));
        let hi = clamp(v1 - b, vec3<i32>(0), vec3<i32>(7));
        blocked = blocked || beam_brick_blocked(bref, lo, hi);
    }
    return blocked;
}

// Whether level `li` may hold a solid voxel in the box [lo, hi]
// (render-relative metres), at brick granularity, or at voxel
// granularity with `voxels`. Unloaded chunks count as solid (the tracer
// falls back to a coarser level there) except at the coarsest level,
// where they read as air.
fn beam_level_blocked(li: u32, lo: vec3<f32>, hi: vec3<f32>, voxels: bool) -> bool {
    let l = u_world.levels[li];
    let s = l.voxels_per_m;
    let dims = vec3<i32>(l.dims);
    let vlo = max((lo - l.base_rel_m) * s, vec3<f32>(0.0));
    let vhi = min((hi - l.base_rel_m) * s, vec3<f32>(level_traced_dims(l) * CHUNK_SIZE) - 1e-3);
    if (any(vlo > vhi)) {
        return false; // outside this level's traced box
    }
    let v0 = vec3<i32>(floor(vlo));
    let v1 = vec3<i32>(floor(vhi));
    let c0 = v0 >> vec3<u32>(6u);
    let c1 = v1 >> vec3<u32>(6u);
    if (any(c1 - c0 >= vec3<i32>(BEAM_MAX_SPAN))) {
        return true;
    }
    let coarsest = li + 1u == u_world.level_count;
    // At most 2x2x2 chunks; a fixed trip count without early exit lets
    // the table and mask loads of all of them issue together.
    var blocked = false;
    for (var k = 0u; k < 8u; k++) {
        let c = c0 + vec3<i32>(vec3<u32>(k & 1u, (k >> 1u) & 1u, k >> 2u));
        if (any(c > c1)) {
            continue;
        }
        let cref = level_tables[l.table_offset + toroidal_slot(c, l.origin_mod, dims)];
        if (table_entry_is_empty(cref) || (cref == REF_UNLOADED && coarsest)) {
            continue;
        }
        // Unloaded (non-coarsest) and uniform chunks share the flag.
        if ((cref & REF_UNIFORM_FLAG) != 0u) {
            blocked = true;
            continue;
        }
        let base = c * CHUNK_SIZE;
        let lo_c = clamp(v0 - base, vec3<i32>(0), vec3<i32>(63));
        let hi_c = clamp(v1 - base, vec3<i32>(0), vec3<i32>(63));
        blocked = blocked || beam_chunk_blocked(cref, lo_c, hi_c, voxels);
    }
    return blocked;
}

// Whether a primary ray may meet a solid voxel in the box [lo, hi] at a
// ray parameter in [t_lo, t_hi]: tests every level the tracer could read
// there (the rule of World::sample_level) from the finest whose trace
// distance reaches t_lo, down to the first level that covers the whole
// box for the whole t range. With the hand-over blend a ray may hand a
// level over as early as the inner edge of its band (trace.wgsl
// level_reach), so a level covers the range only to that edge.
fn beam_blocked(lo: vec3<f32>, hi: vec3<f32>, t_lo: f32, t_hi: f32, voxels: bool) -> bool {
    let blend = (u_frame.flags & FRAME_FLAG_LOD_BLEND) != 0u;
    for (var li = 0u; li < u_world.level_count; li++) {
        let l = u_world.levels[li];
        if (l.max_trace_distance < t_lo) {
            continue;
        }
        if (beam_level_blocked(li, lo, hi, voxels)) {
            return true;
        }
        let inside = all(lo >= l.base_rel_m) && all(hi < l.base_rel_m + l.extent_m);
        let reach = select(l.max_trace_distance, l.max_trace_distance * (1.0 - LOD_BLEND_BAND), blend);
        if (inside && reach >= t_hi) {
            return false;
        }
    }
    return false;
}

// First axial distance at which a ray of the cone (apex `o`, unit
// `axis`, half-angle with sine `sin_a` and cosine `cos_a`) may meet a
// solid voxel; INF if none can. Segments double in length
// after a clear test and halve after a blocked one; a blocked one-brick
// segment is retried at voxel granularity and ends the march if that is
// blocked too. Running out of steps also ends it (conservatively).
fn beam_march(o: vec3<f32>, axis: vec3<f32>, sin_a: f32, cos_a: f32) -> f32 {
    let tan_a = sin_a / cos_a;
    let top = u_world.levels[u_world.level_count - 1u];
    // Highest solid chunk row of any level: a cone whose every ray climbs
    // is clear for good once it is above it (the tracer's solid-top clip).
    var solid_top = -INF;
    for (var li = 0u; li < u_world.level_count; li++) {
        solid_top = max(solid_top, u_world.levels[li].solid_top_m);
    }
    let climbs = axis.y > sin_a;
    var s = 0.0;
    var len = 1.0; // in bricks of the finest level in use
    var voxels = false;
    for (var i = 0u; i < BEAM_MAX_STEPS; i++) {
        // Finest level a ray could read at axial distance s (its t >= s).
        var lf = 0u;
        loop {
            if (lf + 1u >= u_world.level_count || u_world.levels[lf].max_trace_distance >= s) {
                break;
            }
            lf++;
        }
        let s1 = s + len * f32(BRICK_SIZE) / u_world.levels[lf].voxels_per_m;
        let r = s1 * tan_a + 1e-3;
        let a = o + axis * s;
        let b = o + axis * s1;
        let lo = min(a, b) - r;
        let hi = max(a, b) + r;
        if (beam_blocked(lo, hi, s, s1 / cos_a, voxels)) {
            if (len > 1.0) {
                len *= 0.5;
            } else if (!voxels) {
                voxels = true;
            } else {
                return s;
            }
            continue;
        }
        s = s1;
        // Wholly outside the coarsest window: every ray of the cone has
        // left the world (windows are convex and contain the camera).
        if (any(lo > top.base_rel_m + top.extent_m) || any(hi < top.base_rel_m)) {
            return INF;
        }
        if (climbs && lo.y > solid_top) {
            return INF;
        }
        // Voxel-granularity tests stay one brick long (cheap, and near
        // the grass where they are needed brick tests keep failing).
        len = select(min(len * 2.0, BEAM_MAX_LEN), 1.0, voxels);
    }
    return s;
}

// A tile's cone: every pixel ray of the tile lies within half-angle
// asin(sin_a) of `axis` (from the camera).
struct TileCone {
    axis: vec3<f32>,
    sin_a: f32,
    cos_a: f32,
}

fn tile_cone(tile: vec2<u32>, size: vec2<u32>) -> TileCone {
    let p0 = tile * BEAM_TILE;
    let p1 = min(p0 + vec2<u32>(BEAM_TILE - 1u), size - vec2<u32>(1u));
    let d00 = camera_ray_dir(p0);
    let d10 = camera_ray_dir(vec2<u32>(p1.x, p0.y));
    let d01 = camera_ray_dir(vec2<u32>(p0.x, p1.y));
    let d11 = camera_ray_dir(p1);
    let axis = normalize(d00 + d10 + d01 + d11);
    // Half-angle from the cross products (accurate for small angles),
    // widened a little for the rounding of the pixel directions.
    let c00 = cross(axis, d00);
    let c10 = cross(axis, d10);
    let c01 = cross(axis, d01);
    let c11 = cross(axis, d11);
    let sin_a = sqrt(max(max(dot(c00, c00), dot(c10, c10)), max(dot(c01, c01), dot(c11, c11)))) + 1e-5;
    let cos_a = max(sqrt(max(1.0 - sin_a * sin_a, 0.0)), 1e-3);
    return TileCone(axis, sin_a, cos_a);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    let tiles = (size + vec2<u32>(BEAM_TILE - 1u)) / BEAM_TILE;
    if (gid.x >= tiles.x || gid.y >= tiles.y) {
        return;
    }
    let c = tile_cone(gid.xy, size);
    let s = beam_march(u_camera.position, c.axis, c.sin_a, c.cos_a);
    textureStore(out_beam, gid.xy, vec4<f32>(s, 0.0, 0.0, 0.0));
}
