// wave_map.wgsl: the wave maps (water.md "Waves", water-math §14):
// each frame, for every level with waves, the height of still water's
// surface at each column's corner under the ocean's waves (ocean.wgsl),
// and a pyramid bounding the surface per square of columns, which the
// primary pass's walk (water_waves.wgsl wave_hit) descends to reach the
// columns its ray meets.
//
// - `field`: per texel of a level's map, the column of the level's
//   traced box it holds (wave_texels.wgsl), and the surface's height at
//   that column's low corner: the open water's surface and depth from
//   the water columns (water_columns.wgsl), at level 0 the level of a
//   part-full top voxel, and the ocean's height there,
//   the cascades sampled at the level's mip (waves shorter than a few of
//   its columns average out instead of aliasing), weighted by how open
//   the water is, shrunk and capped by the depth (shoaling), plus at
//   level 0 the ripple rings and a river's flow scroll; corners outside
//   the level's ring of the view stay flat; and the pyramid's first
//   three levels over its tile;
// - `reduce`: each further level of the pyramid from the one under it.
//
// Group 2 (Rust twin: lithium_render::water::WaveMap): binding 0 the map
// or level written, 1 the level read, 2 the water columns, 3 the ocean's
// fields, 4 their sampler, 5, 6 and 8 the pyramid's levels 0-2 (`field`),
// 7 the water uniform, 9 the water columns' wet tiles (wave_tile; the
// field clears their changed bits).

#include "common.wgsl"
#include "frame.wgsl"
#include "trace.wgsl"
#include "water_common.wgsl"
#include "wave_texels.wgsl"

@group(2) @binding(0) var map_out: texture_storage_2d_array<r32uint, write>;
@group(2) @binding(1) var map_in: texture_2d_array<u32>;
@group(2) @binding(2) var water_columns: texture_2d_array<u32>;
@group(2) @binding(3) var ocean_field: texture_2d_array<f32>;
@group(2) @binding(4) var ocean_sampler: sampler;
@group(2) @binding(5) var pyramid_0: texture_storage_2d_array<r32uint, write>;
@group(2) @binding(6) var pyramid_1: texture_storage_2d_array<r32uint, write>;
@group(2) @binding(8) var pyramid_2: texture_storage_2d_array<r32uint, write>;
@group(2) @binding(9) var<storage, read_write> wet_tiles: array<u32>;

#include "ocean_sample.wgsl"

// The sea's significant height (level 0 voxels) from which the surf is
// full: a calm 2.3-voxel sea's is under half.
const SURF_SEA_VOXELS: f32 = 6.0;

// A hash of level column `c` (the surf's grain).
fn ocean_hash_column(c: vec2<i32>) -> u32 {
    var h = bitcast<u32>(c.x) * 0x9E3779B1u ^ bitcast<u32>(c.y) * 0x85EBCA77u;
    h ^= h >> 15u;
    h *= 0x2C1B3C6Du;
    return h ^ (h >> 12u);
}

// The ripple rings' height at level 0 point `p` (voxels from wave_origin).
fn ring_height(p: vec2<f32>) -> f32 {
    let t = u_water.wave_time;
    var y = 0.0;
    let count = min(u_water.ripple_count, 64u);
    for (var i = 0u; i < count; i++) {
        let r = u_water.ripples[i];
        let age = t - r.z;
        if (age < 0.0 || age > RING_LIFE) {
            continue;
        }
        let d = length(p - r.xy);
        let front = RING_SPEED * age;
        let x = (d - front) / RING_WIDTH;
        if (abs(x) > 3.0) {
            continue;
        }
        let env = r.w * exp(-x * x) * exp(-age / RING_DECAY) / sqrt(1.0 + front * 0.25);
        y += RING_VOXELS * env * cos(RING_K * (d - front));
    }
    return y;
}

// The water columns' texel of level `li`'s column `c`, 0 without open
// water there (outside the level's box `lo` to `lo + size`, or a texel
// that holds another window step's column).
fn column_water(c: vec2<i32>, li: u32, lo: vec2<i32>, size: vec2<i32>) -> u32 {
    if (any(c < lo) || any(c >= lo + size)) {
        return 0u;
    }
    let b = textureLoad(water_columns, wave_texel(c), li, 0).x;
    if (columns_depth(b) == 0u || columns_tag(b) != wave_tag(c)) {
        return 0u;
    }
    return b;
}

