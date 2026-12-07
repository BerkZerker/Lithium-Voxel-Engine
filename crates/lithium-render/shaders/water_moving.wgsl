// water_moving.wgsl: moving water's surface (water.md "Drawing columns
// and streams", water-math §29). Included by
// primary.wgsl after water_surface.wgsl (the grid), water_waves.wgsl
// (the patch and its root) and water_falls.wgsl.
//
// The simulation keeps one level per 0.25 m cell of its columns; each
// tick it gives every brick the moving water's surface passes a page
// (Rust twin: lithium_core::water::HeightPage, built by lithium-sim's
// water/core/heights.rs, uploaded by lithium_render::water::WaterGpu):
// the surface's height at the brick's 3 x 3 cell corners now and a tick
// before, the slope at each, and per cell its floor and foam. Over a
// cell the surface is the bilinear patch between its four corners, each
// blended between its two heights by the share of the tick gone
// (u_water.tick_blend), so the water moves every frame. A primary ray
// walks the grid's chunks and bricks and stops at the first surface, or
// side of the water under one, before its world hit. Falling water is
// pieces of its arc (water_falls.wgsl), reached through its brick's
// page.
// Only the primary pass: shadow, bounce and cache rays do not see moving
// water.
//
// CPU twin of moving_brick: lithium_core::water::walk (HeightPage::walk,
// which the pick uses too), tested against a marched ray in
// lithium_render::water::moving_walk.

// HEIGHT_PAGE_WORDS words a page (lithium_core::water::HeightPage):
// 0-8 a corner's height now (low 16 bits) and before, i16 in 1 /
// HEIGHT_FIX voxel from the brick's lowest layer; 9-13 16 bits a corner,
// its slope along x and z, i8 in 1 / SLOPE_FIX; 14 a byte per cell, its
// floor (i8 voxels from the brick's lowest layer); 15 bits 0-3 the cells
// with a surface, then 6 bits of foam per corner for corners 5-8; 16 the
// brick's next page + 1; 17 its first page of falling water + 1; 18 6
// bits of foam per corner for corners 0-4. The pages are in water_store
// from WATER_HEIGHTS_AT (water_surface.wgsl).

// Rust: lithium_core::water::{HEIGHT_PAGE_WORDS, HEIGHT_FIX, SLOPE_FIX}.
const HEIGHT_PAGE_WORDS: u32 = 19u;
const HEIGHT_FIX: f32 = 32.0;
const SLOPE_FIX: f32 = 32.0;
// Voxels a side of a cell.
const MOVING_CELL: f32 = 4.0;
// Most pages of one brick the walk looks at (surfaces over each other
// within 8 voxels).
const MOVING_CHAIN: u32 = 4u;
// A sheet of water covers the ground's bumps: ground in a wet cell up to
// this far over the surface is drawn as water (MOVING_DRAPE voxels on
// level water, MOVING_DRAPE_SLOPE more per unit of the surface's slope,
// MOVING_DRAPE_MAX at most), MOVING_FILM voxels in front of the ground.
// The surface is a plane over each cell and the ground under it is steps
// of voxels, so without it a thin sheet on a slope shows only where the
// steps dip under the plane: dashes.
const MOVING_DRAPE: f32 = 0.5;
const MOVING_DRAPE_SLOPE: f32 = 2.0;
const MOVING_DRAPE_MAX: f32 = 3.0;
const MOVING_FILM: f32 = 0.25;

// What the walk found: the hit (moving water, or the world hit
// unchanged), whether it is moving water, its foam (0..1), where
// `curved` the surface's normal there (the hit's own is the axis up),
// and for a fall's piece how far the ray runs through it (voxels; 0: a
// surface, whose water stands down to its floor).
struct WaterHit {
    h: Hit,
    moving: bool,
    foam: f32,
    normal: vec3<f32>,
    curved: bool,
    through: f32,
}

