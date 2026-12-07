// world.wgsl: bind group 0, the GPU world mirror (ARCHITECTURE §6.1).
// Rust twin: lithium_render::gpu_world::GpuWorld::create_layout.
// trace.wgsl interprets the structure; other passes may read `materials`
// by id and a voxel's material (material_at).

#include "common.wgsl"

// The brick pool's slots, then the sway's receiving bricks: one fixed-size
// buffer. Rust twin: GpuWorld::bricks.
@group(0) @binding(0) var<storage, read> bricks: array<Brick>;
@group(0) @binding(1) var<storage, read> chunks: array<ChunkData>;
// Level tables: ChunkRef values, except that EMPTY chunks may carry their
// distance to the nearest non-empty chunk (REF_EMPTY_FAR, common.wgsl).
@group(0) @binding(2) var<storage, read> level_tables: array<u32>;
@group(0) @binding(3) var<uniform> u_world: WorldUniform;
@group(0) @binding(4) var<storage, read> materials: array<GpuMaterial>;
// Attribute page per brick pool slot (ATTR_NONE: none). Rust twin:
// GpuWorld::attr_index, filled from World::attr_page_of_slot.
@group(0) @binding(5) var<storage, read> attr_index: array<u32>;
// Dynamic objects, WorldUniform.object_count of them (trace.wgsl).
@group(0) @binding(6) var<storage, read> objects: array<GpuObject>;
// Attribute pages: ATTR_PAGE_WORDS u32s per page, layer-major (layer l of
// voxel i at page * ATTR_PAGE_WORDS + l * ATTR_LAYER_WORDS + i). Rust twin:
// GpuWorld::attr_pages, filled from AttributeSet::page_words.
@group(0) @binding(7) var<storage, read> attr_pages: array<u32>;
// Tight brick box per chunk pool slot: the box of the chunk's
// non-empty bricks, 3 bits per coordinate (lo.xyz, hi.xyz from bit 0).
// Rust twin: GpuWorld::chunk_boxes, filled from raycast::bounds::
// pack_brick_box with every uploaded chunk.
@group(0) @binding(8) var<storage, read> chunk_boxes: array<u32>;
// The sway field per brick column of levels 0 and 1, this frame and last
// frame (x: ground, level-local voxel y as i32 bits; y: packed amplitudes,
// lithium_core::sway::pack_amplitudes; Rust: SwayColumn). Written by
// sway_field.wgsl; index sway_column_index. Rust twin:
// GpuWorld::sway (SwayBuffers::field, field_prev).
@group(0) @binding(14) var<storage, read> sway_field: array<vec2<u32>>;
@group(0) @binding(15) var<storage, read> sway_field_prev: array<vec2<u32>>;
// This frame's sway inputs (Rust twin: GpuWorld::set_sway, SwayParams).
@group(0) @binding(16) var<uniform> u_sway: SwayUniform;

// Occupancy word z (slice z, as Brick::occupancy) of brick slot pi.
fn brick_occupancy(pi: u32, z: i32) -> vec2<u32> {
    return bricks[pi].occupancy[z];
}

// Material of voxel i (x + y*8 + z*64) of brick slot pi.
fn brick_material(pi: u32, i: u32) -> u32 {
    return (bricks[pi].voxels[i >> 2u] >> ((i & 3u) * 8u)) & 0xFFu;
}

// Index in sway_field of level li's (< SWAY_LEVELS) brick column (bx,
// bz) (level-local brick coordinates, 0..dims * 8): level 0's
// (dims.x * 8) x (dims.z * 8) columns, then level 1's.
fn sway_column_index(li: u32, bx: i32, bz: i32) -> u32 {
    let d0 = u_world.levels[0].dims;
    var base = 0u;
    var w = d0.x * 8u;
    if (li == 1u) {
        base = w * d0.z * 8u;
        w = u_world.levels[1].dims.x * 8u;
    }
    return base + u32(bz) * w + u32(bx);
}

// Whether render-relative point `p` is in ReSTIR DI's light reach (Rust:
// LightList::reach_box): the level 0 traced box clipped to light_reach
// chunks centred on its centre chunk.
fn in_light_reach(p: vec3<f32>) -> bool {
    let l0 = u_world.levels[0];
    let dims = level_traced_dims(l0);
    let reach = vec3<i32>(i32(u_world.light_reach_x), i32(u_world.light_reach_y), i32(u_world.light_reach_z));
    let lo = dims / 2 - reach / 2;
    let hi = min(lo + reach, dims);
    let cell = (p - l0.base_rel_m) * (l0.voxels_per_m / f32(CHUNK_SIZE));
    return all(cell >= vec3<f32>(max(lo, vec3<i32>(0)))) && all(cell < vec3<f32>(hi));
}

