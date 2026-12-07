// smoke_step.wgsl: one step of fire's smoke volume (`[smoke]`;
// lighting-math "Smoke"). Rust twin: lithium_render::passes::smoke
// (`record_step`), planned by lithium_render::smoke. Entries in order, one compute pass, about 30 steps a second:
//
// - smoke_begin: the indirect counts and the occupied boxes start over.
// - smoke_clear: a workgroup per brick a moved window uncovered: its
//   cells in both copies, its light (1) and its state cleared.
// - smoke_list: a thread per brick: active when it or a brick round it
//   holds smoke; listed for the step when active, or when it was two
//   steps ago (its stale cells in the copy written now are zeroed).
// - smoke_step: a workgroup per listed brick, a thread per row of 8
//   cells: each cell's density read from the step's whole-cell drift
//   (the wind and the rise) behind and back along a swirl
//   (semi-Lagrangian, trilinear), mixed with its six
//   neighbours (spread), decayed (lifetime), written to the other copy;
//   the brick's most dense cell and the occupied box.
// - smoke_inject: a thread per emission entry (merged by word on the
//   CPU: no two touch one word).
// - smoke_nest: with level 1, a workgroup per level 1 brick level 0's
//   window overlaps, a thread per row of 8 cells: each level 1 cell in
//   level 0's window set to the mean of its 4x4x4 level 0 cells (the
//   copy written), so level 1 carries on from level 0's smoke where it
//   leaves the window (the CPU emits no level 1 smoke there).
// - smoke_shadow_list1, smoke_light1, smoke_shadow_list0, smoke_light0:
//   the sun's transmittance per cell (the light field the view and
//   sun_light read), level 1 first: a thread per brick lists the bricks
//   with smoke in or towards the sun (level 0's also those level 1
//   shades), a workgroup per listed brick marches one ray towards the
//   sun from each block of 2x2x2 cells over the bricks and cells (level
//   0's continue in level 1's field where they leave the window); a
//   brick no longer listed is set to 1 once.
//
// Cells are f16 densities, two a word (pack2x16float: cell 2i low, 2i + 1
// high); copies `parity` (read) and 1 - parity (written), each
// SMOKE_LEVEL_WORDS a level. A thread's row of 8 cells is 4 whole words.


#include "smoke_frame.wgsl"

// Rust twin: passes::smoke::SmokeStep (160 bytes).
struct SmokeStep {
    levels: array<SmokeLevel, 2>,
    // Unit direction to the key light, and the step's seconds.
    sun: vec3<f32>,
    dt: f32,
    // The whole cells each level's smoke drifts this step (the rise and
    // the wind; the fraction left is in the levels' corners: Rust
    // smoke::Smoke::shift, offset), the rise (m/s, the swirl's scale)
    // and the density kept over the step (exp(-dt / lifetime)).
    shift0: vec3<i32>,
    rise: f32,
    shift1: vec3<i32>,
    decay: f32,
    // Level 0 cells from level 1 cell c's first level 0 cell to c * 4
    // (Rust: smoke::Smoke::nest_offset).
    nest: vec3<i32>,
    // The share a SMOKE_SPREAD_CELL_M cell mixes with its neighbours this
    // step, the extinction per metre at density 1 and the empty-cell
    // cutoff.
    spread: f32,
    density: f32,
    cutoff: f32,
    // The copy read, emission entries, levels, presentation time (s,
    // wrapped).
    parity: u32,
    entries: u32,
    count: u32,
    time: f32,
    pad0: u32,
    pad1: u32,
}

// Rust twin: smoke::SmokeEntry: a word and its two cells' additions.
struct SmokeEntry {
    word: u32,
    lo: f32,
    hi: f32,
    pad: u32,
}

// Per brick (Rust: passes::smoke::BRICK_BYTES): its most dense cell
// (f32 bits), activity of the last two steps (bit 0 last, bit 1 the one
// before), and whether its light was computed last step.
struct SmokeBrick {
    max: atomic<u32>,
    recent: u32,
    lit: u32,
    pad: u32,
}

