// clouds.wgsl: the three-dimensional voxel clouds' window of columns and
// shadow map (sky-math §2, §4). Rust twin: lithium_render::passes::clouds.
// Three entries:
//
// - `cloud_cells_update` evaluates the integer cloud field
//   (cloud_field.wgsl, the twin of lithium_core::clouds) for the columns
//   of each level's CloudLevels.refresh rectangles (the strips a moving
//   window uncovered, or all of it), a vec4 of cell bits each, at their
//   toroidal slots; a coarse level's cell is set where at least half of
//   the field's cells under it are, sampled in four of its columns
//   (cloud_column_lod).
// - `cloud_tops_update` takes, per block of columns, the highest top of
//   its columns, and `cloud_tops2_update` per superblock of blocks (the
//   walks skip squares the ray passes above).
// - `cloud_shadow_update` fills the cloud transmittance map for the same
//   rectangles (`cloud_shadow_all`: all of it in eight bands of rows over
//   eight frames, when the key light turned), one texel per
//   column, toroidal: for the point of the layer's base plane at the
//   column's centre, the transmittance of the cells along the key light
//   (the sun, or the moon). sky.wgsl's cloud_shadow projects a world
//   point onto the base plane along the light; sun_light and the froxel
//   fog multiply by it (ground shadows, god rays through the gaps).
//
// Every entry runs per cloud level (workgroup z: the level, or two
// rectangles a level), skipping levels with nothing to do; the levels'
// shadow maps are stacked along y in one texture.
//
// Group 0: the sky readers' SkyFrame (its `clouds`), the window and the
// shadow map; group 1 the frame (the key light's direction).

#include "frame.wgsl"
#include "sky_frame.wgsl"

@group(0) @binding(0) var<uniform> u_sky: SkyFrame;
@group(0) @binding(1) var<storage, read_write> cloud_cells: array<vec4<u32>>;
@group(0) @binding(2) var shadow_out: texture_storage_2d<r32float, write>;

#include "cloud_window.wgsl"

// Most blocks a walk along the light visits the columns of.
const SHADOW_BLOCKS: u32 = 48u;

// Level-(gid.z / 2) cloud-space column `gid.xy` of refresh rectangle
// `gid.z` (none when outside it).
fn refresh_column(f: CloudFrame, gid: vec3<u32>) -> vec3<i32> {
    let r = u_sky.cloud_levels.refresh[gid.z];
    if (gid.z / 2u >= f.levels || any(vec2<i32>(gid.xy) >= r.zw)) {
        return vec3<i32>(0, 0, 0);
    }
    return vec3<i32>(r.xy + vec2<i32>(gid.xy), 1);
}

// Whether level `k` has columns to evaluate this frame.
fn level_refreshed(k: u32) -> bool {
    let a = u_sky.cloud_levels.refresh[2u * k];
    let b = u_sky.cloud_levels.refresh[2u * k + 1u];
    return all(a.zw > vec2<i32>(0)) || all(b.zw > vec2<i32>(0));
}

// Cells of `m` set in groups of `g` (1 to 32) cells, the counts of the
// 128 / g groups added to `n`.
fn count_groups(m: vec4<u32>, g: u32, n: ptr<function, array<u32, 64>>) {
    let mask = select((1u << g) - 1u, 0xFFFFFFFFu, g == 32u);
    for (var j = 0u; j < 128u / g; j++) {
        let at = j * g;
        (*n)[j] += countOneBits((m[at >> 5u] >> (at & 31u)) & mask);
    }
}

// The cells of level-k column `c`: level 0's from the field; a coarser
// level's cell j (the field's cells j 2^k .. (j + 1) 2^k - 1 of the 2^k
// by 2^k columns under it) is set where at least half of those cells are
// in the four columns at the quarters of its square (all four columns at
// level 1).
fn cloud_column_lod(f: CloudFrame, c: vec2<i32>, k: u32) -> vec4<u32> {
    if (k == 0u) {
        return cloud_column(f, c);
    }
    let s = 1 << k;
    let a = select(s / 4, 0, k == 1u);
    let b = select(3 * s / 4, 1, k == 1u);
    let g = 1u << k;
    var n: array<u32, 64>;
    for (var i = 0u; i < 4u; i++) {
        let off = vec2<i32>(select(a, b, (i & 1u) != 0u), select(a, b, (i & 2u) != 0u));
        let m = cloud_column(f, c * s + off);
        if (any(m != vec4<u32>(0u))) {
            count_groups(m, g, &n);
        }
    }
    var out = vec4<u32>(0u);
    for (var j = 0u; j < 128u / g; j++) {
        if (n[j] >= 2u * g) {
            out[j >> 5u] |= 1u << (j & 31u);
        }
    }
    return out;
}

@compute @workgroup_size(8, 8, 1)
fn cloud_cells_update(@builtin(global_invocation_id) gid: vec3<u32>) {
    let k = gid.z / 2u;
    let f = cloud_lod(u_sky.clouds, min(k, CLOUD_LEVELS - 1u));
    let c = refresh_column(f, gid);
    if (c.z == 0) {
        return;
    }
    let m = bitcast<vec2<u32>>(c.xy) & vec2<u32>(f.window - 1u);
    cloud_cells[k * cloud_level_words(f) + m.x + m.y * f.window] = cloud_column_lod(f, c.xy, k);
}