// The map texel `tx` of level `li` (x) and its key in the pyramid (y):
// the surface's height at its column's low corner under the ocean's
// waves there, by the water of the column itself or, without, of the
// first with open water of the columns before it along x, along z and
// along both (the same for every column around the corner, so their
// patches meet); 0 and 0 where none has.
fn column_top(tx: vec2<i32>, li: u32) -> vec2<u32> {
    // The cascades with any height.
    let bands = vec3<f32>((vec3<u32>(u_water.wave_bands >> (li * 3u)) >> vec3<u32>(0u, 1u, 2u)) & vec3<u32>(1u));
    let l = u_world.levels[li];
    let lo = l.origin_chunk.xz * 64;
    let size = level_traced_dims(l).xz * 64;
    // The one column of the box's [lo, lo + WAVE_MAP_SIZE) at this texel.
    let c = lo + ((tx - lo) & vec2<i32>(WAVE_MAP_MASK));
    let own = column_water(c, li, lo, size);
    var b = own;
    var cs = c;
    if (b == 0u) {
        cs = c - vec2<i32>(1, 0);
        b = column_water(cs, li, lo, size);
    }
    if (b == 0u) {
        cs = c - vec2<i32>(0, 1);
        b = column_water(cs, li, lo, size);
    }
    if (b == 0u) {
        cs = c - vec2<i32>(1, 1);
        b = column_water(cs, li, lo, size);
    }
    if (b == 0u) {
        return vec2<u32>(WAVE_MAP_NONE, 0u);
    }
    let base = l.origin_chunk.y * 64;
    let surface = base + columns_surface_from(b, base);
    var foam = 0u;
    let vs = 1.0 / l.voxels_per_m;
    let corner = l.base_rel_m.xz + vec2<f32>(c - lo) * vs;
    let sy = l.base_rel_m.y + f32(surface - base) * vs;
    let dist = length(vec3<f32>(corner.x, sy, corner.y) - u_water.wave_cam.xyz);
    var inner = 0.0;
    if (li > 0u) {
        inner = 0.85 * u_world.levels[li - 1u].max_trace_distance;
    }
    let scale = 1 << li;
    let sf = f32(scale);
    // Level 0's top voxel of water may be part full (a body's level,
    // q / 256 of it; liquid_attribute's low byte, 0 full) and flow.
    var attr = 0u;
    if (li == 0u) {
        attr = liquid_attribute(vec3<i32>(cs.x, surface - 1, cs.y));
    }
    let q = attr & 0xFFu;
    let level = select(0.0, (f32(q) - 256.0) / 256.0, q != 0u);
    // Level 0 voxels over the surface.
    var h = 0.0;
    if (dist >= inner && dist <= l.max_trace_distance * 1.1) {
        let depth = f32(columns_depth(b)) * sf;
        // Shoaling: the waves shrink with the depth under
        // wave_look.y and stand at most wave_look.x per voxel of it.
        let amp = min(depth / max(u_water.wave_look.y, 1.0), 1.0);
        var jac = 0.0;
        var full = 0.0;
        if ((u_water.flags & WATER_FLAG_WAVES) != 0u) {
            let w = columns_open(b) * amp * bands;
            // The corner in level 0 columns.
            var p = c * scale;
            var f = vec2<f32>(0.0);
            if (li == 0u) {
                let sh = water_flow(attr) * (VOXELS_PER_METER * u_water.wave_time);
                let g = -sh;
                p += vec2<i32>(floor(g));
                f = fract(g);
            }
            let mip = f32(li);
            // Choppy waves: the surface over this point is the one
            // displaced here from p - D (one fixed-point step).
            let d = ocean_sample(p, f, mip, w).yz;
            let g = f - d;
            let s = ocean_sample(p + vec2<i32>(floor(g)), fract(g), mip, w);
            h = s.x;
            jac = s.w;
            // The open sea's height here, before the depth shrinks it.
            full = h / max(amp, 1e-3);
        }
        if (li == 0u && (u_water.flags & WATER_FLAG_RINGS) != 0u) {
            h += ring_height(vec2<f32>(c - u_water.wave_origin));
        }
        let cap = u_water.wave_look.x * depth;
        let breaking = h > 0.8 * cap;
        h = min(h, cap);
        // A trough leaves at least one voxel of water over the bed.
        h = clamp(max(h, sf - depth), -u_water.wave_reach, u_water.wave_reach);
        if (li + 1u == u_water.wave_levels) {
            // The last level's waves come down to the flat water past it.
            h *= clamp((l.max_trace_distance - dist) / (WAVE_FADE * l.max_trace_distance), 0.0, 1.0);
        }
        if (h > 0.0) {
            var white = clamp((u_water.wave_look.z - (1.0 + jac)) * 4.0, 0.0, 1.0);
            if (breaking) {
                white = 1.0;
            }
            foam = u32(round(white * u_water.wave_look.w * 15.0));
        }
        if (u_water.surf > 0.0 && (u_water.flags & WATER_FLAG_WAVES) != 0u) {
            // Surf: where the sea runs onto a beach (shallow water) or
            // against a rock or a shore (land within a metre), the
            // more the higher the sea, strongest as a crest comes in
            // and never quite gone between them; speckled by a hash of
            // the column so its edge breaks up.
            let edge = 1.0 - columns_open(b).x;
            let shallow = 1.0 - amp;
            let sea = clamp(u_water.wave_reach / SURF_SEA_VOXELS, 0.0, 1.0);
            let crest = clamp(0.5 + full / max(u_water.wave_reach, 1.0), 0.25, 1.0);
            let grain = f32(ocean_hash_column(c) & 0xFFu) / 255.0;
            let s = u_water.surf * sea * crest * max(edge, shallow * shallow) * (1.0 - 0.5 * grain);
            foam = max(foam, u32(round(clamp(s, 0.0, 1.0) * 15.0)));
        }
    }
    let offset = h / sf + level;
    let flat = surface << 3u;
    let key = wave_key(flat + i32(ceil(offset * WAVE_KEY_FIX)), flat + min(i32(floor(offset * WAVE_KEY_FIX)), 0), own == 0u);
    return vec2<u32>(wave_pack(surface, offset, own != 0u, foam), key);
}