// What the walk of one brick found: where along the ray (under 0:
// nothing), whether the water's side (else its surface from above), the
// cell and the place across it.
struct MovingMet {
    t: f32,
    side: bool,
    q: u32,
    f: vec2<f32>,
}

fn height_word(page: u32, w: u32) -> u32 {
    return water_store[WATER_HEIGHTS_AT + (page - 1u) * HEIGHT_PAGE_WORDS + w];
}

// Corner `k`'s height, voxels from the brick's lowest layer, between
// its two snapshots.
fn moving_corner(page: u32, k: u32) -> f32 {
    let w = height_word(page, k);
    let now = f32(bitcast<i32>(w << 16u) >> 16u);
    let before = f32(bitcast<i32>(w) >> 16u);
    return (before + (now - before) * u_water.tick_blend) / HEIGHT_FIX;
}

// Corner `k`'s slope along x and z.
fn moving_slope(page: u32, k: u32) -> vec2<f32> {
    let s = height_word(page, 9u + (k >> 1u)) >> (16u * (k & 1u));
    return vec2<f32>(f32(bitcast<i32>(s << 24u) >> 24u), f32(bitcast<i32>(s << 16u) >> 24u)) / SLOPE_FIX;
}

// Corner `k`'s foam, 0..1.
fn moving_foam(page: u32, k: u32) -> f32 {
    let lo = height_word(page, 18u) >> (6u * k);
    let hi = height_word(page, 15u) >> (4u + 6u * (k - min(k, 5u)));
    return f32(select(hi, lo, k < 5u) & 0x3Fu) / 63.0;
}

// The surface's slope along x and z, and its foam, in cell `q` of `page`
// at `f` across it: between the corners' as the height is.
fn moving_look(page: u32, q: u32, f: vec2<f32>) -> vec3<f32> {
    let k = q + (q >> 1u);
    let g = mix(mix(moving_slope(page, k), moving_slope(page, k + 1u), f.x),
        mix(moving_slope(page, k + 3u), moving_slope(page, k + 4u), f.x), f.y);
    let foam = mix(mix(moving_foam(page, k), moving_foam(page, k + 1u), f.x),
        mix(moving_foam(page, k + 3u), moving_foam(page, k + 4u), f.x), f.y);
    return vec3<f32>(g, foam);
}

// The walk of the ray `a + b t` (voxels from the brick's low corner)
// from `t0` to `t1`, both inside the brick, over `page`'s surface; `eps`:
// a thousandth of a voxel along the ray.
fn moving_brick(page: u32, a: vec3<f32>, b: vec3<f32>, t0: f32, t1: f32, eps: f32) -> MovingMet {
    var out = MovingMet(-1.0, false, 0u, vec2<f32>(0.0));
    let inv = 1.0 / safe_dir(b).xz;
    let pos = inv > vec2<f32>(0.0);
    let cells = height_word(page, 15u);
    let floors = height_word(page, 14u);
    var t = t0;
    // Two cells a side: the ray crosses three at most, and a step that
    // lands on a corner may count one twice.
    for (var n = 0u; n < 4u; n++) {
        if (t >= t1) {
            break;
        }
        let p = a + b * t;
        // The cell the ray is in, a point on a side counted in the one it
        // moves into.
        let pc = p.xz / MOVING_CELL;
        let c = clamp(select(ceil(pc) - 1.0, floor(pc), pos), vec2<f32>(0.0), vec2<f32>(1.0));
        let lo = c * MOVING_CELL;
        let tn = (lo + select(vec2<f32>(0.0), vec2<f32>(MOVING_CELL), pos) - a.xz) * inv;
        let te = min(min(tn.x, tn.y), t1);
        let q = u32(c.x) + 2u * u32(c.y);
        if (((cells >> q) & 1u) != 0u) {
            let k = u32(c.x) + 3u * u32(c.y);
            let h = vec4<f32>(moving_corner(page, k), moving_corner(page, k + 1u), moving_corner(page, k + 3u),
                moving_corner(page, k + 4u));
            let f_in = clamp((p.xz - lo) / MOVING_CELL, vec2<f32>(0.0), vec2<f32>(1.0));
            let g_in = p.y - wave_patch(h, f_in);
            if (g_in < -WAVE_ON) {
                // Under the surface: the water's side, unless under its
                // floor too (the ground there, or air under a ledge).
                let floor_y = f32(bitcast<i32>(floors << (24u - 8u * q)) >> 24u);
                if (p.y >= floor_y) {
                    return MovingMet(t, true, q, f_in);
                }
            } else {
                var s = 0.0;
                if (g_in > 0.0) {
                    let pm = a + b * (0.5 * (t + te));
                    let pe = a + b * te;
                    let f_mid = clamp((pm.xz - lo) / MOVING_CELL, vec2<f32>(0.0), vec2<f32>(1.0));
                    let f_out = clamp((pe.xz - lo) / MOVING_CELL, vec2<f32>(0.0), vec2<f32>(1.0));
                    s = wave_first_root(g_in, pm.y - wave_patch(h, f_mid), pe.y - wave_patch(h, f_out));
                }
                if (s >= 0.0) {
                    let th = t + (te - t) * s;
                    let ph = a + b * th;
                    return MovingMet(th, false, q, clamp((ph.xz - lo) / MOVING_CELL, vec2<f32>(0.0), vec2<f32>(1.0)));
                }
            }
        }
        t = te + eps;
    }
    return out;
}

