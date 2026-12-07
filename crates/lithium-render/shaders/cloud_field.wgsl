// cloud_field.wgsl: the three-dimensional voxel clouds' cloud field and
// placement (sky-math §2). No bindings. Rust twins: the field functions
// of lithium_core::clouds
// (`lattice`, `lattice3`, `octave`, `ColumnOctave`, `CloudField::{noise,
// density, reach_cells, column}`), the same integers bit for bit;
// `CloudFrame` is lithium_render::passes::clouds::CloudFrame.
//
// A column's cells are a vec4<u32>: bit k % 32 of word k / 32 is the
// cell k cells above the layer's base (Rust: CloudColumn, a u128).

// Most cloud levels (Rust: passes::clouds::MAX_CLOUD_LEVELS).
const CLOUD_LEVELS: u32 = 6u;

// One cloud level's window (Rust twin: passes::clouds::CloudLevel, 32
// bytes): level k's cells are 2^k of the field's.
struct CloudLevel {
    // Level-k cloud-space column of the window's texel (0, 0).
    origin: vec2<i32>,
    // Render-relative x, z (m) of that column's min corner this frame.
    corner: vec2<f32>,
    // First window row cloud_shadow_all covers this frame (0xFFFFFFFF:
    // none).
    shadow_row: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}

// Rust twin: lithium_render::passes::clouds::CloudFrame (144 bytes).
// Its origin, corner, cell_m, inv_cell and lod describe one level: the
// uniform's level 0, a copy from cloud_lod (cloud_window.wgsl) level k.
struct CloudFrame {
    // Cloud-space cell of the window's texel (0, 0).
    origin: vec2<i32>,
    // Render-relative x, z (m) of that cell's min corner this frame.
    corner: vec2<f32>,
    // Render-relative heights of the layer's base and of the tallest
    // column's top (m).
    base_y: f32,
    top_y: f32,
    cell_m: f32,
    inv_cell: f32,
    // Cells per window edge (a power of two).
    window: u32,
    // Tallest column, cells.
    height: u32,
    seed: u32,
    // 0 to 255.
    coverage: u32,
    // Lattice periods, cells (coarse, fine).
    periods: vec2<u32>,
    // Erosion periods, cells (coarse, fine).
    erosion_periods: vec2<u32>,
    // 0 to 255.
    erosion: u32,
    // Columns per block edge of the block tops (clouds.wgsl).
    block: u32,
    // Horizontal distances (m): the layer ends at far_m (the coarsest
    // level's edge), fading from fade_m.
    far_m: f32,
    fade_m: f32,
    // Extinction per metre inside a cell.
    density: f32,
    albedo: f32,
    ambient: f32,
    // Optical depth per metre of cloud in the ground shadow.
    shadow: f32,
    shadow_fade: f32,
    // The pixel of each 4x2 tile cloud_view walks this frame (0..8), and
    // 1 when its history of last frame is valid.
    phase: u32,
    history: u32,
    // First window row cloud_shadow_all covers this frame.
    shadow_row: u32,
    // Extinction per metre the key light sees inside the clouds.
    light_density: f32,
    // Most cells a column's base is lifted (lithium_core::clouds::
    // CloudField::base_lift).
    base_lift: u32,
    // Share of the cloud's light turned to neutral grey (CloudSettings::
    // white).
    white: f32,
    // The level this copy describes (0 in the uniform; cloud_resolve
    // learns whether the camera moved from CLOUD_MOVING).
    lod: u32,
    // Cloud levels this frame.
    levels: u32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}

// Rust twin: lithium_render::passes::clouds::CloudLevels (384 bytes).
struct CloudLevels {
    level: array<CloudLevel, CLOUD_LEVELS>,
    // Per level k, the window's columns that clouds.wgsl evaluates this
    // frame: rectangles 2k and 2k + 1 of level-k cloud-space cells (min x,
    // min z, width, depth), the strips a moving window uncovered (all of
    // it after a change).
    refresh: array<vec4<i32>, 12>,
}

