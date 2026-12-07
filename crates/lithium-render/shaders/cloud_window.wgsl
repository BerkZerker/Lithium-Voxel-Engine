// cloud_window.wgsl: the three-dimensional voxel clouds' window of
// columns around the camera and walks through its cells (sky-math §3).
// The includer declares `cloud_cells: array<vec4<u32>>` (Rust:
// passes::clouds, WINDOW_CELLS): the window's
// columns, a vec4 of cell bits each (cloud_field.wgsl), stored
// toroidally (cloud-space column c at (c.x mod W) + (c.y mod W) W, so a
// window that moves keeps the columns it still covers); then the block
// tops, window-relative: per block of CloudFrame.block columns square the
// highest top of its columns in cells, a byte each, sixteen to a vec4;
// then the same per superblock of CLOUD_SUPER blocks square. Walks skip
// superblocks and blocks their ray passes above.
//
// Positions in the window are window-local: column w = floor((xz -
// corner) / cell_m) is cloud-space column origin + w.
//
// Levels (passes::clouds MAX_CLOUD_LEVELS): cloud_cells holds one such
// window per level, level k's columns of cells 2^k times the field's,
// one after the other; a CloudFrame describes one of them (cloud_lod),
// and every function here reads the level of the frame it is given. The
// includer declares `u_sky: SkyFrame`.

// Blocks per superblock edge (Rust: passes::clouds::SUPER_BLOCKS).
const CLOUD_SUPER: u32 = 8u;

// vec4 words of one level's window and its tops.
fn cloud_level_words(f: CloudFrame) -> u32 {
    let nb = f.window / f.block;
    let ns = nb / CLOUD_SUPER;
    return f.window * f.window + nb * nb / 16u + ns * ns / 16u;
}

// The frame `f` (the uniform's, level 0) for cloud level `k`: that
// level's window and cells, the rest the same.
fn cloud_lod(f: CloudFrame, k: u32) -> CloudFrame {
    var g = f;
    let l = u_sky.cloud_levels.level[k];
    let s = f32(1u << k);
    g.origin = l.origin;
    g.corner = l.corner;
    g.cell_m = f.cell_m * s;
    g.inv_cell = f.inv_cell / s;
    g.shadow_row = l.shadow_row;
    g.lod = k;
    return g;
}

// Horizontal distance (m) where level `k` of `f` ends (Rust: clouds::
// level_far_m): a block short of its half window.
fn cloud_level_far(f: CloudFrame, k: u32) -> f32 {
    return f32(f.window / 2u - f.block) * f.cell_m * f32(1u << k);
}

// The finest level that reaches horizontal distance `r` from the camera
// (the coarsest beyond them all).
fn cloud_level_at(f: CloudFrame, r: f32) -> u32 {
    var k = 0u;
    while (k + 1u < f.levels && r >= cloud_level_far(f, k)) {
        k += 1u;
    }
    return k;
}

// Whether window-local column `w` is in the window.
fn cloud_in_window(f: CloudFrame, w: vec2<i32>) -> bool {
    return all(w >= vec2<i32>(0)) && all(w < vec2<i32>(i32(f.window)));
}

// The cells of window-local column `w` (empty outside the window).
fn cloud_column_at(f: CloudFrame, w: vec2<i32>) -> vec4<u32> {
    if (!cloud_in_window(f, w)) {
        return vec4<u32>(0u);
    }
    let m = bitcast<vec2<u32>>(f.origin + w) & vec2<u32>(f.window - 1u);
    return cloud_cells[f.lod * cloud_level_words(f) + m.x + m.y * f.window];
}

// The highest top (cells) of window-local square `b` of level `level`
// (1: blocks, 2: superblocks; 0 outside the window).
fn cloud_square_top(f: CloudFrame, level: u32, b: vec2<i32>) -> u32 {
    let nb1 = f.window / f.block;
    let n = select(nb1, nb1 / CLOUD_SUPER, level == 2u);
    if (any(b < vec2<i32>(0)) || any(b >= vec2<i32>(i32(n)))) {
        return 0u;
    }
    let base = f.lod * cloud_level_words(f) + f.window * f.window + select(0u, nb1 * nb1 / 16u, level == 2u);
    let i = u32(b.x) + u32(b.y) * n;
    let v = cloud_cells[base + (i >> 4u)];
    return (v[(i >> 2u) & 3u] >> ((i & 3u) * 8u)) & 0xFFu;
}

// Whether cell `k` of `m` holds cloud.
fn cloud_bit(m: vec4<u32>, k: i32) -> bool {
    if (k < 0 || k >= 128) {
        return false;
    }
    return ((m[u32(k) >> 5u] >> (u32(k) & 31u)) & 1u) != 0u;
}