// How a walk from inside the water ended (Rust:
// lithium_core::water::walk::PageLeft and Left): the ray is not in the
// water where the walk starts; it rises through the surface; it comes
// into a cell or a brick that does not hold it; it is in the water to
// the walk's end.
const LEFT_NOT_IN: u32 = 0u;
const LEFT_SURFACE: u32 = 1u;
const LEFT_SIDE: u32 = 2u;
const LEFT_WITHIN: u32 = 3u;

// Where the walk from inside one page's water ended: how (LEFT_*), where
// along the ray, and for the surface the cell and the place across it.
struct MovingLeft {
    kind: u32,
    t: f32,
    q: u32,
    f: vec2<f32>,
}

// The walk of the ray `a + b t` (voxels from the brick's low corner)
// from `t0`, in `page`'s water, to where it leaves it before `t1` (both
// inside the brick). A point is in the water in a wet cell, over its
// floor and under its patch; the ray leaves by the surface where it
// rises through the patch. CPU twin: HeightPage::leave
// (lithium_core::water::walk::inside), tested against a marched ray.
fn moving_leave(page: u32, a: vec3<f32>, b: vec3<f32>, t0: f32, t1: f32, eps: f32) -> MovingLeft {
    let inv = 1.0 / safe_dir(b).xz;
    let pos = inv > vec2<f32>(0.0);
    let cells = height_word(page, 15u);
    let floors = height_word(page, 14u);
    var t = t0;
    for (var n = 0u; n < 4u; n++) {
        if (t >= t1) {
            break;
        }
        let p = a + b * t;
        let pc = p.xz / MOVING_CELL;
        let c = clamp(select(ceil(pc) - 1.0, floor(pc), pos), vec2<f32>(0.0), vec2<f32>(1.0));
        let lo = c * MOVING_CELL;
        let tn = (lo + select(vec2<f32>(0.0), vec2<f32>(MOVING_CELL), pos) - a.xz) * inv;
        let te = min(min(tn.x, tn.y), t1);
        let q = u32(c.x) + 2u * u32(c.y);
        var h = vec4<f32>(0.0);
        var g_in = 0.0;
        var held = false;
        if (((cells >> q) & 1u) != 0u) {
            let k = u32(c.x) + 3u * u32(c.y);
            h = vec4<f32>(moving_corner(page, k), moving_corner(page, k + 1u), moving_corner(page, k + 3u),
                moving_corner(page, k + 4u));
            g_in = p.y - wave_patch(h, clamp((p.xz - lo) / MOVING_CELL, vec2<f32>(0.0), vec2<f32>(1.0)));
            let floor_y = f32(bitcast<i32>(floors << (24u - 8u * q)) >> 24u);
            held = g_in <= WAVE_ON && p.y >= floor_y - WAVE_ON;
        }
        if (!held) {
            return MovingLeft(select(LEFT_SIDE, LEFT_NOT_IN, n == 0u), t, q, vec2<f32>(0.0));
        }
        // Up through the patch: the first root of the height under it.
        let pm = a + b * (0.5 * (t + te));
        let pe = a + b * te;
        let f_mid = clamp((pm.xz - lo) / MOVING_CELL, vec2<f32>(0.0), vec2<f32>(1.0));
        let f_out = clamp((pe.xz - lo) / MOVING_CELL, vec2<f32>(0.0), vec2<f32>(1.0));
        let s = wave_first_root(max(-g_in, 1e-4), wave_patch(h, f_mid) - pm.y, wave_patch(h, f_out) - pe.y);
        if (s >= 0.0) {
            let th = t + (te - t) * s;
            let ph = a + b * th;
            return MovingLeft(LEFT_SURFACE, th, q, clamp((ph.xz - lo) / MOVING_CELL, vec2<f32>(0.0), vec2<f32>(1.0)));
        }
        t = te + eps;
    }
    return MovingLeft(LEFT_WITHIN, t1, 0u, vec2<f32>(0.0));
}