// Whether a level table entry is an EMPTY chunk (plain or REF_EMPTY_FAR).
fn table_entry_is_empty(cref: u32) -> bool {
    return cref == REF_EMPTY || (cref >= REF_EMPTY_FAR && cref < REF_UNLOADED);
}

// Offset in attr_pages of layer 0 of voxel `voxel_index` (x + y*8 + z*64)
// of pool brick `brick`, or ATTR_NONE when the brick has no page. Add
// `layer * ATTR_LAYER_WORDS` for another layer.
fn attr_lookup(brick: u32, voxel_index: u32) -> u32 {
    let page = attr_index[brick];
    if (page == ATTR_NONE) {
        return ATTR_NONE;
    }
    return page * ATTR_PAGE_WORDS + voxel_index;
}

// Layer `layer`'s value at voxel `voxel_index` of pool brick `brick`, or
// `fallback` when the brick has no page.
fn attr_value(brick: u32, voxel_index: u32, layer: u32, fallback: u32) -> u32 {
    let at = attr_lookup(brick, voxel_index);
    if (at == ATTR_NONE) {
        return fallback;
    }
    return attr_pages[at + layer * ATTR_LAYER_WORDS];
}

// Toroidal table slot (Rust: Level::slot_of) of level-local chunk cell
// `cell` (in [0, dims)), given `origin_mod` = the window origin chunk
// rem_euclid dims. No integer division in the chunk DDA's hot loop.
fn toroidal_slot(cell: vec3<i32>, origin_mod: vec3<i32>, d: vec3<i32>) -> u32 {
    let w0 = cell + origin_mod;
    let w = select(w0, w0 - d, w0 >= d);
    return u32(w.x + w.y * d.x + w.z * d.x * d.y);
}

// Brick reference of the brick holding absolute level voxel `v` of level
// `li` (Rust: World::brick_ref): a pool index, REF_UNIFORM_FLAG |
// material, or REF_EMPTY, also for voxels outside the window and in
// empty or unloaded chunks.
fn brick_ref_at(li: u32, v: vec3<i32>) -> u32 {
    let l = u_world.levels[li];
    let dims = vec3<i32>(l.dims);
    let cell = (v >> vec3<u32>(6u)) - l.origin_chunk;
    if (any(cell < vec3<i32>(0)) || any(cell >= dims)) {
        return REF_EMPTY;
    }
    let cref = level_tables[l.table_offset + toroidal_slot(cell, l.origin_mod, dims)];
    if (cref >= REF_EMPTY_FAR) {
        return REF_EMPTY;
    }
    if ((cref & REF_UNIFORM_FLAG) != 0u) {
        return cref;
    }
    let b = (v >> vec3<u32>(3u)) & vec3<i32>(7);
    return chunks[cref].bricks[u32(b.x + b.y * 8 + b.z * 64)];
}

// Material of absolute voxel `v` of level `li` (0, air, where the level
// holds none).
fn material_at(li: u32, v: vec3<i32>) -> u32 {
    let bref = brick_ref_at(li, v);
    if (bref == REF_EMPTY) {
        return 0u;
    }
    if ((bref & REF_UNIFORM_FLAG) != 0u) {
        return bref & 0xFFu;
    }
    let q = v & vec3<i32>(7);
    let i = u32(q.x + q.y * 8 + q.z * 64);
    return brick_material(bref, i);
}

// Most steps the flicker anchor walk takes along one axis (Rust twin:
// lights::clusters::FLICKER_WALK).
const FLICKER_WALK: u32 = 16u;

// The anchor of the torch head holding FLAG_FLICKER level 0 voxel `v`:
// from `v` through FLAG_FLICKER voxels to the lowest x, then the lowest
// y, then the lowest z. Every voxel of a cubic head reaches its min
// corner, so the head flickers with one seed (flicker_seed) and its
// neighbours with theirs (Rust twin: lights::clusters::flicker_anchor).
fn flicker_anchor(v: vec3<i32>) -> vec3<i32> {
    var a = v;
    for (var axis = 0u; axis < 3u; axis++) {
        var d = vec3<i32>(0);
        d[axis] = 1;
        for (var k = 0u; k < FLICKER_WALK; k++) {
            if ((materials[material_at(0u, a - d)].flags & FLAG_FLICKER) == 0u) {
                break;
            }
            a -= d;
        }
    }
    return a;
}