// The bits of `m` in cells `a..=b` (clamped to 0..=127).
fn cloud_range(m: vec4<u32>, a: i32, b: i32) -> vec4<u32> {
    let lo = clamp(a, 0, 128);
    let hi = clamp(b + 1, 0, 128);
    var out = vec4<u32>(0u);
    for (var w = 0; w < 4; w++) {
        let s = clamp(lo - 32 * w, 0, 32);
        let e = clamp(hi - 32 * w, 0, 32);
        if (e > s) {
            let width = u32(e - s);
            let bits = select((1u << width) - 1u, 0xFFFFFFFFu, width == 32u) << u32(s);
            out[w] = m[w] & bits;
        }
    }
    return out;
}

// Whether `m` has a cell in `a..=b` (clamped to 0..=127): one word when
// the range lies in one (the common case of a ray crossing a column).
fn cloud_any(m: vec4<u32>, a: i32, b: i32) -> bool {
    let lo = clamp(a, 0, 127);
    let hi = clamp(b, 0, 127);
    if (hi < lo || b < 0 || a > 127) {
        return false;
    }
    if ((lo >> 5u) == (hi >> 5u)) {
        let s = u32(lo & 31);
        let width = u32(hi - lo + 1);
        let bits = select((1u << width) - 1u, 0xFFFFFFFFu, width == 32u) << s;
        return (m[u32(lo) >> 5u] & bits) != 0u;
    }
    return any(cloud_range(m, a, b) != vec4<u32>(0u));
}

// Number of cells set in `m`.
fn cloud_count(m: vec4<u32>) -> u32 {
    return countOneBits(m.x) + countOneBits(m.y) + countOneBits(m.z) + countOneBits(m.w);
}

// One past the highest cell set in `m` (0 when empty).
fn cloud_top(m: vec4<u32>) -> u32 {
    for (var w = 3; w >= 0; w--) {
        if (m[w] != 0u) {
            return u32(w) * 32u + 32u - countLeadingZeros(m[w]);
        }
    }
    return 0u;
}

// The window-local column under render-relative `xz`.
fn cloud_window_cell(f: CloudFrame, xz: vec2<f32>) -> vec2<i32> {
    return vec2<i32>(floor((xz - f.corner) * f.inv_cell));
}

// The cell height (cells above the base, fractional) of render-relative
// height `y`.
fn cloud_level(f: CloudFrame, y: f32) -> f32 {
    return (y - f.base_y) * f.inv_cell;
}

// Whether render-relative point `p` is inside a cloud cell.
fn cloud_inside(f: CloudFrame, p: vec3<f32>) -> bool {
    let k = i32(floor(cloud_level(f, p.y)));
    return cloud_bit(cloud_column_at(f, cloud_window_cell(f, p.xz)), k);
}

// The ray parameters [x, y] where `o + d t` lies between heights `lo`
// and `hi`, clipped to [ta, tb] (empty when x >= y).
fn cloud_height_span(o: vec3<f32>, d: vec3<f32>, lo: f32, hi: f32, ta: f32, tb: f32) -> vec2<f32> {
    if (abs(d.y) < 1e-7) {
        if (o.y >= lo && o.y <= hi) {
            return vec2<f32>(ta, tb);
        }
        return vec2<f32>(1.0, 0.0);
    }
    let a = (lo - o.y) / d.y;
    let b = (hi - o.y) / d.y;
    return vec2<f32>(max(ta, min(a, b)), min(tb, max(a, b)));
}

// A 2D DDA over squares of `size` columns (1: columns; CloudFrame.block:
// blocks) along the horizontal part of a ray, in window-local squares.
struct CloudDda {
    cell: vec2<i32>,
    step: vec2<i32>,
    // Ray parameter of the next x and z boundary.
    next: vec2<f32>,
    // Ray parameter per square in x and z.
    delta: vec2<f32>,
}

// Start a DDA of `size`-column squares for the ray `o + d t` at `t0`.
fn cloud_dda(f: CloudFrame, o: vec3<f32>, d: vec3<f32>, t0: f32, size: f32) -> CloudDda {
    var s: CloudDda;
    let p = (o.xz + d.xz * t0 - f.corner) * f.inv_cell / size;
    let cell = floor(p);
    s.cell = vec2<i32>(cell);
    s.step = vec2<i32>(select(vec2<i32>(-1), vec2<i32>(1), d.xz >= vec2<f32>(0.0)));
    let inv = 1.0 / max(abs(d.xz), vec2<f32>(1e-8));
    s.delta = f.cell_m * size * inv;
    let to_edge = select(p - cell, cell + 1.0 - p, d.xz >= vec2<f32>(0.0));
    s.next = t0 + to_edge * s.delta;
    return s;
}

