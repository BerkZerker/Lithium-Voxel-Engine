// flame_column.wgsl: fire's flames on the GPU (lighting.md "Fire";
// included by spray.wgsl and flame_list.wgsl, which declare `u_spray`).
// Every burning light with an open top grows a
// column of cubes and its sparks, a pure function of the light, the
// flicker step and the spark clock. The light list also holds the
// burning cells of 2 to 16 voxels merged (a light of level k stands
// for a cell 2^k voxels a side and grows cubes of that edge), and
// flame_list.wgsl picks one level per 16-voxel cell by its distance so
// the units drawn stay within a budget (lights out of view or behind
// the G-buffer's depth take none); it walks each chosen light's column
// once and lists its units, which spray_flames.wgsl draws.

#include "world.wgsl"
#include "spray_box.wgsl"

// Rust twin: flames::FlameLight (16 bytes): a burning voxel (absolute
// level 0; a merged cell's lowest x and z and highest y) and `packed`:
// its tallest column (bits 0..16, half for a dying fire) and its level
// (bits 16..).
struct FlameLight {
    voxel: vec3<i32>,
    packed: u32,
}

// Levels of the light list (Rust: flames::FLAME_LEVELS).
const FLAME_LEVELS: u32 = 5u;
// Budget steps flame_list.wgsl counts the units of: step 0 draws every
// light at level 0, step b above keeps a level until its cubes span
// FLAME_LOD_PIXELS times 2^((b-1)/2) pixels.
const FLAME_BIASES: u32 = 8u;
// The smallest a flame cube is drawn at the budget's second step,
// pixels: a coarser level takes over below it.
const FLAME_LOD_PIXELS: f32 = 1.0;
// Edge of a depth tile, pixels: flame_list.wgsl keeps each tile's
// farthest G-buffer depth to cull the lights hidden behind it.
const FLAME_TILE: u32 = 16u;
// Most tiles a light's rectangle may cover to be tested against them
// (a bigger one is near and drawn).
const FLAME_HIDE_TILES: u32 = 64u;
// Colour slot of the flame ramp's code 0 (Rust: passes::spray::
// FLAME_SLOT_BASE): 255 slots along the ramp, then the sparks'.
const FLAME_SLOT_BASE: u32 = 4096u;
// A spark's ramp code.
const FLAME_SPARK_CODE: u32 = 255u;
// Level 0 voxels a spark rises in its life, per voxel of flame height.
const SPARK_RISE: f32 = 3.0;
// Turns a spark tumbles in its life.
const SPARK_TURNS: f32 = 2.0;
// The cell of light `l` at its level (the voxel itself at level 0) and
// the salt of its level's hashes (level 0 keeps the hashes it always had).
fn flame_cell(l: FlameLight) -> vec3<i32> {
    let level = flame_level(l);
    return vec3<i32>(l.voxel.x >> level, l.voxel.y, l.voxel.z >> level);
}
fn flame_salt(level: u32) -> u32 {
    return level * 0x27D4EB2Fu;
}

// Spark `sp` of the light in cell `cv`: its seed, and whether it flies in
// its current life (a share `spark_share` of them, drawn again at each
// life so the burning voxels take turns).
fn flame_spark_seed(cv: vec3<i32>, sp: u32, lsalt: u32) -> u32 {
    return flame_hash_voxel(cv, (0xA511E9B3u ^ sp) ^ lsalt);
}
fn flame_spark_flies(cv: vec3<i32>, seed: u32) -> bool {
    let f = u_spray.spark_t + f32(seed & 0xFFFFu) / 65536.0;
    let life = u_spray.spark_life + u32(f >= 1.0);
    let r = flame_hash_voxel(cv, seed ^ life ^ 0x9E3779B9u) & 0xFFFFu;
    return f32(r) < u_spray.spark_share * 65536.0;
}
// The sparks of the light in cell `cv` that fly now.
fn flame_sparks_flying(cv: vec3<i32>, lsalt: u32) -> u32 {
    var n = 0u;
    for (var sp = 0u; sp < u_spray.flame_sparks; sp++) {
        n += u32(flame_spark_flies(cv, flame_spark_seed(cv, sp, lsalt)));
    }
    return n;
}