@group(0) @binding(0) var<uniform> u_step: SmokeStep;
@group(0) @binding(1) var<storage, read_write> cells: array<u32>;
@group(0) @binding(2) var<storage, read_write> bricks: array<SmokeBrick>;
// The occupied box per level (absolute bricks + SMOKE_BIAS: min xyz, max
// xyz; Rust twin: passes::smoke::META_WORDS).
@group(0) @binding(3) var<storage, read_write> smoke_meta: array<atomic<u32>, 32>;
// The step's bricks (SMOKE_LIST_STEP), then each level's light bricks;
// bit 31: zero it (step) or set it to 1 (light).
@group(0) @binding(4) var<storage, read_write> lists: array<u32>;
@group(0) @binding(5) var<storage, read> entries: array<SmokeEntry>;
@group(0) @binding(6) var<storage, read> clears: array<u32>;
// The light fields, a value per block of 2x2x2 cells, a texel per 4
// blocks along x (smoke_light_texel); level 1 written (layout A) or read
// (layout B, level 0's light).
@group(0) @binding(7) var light0_out: texture_storage_3d<rgba8unorm, write>;
@group(0) @binding(8) var light1_out: texture_storage_3d<rgba8unorm, write>;
@group(0) @binding(9) var light1_in: texture_3d<f32>;
// The indirect arguments (x, y, z) of the step and of each level's light
// (SMOKE_ARGS_*; Rust twin: passes::smoke::ARGS_*), in a group of their
// own: only the entries that count bind it, not the dispatches that
// read it.
@group(1) @binding(0) var<storage, read_write> smoke_args: array<atomic<u32>, 12>;

const SMOKE_ARGS_STEP: u32 = 0u;
const SMOKE_ARGS_LIGHT: u32 = 3u;
const SMOKE_META_BOX: u32 = 0u;
const SMOKE_BIAS: i32 = 1073741824;
// lists: the step's, then level k's light at SMOKE_LIST_LIGHT + k *
// SMOKE_LEVEL_BRICKS.
const SMOKE_LIST_LIGHT: u32 = 4096u;
const SMOKE_ZERO: u32 = 0x80000000u;
// Density under which a cell is cleared (else e^-t never ends).
const SMOKE_FLOOR: f32 = 1e-3;
// Densest a cell gets (f16 range, and no runaway pile at a source).
const SMOKE_MAX: f32 = 64.0;
// The cell edge (m) whose share of its neighbours `[smoke] spread` is
// (Rust: lithium_core::look::SmokeLook::spread).
const SMOKE_SPREAD_CELL_M: f32 = 0.5;
// Swirl speed per metre a second of rise.
const SMOKE_SWIRL: f32 = 0.35;
// Most bricks and cells a light ray crosses.
const SMOKE_LIGHT_BRICKS: u32 = 40u;
const SMOKE_LIGHT_CELLS: u32 = 24u;
// Optical depth past which a light ray stops (e^-8).
const SMOKE_DARK: f32 = 8.0;
// Level 1 bricks per axis level 0's window can overlap (Rust:
// smoke::NEST_BRICKS).
const SMOKE_NEST_BRICKS: vec3<u32> = vec3<u32>(5u, 3u, 5u);

@compute @workgroup_size(1)
fn smoke_begin() {
    for (var i = 0u; i < 3u; i++) {
        atomicStore(&smoke_args[SMOKE_ARGS_STEP + 3u * i], 0u);
        atomicStore(&smoke_args[SMOKE_ARGS_STEP + 3u * i + 1u], 1u);
        atomicStore(&smoke_args[SMOKE_ARGS_STEP + 3u * i + 2u], 1u);
    }
    for (var k = 0u; k < 2u; k++) {
        for (var a = 0u; a < 3u; a++) {
            atomicStore(&smoke_meta[SMOKE_META_BOX + 6u * k + a], 0xFFFFFFFFu);
            atomicStore(&smoke_meta[SMOKE_META_BOX + 6u * k + 3u + a], 0u);
        }
    }
}

// The first word of level `level` in copy `copy`.
fn copy_base(copy: u32, level: u32) -> u32 {
    return copy * 2u * SMOKE_LEVEL_WORDS + level * SMOKE_LEVEL_WORDS;
}

// Brick `b`'s row `r` (y = r % 8, z = r / 8) of 8 cells: its first word
// in its level (4 words).
fn row_word(b: u32, r: u32) -> u32 {
    return ((b % SMOKE_LEVEL_BRICKS) * 512u + (r % 8u) * 8u + (r / 8u) * 64u) / 2u;
}