// Step `s` to the next square; returns the axis crossed (0 x, 1 z).
fn cloud_dda_step(s: ptr<function, CloudDda>) -> u32 {
    if ((*s).next.x < (*s).next.y) {
        (*s).cell.x += (*s).step.x;
        (*s).next.x += (*s).delta.x;
        return 0u;
    }
    (*s).cell.y += (*s).step.y;
    (*s).next.y += (*s).delta.y;
    return 1u;
}

// The next block the ray `o + d t` may meet cloud in, from `t` on: the
// ray parameters where it enters it and leaves it ([t_max, t_max]: none
// before t_max). Superblocks and blocks whose highest top lies below the
// ray's lowest point in them are skipped whole (each step restarts from
// the point reached, a hair past the square it left).
fn cloud_next_block(f: CloudFrame, o: vec3<f32>, d: vec3<f32>, t_start: f32, t_max: f32) -> vec2<f32> {
    var t = t_start;
    var level = 2u;
    let inv = 1.0 / select(d.xz, vec2<f32>(1e-8), abs(d.xz) < vec2<f32>(1e-8));
    for (var i = 0u; i < 96u && t < t_max; i++) {
        let size = f32(select(f.block, f.block * CLOUD_SUPER, level == 2u));
        let p = (o.xz + d.xz * t - f.corner) * f.inv_cell / size;
        var sq = floor(p);
        // The square's far walls along the ray.
        var wall = (select(sq, sq + 1.0, d.xz > vec2<f32>(0.0)) * size * f.cell_m + f.corner - o.xz) * inv;
        // A ray almost parallel to a wall crosses it by a hair per 1e-3 of
        // t, so rounding can put the point back in the square it just
        // left (its far wall already behind): step past such walls, or
        // the walk finds that square again until it gives up and the
        // pixel loses every cloud behind it (producing one-pixel slits of
        // sky where the view ray runs almost along x or z).
        let behind = wall <= vec2<f32>(t);
        sq += select(vec2<f32>(0.0), select(vec2<f32>(-1.0), vec2<f32>(1.0), d.xz > vec2<f32>(0.0)), behind);
        wall = select(wall, wall + size * f.cell_m * abs(inv), behind);
        let t_exit = min(min(wall.x, wall.y), t_max);
        let top = f32(cloud_square_top(f, level, vec2<i32>(sq)));
        let lowest = cloud_level(f, o.y + d.y * select(t, t_exit, d.y < 0.0));
        if (top > 0.0 && lowest < top) {
            if (level == 1u) {
                return vec2<f32>(t, t_exit);
            }
            level = 1u;
            continue;
        }
        t = t_exit + 1e-3;
        level = 2u;
    }
    return vec2<f32>(t_max, t_max);
}

// Metres of the ray `o + d t`, t in [0, t_max], inside cloud cells: the
// blocks it may meet cloud in (cloud_next_block), and in each of their
// columns the cells of its height range counted (each the column's
// length over the range's cells). At most `steps` blocks.
fn cloud_walk_inside(f: CloudFrame, o: vec3<f32>, d: vec3<f32>, t_max: f32, steps: u32) -> f32 {
    var t = 0.0;
    var inside = 0.0;
    for (var i = 0u; i < steps && t < t_max; i++) {
        let b = cloud_next_block(f, o, d, t, t_max);
        if (b.x >= t_max) {
            break;
        }
        var c = cloud_dda(f, o, d, b.x, 1.0);
        var tc = b.x;
        for (var j = 0u; j < 2u * f.block + 2u && tc < b.y; j++) {
            let te = min(min(c.next.x, c.next.y), b.y);
            let m = cloud_column_at(f, c.cell);
            if (any(m != vec4<u32>(0u))) {
                let va = cloud_level(f, o.y + d.y * tc);
                let vb = cloud_level(f, o.y + d.y * te);
                let k0 = i32(floor(min(va, vb)));
                let k1 = i32(floor(max(va, vb) - 1e-4));
                let n = cloud_count(cloud_range(m, k0, k1));
                if (n > 0u) {
                    inside += (te - tc) * f32(n) / f32(max(k1 - k0 + 1, 1));
                }
            }
            tc = te;
            cloud_dda_step(&c);
        }
        t = b.y + 1e-3;
    }
    return inside;
}
