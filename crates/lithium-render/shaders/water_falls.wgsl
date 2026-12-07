// water_falls.wgsl: falling water (water.md "Drawing columns and
// streams", "Falling water's look"; water-math §29). Included by
// primary.wgsl after water_surface.wgsl (the grid) and before
// water_moving.wgsl, whose walk calls fall_brick in a brick whose height
// page names a fall page.
//
// A fall stream's water flies a parabola. Each tick the simulation cuts
// the part of the arc that carries water into pieces short enough to be
// straight and gives every brick a piece reaches into a segment (Rust
// twin: lithium_core::water::FallPage, built by lithium-sim's
// water/core/sheets.rs, uploaded by lithium_render::water::WaterGpu): a
// slab as wide as the stream across its direction and as thick as its
// water at each end, from the arc outward, its ends cut square to the
// arc so consecutive pieces join; a stream falling straight down is a
// round rod. A primary ray meets the nearest piece of the brick (a
// convex shape: the last plane it comes in by before the first it goes
// out by). A slab's wide faces take the arc's own normal there, so a
// fall shades as one curved sheet. Streaks ride with the water: a
// segment carries the water's flight time at its two ends, and the
// pattern's coordinate is that time less the clock.
//
// CPU twin of fall_segment: lithium_core::water::walk
// (FallSegment::meet, which the pick uses too), tested against a marched
// ray in lithium_render::water::falls_walk.

// FALL_PAGE_WORDS words a page (lithium_core::water::FallPage): per
// segment five words (its end points, six i16 in 1 / FALL_FIX voxel from
// the brick's low corner: p0.x p0.y, p0.z p1.x, p1.y p1.z; half width
// (6 bits, 1 / FALL_RADIUS_FIX voxel; 0 is no segment), thickness at p0
// and at p1 (6 bits each, 1 / FALL_THICK_FIX voxel), foam (6 bits),
// stream hash (7) and whether it is round (1); the flight times at p0
// and p1, u16 in 1 / FALL_TIME_FIX s), then the brick's next page + 1.
// The pages are in water_store from WATER_FALLS_AT (water_surface.wgsl).

// Rust: lithium_core::water::{FALL_PAGE_WORDS, FALL_SEGMENTS,
// FALL_SEGMENT_WORDS, FALL_FIX, FALL_RADIUS_FIX, FALL_THICK_FIX,
// FALL_TIME_FIX}.
const FALL_PAGE_WORDS: u32 = 21u;
const FALL_SEGMENTS: u32 = 4u;
const FALL_SEGMENT_WORDS: u32 = 5u;
const FALL_FIX: f32 = 16.0;
const FALL_RADIUS_FIX: f32 = 8.0;
const FALL_THICK_FIX: f32 = 4.0;
const FALL_TIME_FIX: f32 = 512.0;
// Most pages of one brick the walk looks at.
const FALL_CHAIN: u32 = 12u;
// Falling water is streaked (Rust: WATER_FLAG_FALL_STREAKS).
const WATER_FLAG_FALL_STREAKS: u32 = 32u;
// Voxels across a fall one streak is wide.
const FALL_LANE: f32 = 2.0;
// How far before its stretch a ray may meet a piece (a meeting on the
// face between two bricks belongs to one of them), in `t`.
const FALL_EPS: f32 = 1e-3;
// How far a piece's ends reach past its end points, voxels: consecutive
// pieces lap, so the rounding of their shared end leaves no crack.
const FALL_LAP: f32 = 0.05;
// No plane this far along a ray.
const FALL_FAR: f32 = 1e30;

// What a ray met of a brick's falling water: where along the ray (under
// 0: nothing), the surface's normal there, its foam (0..1) and how far
// the ray runs through the piece (voxels).
struct FallMet {
    t: f32,
    normal: vec3<f32>,
    foam: f32,
    through: f32,
}

// A uniform 0..1 from hash `h`.
fn water_unit(h: u32) -> f32 {
    return f32(h >> 8u) / 16777216.0;
}

fn fall_i16(w: u32) -> f32 {
    return f32(bitcast<i32>(w << 16u) >> 16u) / FALL_FIX;
}

