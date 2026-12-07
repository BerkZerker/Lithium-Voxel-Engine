// foliage.wgsl: what the tracers know of moving foliage (included by
// trace.wgsl and light_build.wgsl; needs world.wgsl): the sway's
// displacement at a voxel (motion vectors) and the mapping between a
// voxel's rest place and where it is shown (for the light pages). The
// mirror itself is rewritten swayed by sway_rewrite.wgsl.

// ---- foliage sway (Rust: lithium_core::sway) ----
// The tracers walk the mirror as it is: sway_rewrite.wgsl rewrites the
// pool bricks of levels 0 and 1 that may show swayed voxels each frame.
// These helpers give the displacement at a voxel.

// The sway field of the brick column of level `li` holding level-local
// brick min `bmin` (Rust: World::sway_column, SwayColumn).
struct SwayBrick {
    // Packed amplitudes at its centre column (blade x, z, tree x, z).
    amps: u32,
    // Ground, level-local voxel y.
    ground: i32,
}

fn sway_brick(li: u32, bmin: vec3<i32>) -> SwayBrick {
    let f = sway_field[sway_column_index(li, bmin.x >> 3u, bmin.z >> 3u)];
    let g = f.x;
    return SwayBrick(f.y, bitcast<i32>(g));
}

// sway_brick from last frame's field (the primary pass's motion vectors).
fn sway_brick_prev(li: u32, bmin: vec3<i32>) -> SwayBrick {
    let f = sway_field_prev[sway_column_index(li, bmin.x >> 3u, bmin.z >> 3u)];
    let g = f.x;
    return SwayBrick(f.y, bitcast<i32>(g));
}

// How far (metres, render-relative axes) voxel `v` (absolute, level
// `li`) of material `material`, of object `object`, shows moved since
// last frame through the sway (the mirror's foliage bricks are rewritten
// swayed, sway_rewrite.wgsl): its displacement now minus last frame's; zero for still voxels and while the sway is off.
fn sway_motion(li: u32, v: vec3<i32>, material: u32, object: u32) -> vec3<f32> {
    if (object != OBJECT_NONE || !sway_moves(li, v)) {
        return vec3<f32>(0.0);
    }
    let c = sway_class(material);
    if (c == 0u) {
        return vec3<f32>(0.0);
    }
    let l = u_world.levels[li];
    let lv = v - l.origin_chunk * CHUNK_SIZE;
    let bmin = lv & vec3<i32>(~7);
    let u = sway_disp(c, li, sway_brick(li, bmin), lv.y);
    let up = sway_disp(c, li, sway_brick_prev(li, bmin), lv.y);
    var d = u - up;
    // Leaves also flutter a voxel either way of their tree's bend
    // (sway_shifts), by phase class.
    let sc = sway_source_class(material);
    if (li == 0u && sc >= 3u) {
        let f = sway_flutter(u_sway, v.x >> 3u, v.z >> 3u)
            - sway_flutter_at(u_sway.flutter_amp_prev, u_sway.flutter_phase_prev, u_sway.flutter_seed, v.x >> 3u, v.z >> 3u);
        d += select(1, -1, sc == 4u) * f * sway_flutter_axis(u_sway);
    }
    return vec3<f32>(f32(d.x), 0.0, f32(d.y)) / l.voxels_per_m;
}

// Whether the sway may have rewritten voxel `v` (absolute, level `li`):
// it is on, the level sways and the brick is a pool brick (only those
// are rewritten, sway_rewrite.wgsl).
fn sway_moves(li: u32, v: vec3<i32>) -> bool {
    if ((u_sway.flags & SWAY_FLAG_ON) == 0u || li >= SWAY_LEVELS) {
        return false;
    }
    let bref = brick_ref_at(li, v);
    return bref != REF_EMPTY && (bref & REF_UNIFORM_FLAG) == 0u;
}

// Sway class of material `m` as the rewrite moves it: 1 blade, 2 tree,
// 3 leaves of one flutter phase, 4 of the other, 0 none (Rust:
// SwayClass::of_flags; sway_rewrite.wgsl sway_class).
fn sway_source_class(m: u32) -> u32 {
    let c = sway_class(m);
    if (c != 2u) {
        return c;
    }
    let w = m >> 5u;
    let bit = m & 31u;
    let fa = (u_world.sway_flutter[w >> 2u][w & 3u] >> bit) & 1u;
    let fb = (u_world.sway_flutter_b[w >> 2u][w & 3u] >> bit) & 1u;
    return select(select(2u, 3u, fa != 0u), 4u, fb != 0u);
}