@compute @workgroup_size(64)
fn smoke_clear(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) r: u32) {
    let b = clears[wg.x];
    let level = b / SMOKE_LEVEL_BRICKS;
    let first = row_word(b, r);
    for (var c = 0u; c < 2u; c++) {
        let base = copy_base(c, level) + first;
        for (var x = 0u; x < 4u; x++) {
            cells[base + x] = 0u;
        }
    }
    if (r < 16u) {
        if (level == 0u) {
            textureStore(light0_out, blocks_texel(b, r), vec4<f32>(1.0));
        } else {
            textureStore(light1_out, blocks_texel(b, r), vec4<f32>(1.0));
        }
    }
    if (r == 0u) {
        atomicStore(&bricks[b].max, 0u);
        bricks[b].recent = 0u;
        bricks[b].lit = 0u;
    }
}

// The window-local brick of brick `b` of level `l`.
fn brick_local(l: SmokeLevel, b: u32) -> vec3<i32> {
    return smoke_slot_local(l, smoke_brick_slot(b % SMOKE_LEVEL_BRICKS)) >> vec3<u32>(3u);
}

// Brick index (in all levels) of window-local brick `wb` of level `k`.
fn brick_index(k: u32, l: SmokeLevel, wb: vec3<i32>) -> u32 {
    return k * SMOKE_LEVEL_BRICKS + smoke_brick_of(smoke_slot(l, wb * 8));
}

fn brick_in_window(wb: vec3<i32>) -> bool {
    return all(wb >= vec3<i32>(0)) && all(wb < vec3<i32>(SMOKE_BRICKS));
}

fn brick_max(b: u32) -> f32 {
    return bitcast<f32>(atomicLoad(&bricks[b].max));
}

@compute @workgroup_size(64)
fn smoke_list(@builtin(global_invocation_id) gid: vec3<u32>) {
    let b = gid.x;
    let k = b / SMOKE_LEVEL_BRICKS;
    if (k >= u_step.count) {
        return;
    }
    let l = u_step.levels[k];
    let wb = brick_local(l, b);
    var now = false;
    for (var z = -1; z <= 1 && !now; z++) {
        for (var y = -1; y <= 1 && !now; y++) {
            for (var x = -1; x <= 1; x++) {
                let n = wb + vec3<i32>(x, y, z);
                if (brick_in_window(n) && brick_max(brick_index(k, l, n)) > 0.0) {
                    now = true;
                    break;
                }
            }
        }
    }
    let was = bricks[b].recent;
    bricks[b].recent = ((was << 1u) | u32(now)) & 3u;
    if (now || (was & 2u) != 0u) {
        let i = atomicAdd(&smoke_args[SMOKE_ARGS_STEP], 1u);
        lists[i] = b | select(SMOKE_ZERO, 0u, now);
    }
}

// Density of window-local cell `w` of level `k` in copy `copy` (0
// outside the window).
fn cell_at(copy: u32, k: u32, l: SmokeLevel, w: vec3<i32>) -> f32 {
    if (!smoke_in_window(w)) {
        return 0.0;
    }
    let i = smoke_cell_of(smoke_slot(l, w));
    return unpack2x16float(cells[copy_base(copy, k) + i / 2u])[i & 1u];
}

// Trilinear density at cell-space point `q` (cell centres at
// half-integers).
fn cell_sample(copy: u32, k: u32, l: SmokeLevel, q: vec3<f32>) -> f32 {
    let f = q - 0.5;
    let i = vec3<i32>(floor(f));
    let a = f - floor(f);
    let c000 = cell_at(copy, k, l, i);
    let c100 = cell_at(copy, k, l, i + vec3<i32>(1, 0, 0));
    let c010 = cell_at(copy, k, l, i + vec3<i32>(0, 1, 0));
    let c110 = cell_at(copy, k, l, i + vec3<i32>(1, 1, 0));
    let c001 = cell_at(copy, k, l, i + vec3<i32>(0, 0, 1));
    let c101 = cell_at(copy, k, l, i + vec3<i32>(1, 0, 1));
    let c011 = cell_at(copy, k, l, i + vec3<i32>(0, 1, 1));
    let c111 = cell_at(copy, k, l, i + vec3<i32>(1, 1, 1));
    let x00 = mix(c000, c100, a.x);
    let x10 = mix(c010, c110, a.x);
    let x01 = mix(c001, c101, a.x);
    let x11 = mix(c011, c111, a.x);
    return mix(mix(x00, x10, a.y), mix(x01, x11, a.y), a.z);
}