// lithium_core::clouds salts.
const CLOUD_SALT_COARSE: u32 = 0x2F6B1C4Du;
const CLOUD_SALT_FINE: u32 = 0x7A319E05u;
const CLOUD_SALT_HEIGHT: u32 = 0x5C1E83A7u;
const CLOUD_SALT_EROSION0: u32 = 0x13D76B29u;
const CLOUD_SALT_EROSION1: u32 = 0x6E45F08Bu;
const CLOUD_SALT_BASE: u32 = 0x3B9F47D1u;
// clouds::MAX_HEIGHT_CELLS, MAX_PERIOD_CELLS, MAX_EROSION_PERIOD_CELLS,
// HEIGHT_SCALE_MIN.
const CLOUD_MAX_HEIGHT: u32 = 128u;
const CLOUD_MAX_PERIOD: u32 = 1024u;
const CLOUD_MAX_EROSION_PERIOD: u32 = 16u;
const CLOUD_HEIGHT_SCALE_MIN: u32 = 96u;
// clouds::BULGE.
const CLOUD_BULGE: i32 = 64;

// Rust twin: lithium_core::clouds::mix (one lowbias32 round).
fn cloud_mix(v: u32) -> u32 {
    var h = v;
    h ^= h >> 16u;
    h *= 0x7FEB352Du;
    h ^= h >> 15u;
    h *= 0x846CA68Bu;
    h ^= h >> 16u;
    return h;
}

// Rust twin: lithium_core::clouds::lattice.
fn cloud_lattice(seed: u32, x: i32, z: i32) -> u32 {
    return cloud_mix(seed ^ (bitcast<u32>(x) * 0x9E3779B1u) ^ (bitcast<u32>(z) * 0x85EBCA77u)) >> 24u;
}

// Rust twin: lithium_core::clouds::lattice3.
fn cloud_lattice3(seed: u32, x: i32, y: i32, z: i32) -> u32 {
    return cloud_mix(seed ^ (bitcast<u32>(x) * 0x9E3779B1u) ^ (bitcast<u32>(y) * 0xC2B2AE3Du) ^ (bitcast<u32>(z) * 0x85EBCA77u)) >> 24u;
}

// Floor division for a positive divisor.
fn cloud_div_floor(a: i32, p: i32) -> i32 {
    let q = a / p;
    return select(q, q - 1, (a % p) != 0 && a < 0);
}

// Rust twin: lithium_core::clouds::smooth (weight in 1/256).
fn cloud_smooth(f: u32, p: u32) -> u32 {
    let t = f * 256u / p;
    return t * t * (768u - 2u * t) / 65536u;
}

// Rust twin: lithium_core::clouds::octave.
fn cloud_octave(seed: u32, c: vec2<i32>, period: u32) -> u32 {
    let p = i32(clamp(period, 1u, CLOUD_MAX_PERIOD));
    let ix = cloud_div_floor(c.x, p);
    let iz = cloud_div_floor(c.y, p);
    let pu = u32(p);
    let wx = cloud_smooth(u32(c.x - ix * p), pu);
    let wz = cloud_smooth(u32(c.y - iz * p), pu);
    let v00 = cloud_lattice(seed, ix, iz);
    let v10 = cloud_lattice(seed, ix + 1, iz);
    let v01 = cloud_lattice(seed, ix, iz + 1);
    let v11 = cloud_lattice(seed, ix + 1, iz + 1);
    let a = v00 * (256u - wx) + v10 * wx;
    let b = v01 * (256u - wx) + v11 * wx;
    return (a * (256u - wz) + b * wz) / 65536u;
}

// Rust twin: CloudField::density, 0 to 255, at cloud-space column `c`.
fn cloud_field_density(f: CloudFrame, c: vec2<i32>) -> u32 {
    let coarse = cloud_octave(f.seed ^ CLOUD_SALT_COARSE, c, f.periods.x);
    let fine = cloud_octave(f.seed ^ CLOUD_SALT_FINE, c, f.periods.y);
    let n = i32((2u * coarse + fine) / 3u) + i32(min(f.coverage, 255u)) - 255;
    return u32(clamp(2 * n, 0, 255));
}

// Rust twin: CloudField::reach_cells.
fn cloud_reach_cells(f: CloudFrame, c: vec2<i32>) -> u32 {
    let o = cloud_octave(f.seed ^ CLOUD_SALT_HEIGHT, c, f.periods.x);
    let scale = CLOUD_HEIGHT_SCALE_MIN + o * (255u - CLOUD_HEIGHT_SCALE_MIN) / 255u;
    return (clamp(f.height, 1u, CLOUD_MAX_HEIGHT) * scale + 254u) / 255u;
}

