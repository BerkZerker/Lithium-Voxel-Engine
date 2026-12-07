// water_columns.wgsl: the water columns (water.md "Waves"): per
// column of every level, where its open water's surface is, how deep the
// water under it is and how open it is around, which the wave maps
// (wave_map.wgsl) read each frame: the waves' height there is capped by
// the depth (shoaling) and their long cascades by the openness (a pond
// keeps its ripples). Baked only for the chunk columns whose chunks the
// upload changed (Rust: lithium_render::water::WaterColumns), one
// workgroup of 8 x 8 columns per job tile, 64 tiles a chunk column; each
// tile also notes whether any of its columns has open water and that it
// changed (wave_map.wgsl field draws it again), and tells the tiles after
// it along x, z and both whether its columns on that side have: a wave
// map texel holds its column's low corner, whose height follows the
// columns before it too.
//
// Group 2: binding 0 the columns (all levels' layers), binding 1 the
// jobs: (level, absolute chunk x, absolute chunk z, unused), binding 2
// the wet tiles (wave_tile).

#include "common.wgsl"
#include "trace.wgsl"
#include "wave_texels.wgsl"

@group(2) @binding(0) var columns_out: texture_storage_2d_array<r32uint, write>;
@group(2) @binding(1) var<storage, read> column_jobs: array<vec4<i32>>;
// Per tile (wave_tile), bits: 0 a column of it has open water; 1 its
// columns, or those just before it, changed since the wave maps drew it;
// 2 it was due while out of view (wave_map.wgsl); 3, 4, 5 the tile before
// it along x, along z, along both has open water in its last columns
// towards it (WET_NEAR).
@group(2) @binding(2) var<storage, read_write> wet_tiles: array<atomic<u32>>;

const WET_NEAR: u32 = 0x38u;

// Bits: 0 a column of the tile has open water; 1 one of its last along x;
// 2 one of its last along z; 3 its last along both.
var<workgroup> tile_wet: atomic<u32>;

// Tell the tile at `tile` of level `li` whether the columns before it
// (WET_NEAR's bit `bit`) have open water, and that they changed.
fn tell_tile(li: u32, tile: vec2<u32>, bit: u32, wet: bool) {
    let k = wave_tile(li, tile);
    if (wet) {
        atomicOr(&wet_tiles[k], bit | 2u);
    } else {
        atomicAnd(&wet_tiles[k], ~bit);
        atomicOr(&wet_tiles[k], 2u);
    }
}

// Most voxels of water a column counts under its surface.
const DEPTH_MAX: u32 = 255u;
// The openness probes' radii, metres: about half each ocean cascade's
// longest waves (Rust: OCEAN_BANDS_M; the last cascade's swell needs
// 24 m of water around).
const OPEN_RADII_M: vec3<f32> = vec3<f32>(1.0, 6.0, 24.0);

fn is_liquid(m: u32) -> bool {
    return m != 0u && (materials[m].flags & FLAG_LIQUID) != 0u;
}

// Whether level `li`'s voxel `v` is liquid; outside the traced box (the
// water goes on, as far as anyone can tell) it counts as liquid.
fn probe_liquid(li: u32, v: vec3<i32>, lo: vec3<i32>, hi: vec3<i32>) -> bool {
    if (any(v.xz < lo.xz) || any(v.xz >= hi.xz)) {
        return true;
    }
    return is_liquid(material_at(li, v));
}

// The share of 8 probes `r` voxels around (c, y) that are liquid, 0-3.
fn openness(li: u32, c: vec2<i32>, y: i32, r: i32, lo: vec3<i32>, hi: vec3<i32>) -> u32 {
    var wet = 0u;
    for (var i = 0u; i < 8u; i++) {
        let a = f32(i) * 0.7853982;
        let o = vec2<i32>(round(vec2<f32>(cos(a), sin(a)) * f32(r)));
        if (probe_liquid(li, vec3<i32>(c.x + o.x, y, c.y + o.y), lo, hi)) {
            wet += 1u;
        }
    }
    return (wet * 3u + 4u) / 8u;
}

