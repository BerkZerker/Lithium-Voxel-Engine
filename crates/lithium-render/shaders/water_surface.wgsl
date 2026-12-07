// water_surface.wgsl: moving water's grid and white rings (water.md
// "Drawing columns and streams"; water-math §14). Included by
// primary.wgsl; bindings 7 and 8 of its group 2 (the water uniform in
// water_common.wgsl).
//
// Every tick the simulation lays the moving water out as a grid of
// chunks whose cells name a table of the chunk's bricks (Rust twin:
// lithium_core::water::MovingWater, uploaded by
// lithium_render::water::WaterGpu). A brick's entry names its height
// page: the surface the primary ray walks (water_moving.wgsl), which
// names the brick's falling water (water_falls.wgsl). The primary ray and
// the lighting pass's view rays (water_view.wgsl: reflections, the ray
// through glass) walk it; shadow, bounce and cache rays do not see
// moving water.

#include "water_common.wgsl"

// The moving water's words (Rust: WaterGpu::store): the grid's cells
// (table index + 1 per chunk, 0 without), then the tables (height page
// index + 1 per brick x + 8 y + 64 z of the chunk); from WATER_HEIGHTS_AT
// the height pages (water_moving.wgsl); from WATER_FALLS_AT the fall
// pages (water_falls.wgsl). One buffer: one binding in every pass that
// walks it (Metal's 29 buffers a stage).
@group(2) @binding(8) var<storage, read> water_store: array<u32>;
// Rust: lithium_render::water::{STORE_HEIGHTS_AT, STORE_FALLS_AT}.
const WATER_HEIGHTS_AT: u32 = 2162688u;
const WATER_FALLS_AT: u32 = 4653056u;

// The pages are bound and hold moving water (Rust: WATER_FLAG_VOXELS).
const WATER_FLAG_VOXELS: u32 = 1u;
// Most grid cells (chunks or bricks) one walk visits.
const WATER_MAX_CELLS: u32 = 128u;

// The moving-water pipeline variant (Rust: passes::primary, bound only
// while the simulation has moving water).
override WATER_VOXELS: bool = false;

// Table index + 1 of grid chunk `c` (relative to the grid), 0 without.
fn water_table(c: vec3<i32>) -> u32 {
    if (any(c < vec3<i32>(0))) {
        return 0u;
    }
    let cu = vec3<u32>(c);
    let dims = u_water.dims;
    if (any(cu >= dims)) {
        return 0u;
    }
    return water_store[cu.x + dims.x * (cu.y + dims.y * cu.z)];
}

// Material of absolute level 0 voxel `u` in brick reference `bref`
// (brick_ref_at), 0 for air.
fn water_world_voxel(bref: u32, u: vec3<i32>) -> u32 {
    if (bref == REF_EMPTY) {
        return 0u;
    }
    if ((bref & REF_UNIFORM_FLAG) != 0u) {
        return bref & 0xFFu;
    }
    let q = u & vec3<i32>(7);
    let i = u32(q.x + q.y * 8 + q.z * 64);
    if (!word_bit(brick_occupancy(bref, q.z), i)) {
        return 0u;
    }
    return brick_material(bref, i);
}

// ---- white rings (water.md "Spray, white rings, finer edges and waves") ----

// White rings (Rust: WATER_FLAG_WHITE).
const WATER_FLAG_WHITE: u32 = 8u;

// `foam` raised by the white rings at the top face of hit `h` (a level 0
// liquid voxel, still or moving): a ring is white over the voxels whose
// centre lies within half its width of its front, so it is snapped to
// whole voxel faces; it fades over its life (presentation only). Motion
// the voxels cannot show (under half a voxel), snaps and small impacts.
fn water_white(foam: f32, h: Hit) -> f32 {
    if ((u_water.flags & WATER_FLAG_WHITE) == 0u || !h.hit || h.level != 0u
        || h.normal.y <= 0 || h.object != OBJECT_NONE
        || (materials[h.material].flags & FLAG_LIQUID) == 0u) {
        return foam;
    }
    let look = u_water.white_look;
    let c = vec2<f32>(h.voxel.xz - u_water.wave_origin) + vec2<f32>(0.5);
    var w = foam;
    let n = min(u_water.white_count, 32u);
    for (var i = 0u; i < n; i++) {
        let r = u_water.white[i];
        let age = u_water.wave_time - r.z;
        if (age < 0.0 || age > look.z) {
            continue;
        }
        let d = length(c - r.xy);
        if (abs(d - look.x * age) <= look.y * 0.5) {
            w = max(w, clamp(r.w * look.w * (1.0 - age / look.z), 0.0, 1.0));
        }
    }
    return w;
}