// The foam of falling water of stream hash `stream` and foam `foam`
// (0..1), `across` voxels from its middle, whose water has flown `flown`
// seconds: streaks FALL_LANE voxels wide, white or clear (down to
// `fall_clear`), each `fall_streak_s` seconds of water long (so longer
// where the water falls faster), riding down with the water.
fn fall_foam(stream: u32, foam: f32, across: f32, flown: f32) -> f32 {
    if ((u_water.flags & WATER_FLAG_FALL_STREAKS) == 0u) {
        return foam;
    }
    let lane = i32(floor(across / FALL_LANE));
    let h = hash3i(vec3<i32>(i32(stream), lane, 0));
    let life = max(u_water.fall_streak_s, 1e-3);
    // The water's own clock: the same for a drop all the way down.
    let poured = flown - u_water.wave_time + 97.0 * water_unit(h);
    let band = i32(floor(poured / (life * (0.75 + 0.5 * water_unit(pcg_hash(h))))));
    let r = water_unit(hash3i(vec3<i32>(i32(stream), lane, band)));
    // Two in three bands white, the rest clear, a few between.
    let white = select(select(0.5 * (1.0 + u_water.fall_clear), u_water.fall_clear, r < 0.22), 1.0, r >= 0.33);
    return min(foam, white);
}

// The stretch (enter, exit) of a ray's `t` on the inside of a plane, where
// `num + den t <= 0`.
fn fall_half(num: f32, den: f32) -> vec2<f32> {
    if (abs(den) < 1e-9) {
        return select(vec2<f32>(-FALL_FAR, FALL_FAR), vec2<f32>(FALL_FAR, -FALL_FAR), num > 0.0);
    }
    let t = -num / den;
    return select(vec2<f32>(-FALL_FAR, t), vec2<f32>(t, FALL_FAR), den < 0.0);
}

// `v` as a unit vector, `other` when it is next to nothing or points against
// it (a piece that starts at rest, or turns back on itself).
fn fall_unit(v: vec3<f32>, other: vec3<f32>) -> vec3<f32> {
    if (dot(v, other) < 1e-3) {
        return other;
    }
    return normalize(v);
}