// How far (level voxels, x and z) the rewrite moves a voxel of each
// source class (sway_source_class, 1 to 4 at index 0 to 3) at absolute
// voxel `v` of level `li` < 2: its brick column's displacement, plus or
// minus the column's leaf flutter for leaves (sway_rewrite.wgsl
// `rewrite`).
fn sway_shifts(li: u32, v: vec3<i32>) -> array<vec2<i32>, 4> {
    let lv = v - u_world.levels[li].origin_chunk * CHUNK_SIZE;
    let s = sway_brick(li, lv & vec3<i32>(~7));
    let tree = sway_disp(2u, li, s, lv.y);
    var f = vec2<i32>(0);
    if (li == 0u) {
        f = sway_flutter_axis(u_sway) * sway_flutter(u_sway, v.x >> 3u, v.z >> 3u);
    }
    let r = vec2<i32>(7);
    return array<vec2<i32>, 4>(sway_disp(1u, li, s, lv.y), tree, clamp(tree + f, -r, r), clamp(tree - f, -r, r));
}

// The sway voxel the mirror shows `shifts` away from rest voxel `r`
// (absolute, level `li`; sway_shifts at `r`) for the first class whose
// voxel lies there (`m`: the mirror's material at `r`), with its place;
// material 0 if none does (a voxel lost under another source, or none).
struct SwayShown {
    voxel: vec3<i32>,
    material: u32,
}

fn sway_shown(li: u32, r: vec3<i32>, m: u32, shifts: array<vec2<i32>, 4>) -> SwayShown {
    for (var c = 1u; c <= 4u; c++) {
        let u = shifts[c - 1u];
        var s = m;
        if (any(u != vec2<i32>(0))) {
            s = material_at(li, r + vec3<i32>(u.x, 0, u.y));
        }
        if (s != 0u && sway_source_class(s) == c) {
            return SwayShown(r + vec3<i32>(u.x, 0, u.y), s);
        }
    }
    return SwayShown(r, 0u);
}

// Where the sway shows rest voxel `r` (absolute, level `li`) this frame:
// `r` moved by its own column's shift for the class whose voxel the mirror holds there (light_sway.wgsl looks up the other way); `r`
// itself for still voxels, while the sway is off, and for a voxel lost
// under another source. The light pages trace a swaying face's samples
// from where it is.
fn sway_shown_voxel(li: u32, r: vec3<i32>) -> vec3<i32> {
    if ((u_sway.flags & SWAY_FLAG_ON) == 0u || li >= SWAY_LEVELS) {
        return r;
    }
    let bref = brick_ref_at(li, r);
    if (bref == REF_EMPTY || (bref & REF_UNIFORM_FLAG) != 0u) {
        return r;
    }
    let q = r & vec3<i32>(7);
    let i = u32(q.x + q.y * 8 + q.z * 64);
    let m = brick_material(bref, i);
    if (m != 0u && sway_source_class(m) == 0u) {
        return r;
    }
    return sway_shown(li, r, m, sway_shifts(li, r)).voxel;
}

// Byte `shift / 8` of packed amplitudes `w`, sign-extended (Rust:
// sway::amplitude_byte).
fn sway_byte(w: u32, shift: u32) -> i32 {
    return bitcast<i32>(w << (24u - shift)) >> 24u;
}

// Displacement (level `lod` voxels, x and z) of sway class `kind` (1
// blade, 2 tree) at level-local voxel height `y` in the brick column of
// field `s` (Rust: SwayParams::displacement; integer, bit for bit).
fn sway_disp(kind: u32, lod: u32, s: SwayBrick, y: i32) -> vec2<i32> {
    let p = u_sway;
    var shift = 0u;
    var r = p.blade_height_r;
    var top = p.blade_height_q6;
    var mx = p.blade_max;
    var curve = p.blade_curve;
    if (kind == 2u) {
        shift = 16u;
        r = p.tree_height_r;
        top = p.tree_height_q6;
        mx = p.tree_max;
        curve = p.tree_curve;
    }
    if (lod == 1u) {
        // Level 1's own profile height.
        r = select(p.blade_height1_r, p.tree_height1_r, kind == 2u);
        top = select(p.blade_height1_q6, p.tree_height1_q6, kind == 2u);
    }
    let ax = sway_byte(s.amps, shift) * 64;
    let az = sway_byte(s.amps, shift + 8u) * 64;
    let h0 = clamp(y - s.ground, 0, 16384) << (6u + lod);
    let hn = (min(h0, top) * r) >> 16u;
    let wq = select(hn, (hn * hn) >> 12u, curve != 0u);
    let half = 1 << (21u + lod);
    // No further than the height above the ground (each voxel within a
    // voxel of the one below).
    let m = min((mx + (1 << lod) - 1) >> lod, max(y - s.ground, 0));
    let sh = 22u + lod;
    return clamp(vec2<i32>((ax * wq + half) >> sh, (az * wq + half) >> sh), vec2<i32>(-m), vec2<i32>(m));
}