// Whether grid brick `bc`, of a chunk with brick table `table`, is under
// water through and through: the brick above it holds the water of all
// four cells from under this one up (their floors lie a brick or more
// below it), so no page of this brick need be read (Rust:
// MovingWater::full).
fn moving_full(bc: vec3<i32>, table: u32) -> bool {
    let ab = bc + vec3<i32>(0, 1, 0);
    var above = table;
    if ((bc.y & 7) == 7) {
        above = water_table(ab >> vec3<u32>(3u));
        if (above == 0u) {
            return false;
        }
    }
    let lb = vec3<u32>(ab & vec3<i32>(7));
    let page = water_store[u_water.table_base + (above - 1u) * 512u + lb.x + lb.y * 8u + lb.z * 64u];
    if (page == 0u || (height_word(page, 15u) & 0xFu) != 0xFu) {
        return false;
    }
    let floors = height_word(page, 14u);
    let f = vec4<i32>(bitcast<i32>(floors << 24u) >> 24u, bitcast<i32>(floors << 16u) >> 24u,
        bitcast<i32>(floors << 8u) >> 24u, bitcast<i32>(floors) >> 24u);
    return all(f <= vec4<i32>(-8));
}

// Most bricks up a column moving_held looks for the span over a point
// (32 m; Rust: walk::inside::COLUMN).
const MOVING_COLUMN: i32 = 64;