// A field workgroup's tile of the map, columns a side, and the keys of
// its texels and of the row and the line of texels after it (a square's
// patches reach one texel past it; the pyramid's first three levels are
// reduced in workgroup memory).
const FIELD_TILE: i32 = 32;
const FIELD_KEYS: i32 = 33;
var<workgroup> tile_keys: array<u32, 1089>;
// The wet tiles' bits of the workgroup's tile together (wet_tiles;
// water_columns.wgsl), and TILE_SEEN.
var<workgroup> tile_state: u32;
// tile_state: the tile is due and what reads the maps can reach it
// (tile_in_view).
const TILE_SEEN: u32 = 0x80000000u;

// The wet tiles' bits for open water: a tile's own or the tiles' before
// it (water_columns.wgsl WET_NEAR).
const WET_ANY: u32 = 0x39u;

// Whether the 32-column tile at texel `t` of level `li`'s map lies within
// WAVE_VIEW_MARGIN columns of what the primary walk reads: its columns'
// box (the traced box's height) against the camera frustum's four side
// planes, each moved out by the margin (over a tile: a column's patch
// reads the corners of the tiles after it), and against the level's ring
// of the view (column_top: flat past it, and the walk stops at the
// level's reach). A texel past the traced box's far side is also the
// column a map's side before its near side: either in view puts it in
// view.
fn tile_in_view(li: u32, t: vec2<i32>) -> bool {
    let l = u_world.levels[li];
    let lo = l.origin_chunk.xz * 64;
    let size = level_traced_dims(l).xz * 64;
    let c = lo + ((t - lo) & vec2<i32>(WAVE_MAP_MASK));
    let wrap = select(vec2<i32>(0), vec2<i32>(WAVE_MAP_SIZE), c >= lo + size);
    for (var i = 0; i < 4; i++) {
        let o = vec2<i32>(i & 1, i >> 1u);
        if (any(o * WAVE_MAP_SIZE > wrap)) {
            continue;
        }
        if (box_in_view(l, c - o * wrap - lo)) {
            return true;
        }
    }
    return false;
}

