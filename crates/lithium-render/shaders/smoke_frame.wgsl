// smoke_frame.wgsl: fire's smoke volume's placement (`[smoke]`;
// lighting-math "Smoke"). No bindings. Rust twins:
// lithium_render::smoke (the windows, cell indices) and
// lithium_render::passes::smoke::{SmokeLevel, SmokeFrame}.
//
// Each level is a window of SMOKE_DIMS cubic cells round the camera,
// stored toroidally by absolute cell in bricks of 8^3: a cell's index is
// its brick's (x + y*16 + z*128) times 512 plus its place in the brick
// (x + y*8 + z*64); a cell's density is one f16 of a word (cells 2i and
// 2i + 1, neighbours along x, share word i).

// Cells per window edge (Rust: smoke::DIMS).
const SMOKE_DIMS: vec3<u32> = vec3<u32>(128u, 64u, 128u);
// Bricks per window edge (Rust: smoke::BRICKS).
const SMOKE_BRICKS: vec3<u32> = vec3<u32>(16u, 8u, 16u);
// Bricks and cells of a level (Rust: smoke::BRICKS_PER_LEVEL,
// smoke::CELLS_PER_LEVEL).
const SMOKE_LEVEL_BRICKS: u32 = 2048u;
const SMOKE_LEVEL_CELLS: u32 = 1048576u;
const SMOKE_LEVEL_WORDS: u32 = 524288u;

// One level's window (Rust twin: passes::smoke::SmokeLevel, 32 bytes).
struct SmokeLevel {
    // Render-relative position (m) of the window's lowest corner this
    // frame.
    corner: vec3<f32>,
    cell_m: f32,
    // Absolute cell of that corner (a multiple of 8).
    origin_cell: vec3<i32>,
    inv_cell: f32,
}

// Rust twin: passes::smoke::SmokeFrame (96 bytes), in SkyFrame (with
// SKY_FLAG_SMOKE).
struct SmokeFrame {
    levels: array<SmokeLevel, 2>,
    // Extinction per metre at density 1.
    density: f32,
    // Density under which a cell is empty.
    cutoff: f32,
    albedo: f32,
    // Levels drawn (1 or 2).
    count: u32,
    // The smoke shades what lies under it from the sun (0: no).
    shadow: u32,
    // The copy of the cells the last step wrote (the view reads it).
    copy: u32,
    // The light field blended between block centres (0: each block's
    // own).
    smooth_light: u32,
    pad: u32,
}

// Window-local cell of level `l` holding render-relative point `p`
// (outside the window when any part is out of 0..SMOKE_DIMS).
fn smoke_local(l: SmokeLevel, p: vec3<f32>) -> vec3<i32> {
    return vec3<i32>(floor((p - l.corner) * l.inv_cell));
}

fn smoke_in_window(w: vec3<i32>) -> bool {
    return all(w >= vec3<i32>(0)) && all(w < vec3<i32>(SMOKE_DIMS));
}

// The toroidal slot (0..SMOKE_DIMS) of window-local cell `w` of `l`.
fn smoke_slot(l: SmokeLevel, w: vec3<i32>) -> vec3<u32> {
    let o = l.origin_cell;
    return bitcast<vec3<u32>>(o + w) & (SMOKE_DIMS - 1u);
}

// The light field texel of block slot `b` (a slot halved: 2x2x2 cells a
// block; channel b.x % 4).
fn smoke_light_texel(b: vec3<u32>) -> vec3<u32> {
    return vec3<u32>(b.x >> 2u, b.y, b.z);
}

// A slot's brick index in its level.
fn smoke_brick_of(s: vec3<u32>) -> u32 {
    let b = s >> vec3<u32>(3u);
    return b.x + b.y * SMOKE_BRICKS.x + b.z * SMOKE_BRICKS.x * SMOKE_BRICKS.y;
}

// A slot's cell index in its level (Rust: smoke::cell_index).
fn smoke_cell_of(s: vec3<u32>) -> u32 {
    let c = s & vec3<u32>(7u);
    return smoke_brick_of(s) * 512u + c.x + c.y * 8u + c.z * 64u;
}

// The slot of brick `b`'s lowest cell.
fn smoke_brick_slot(b: u32) -> vec3<u32> {
    return vec3<u32>(
        b % SMOKE_BRICKS.x,
        (b / SMOKE_BRICKS.x) % SMOKE_BRICKS.y,
        b / (SMOKE_BRICKS.x * SMOKE_BRICKS.y),
    ) * 8u;
}

// Window-local cell of slot `s` of `l` (the inverse of smoke_slot).
fn smoke_slot_local(l: SmokeLevel, s: vec3<u32>) -> vec3<i32> {
    let o = l.origin_cell;
    return (vec3<i32>(s) - o) & vec3<i32>(SMOKE_DIMS - 1u);
}