// Whether point `pv` (voxels from the grid's corner) is in the moving
// water: the first span at or over it in its cell's column reaches down
// to it. A span has pages only in the bricks its surface can be seen in,
// so the column's bricks are looked through upward; past MOVING_COLUMN
// of them without a span the point counts as in (deep in a lake). Rust:
// MovingWater::held.
fn moving_held(pv: vec3<f32>) -> bool {
    let bc0 = vec3<i32>(floor(pv)) >> vec3<u32>(3u);
    let top = (u_water.box_hi.y - 1) >> 3u;
    let lxz = pv.xz - vec2<f32>(bc0.xz * 8);
    let c = clamp(floor(lxz / MOVING_CELL), vec2<f32>(0.0), vec2<f32>(1.0));
    let q = u32(c.x) + 2u * u32(c.y);
    let k = u32(c.x) + 3u * u32(c.y);
    let f = clamp(lxz / MOVING_CELL - c, vec2<f32>(0.0), vec2<f32>(1.0));
    for (var up = 0; up < MOVING_COLUMN; up++) {
        let b = bc0 + vec3<i32>(0, up, 0);
        if (b.y > top) {
            return false;
        }
        let table = water_table(b >> vec3<u32>(3u));
        if (table == 0u) {
            continue;
        }
        let lb = vec3<u32>(b & vec3<i32>(7));
        var pg = water_store[u_water.table_base + (table - 1u) * 512u + lb.x + lb.y * 8u + lb.z * 64u];
        let y = pv.y - f32(b.y * 8);
        // A span that reaches down to the point holds it; one whose
        // floor stands over it ends the column (the ground, or air under
        // a ledge).
        var over = false;
        for (var n = 0u; n < MOVING_CHAIN; n++) {
            if (pg == 0u) {
                break;
            }
            if (((height_word(pg, 15u) >> q) & 1u) != 0u) {
                let h = vec4<f32>(moving_corner(pg, k), moving_corner(pg, k + 1u), moving_corner(pg, k + 3u),
                    moving_corner(pg, k + 4u));
                if (wave_patch(h, f) > y) {
                    // The lowest floor a page holds stands for any below.
                    let floor_i = bitcast<i32>(height_word(pg, 14u) << (24u - 8u * q)) >> 24u;
                    if (y >= f32(floor_i) || floor_i == -128) {
                        return true;
                    }
                    over = true;
                }
            }
            pg = height_word(pg, 16u);
        }
        if (over) {
            return false;
        }
    }
    return true;
}

// Where a ray from inside the moving water leaves it: how (LEFT_*),
// where along the ray, and the surface's normal there (upward) when it
// leaves by the surface.
struct WaterLeft {
    kind: u32,
    t: f32,
    normal: vec3<f32>,
}

