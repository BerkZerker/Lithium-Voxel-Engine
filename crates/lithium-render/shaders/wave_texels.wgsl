// wave_texels.wgsl: the encodings of the waves' per-level maps (water.md
// "Waves"): the water columns (water_columns.wgsl, baked when a
// level's chunks change) and the wave maps (wave_map.wgsl, each frame),
// both 2D arrays of WAVE_MAP_SIZE² texels per level, a column at texel
// (absolute level column) mod WAVE_MAP_SIZE (a window is at most 32
// chunks, 2048 columns, wide: every column of it has a texel of its own).
// Included by water_columns.wgsl, wave_map.wgsl, water_waves.wgsl,
// water_spray.wgsl and lighting.wgsl (translucent.wgsl's WAVE_LEVELS).

// Rust: lithium_render::water::WAVE_MAP_SIZE.
const WAVE_MAP_SIZE: i32 = 2048;
const WAVE_MAP_MASK: i32 = 2047;
// Levels of the max pyramid (Rust: WAVE_MAP_LEVELS): level l holds the
// highest top of each square of 2^(l+1) columns.
const WAVE_PYRAMID: i32 = 11;
// Levels with a wave map (Rust: WAVE_LEVELS).
const WAVE_LEVELS: u32 = 5u;
// The share of a level's trace distance over which the last level with
// wave maps brings its waves down to the flat water beyond it, whose
// normals alone carry them (wave_map.wgsl, water_waves.wgsl).
const WAVE_FADE: f32 = 0.25;
// A wave map texel without still water (Rust: WAVE_MAP_NONE): the world
// decides there. Zero, as a new map is (a packed texel never is: it has
// WAVE_CORNER).
const WAVE_MAP_NONE: u32 = 0u;

// How far past the view, in a level's columns, the wave maps draw the
// squares of columns (wave_map.wgsl tile_in_view): a generous margin
// around what the primary walk reads.
const WAVE_VIEW_MARGIN: f32 = 48.0;

// Tiles of 8 x 8 texels a side of a map (Rust: WAVE_MAP_SIZE / 8).
const WAVE_TILES: u32 = 256u;

// The index of level `li`'s tile `t` (texel / 8) in the wet tiles
// (water_columns.wgsl bake, wave_map.wgsl field).
fn wave_tile(li: u32, t: vec2<u32>) -> u32 {
    return (li * WAVE_TILES + t.y) * WAVE_TILES + t.x;
}

// The texel of absolute level column `c`.
fn wave_texel(c: vec2<i32>) -> vec2<i32> {
    return c & vec2<i32>(WAVE_MAP_MASK);
}

// Which window step of WAVE_MAP_SIZE columns `c` lies in, two bits: a
// texel holding another column's water (the window moved, its new
// column not baked yet) has another tag.
fn wave_tag(c: vec2<i32>) -> u32 {
    return u32((c.x >> 11u) & 1) | (u32((c.y >> 11u) & 1) << 1u);
}

// ---- the water columns (bits) ----
// 0-15: the first air layer over the topmost liquid voxel that has air
//       over it (level y, i16);
// 16-23: the water under it, level voxels (0: no open water; 255: as
//        much or more);
// 24-29: how open the water is around it, two bits per ocean cascade
//        (0-3: the share of 8 probes at 1, 6 and 24 m that are water);
// 30-31: wave_tag.

fn columns_pack(surface: i32, depth: u32, open: vec3<u32>, tag: u32) -> u32 {
    return (u32(surface) & 0xFFFFu) | (min(depth, 255u) << 16u) | (open.x << 24u) | (open.y << 26u)
        | (open.z << 28u) | (tag << 30u);
}

fn columns_surface(v: u32) -> i32 {
    return (bitcast<i32>(v << 16u)) >> 16u;
}

fn columns_depth(v: u32) -> u32 {
    return (v >> 16u) & 0xFFu;
}

fn columns_open(v: u32) -> vec3<f32> {
    return vec3<f32>(vec3<u32>(v >> 24u, v >> 26u, v >> 28u) & vec3<u32>(3u)) / 3.0;
}

fn columns_tag(v: u32) -> u32 {
    return v >> 30u;
}

// The water columns' surface from level y `base` (the level's origin:
// the 16 bits hold it modulo 2^16, and a window is far under that tall).
fn columns_surface_from(v: u32, base: i32) -> i32 {
    return (bitcast<i32>((v - bitcast<u32>(base)) << 16u)) >> 16u;
}