// Grow level `k`'s occupied box by window-local brick `wb`.
fn box_add(k: u32, l: SmokeLevel, wb: vec3<i32>) {
    let o = l.origin_cell;
    let a = bitcast<vec3<u32>>((o >> vec3<u32>(3u)) + wb + vec3<i32>(SMOKE_BIAS));
    let m = SMOKE_META_BOX + 6u * k;
    atomicMin(&smoke_meta[m], a.x);
    atomicMin(&smoke_meta[m + 1u], a.y);
    atomicMin(&smoke_meta[m + 2u], a.z);
    atomicMax(&smoke_meta[m + 3u], a.x);
    atomicMax(&smoke_meta[m + 4u], a.y);
    atomicMax(&smoke_meta[m + 5u], a.z);
}

var<workgroup> step_max: atomic<u32>;
var<workgroup> step_entry: u32;

@compute @workgroup_size(64)
fn smoke_step(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) r: u32) {
    if (r == 0u) {
        step_entry = lists[wg.x];
    }
    // The brick is the workgroup's (uniform: the barrier below).
    let e = workgroupUniformLoad(&step_entry);
    let b = e & ~SMOKE_ZERO;
    let k = b / SMOKE_LEVEL_BRICKS;
    let src = u_step.parity;
    let dst = copy_base(1u - src, k) + row_word(b, r);
    if ((e & SMOKE_ZERO) != 0u) {
        for (var x = 0u; x < 4u; x++) {
            cells[dst + x] = 0u;
        }
        if (r == 0u) {
            atomicStore(&bricks[b].max, 0u);
        }
        return;
    }
    let l = u_step.levels[k];
    let wb = brick_local(l, b);
    let w0 = wb * 8 + vec3<i32>(0, i32(r % 8u), i32(r / 8u));
    let o = l.origin_cell;
    let dt = u_step.dt;
    // The share mixed per cell: `spread` is a SMOKE_SPREAD_CELL_M cell's,
    // and a diffusion's share falls with the cell's area, so the smoke
    // spreads alike per metre on either level and at any cell_m.
    let h = SMOKE_SPREAD_CELL_M * l.inv_cell;
    let s0 = u_step.shift0;
    let s1 = u_step.shift1;
    let shift = select(s0, s1, k == 1u);
    let spread = min(u_step.spread * h * h, 1.0);
    var top = 0.0;
    var pair = vec2<f32>(0.0);
    for (var x = 0; x < 8; x++) {
        let w = w0 + vec3<i32>(x, 0, 0);
        let here = cell_at(src, k, l, w);
        // The swirl's phase follows the absolute cell.
        let q = vec3<f32>((o + w) & vec3<i32>(63));
        let t = u_step.time;
        let swirl = SMOKE_SWIRL * u_step.rise * vec2<f32>(
            sin(q.y * 0.9 + q.z * 0.37 + t * 1.3),
            cos(q.y * 0.8 + q.x * 0.41 - t * 1.1),
        );
        // The drift whole (no smear), the swirl trilinear.
        let back = vec3<f32>(w - shift) + 0.5 - vec3<f32>(swirl.x, 0.0, swirl.y) * (dt * l.inv_cell);
        var c = cell_sample(src, k, l, back);
        let n = cell_at(src, k, l, w + vec3<i32>(1, 0, 0)) + cell_at(src, k, l, w - vec3<i32>(1, 0, 0))
            + cell_at(src, k, l, w + vec3<i32>(0, 1, 0)) + cell_at(src, k, l, w - vec3<i32>(0, 1, 0))
            + cell_at(src, k, l, w + vec3<i32>(0, 0, 1)) + cell_at(src, k, l, w - vec3<i32>(0, 0, 1));
        c += spread * (n / 6.0 - here);
        c *= u_step.decay;
        c = select(min(c, SMOKE_MAX), 0.0, c < SMOKE_FLOOR);
        pair[x & 1] = c;
        if ((x & 1) == 1) {
            cells[dst + u32(x / 2)] = pack2x16float(pair);
        }
        top = max(top, c);
    }
    atomicMax(&step_max, bitcast<u32>(top));
    workgroupBarrier();
    if (r == 0u) {
        let m = atomicLoad(&step_max);
        atomicStore(&bricks[b].max, m);
        if (bitcast<f32>(m) >= u_step.cutoff) {
            box_add(k, l, wb);
        }
    }
}