// Each workgroup's 64 square tops, packed four to a word by its first
// four threads (no thread writes another's word).
var<workgroup> tops: array<u32, 64>;

// Pack the workgroup's tops into the four vec4 at `at` (within the level
// of `f`).
fn store_tops(f: CloudFrame, li: u32, at: u32) {
    workgroupBarrier();
    if (li < 4u) {
        var v = vec4<u32>(0u);
        for (var q = 0u; q < 16u; q++) {
            v[q >> 2u] |= min(tops[li * 16u + q], 255u) << (8u * (q & 3u));
        }
        cloud_cells[f.lod * cloud_level_words(f) + at + li] = v;
    }
}

// One thread per window-relative block of level gid.z: its columns'
// highest top.
@compute @workgroup_size(64, 1, 1)
fn cloud_tops_update(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    // Per workgroup (one level each), so the barrier stays uniform.
    if (wg.z >= u_sky.clouds.levels || !level_refreshed(wg.z)) {
        return;
    }
    let f = cloud_lod(u_sky.clouds, wg.z);
    let nb = f.window / f.block;
    let i = gid.x;
    var top = 0u;
    if (i < nb * nb) {
        let first = vec2<i32>(vec2<u32>(i % nb, i / nb) * f.block);
        for (var z = 0; z < i32(f.block); z++) {
            for (var x = 0; x < i32(f.block); x++) {
                top = max(top, cloud_top(cloud_column_at(f, first + vec2<i32>(x, z))));
            }
        }
    }
    tops[li] = top;
    store_tops(f, li, f.window * f.window + wg.x * 4u);
}

// One thread per superblock of level gid.z, from the block tops (after
// cloud_tops_update).
@compute @workgroup_size(64, 1, 1)
fn cloud_tops2_update(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(local_invocation_index) li: u32, @builtin(workgroup_id) wg: vec3<u32>) {
    // Per workgroup (one level each), so the barrier stays uniform.
    if (wg.z >= u_sky.clouds.levels || !level_refreshed(wg.z)) {
        return;
    }
    let f = cloud_lod(u_sky.clouds, wg.z);
    let nb = f.window / f.block;
    let ns = nb / CLOUD_SUPER;
    let i = gid.x;
    var top = 0u;
    if (i < ns * ns) {
        let first = vec2<i32>(vec2<u32>(i % ns, i / ns) * CLOUD_SUPER);
        for (var z = 0; z < i32(CLOUD_SUPER); z++) {
            for (var x = 0; x < i32(CLOUD_SUPER); x++) {
                top = max(top, cloud_square_top(f, 1u, first + vec2<i32>(x, z)));
            }
        }
    }
    tops[li] = top;
    store_tops(f, li, f.window * f.window + nb * nb / 16u + wg.x * 4u);
}

// The shadow map's texel of cloud-space column `c` (of the level of `f`).
fn shadow_texel(f: CloudFrame, c: vec2<i32>) {
    let l = u_frame.sun_dir;
    var t = 1.0;
    if (l.y > 0.01) {
        // From the base plane at the column's centre up through the layer
        // along the light: the metres inside cloud cells.
        let w = c - f.origin;
        let start = f.corner + (vec2<f32>(w) + 0.5) * f.cell_m;
        let o = vec3<f32>(start.x, f.base_y, start.y);
        let len = cloud_walk_inside(f, o, l, (f.top_y - f.base_y) / l.y, SHADOW_BLOCKS);
        t = exp(-len * f.shadow);
    }
    let m = bitcast<vec2<u32>>(c) & vec2<u32>(f.window - 1u);
    textureStore(shadow_out, vec2<i32>(m + vec2<u32>(0u, f.lod * f.window)), vec4<f32>(t, 0.0, 0.0, 1.0));
}

// The texels of the refresh rectangles' columns.
@compute @workgroup_size(8, 8, 1)
fn cloud_shadow_update(@builtin(global_invocation_id) gid: vec3<u32>) {
    let f = cloud_lod(u_sky.clouds, min(gid.z / 2u, CLOUD_LEVELS - 1u));
    let c = refresh_column(f, gid);
    if (c.z != 0) {
        shadow_texel(f, c.xy);
    }
}

// The texels of a band of level gid.z's window rows from its
// CloudLevel.shadow_row (the key light turned: the window in eight bands
// over eight frames).
@compute @workgroup_size(8, 8, 1)
fn cloud_shadow_all(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.z >= u_sky.clouds.levels) {
        return;
    }
    let f = cloud_lod(u_sky.clouds, gid.z);
    if (f.shadow_row == 0xFFFFFFFFu) {
        return;
    }
    let w = gid.xy + vec2<u32>(0u, f.shadow_row);
    if (all(w < vec2<u32>(f.window))) {
        shadow_texel(f, f.origin + vec2<i32>(w));
    }
}