// tile_in_view for the tile of level `l` whose first column is `d`
// columns from its traced box's corner.
fn box_in_view(l: LevelInfo, d: vec2<i32>) -> bool {
    let vs = 1.0 / l.voxels_per_m;
    // The box from the camera (view_proj is camera-centred).
    let base = l.base_rel_m - u_camera.position;
    let ext = l.extent_m;
    let b_lo = vec3<f32>(base.x + f32(d.x) * vs, base.y, base.z + f32(d.y) * vs);
    let b_hi = vec3<f32>(b_lo.x + f32(FIELD_TILE) * vs, base.y + ext.y, b_lo.z + f32(FIELD_TILE) * vs);
    let margin = WAVE_VIEW_MARGIN * vs;
    // The box's nearest point to the camera, level with it.
    let near = max(max(b_lo.xz, -b_hi.xz), vec2<f32>(0.0));
    if (length(near) > l.max_trace_distance * 1.1 + margin) {
        return false;
    }
    let m = u_camera.view_proj;
    let r0 = vec4<f32>(m[0].x, m[1].x, m[2].x, m[3].x);
    let r1 = vec4<f32>(m[0].y, m[1].y, m[2].y, m[3].y);
    let r3 = vec4<f32>(m[0].w, m[1].w, m[2].w, m[3].w);
    var planes = array<vec4<f32>, 4>(r3 + r0, r3 - r0, r3 + r1, r3 - r1);
    for (var i = 0u; i < 4u; i++) {
        let p = planes[i];
        let n = p.xyz;
        // The box's corner farthest along the plane's inward normal.
        let far = select(b_lo, b_hi, n >= vec3<f32>(0.0));
        if (dot(n, far) + p.w < -margin * length(n)) {
            return false;
        }
    }
    return true;
}