// Half a spark's edge in its level's cells: one terrain voxel at level 0,
// matching a flame cube (smaller quarter-voxel sparks read too tiny).
const SPARK_HALF: f32 = 0.5;
// A unit whose rectangle holds more pixels than this is drawn by a
// workgroup of its own (listed in flame_list); the others by one thread
// each.
const FLAME_SMALL_PIXELS: u32 = 64u;
// Most units listed for a workgroup each (Rust: passes::spray::flames::
// BIG_CAP); past it a big unit draws itself.
const FLAME_BIG_CAP: u32 = 65535u;
// `flame_list` words before the big units (Rust: passes::spray::
// flames::HEAD): the units counted per budget step, the unit slots
// taken, the big units listed.
const FLAME_HEAD: u32 = 16u;
const FLAME_TAKEN: u32 = 8u;
const FLAME_BIG: u32 = 9u;
// A unit slot left empty.
const FLAME_UNIT_NONE: u32 = 0xFFFFFFFFu;
// A unit's flag: listed for a workgroup.
const FLAME_UNIT_BIG: u32 = 2048u;

// One flame unit (a cube or a spark) as listed: camera-relative centre
// (metres, f32 bits) and its word: ramp code (bits 0..8), level (8..11),
// FLAME_UNIT_BIG, and a spark's rotation (12..30: x, y, z as snorm6, w
// the positive rest).
struct FlameBox {
    // Camera-relative centre (metres).
    pos: vec3<f32>,
    // Half edge (metres).
    half: f32,
    // Rotation (unit quaternion xyzw).
    q: vec4<f32>,
    // Ramp code: 0 at the core to 254 at the tip, FLAME_SPARK_CODE.
    code: u32,
    ok: bool,
}

fn flame_hash(a: u32) -> u32 {
    var h = a;
    h ^= h >> 16u;
    h *= 0x7FEB352Du;
    h ^= h >> 15u;
    h *= 0x846CA68Bu;
    h ^= h >> 16u;
    return h;
}

fn flame_hash_voxel(v: vec3<i32>, salt: u32) -> u32 {
    return flame_hash(
        (bitcast<u32>(v.x) * 0x9E3779B1u)
            ^ (bitcast<u32>(v.y) * 0xC2B2AE3Du)
            ^ (bitcast<u32>(v.z) * 0x85EBCA77u)
            ^ salt,
    );
}

// `a` divided by 2, rounded down.
fn flame_half_floor(a: i32) -> i32 {
    return (a - select(0, 1, a < 0)) / 2;
}

fn flame_tall(l: FlameLight) -> u32 {
    return l.packed & 0xFFFFu;
}

fn flame_level(l: FlameLight) -> u32 {
    return l.packed >> 16u;
}

// Cubes light `l`'s column may hold: its tallest flame in cubes of its
// level.
fn flame_cubes(l: FlameLight) -> u32 {
    let level = flame_level(l);
    return (flame_tall(l) + (1u << level) - 1u) >> level;
}

// Cubes light `l`'s column is expected to grow on average (its top is
// mostly low, `flame_list.wgsl` `emit`; holes count): a third of the
// cubes past the first, and one.
fn flame_expected(l: FlameLight) -> u32 {
    return (flame_cubes(l) + 2u) / 3u;
}

// Pixels a level 0 voxel spans at 1 m from the camera (the projection's
// vertical scale over the internal height).
fn flame_pixel_scale() -> f32 {
    let m = u_camera.view_proj;
    let row = vec3<f32>(m[0][1], m[1][1], m[2][1]);
    return length(row) * u_camera.resolution.y * 0.5 / u_world.levels[0].voxels_per_m;
}

// Distance (metres) from the camera to the centre of the 16-voxel cell
// holding light `l`: every level of a cell measures the same one.
fn flame_cell_distance(l: FlameLight) -> f32 {
    let top = FLAME_LEVELS - 1u;
    let v = l.voxel;
    let c = ((v >> vec3<u32>(top)) << vec3<u32>(top)) + vec3<i32>(1 << (top - 1u));
    let w = u_world.levels[0];
    let p = w.base_rel_m + vec3<f32>(c - w.origin_chunk * 64) / w.voxels_per_m;
    return max(length(p - u_camera.position), 1e-3);
}