// ---- the wave maps (bits) ----
// A texel holds the water surface's height at its column's low corner
// (the corner at the column's least x and z, which it shares with the
// three columns before it): the surface over a column is the bilinear
// patch between its four corners (its own texel's and those of the
// columns after it along x, z and both).
// 0-25: the height, level voxels in 1/1024 (WAVE_FIX), modulo 2^26;
// 26: the texel's own column has open water (WAVE_WET);
// 27: the corner has a height: a column around it has open water
//     (WAVE_CORNER);
// 28-31: the foam there (0-15).

const WAVE_FIX: f32 = 1024.0;
const WAVE_WET: u32 = 0x04000000u;
const WAVE_CORNER: u32 = 0x08000000u;

// A corner at `offset` level voxels over the surface `surface` (level y).
fn wave_pack(surface: i32, offset: f32, wet: bool, foam: u32) -> u32 {
    let fixed = (surface << 10u) + i32(round(offset * WAVE_FIX));
    return (bitcast<u32>(fixed) & 0x03FFFFFFu) | select(0u, WAVE_WET, wet) | WAVE_CORNER | (min(foam, 15u) << 28u);
}

// A corner's height in level voxels from level y `base` (the level's
// origin, as columns_surface_from).
fn wave_height(v: u32, base: i32) -> f32 {
    let rel = (bitcast<i32>((v - bitcast<u32>(base << 10u)) << 6u)) >> 6u;
    return f32(rel) / WAVE_FIX;
}

fn wave_foam(v: u32) -> f32 {
    return f32(v >> 28u) / 15.0;
}

// ---- the pyramid of the wave maps (bits) ----
// A texel of level l bounds the surface over a square of 2^(l+1) columns
// (0: no corner of it has a height):
// 0-15: the highest corner, level y in 1/8 voxels (WAVE_KEY_FIX)
//       rounded up, modulo 2^16;
// 16-29: how far under it the lowest lies, in the same eighths (the
//        lowest corner or the columns' flat surface, whichever is lower;
//        at most 16383);
// 30: a column of the square has no open water (WAVE_KEY_DRY);
// 31: set (WAVE_KEY_SOME).

const WAVE_KEY_DRY: u32 = 0x40000000u;
const WAVE_KEY_SOME: u32 = 0x80000000u;

// Whole voxels cannot tell a calm sea's ripples apart: a ray would have
// to inspect every column under the highest crest.
const WAVE_KEY_FIX: f32 = 8.0;

// The key of corners from `lo` to `hi`, eighths of a voxel (level y
// times WAVE_KEY_FIX).
fn wave_key(hi: i32, lo: i32, dry: bool) -> u32 {
    return (bitcast<u32>(hi) & 0xFFFFu) | (u32(clamp(hi - lo, 0, 0x3FFF)) << 16u) | select(0u, WAVE_KEY_DRY, dry)
        | WAVE_KEY_SOME;
}

// The highest corner of a key from level y `base` in eighths of a voxel
// (a window is far under 2^13 voxels tall).
fn wave_key_top(key: u32, base: i32) -> i32 {
    return (bitcast<i32>((key - bitcast<u32>(base << 3u)) << 16u)) >> 16u;
}

// The highest corner of a key from level y `base`, and the lowest, level
// voxels.
fn wave_key_hi(key: u32, base: i32) -> f32 {
    return f32(wave_key_top(key, base)) / WAVE_KEY_FIX;
}

fn wave_key_lo(key: u32, base: i32) -> f32 {
    return f32(wave_key_top(key, base) - i32((key >> 16u) & 0x3FFFu)) / WAVE_KEY_FIX;
}

// The key of two squares together.
fn wave_key_join(a: u32, b: u32, base: i32) -> u32 {
    if (a == 0u || b == 0u) {
        let k = a | b;
        return k | select(0u, WAVE_KEY_DRY, k != 0u);
    }
    let ha = wave_key_top(a, base);
    let hb = wave_key_top(b, base);
    let lo = min(ha - i32((a >> 16u) & 0x3FFFu), hb - i32((b >> 16u) & 0x3FFFu));
    let origin = base << 3u;
    return wave_key(max(ha, hb) + origin, lo + origin, ((a | b) & WAVE_KEY_DRY) != 0u);
}