// Where the view ray `o + d t` (metres relative to the render origin),
// in the moving water at `t0`, leaves it before `t_max`: the under-water
// view's walk (primary.wgsl). `known`: the caller knows it is in the
// water at `t0` (else its column is asked). In a brick with a page that
// holds the ray the page's cells are walked; through bricks without a
// page the ray goes on as it was, in the water (it cannot leave a body
// sideways without passing a brick of the body's edge, which has pages
// to the floor); where a brick's pages stop holding it, its column says
// whether it is out (moving_held). CPU twin: MovingWater::leave
// (lithium_core::water::walk::inside, where the reasons are).
fn water_leave(o: vec3<f32>, d: vec3<f32>, t0: f32, t_max: f32, known: bool) -> WaterLeft {
    let out = WaterLeft(LEFT_NOT_IN, t0, vec3<f32>(0.0));
    if ((u_water.flags & WATER_FLAG_VOXELS) == 0u) {
        return out;
    }
    let l = u_world.levels[0];
    let vpm = l.voxels_per_m;
    let a = (o - l.base_rel_m) * vpm + vec3<f32>((l.origin_chunk - u_water.origin) * 64);
    let b = d * vpm;
    let inv_b = 1.0 / safe_dir(b);
    let box_lo = (vec3<f32>(u_water.box_lo) - a) * inv_b;
    let box_hi = (vec3<f32>(u_water.box_hi) - a) * inv_b;
    let t_box = min_component(max(box_lo, box_hi));
    let t_out = min(t_box, t_max);
    if (t0 < max_component(min(box_lo, box_hi))) {
        return out;
    }
    let eps = 1e-3 / length(b);
    var t = t0;
    // Whether the next brick whose pages do not hold the ray is to ask
    // the column (after a brick that held it, the ray may be out).
    var ask = !known;
    for (var k = 0u; k < WATER_MAX_CELLS; k++) {
        if (t >= t_out) {
            break;
        }
        let p = a + b * t;
        // A point on a brick's face counts in the brick the ray moves
        // into, or a ray along the face would stay behind it.
        let bc = vec3<i32>(select(ceil(p) - 1.0, floor(p), inv_b > vec3<f32>(0.0))) >> vec3<u32>(3u);
        let table = water_table(bc >> vec3<u32>(3u));
        var page = 0u;
        var lo = vec3<f32>((bc >> vec3<u32>(3u)) * 64);
        var size = 64.0;
        if (table != 0u) {
            let lb = vec3<u32>(bc & vec3<i32>(7));
            page = water_store[u_water.table_base + (table - 1u) * 512u + lb.x + lb.y * 8u + lb.z * 64u];
            lo = vec3<f32>(bc * 8);
            size = 8.0;
        }
        let tx = t + max(ray_box_exit(p, inv_b, lo, lo + vec3<f32>(size)), 0.0);
        let t1 = min(tx, t_out);
        if (table != 0u && moving_full(bc, table)) {
            ask = true;
            t = tx + eps;
            continue;
        }
        // The page that holds the ray here and where the ray leaves it,
        // then the page that holds it there, if one does.
        var ts = t;
        var within = false;
        for (var r = 0u; r < 4u; r++) {
            var m = MovingLeft(LEFT_NOT_IN, ts, 0u, vec2<f32>(0.0));
            var holder = 0u;
            var pg = page;
            for (var c = 0u; c < MOVING_CHAIN; c++) {
                if (pg == 0u) {
                    break;
                }
                let ml = moving_leave(pg, a - lo, b, ts, t1, eps);
                if (ml.kind != LEFT_NOT_IN) {
                    m = ml;
                    holder = pg;
                    break;
                }
                pg = height_word(pg, 16u);
            }
            if (m.kind == LEFT_NOT_IN) {
                break;
            }
            if (m.kind == LEFT_SURFACE) {
                let look = moving_look(holder, m.q, m.f);
                return WaterLeft(LEFT_SURFACE, m.t, normalize(vec3<f32>(-look.x, 1.0, -look.y)));
            }
            if (m.kind == LEFT_WITHIN) {
                within = true;
                break;
            }
            ask = true;
            ts = m.t;
        }
        if (within) {
            ask = true;
        } else if (ask || page != 0u) {
            // No page of the brick holds it here: under them in its
            // column, or out of the water. (A brick without a page is
            // asked only after one that held the ray.)
            if (!moving_held(a + b * (ts + eps))) {
                if (ts == t0) {
                    return out;
                }
                return WaterLeft(LEFT_SIDE, ts, vec3<f32>(0.0));
            }
            ask = false;
        }
        t = tx + eps;
    }
    if (t_box < t_max) {
        return WaterLeft(LEFT_SIDE, t_box, vec3<f32>(0.0));
    }
    return WaterLeft(LEFT_WITHIN, t_max, vec3<f32>(0.0));
}

// The face of the box `lo` to `lo + size` that point `p` on it, of a ray
// along `b`, came in by: its normal.
fn moving_face(p: vec3<f32>, b: vec3<f32>, lo: vec3<f32>, size: vec3<f32>) -> vec3<i32> {
    // How far inside each pair of faces, from the one the ray entered by.
    let near = select(lo + size - p, p - lo, b > vec3<f32>(0.0));
    let m = argmin_mask(abs(near));
    return select(vec3<i32>(0), -vec3<i32>(sign(safe_dir(b))), m);
}