// The level drawn at `dist` (metres) under budget step `b`: 0 at step
// 0, above it the finest whose cubes span FLAME_LOD_PIXELS times
// 2^((b-1)/2) pixels or more.
fn flame_lod(dist: f32, scale: f32, b: u32) -> u32 {
    if (b == 0u) {
        return 0u;
    }
    let need = FLAME_LOD_PIXELS * exp2(f32(b - 1u) * 0.5) * dist / scale;
    let k = ceil(log2(max(need, 1.0)));
    return u32(min(k, f32(FLAME_LEVELS - 1u)));
}

// A sphere round light `l`'s column and sparks: camera-relative centre
// and radius (metres).
fn flame_sphere(l: FlameLight) -> vec4<f32> {
    let s = f32(1u << flame_level(l));
    let tall = f32(flame_tall(l));
    // Sideways steps (at most a cell a cube) and the sparks' drift.
    let side = tall + 3.0 * s;
    let lo = vec3<f32>(-side, 1.0, -side);
    let hi = vec3<f32>(s + side, 1.0 + SPARK_RISE * tall + 2.0 * s, s + side);
    let w = u_world.levels[0];
    let v = vec3<f32>(l.voxel - w.origin_chunk * 64);
    let c = w.base_rel_m + (v + 0.5 * (lo + hi)) / w.voxels_per_m - u_camera.position;
    return vec4<f32>(c, 0.5 * length(hi - lo) / w.voxels_per_m);
}

// Whether sphere `sp` (`flame_sphere`) may reach the view: against the
// four side planes and the camera's plane.
fn flame_in_view(sp: vec4<f32>) -> bool {
    let c = sp.xyz;
    let r = sp.w;
    let m = u_camera.view_proj;
    let row0 = vec4<f32>(m[0][0], m[1][0], m[2][0], m[3][0]);
    let row1 = vec4<f32>(m[0][1], m[1][1], m[2][1], m[3][1]);
    let row3 = vec4<f32>(m[0][3], m[1][3], m[2][3], m[3][3]);
    let p = vec4<f32>(c, 1.0);
    let planes = array<vec4<f32>, 5>(row3 + row0, row3 - row0, row3 + row1, row3 - row1, row3);
    for (var i = 0u; i < 5u; i++) {
        let pl = planes[i];
        if (dot(pl, p) < -r * length(pl.xyz)) {
            return false;
        }
    }
    return true;
}

// The camera-relative centre (metres) of the cube at level 0 voxel
// offset `off` (its centre) of a light.
fn flame_at(off: vec3<f32>) -> vec3<f32> {
    let l = u_world.levels[0];
    return l.base_rel_m + off / l.voxels_per_m - u_camera.position;
}

// The word of a spark turned by `q` at `level`.
fn flame_spark_word(q: vec4<f32>, level: u32) -> u32 {
    let p = select(q.xyz, -q.xyz, q.w < 0.0);
    let n = vec3<u32>(round(clamp(p, vec3<f32>(-1.0), vec3<f32>(1.0)) * 31.0) + 31.0);
    return FLAME_SPARK_CODE | (level << 8u) | (n.x << 12u) | (n.y << 18u) | (n.z << 24u);
}

// The box of listed unit `u`.
fn flame_unit_box(u: vec4<u32>) -> FlameBox {
    var b = FlameBox(bitcast<vec3<f32>>(u.xyz), 0.0, vec4<f32>(0.0, 0.0, 0.0, 1.0), 0u, false);
    let w = u.w;
    if (w == FLAME_UNIT_NONE) {
        return b;
    }
    b.code = w & 255u;
    let s = f32(1u << ((w >> 8u) & 7u));
    if (b.code == FLAME_SPARK_CODE) {
        let n = (vec3<f32>(vec3<u32>(w >> 12u, w >> 18u, w >> 24u) & vec3<u32>(63u)) - 31.0) / 31.0;
        b.q = normalize(vec4<f32>(n, sqrt(max(1.0 - dot(n, n), 0.0))));
        b.half = SPARK_HALF * s;
    } else {
        b.half = 0.5 * s;
    }
    b.half /= u_world.levels[0].voxels_per_m;
    b.ok = true;
    return b;
}

// The pixel rectangle of a box at camera-relative `pos` of half edge
// `half`.
fn flame_rect(pos: vec3<f32>, half: f32) -> Splat {
    return box_rect(pos, half * 1.7320508);
}

// Where pixel `px`'s ray meets flame box `b`.
fn flame_hit(b: FlameBox, px: vec2<i32>) -> vec4<f32> {
    return box_hit(b.pos, b.q, vec3<f32>(b.half), px);
}