@compute @workgroup_size(64)
fn smoke_inject(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= u_step.entries) {
        return;
    }
    let e = entries[gid.x];
    let k = e.word / SMOKE_LEVEL_WORDS;
    let i = copy_base(1u - u_step.parity, 0u) + e.word;
    let c = min(unpack2x16float(cells[i]) + vec2<f32>(e.lo, e.hi), vec2<f32>(SMOKE_MAX));
    cells[i] = pack2x16float(c);
    let b = k * SMOKE_LEVEL_BRICKS + (e.word % SMOKE_LEVEL_WORDS) / 256u;
    let top = max(c.x, c.y);
    atomicMax(&bricks[b].max, bitcast<u32>(top));
    if (top >= u_step.cutoff) {
        box_add(k, u_step.levels[k], brick_local(u_step.levels[k], b));
    }
}

@compute @workgroup_size(64)
fn smoke_nest(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) r: u32) {
    if (u_step.count < 2u) {
        return;
    }
    let l0 = u_step.levels[0];
    let l1 = u_step.levels[1];
    // Level 0's window in level 1's window-local cells (level 0's origin
    // is a multiple of 8: exact). Level 1 cell w's first level 0 cell is
    // window-local (w - lo) * 4 + nest (level 1 drifts with level 0).
    let o0 = l0.origin_cell;
    let o1 = l1.origin_cell;
    let lo = (o0 >> vec3<u32>(2u)) - o1;
    // Past its last level 1 cell (fewer with a nest offset: checked per
    // cell).
    let hi = lo + vec3<i32>(SMOKE_DIMS / 4u);
    let n = SMOKE_NEST_BRICKS;
    let wb = (lo >> vec3<u32>(3u)) + vec3<i32>(vec3<u32>(wg.x % n.x, (wg.x / n.x) % n.y, wg.x / (n.x * n.y)));
    let w0 = wb * 8 + vec3<i32>(0, i32(r % 8u), i32(r / 8u));
    if (!brick_in_window(wb) || any(w0.yz < lo.yz) || any(w0.yz >= hi.yz)) {
        return;
    }
    let copy = 1u - u_step.parity;
    let base1 = copy_base(copy, 1u);
    let nest = u_step.nest;
    var top = 0.0;
    var pair = vec2<f32>(0.0);
    var any_in = false;
    for (var x = 0; x < 8; x++) {
        let w = w0 + vec3<i32>(x, 0, 0);
        let word = base1 + smoke_cell_of(smoke_slot(l1, w)) / 2u;
        if ((x & 1) == 0) {
            // A pair may straddle the window's edge: the cell outside
            // keeps its value.
            pair = unpack2x16float(cells[word]);
            any_in = false;
        }
        // Its 4x4x4 level 0 cells, all in level 0's window.
        let c0 = (w - lo) * 4 + nest;
        if (all(c0 >= vec3<i32>(0)) && all(c0 + 3 < vec3<i32>(SMOKE_DIMS))) {
            var sum = 0.0;
            for (var z = 0; z < 4; z++) {
                for (var y = 0; y < 4; y++) {
                    for (var x0 = 0; x0 < 4; x0++) {
                        sum += cell_at(copy, 0u, l0, c0 + vec3<i32>(x0, y, z));
                    }
                }
            }
            let c = select(sum / 64.0, 0.0, sum / 64.0 < SMOKE_FLOOR);
            pair[x & 1] = c;
            top = max(top, c);
            any_in = true;
        }
        if ((x & 1) == 1 && any_in) {
            cells[word] = pack2x16float(pair);
        }
    }
    if (top > 0.0) {
        atomicMax(&bricks[brick_index(1u, l1, wb)].max, bitcast<u32>(top));
        if (top >= u_step.cutoff) {
            box_add(1u, l1, wb);
        }
    }
}

#include "smoke_light.wgsl"