// Sway class of material `m`: 1 blade, 2 tree, 0 none (Rust:
// SwayClass::of_flags; the uniform's masks, not the palette).
fn sway_class(m: u32) -> u32 {
    let w = m >> 5u;
    let bit = m & 31u;
    let blade = (u_world.sway_blade[w >> 2u][w & 3u] >> bit) & 1u;
    let tree = (u_world.sway_tree[w >> 2u][w & 3u] >> bit) & 1u;
    return select(tree * 2u, 1u, blade != 0u);
}

// ---- the sway field's integer noise (sway_field.wgsl, and the grass
// shimmer in primary.wgsl; Rust: lithium_core::sway::noise) ----

// common.wgsl wind_hash's top 12 bits (Rust: sway::noise::lattice12;
// frame.wgsl wind_lattice keeps 24).
fn sway_lattice(seed: u32, x: i32, z: i32) -> i32 {
    return i32(wind_hash(seed, x, z) >> 20u);
}

// Q12 smoothstep (Rust: noise::smooth12).
fn sway_smooth(f: i32) -> i32 {
    let f2 = (f * f) >> 12u;
    return (f2 * (3 * 4096 - 2 * f)) >> 12u;
}

// Value noise in [-4096, 4096) (Rust: noise::noise12).
fn sway_noise(seed: u32, cx: i32, cz: i32, fx: i32, fz: i32) -> i32 {
    let sx = sway_smooth(fx);
    let sz = sway_smooth(fz);
    let x1 = cx + 1;
    let z1 = cz + 1;
    let v00 = sway_lattice(seed, cx, cz);
    let v10 = sway_lattice(seed, x1, cz);
    let v01 = sway_lattice(seed, cx, z1);
    let v11 = sway_lattice(seed, x1, z1);
    let a = v00 + (((v10 - v00) * sx) >> 12u);
    let b = v01 + (((v11 - v01) * sx) >> 12u);
    let n = a + (((b - a) * sz) >> 12u);
    return 2 * n - 4096;
}

// One axis of an octave's lattice point: (cell, Q12 fraction) of
// (v - offset) / scale (Rust: the `axis` closure of noise::octave12).
fn sway_axis(v: i32, scale: i32, cell: i32, frac: i32) -> vec2<i32> {
    // Floor division (WGSL `/` truncates towards zero).
    let q = (v - select(0, scale - 1, v < 0)) / scale;
    let r = v - q * scale;
    var f = ((r << 12u) / scale) - frac;
    var n = q - cell;
    if (f < 0) {
        f += 4096;
        n -= 1;
    }
    return vec2<i32>(n, f);
}

// One octave at level 0 voxel column (x, z) (Rust: noise::octave12).
fn sway_octave(seed: u32, x: i32, z: i32, scale: i32, cell: vec2<i32>, frac: vec2<i32>) -> i32 {
    let ax = sway_axis(x, scale, cell.x, frac.x);
    let az = sway_axis(z, scale, cell.y, frac.y);
    return sway_noise(seed, ax.x, az.x, ax.y, az.y);
}

// A class's swing at level 0 column (x, z), Q12 in [-1, 1] (Rust:
// SwayParams::swing_osc): the frame's phase plus the phase noise of
// seed `seed` (one
// turn over its range) plus the brick column's jitter, Q16 turns.
fn sway_swing(seed: u32, x: i32, z: i32, phase: u32, scale: u32, jitter: u32) -> i32 {
    let ph = sway_octave(seed, x, z, i32(scale), vec2<i32>(0), vec2<i32>(0));
    let turn = (phase + (u32(ph + 4096) << 3u) + jitter) & 0xFFFFu;
    let tri = abs(i32(turn) - 32768);
    return 2 * sway_smooth(min(tri >> 3u, 4095)) - 4096;
}

// Grass shimmer beyond u_sway.shimmer_from_cm (Rust: SwayParams::shimmer):
// the albedo of a blade or of turf flagged FLAG_SHIMMER at level 0 column `x` swings with the shimmer's phase,
// each patch of shimmer_cell voxels at its own, by `shimmer` times the
// ramp `w`. Shading only: the composite multiplies albedo after
// denoising, so nothing lags.
fn sway_shimmer(a: vec3<f32>, x: vec2<i32>, w: f32) -> vec3<f32> {
    let p = u_sway;
    // A full turn of phase per patch: far away a pixel covers many voxel
    // columns, and a phase per column would average the shimmer away
    // inside each pixel. Floor division.
    let cell = i32(p.shimmer_cell);
    let q = (x - select(vec2<i32>(0), vec2<i32>(cell - 1), x < vec2<i32>(0))) / cell;
    let jit = u32(sway_lattice(p.jitter_seed, q.x, q.y)) << 4u;
    let osc = f32(sway_swing(p.phase_seed, x.x, x.y, p.shimmer_phase, p.blade_phase_scale, jit)) / 4096.0;
    return clamp(a * (1.0 + f32(p.shimmer) / 4096.0 * w * osc), vec3<f32>(0.0), vec3<f32>(1.0));
}