// How many voxels down from `v` (in level `l`'s traced box) are surely
// empty: to the bottom of its chunk when that chunk is EMPTY, plus the
// chunks its distance (REF_EMPTY_FAR) clears under it; 0 otherwise.
fn empty_chunk_run(l: LevelInfo, v: vec3<i32>) -> i32 {
    let dims = vec3<i32>(l.dims);
    let cell = (v >> vec3<u32>(6u)) - l.origin_chunk;
    let cref = level_tables[l.table_offset + toroidal_slot(cell, l.origin_mod, dims)];
    if (!table_entry_is_empty(cref)) {
        return 0;
    }
    var k = 1;
    if (cref != REF_EMPTY) {
        k = i32(cref - REF_EMPTY_FAR);
    }
    return (v.y & 63) + 1 + (k - 1) * 64;
}

@compute @workgroup_size(8, 8)
fn bake(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_index) lix: u32) {
    if (lix == 0u) {
        atomicStore(&tile_wet, 0u);
    }
    workgroupBarrier();
    let job = column_jobs[wid.z];
    let li = u32(job.x);
    let c = job.yz * 64 + vec2<i32>(gid.xy);
    let l = u_world.levels[li];
    let lo = l.origin_chunk * 64;
    let hi = lo + level_traced_dims(l) * 64;
    var out = 0u;
    if (all(c >= lo.xz) && all(c < hi.xz)) {
        // From the box's top down to the first voxel that is not air: an
        // open surface when it is liquid, then the liquid under it.
        var y = hi.y - 1;
        var surface = 0;
        var depth = 0u;
        var found = false;
        var blocked = false;
        loop {
            if (y < lo.y || depth >= DEPTH_MAX) {
                break;
            }
            let v = vec3<i32>(c.x, y, c.y);
            let skip = empty_chunk_run(l, v);
            if (skip > 0) {
                if (found) {
                    break;
                }
                y -= skip;
                continue;
            }
            let bref = brick_ref_at(li, v);
            var m = 0u;
            var run = 1;
            if (bref == REF_EMPTY) {
                // An empty brick (or chunk): skip to the brick under it.
                run = (y & 7) + 1;
            } else if ((bref & REF_UNIFORM_FLAG) != 0u) {
                m = bref & 0xFFu;
                run = (y & 7) + 1;
            } else {
                let q = v & vec3<i32>(7);
                m = brick_material(bref, u32(q.x + q.y * 8 + q.z * 64));
            }
            if (!found) {
                if (m != 0u) {
                    if (!is_liquid(m)) {
                        blocked = true;
                        break;
                    }
                    found = true;
                    surface = y + 1;
                    depth = u32(run);
                }
            } else {
                if (!is_liquid(m)) {
                    break;
                }
                depth += u32(run);
            }
            y -= run;
        }
        if (found && !blocked) {
            let vpm = l.voxels_per_m;
            let r = max(vec3<i32>(round(OPEN_RADII_M * vpm)), vec3<i32>(1));
            let open = vec3<u32>(
                openness(li, c, surface - 1, r.x, lo, hi),
                openness(li, c, surface - 1, r.y, lo, hi),
                openness(li, c, surface - 1, r.z, lo, hi));
            out = columns_pack(surface, max(depth, 1u), open, wave_tag(c));
        }
    }
    textureStore(columns_out, wave_texel(c), li, vec4<u32>(out, 0u, 0u, 0u));
    if (out != 0u) {
        let last = vec2<u32>(lix & 7u, lix >> 3u) == vec2<u32>(7u);
        atomicOr(&tile_wet, 1u | select(0u, 2u, last.x) | select(0u, 4u, last.y) | select(0u, 8u, all(last)));
    }
    workgroupBarrier();
    if (lix == 0u) {
        // Wet, and changed since the wave maps last drew the tile (what
        // the tiles before it told it stays).
        let wet = atomicLoad(&tile_wet);
        let k = wave_tile(li, vec2<u32>(wave_texel(c) >> vec2<u32>(3u)));
        atomicAnd(&wet_tiles[k], WET_NEAR);
        atomicOr(&wet_tiles[k], (wet & 1u) | 2u);
        tell_tile(li, vec2<u32>(wave_texel(c + vec2<i32>(8, 0)) >> vec2<u32>(3u)), 8u, (wet & 2u) != 0u);
        tell_tile(li, vec2<u32>(wave_texel(c + vec2<i32>(0, 8)) >> vec2<u32>(3u)), 16u, (wet & 4u) != 0u);
        tell_tile(li, vec2<u32>(wave_texel(c + vec2<i32>(8, 8)) >> vec2<u32>(3u)), 32u, (wet & 8u) != 0u);
    }
}