// Segment `i` of fall page `page` met by the ray `a + b t` (voxels from
// the brick's low corner) from `t0` to `t1`.
fn fall_segment(page: u32, i: u32, a: vec3<f32>, b: vec3<f32>, t0: f32, t1: f32) -> FallMet {
    var out = FallMet(-1.0, vec3<f32>(0.0, 1.0, 0.0), 0.0, 0.0);
    let at = WATER_FALLS_AT + (page - 1u) * FALL_PAGE_WORDS + i * FALL_SEGMENT_WORDS;
    let look = water_store[at + 3u];
    if ((look & 0x3Fu) == 0u) {
        return out;
    }
    let w0 = water_store[at];
    let w1 = water_store[at + 1u];
    let w2 = water_store[at + 2u];
    let w4 = water_store[at + 4u];
    let p0 = vec3<f32>(fall_i16(w0), fall_i16(w0 >> 16u), fall_i16(w1));
    let p1 = vec3<f32>(fall_i16(w1 >> 16u), fall_i16(w2), fall_i16(w2 >> 16u));
    let ra = f32(look & 0x3Fu) / FALL_RADIUS_FIX;
    let d0 = f32((look >> 6u) & 0x3Fu) / FALL_THICK_FIX;
    let d1 = f32((look >> 12u) & 0x3Fu) / FALL_THICK_FIX;
    let flown0 = f32(w4 & 0xFFFFu) / FALL_TIME_FIX;
    let flown1 = f32(w4 >> 16u) / FALL_TIME_FIX;
    let len = length(p1 - p0);
    if (len < 1e-3) {
        return out;
    }
    // The piece's frame: along it, across it and level, and outward (the
    // side the arc bends away from).
    let u = (p1 - p0) / len;
    let level = vec3<f32>(-u.z, 0.0, u.x);
    let flat = length(level);
    var e1 = vec3<f32>(1.0, 0.0, 0.0);
    if (flat > 1e-3) {
        e1 = level / flat;
    }
    let e2 = cross(e1, u);
    // The arc's direction at the piece's two ends: the chord is its
    // velocity at the middle time, and gravity turns it by `turn` (as a
    // share of that speed) over half the piece.
    let span = flown1 - flown0;
    let turn = 0.5 * u_water.fall_gravity * span * span / len;
    let up = vec3<f32>(0.0, turn, 0.0);
    let dir0 = fall_unit(u + up, u);
    let dir1 = fall_unit(u - up, u);
    let q = a - p0;
    let os = dot(q, u);
    let ds = dot(b, u);
    let o1 = dot(q, e1);
    let c1 = dot(b, e1);
    let o2 = dot(q, e2);
    let c2 = dot(b, e2);
    // The ray's stretch inside the piece and the face it comes in by: 0
    // a round piece's side, 1 a slab's inner face, 2 its outer, 3 and 4
    // its sides, 5 and 6 the ends.
    var tn = -FALL_FAR;
    var tf = FALL_FAR;
    var face = 0u;
    var r: vec2<f32>;
    if ((look >> 31u) != 0u) {
        let qa = c1 * c1 + c2 * c2;
        let qb = o1 * c1 + o2 * c2;
        let qc = o1 * o1 + o2 * o2 - ra * ra;
        let disc = qb * qb - qa * qc;
        if (qa < 1e-12) {
            if (qc > 0.0) {
                return out;
            }
        } else {
            if (disc < 0.0) {
                return out;
            }
            let root = sqrt(disc);
            tn = (-qb - root) / qa;
            tf = (-qb + root) / qa;
        }
    } else {
        // The inner face: the chord.
        r = fall_half(-o2, -c2);
        tn = r.x;
        tf = r.y;
        face = 1u;
        // The outer face: through the ends' outer edges, each its
        // thickness out from its point, square to the arc there.
        let edge0 = cross(e1, dir0) * d0;
        let edge1 = u * len + cross(e1, dir1) * d1;
        let outer = normalize(cross(e1, edge1 - edge0));
        r = fall_half(dot(q - edge0, outer), dot(b, outer));
        if (r.x > tn) {
            tn = r.x;
            face = 2u;
        }
        tf = min(tf, r.y);
        r = fall_half(-o1 - ra, -c1);
        if (r.x > tn) {
            tn = r.x;
            face = 3u;
        }
        tf = min(tf, r.y);
        r = fall_half(o1 - ra, c1);
        if (r.x > tn) {
            tn = r.x;
            face = 4u;
        }
        tf = min(tf, r.y);
    }
    // The ends, square to the arc: consecutive pieces share theirs.
    r = fall_half(-dot(q, dir0) - FALL_LAP, -dot(b, dir0));
    if (r.x > tn) {
        tn = r.x;
        face = 5u;
    }
    tf = min(tf, r.y);
    r = fall_half(dot(q - u * len, dir1) - FALL_LAP, dot(b, dir1));
    if (r.x > tn) {
        tn = r.x;
        face = 6u;
    }
    tf = min(tf, r.y);
    if (tn > tf || tn < t0 - FALL_EPS || tn > t1) {
        return out;
    }
    let s = clamp((os + ds * tn) / len, 0.0, 1.0);
    // A slab's wide faces shade by the arc's own direction there, so the
    // pieces of a fall read as one curve.
    let bent = cross(e1, fall_unit(u + up * (1.0 - 2.0 * s), u));
    var n = bent;
    switch face {
        case 0u: { n = normalize(e1 * (o1 + c1 * tn) + e2 * (o2 + c2 * tn)); }
        case 1u: { n = -bent; }
        case 3u: { n = -e1; }
        case 4u: { n = e1; }
        case 5u: { n = -dir0; }
        case 6u: { n = dir1; }
        default: {}
    }
    out.t = tn;
    out.normal = n;
    out.through = (tf - tn) * length(b);
    out.foam = fall_foam((look >> 24u) & 0x7Fu, f32((look >> 18u) & 0x3Fu) / 63.0, o1 + c1 * tn, mix(flown0, flown1, s));
    return out;
}

// The nearest falling water of the brick whose first fall page is `page`
// (+ 1) on the ray `a + b t` (voxels from the brick's low corner) from
// `t0` to `t1`, both inside the brick.
fn fall_brick(page: u32, a: vec3<f32>, b: vec3<f32>, t0: f32, t1: f32) -> FallMet {
    var out = FallMet(-1.0, vec3<f32>(0.0, 1.0, 0.0), 0.0, 0.0);
    var pg = page;
    for (var c = 0u; c < FALL_CHAIN; c++) {
        if (pg == 0u) {
            break;
        }
        for (var i = 0u; i < FALL_SEGMENTS; i++) {
            let m = fall_segment(pg, i, a, b, t0, t1);
            if (m.t >= 0.0 && (out.t < 0.0 || m.t < out.t)) {
                out = m;
            }
        }
        pg = water_store[WATER_FALLS_AT + (pg - 1u) * FALL_PAGE_WORDS + FALL_PAGE_WORDS - 1u];
    }
    return out;
}