// Rust twin: CloudField::lift_cells, the cells cleared at the base of
// cloud-space column `c` with base density `d`.
fn cloud_base_lift(f: CloudFrame, c: vec2<i32>, d: u32) -> u32 {
    if (f.base_lift == 0u) {
        return 0u;
    }
    let n = cloud_octave(f.seed ^ CLOUD_SALT_BASE, c, f.periods.y);
    return f.base_lift * (2u * (255u - min(d, 255u)) + n) / 765u;
}

// Rust twin: ColumnOctave (one 3D octave along a column).
struct CloudOctave3 {
    seed: u32,
    i: vec2<i32>,
    fr: vec2<u32>,
    p: u32,
}

fn cloud_octave3(seed: u32, c: vec2<i32>, period: u32) -> CloudOctave3 {
    let p = i32(clamp(period, 1u, CLOUD_MAX_EROSION_PERIOD));
    var o: CloudOctave3;
    o.seed = seed;
    o.i = vec2<i32>(cloud_div_floor(c.x, p), cloud_div_floor(c.y, p));
    o.fr = vec2<u32>(c - o.i * p);
    o.p = u32(p);
    return o;
}

// Rust twin: ColumnOctave::level, the bilinear sum (times p^2) at
// lattice level `j`.
fn cloud_octave3_level(o: CloudOctave3, j: i32) -> u32 {
    let p = o.p;
    let v00 = cloud_lattice3(o.seed, o.i.x, j, o.i.y);
    let v10 = cloud_lattice3(o.seed, o.i.x + 1, j, o.i.y);
    let v01 = cloud_lattice3(o.seed, o.i.x, j, o.i.y + 1);
    let v11 = cloud_lattice3(o.seed, o.i.x + 1, j, o.i.y + 1);
    let a = v00 * (p - o.fr.x) + v10 * o.fr.x;
    let b = v01 * (p - o.fr.x) + v11 * o.fr.x;
    return a * (p - o.fr.y) + b * o.fr.y;
}

// Rust twin: CloudField::column, the cells of cloud-space column `c`.
// Each octave's level sums are carried up the column (one new level per
// period), so a column costs four hashes per lattice level.
fn cloud_column(f: CloudFrame, c: vec2<i32>) -> vec4<u32> {
    var mask = vec4<u32>(0u);
    let d = i32(cloud_field_density(f, c));
    if (d == 0) {
        return mask;
    }
    let r = i32(cloud_reach_cells(f, c));
    let span = 4 * r * r;
    let o0 = cloud_octave3(f.seed ^ CLOUD_SALT_EROSION0, c, f.erosion_periods.x);
    let o1 = cloud_octave3(f.seed ^ CLOUD_SALT_EROSION1, c, f.erosion_periods.y);
    var lo0 = cloud_octave3_level(o0, 0);
    var hi0 = cloud_octave3_level(o0, 1);
    var lo1 = cloud_octave3_level(o1, 0);
    var hi1 = cloud_octave3_level(o1, 1);
    var j0 = 0u;
    var j1 = 0u;
    let erosion = i32(f.erosion);
    let lift = i32(cloud_base_lift(f, c, u32(d)));
    for (var k = 0; k < i32(CLOUD_MAX_HEIGHT); k++) {
        let q = (d * span - 255 * (2 * k + 1) * (2 * k + 1)) / span;
        if (q <= -d) {
            break;
        }
        let ku = u32(k);
        if (ku / o0.p != j0) {
            j0 += 1u;
            lo0 = hi0;
            hi0 = cloud_octave3_level(o0, i32(j0) + 1);
        }
        if (ku / o1.p != j1) {
            j1 += 1u;
            lo1 = hi1;
            hi1 = cloud_octave3_level(o1, i32(j1) + 1);
        }
        let f0 = ku % o0.p;
        let f1 = ku % o1.p;
        let e0 = (lo0 * (o0.p - f0) + hi0 * f0) / (o0.p * o0.p * o0.p);
        let e1 = (lo1 * (o1.p - f1) + hi1 * f1) / (o1.p * o1.p * o1.p);
        let e = i32((3u * e0 + e1) / 4u);
        if (k >= lift && 65025 * q > erosion * (e - CLOUD_BULGE) * d) {
            mask[ku >> 5u] |= 1u << (ku & 31u);
        }
    }
    return mask;
}