// Per workgroup a FIELD_TILE square of a level's map, each thread 4 x 4
// texels (fewer, fuller workgroups: the map is 2048² texels a level), and
// its squares of pyramid levels 0-2. A tile is due when its water columns
// changed, or when it has open water and its level has waves to draw this
// frame (wave_bands bits 16-20: cascades tall enough or ripple rings, or
// the level's waves just went flat); else it stays as drawn. A due tile
// is drawn when the walk can reach it (tile_in_view), else marked to be
// drawn when it can (only the primary walk of the pixels on screen reads
// the maps).
@compute @workgroup_size(8, 8)
fn field(@builtin(local_invocation_id) lid: vec3<u32>, @builtin(workgroup_id) wid: vec3<u32>) {
    let li = wid.z;
    let base = vec2<i32>(wid.xy) * FIELD_TILE;
    let t = vec2<i32>(lid.xy);
    // The 16 water column tiles under this one, a thread each.
    var k = 0u;
    var v = 0u;
    if (all(lid.xy < vec2<u32>(4u))) {
        k = wave_tile(li, wid.xy * 4u + lid.xy);
        v = wet_tiles[k];
        tile_keys[lid.x + lid.y * 4u] = v;
    }
    workgroupBarrier();
    let draw = ((u_water.wave_bands >> (16u + li)) & 1u) != 0u;
    if (all(lid.xy == vec2<u32>(0u))) {
        var state = 0u;
        for (var i = 0u; i < 16u; i++) {
            state |= tile_keys[i];
        }
        let due = (state & 6u) != 0u || ((state & WET_ANY) != 0u && draw);
        if (due && tile_in_view(li, base)) {
            state |= TILE_SEEN;
        }
        tile_state = state;
    }
    let state = workgroupUniformLoad(&tile_state);
    let wet = (state & WET_ANY) != 0u;
    if ((state & 6u) == 0u && !(wet && draw)) {
        return;
    }
    let seen = (state & TILE_SEEN) != 0u;
    if (all(lid.xy < vec2<u32>(4u))) {
        let kept = select(v | 4u, v & WET_ANY, seen);
        if (kept != v) {
            wet_tiles[k] = kept;
        }
    }
    if (!seen) {
        return;
    }
    if (!wet) {
        for (var j = 0; j < 4; j++) {
            for (var i = 0; i < 4; i++) {
                textureStore(map_out, base + t + vec2<i32>(i, j) * 8, li, vec4<u32>(WAVE_MAP_NONE, 0u, 0u, 0u));
            }
        }
        for (var q = 0; q < 4; q++) {
            textureStore(pyramid_0, base / 2 + t + vec2<i32>(q & 1, q >> 1u) * 8, li, vec4<u32>(0u));
        }
        textureStore(pyramid_1, base / 4 + t, li, vec4<u32>(0u));
        if (all(t < vec2<i32>(4))) {
            textureStore(pyramid_2, base / 8 + t, li, vec4<u32>(0u));
        }
        return;
    }
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let o = t + vec2<i32>(i, j) * 8;
            let top = column_top(base + o, li);
            textureStore(map_out, base + o, li, vec4<u32>(top.x, 0u, 0u, 0u));
            tile_keys[o.x + o.y * FIELD_KEYS] = top.y;
        }
    }
    // The texels just past the tile, for the squares along its far sides
    // (the tiles there store them).
    if (t.y == 0) {
        for (var j = 0; j < 4; j++) {
            let o = vec2<i32>(FIELD_TILE, t.x + j * 8);
            tile_keys[o.x + o.y * FIELD_KEYS] = column_top(base + o, li).y;
        }
    } else if (t.y == 1) {
        for (var i = 0; i < 4; i++) {
            let o = vec2<i32>(t.x + i * 8, FIELD_TILE);
            tile_keys[o.x + o.y * FIELD_KEYS] = column_top(base + o, li).y;
        }
    } else if (all(t == vec2<i32>(0, 2))) {
        let o = vec2<i32>(FIELD_TILE);
        tile_keys[o.x + o.y * FIELD_KEYS] = column_top(base + o, li).y;
    }
    workgroupBarrier();
    let ybase = u_world.levels[li].origin_chunk.y * 64;
    // Pyramid level 0: 16 x 16 squares of 2 x 2 columns, whose patches
    // read 3 x 3 texels; four squares a thread.
    var k0: array<u32, 4>;
    for (var q = 0; q < 4; q++) {
        let o = t + vec2<i32>(q & 1, q >> 1u) * 8;
        let s = o * 2;
        var key = 0u;
        var some = false;
        var dry = false;
        for (var j = 0; j < 3; j++) {
            for (var i = 0; i < 3; i++) {
                let kk = tile_keys[s.x + i + (s.y + j) * FIELD_KEYS];
                if (i < 2 && j < 2) {
                    // The square's own columns.
                    let has = (kk & (WAVE_KEY_SOME | WAVE_KEY_DRY)) == WAVE_KEY_SOME;
                    some = some || has;
                    dry = dry || !has;
                }
                if (kk != 0u) {
                    // Every corner bounds their patches.
                    key = wave_key_join(key, kk & ~WAVE_KEY_DRY, ybase) & ~WAVE_KEY_DRY;
                }
            }
        }
        // No column of the square has open water: nothing to meet.
        k0[q] = select(0u, key | select(0u, WAVE_KEY_DRY, dry), some);
    }
    workgroupBarrier();
    for (var q = 0; q < 4; q++) {
        let o = t + vec2<i32>(q & 1, q >> 1u) * 8;
        tile_keys[o.x + o.y * 16] = k0[q];
        textureStore(pyramid_0, base / 2 + o, li, vec4<u32>(k0[q], 0u, 0u, 0u));
    }
    workgroupBarrier();
    // Level 1: 8 x 8, one a thread.
    let s1 = t * 2;
    let k1 = wave_key_join(wave_key_join(tile_keys[s1.x + s1.y * 16], tile_keys[s1.x + 1 + s1.y * 16], ybase),
        wave_key_join(tile_keys[s1.x + (s1.y + 1) * 16], tile_keys[s1.x + 1 + (s1.y + 1) * 16], ybase), ybase);
    textureStore(pyramid_1, base / 4 + t, li, vec4<u32>(k1, 0u, 0u, 0u));
    workgroupBarrier();
    tile_keys[t.x + t.y * 8] = k1;
    workgroupBarrier();
    // Level 2: 4 x 4.
    if (all(t < vec2<i32>(4))) {
        let s2 = t * 2;
        let k2 = wave_key_join(wave_key_join(tile_keys[s2.x + s2.y * 8], tile_keys[s2.x + 1 + s2.y * 8], ybase),
            wave_key_join(tile_keys[s2.x + (s2.y + 1) * 8], tile_keys[s2.x + 1 + (s2.y + 1) * 8], ybase), ybase);
        textureStore(pyramid_2, base / 8 + t, li, vec4<u32>(k2, 0u, 0u, 0u));
    }
}

@compute @workgroup_size(8, 8)
fn reduce(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = textureDimensions(map_out);
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let c = vec2<i32>(gid.xy) * 2;
    let z = i32(gid.z);
    let ybase = u_world.levels[gid.z].origin_chunk.y * 64;
    let k = wave_key_join(
        wave_key_join(textureLoad(map_in, c, z, 0).x, textureLoad(map_in, c + vec2<i32>(1, 0), z, 0).x, ybase),
        wave_key_join(textureLoad(map_in, c + vec2<i32>(0, 1), z, 0).x, textureLoad(map_in, c + vec2<i32>(1, 1), z, 0).x, ybase),
        ybase);
    textureStore(map_out, vec2<i32>(gid.xy), z, vec4<u32>(k, 0u, 0u, 0u));
}