// The walk of the primary ray `o + d t` (metres relative to the render
// origin) through the moving water before its world hit `first` (see
// the file comment).
fn water_moving(o: vec3<f32>, d: vec3<f32>, first: Hit) -> WaterHit {
    var out = WaterHit(first, false, 0.0, vec3<f32>(0.0, 1.0, 0.0), false, 0.0);
    if ((u_water.flags & WATER_FLAG_VOXELS) == 0u) {
        return out;
    }
    let l = u_world.levels[0];
    let vpm = l.voxels_per_m;
    // Voxel coordinates relative to the grid's corner along the ray:
    // a + b t.
    let a = (o - l.base_rel_m) * vpm + vec3<f32>((l.origin_chunk - u_water.origin) * 64);
    let b = d * vpm;
    let inv_b = 1.0 / safe_dir(b);
    let step = vec3<i32>(sign(safe_dir(b)));
    let t_delta = abs(inv_b);
    // Only the box of the pages' water, and only up to the world hit.
    let box_lo = (vec3<f32>(u_water.box_lo) - a) * inv_b;
    let box_hi = (vec3<f32>(u_water.box_hi) - a) * inv_b;
    var t_out = min_component(max(box_lo, box_hi));
    if (first.hit) {
        t_out = min(t_out, first.t);
    }
    var t = max(max_component(min(box_lo, box_hi)), 0.0);
    // A thousandth of a voxel along the ray.
    let eps = 1e-3 / length(b);
    for (var k = 0u; k < WATER_MAX_CELLS; k++) {
        if (t >= t_out) {
            break;
        }
        let p = a + b * t;
        let cell = vec3<i32>(floor(p));
        let bc = cell >> vec3<u32>(3u);
        let table = water_table(bc >> vec3<u32>(3u));
        var page = 0u;
        var lo = vec3<f32>((bc >> vec3<u32>(3u)) * 64);
        var size = 64.0;
        if (table != 0u) {
            let lb = vec3<u32>(bc & vec3<i32>(7));
            page = water_store[u_water.table_base + (table - 1u) * 512u + lb.x + lb.y * 8u + lb.z * 64u];
            lo = vec3<f32>(bc * 8);
            size = 8.0;
        }
        let tx = t + max(ray_box_exit(p, inv_b, lo, lo + vec3<f32>(size)), 0.0);
        if (page != 0u) {
            let t1 = min(tx, t_out);
            // The nearest of the brick's surfaces.
            var met = MovingMet(-1.0, false, 0u, vec2<f32>(0.0));
            var met_page = 0u;
            var pg = page;
            for (var c = 0u; c < MOVING_CHAIN; c++) {
                if (pg == 0u) {
                    break;
                }
                let m = moving_brick(pg, a - lo, b, t, t1, eps);
                if (m.t >= 0.0 && (met.t < 0.0 || m.t < met.t)) {
                    met = m;
                    met_page = pg;
                }
                pg = height_word(pg, 16u);
            }
            // The brick's falling water, before that surface.
            let fall = height_word(page, 17u);
            if (fall != 0u) {
                let fm = fall_brick(fall, a - lo, b, t, select(t1, met.t, met.t >= 0.0));
                if (fm.t >= 0.0) {
                    let ph = a + b * fm.t;
                    let voxel = u_water.origin * 64 + clamp(vec3<i32>(floor(ph - b * eps)), bc * 8, bc * 8 + 7);
                    // The face the normal leans to most, for the hit.
                    let face = select(vec3<i32>(0), vec3<i32>(sign(fm.normal)), argmin_mask(-abs(fm.normal)));
                    out.h = Hit(true, fm.t, face, u_water.liquid, 0u, voxel, first.iterations + k, OBJECT_NONE);
                    out.moving = true;
                    out.foam = fm.foam;
                    out.normal = fm.normal;
                    out.curved = true;
                    out.through = max(fm.through, 0.125);
                    return out;
                }
            }
            if (met.t >= 0.0) {
                let ph = a + b * met.t;
                let c = vec2<f32>(f32(met.q & 1u), f32(met.q >> 1u));
                let voxel = u_water.origin * 64 + clamp(vec3<i32>(floor(ph - b * eps)), bc * 8, bc * 8 + 7);
                var normal = vec3<i32>(0, 1, 0);
                let look = moving_look(met_page, met.q, met.f);
                if (met.side) {
                    // By the cell's side, or the brick's where the ray
                    // came into it under the surface.
                    let cl = lo + vec3<f32>(c.x, 0.0, c.y) * MOVING_CELL;
                    normal = moving_face(ph, b, cl, vec3<f32>(MOVING_CELL, 8.0, MOVING_CELL));
                    out.normal = vec3<f32>(normal);
                } else {
                    out.normal = normalize(vec3<f32>(-look.x, 1.0, -look.y));
                    out.curved = true;
                }
                out.h = Hit(true, met.t, normal, u_water.liquid, 0u, voxel, first.iterations + k, OBJECT_NONE);
                out.moving = true;
                out.foam = look.z;
                return out;
            }
        }
        t = tx + eps;
    }
    // No water before the ground: a sheet of water covers it where it
    // stands a little over the surface of a wet cell (MOVING_DRAPE).
    let tf = first.t - MOVING_FILM / vpm;
    if (!first.hit || first.level != 0u || first.object != OBJECT_NONE || tf <= 0.0
        || (materials[first.material].flags & FLAG_LIQUID) != 0u) {
        return out;
    }
    let pe = a + b * tf;
    if (any(pe < vec3<f32>(u_water.box_lo))
        || any(pe >= vec3<f32>(u_water.box_hi) + vec3<f32>(0.0, MOVING_DRAPE_MAX, 0.0))) {
        return out;
    }
    // The brick of the point, then the one under it.
    for (var j = 0u; j < 2u; j++) {
        let bc = vec3<i32>(floor(pe - vec3<f32>(0.0, f32(j) * MOVING_DRAPE_MAX, 0.0))) >> vec3<u32>(3u);
        if (j == 1u && bc.y == (i32(floor(pe.y)) >> 3u)) {
            break;
        }
        let table = water_table(bc >> vec3<u32>(3u));
        if (table == 0u) {
            continue;
        }
        let lb = vec3<u32>(bc & vec3<i32>(7));
        var pg = water_store[u_water.table_base + (table - 1u) * 512u + lb.x + lb.y * 8u + lb.z * 64u];
        let pl = pe - vec3<f32>(bc * 8);
        let c = clamp(floor(pl.xz / MOVING_CELL), vec2<f32>(0.0), vec2<f32>(1.0));
        let q = u32(c.x) + 2u * u32(c.y);
        let f = clamp(pl.xz / MOVING_CELL - c, vec2<f32>(0.0), vec2<f32>(1.0));
        for (var n = 0u; n < MOVING_CHAIN; n++) {
            if (pg == 0u) {
                break;
            }
            if (((height_word(pg, 15u) >> q) & 1u) != 0u) {
                let k = q + (q >> 1u);
                let h = vec4<f32>(moving_corner(pg, k), moving_corner(pg, k + 1u), moving_corner(pg, k + 3u),
                    moving_corner(pg, k + 4u));
                let look = moving_look(pg, q, f);
                let over = pl.y - wave_patch(h, f);
                let floor_y = f32(bitcast<i32>(height_word(pg, 14u) << (24u - 8u * q)) >> 24u);
                let drape = min(MOVING_DRAPE + MOVING_DRAPE_SLOPE * length(look.xy), MOVING_DRAPE_MAX);
                if (pl.y >= floor_y && over <= drape) {
                    out.h = Hit(true, tf, vec3<i32>(0, 1, 0), u_water.liquid, 0u,
                        u_water.origin * 64 + vec3<i32>(floor(pe)), first.iterations, OBJECT_NONE);
                    out.moving = true;
                    // The sheet thins out up the bump: its foam with it,
                    // so where it ends does not show.
                    out.foam = look.z * (1.0 - clamp(over / drape, 0.0, 1.0));
                    out.normal = normalize(vec3<f32>(-look.x, 1.0, -look.y));
                    out.curved = true;
                    return out;
                }
            }
            pg = height_word(pg, 16u);
        }
    }
    return out;
}
