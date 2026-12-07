// spray_box.wgsl: what the spray pass's kernels share (included by
// spray.wgsl and flame_column.wgsl): the pass's uniform, a box's pixel
// rectangle on screen and a pixel's ray against a turned box.

#include "common.wgsl"
#include "frame.wgsl"

// Rust twin: passes::spray::SprayUniform (64 bytes).
struct SprayUniform {
    // Absolute level 0 voxel of the CPU points' frame origin.
    origin: vec3<i32>,
    // CPU points this frame.
    count: u32,
    // The liquid's foam colour (linear).
    foam: vec3<f32>,
    // Lights in `flame_lights`, every level (0: no flames).
    flame_lights: u32,
    // Flame units a frame may expect to draw (flame_list.wgsl
    // `flame_expected`) and the sparks per light (`[fire] sparks`).
    flame_budget: u32,
    flame_sparks: u32,
    // The flicker step (presentation seconds times `flicker_hz`).
    flame_step: u32,
    // Whole spark lives elapsed and the fraction of the current one
    // (presentation seconds over flames::SPARK_LIFE_S).
    spark_life: u32,
    spark_t: f32,
    // 1 when flame_list.wgsl culls the lights behind the depth (a fire
    // big enough to pay for the depth tiles).
    flame_hide: u32,
    // Flame unit slots: the budget and a quarter (the units drawn vary
    // round what was expected).
    flame_slots: u32,
    // The share of the sparks that fly (`[fire] spark_share`).
    spark_share: f32,
}

// Largest box splat edge, pixels (a closer box is not drawn).
const BOX_MAX_PIXELS: i32 = 128;

struct Splat {
    // Pixel rectangle (inclusive).
    lo: vec2<i32>,
    hi: vec2<i32>,
    // Distance to the camera.
    dist: f32,
    visible: bool,
}

// `v` turned by unit quaternion `q`.
fn quat_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

// Where the ray from local origin `o` along local `d` enters the box of
// half extents `h` centred on the origin: (distance, local normal);
// distance < 0 when it misses or starts inside.
fn ray_box(o: vec3<f32>, d: vec3<f32>, h: vec3<f32>) -> vec4<f32> {
    let dd = select(d, vec3<f32>(1e-12), abs(d) < vec3<f32>(1e-12));
    let inv = 1.0 / dd;
    let t0 = (-h - o) * inv;
    let t1 = (h - o) * inv;
    let tmin = min(t0, t1);
    let tmax = max(t0, t1);
    let tn = max(max(tmin.x, tmin.y), tmin.z);
    let tf = min(min(tmax.x, tmax.y), tmax.z);
    if (tn > tf || tn <= 0.0) {
        return vec4<f32>(-1.0, 0.0, 0.0, 0.0);
    }
    var n = vec3<f32>(0.0);
    if (tn == tmin.x) {
        n.x = -sign(dd.x);
    } else if (tn == tmin.y) {
        n.y = -sign(dd.y);
    } else {
        n.z = -sign(dd.z);
    }
    return vec4<f32>(tn, n);
}

// The pixel rectangle of a box at camera-relative `p` with bounding
// radius `r` (metres): the largest of the sphere's three axis
// projections plus a pixel; not drawn past BOX_MAX_PIXELS.
fn box_rect(p: vec3<f32>, r: f32) -> Splat {
    var s = Splat(vec2<i32>(0), vec2<i32>(-1), 0.0, false);
    let c = u_camera.view_proj * vec4<f32>(p, 1.0);
    if (c.w <= u_camera.near) {
        return s;
    }
    let size = vec2<f32>(u_frame.internal_size);
    let px = clip_to_uv(c) * size;
    var rad = 0.5;
    for (var a = 0u; a < 3u; a++) {
        var o = vec3<f32>(0.0);
        o[a] = r;
        let ca = u_camera.view_proj * vec4<f32>(p + o, 1.0);
        rad = max(rad, length(clip_to_uv(ca) * size - px));
    }
    rad += 1.0;
    if (rad > f32(BOX_MAX_PIXELS) * 0.5) {
        return s;
    }
    s.lo = max(vec2<i32>(floor(px - vec2<f32>(rad))), vec2<i32>(0));
    s.hi = min(vec2<i32>(floor(px + vec2<f32>(rad - 1e-3))), vec2<i32>(size) - vec2<i32>(1));
    s.dist = length(p);
    s.visible = all(s.lo <= s.hi);
    return s;
}

// Pixels in `s`'s rectangle.
fn rect_pixels(s: Splat) -> u32 {
    let span = s.hi - s.lo + vec2<i32>(1);
    return u32(span.x * span.y);
}

// Pixel `k` of `s`'s rectangle, row by row.
fn rect_pixel(s: Splat, k: u32) -> vec2<i32> {
    let w = u32(s.hi.x - s.lo.x + 1);
    return s.lo + vec2<i32>(i32(k % w), i32(k / w));
}

// Where pixel `px`'s ray meets the box of half extents `h` at
// camera-relative `p` turned by `q`: (distance, world normal); distance
// < 0 on a miss.
fn box_hit(p: vec3<f32>, q: vec4<f32>, h: vec3<f32>, px: vec2<i32>) -> vec4<f32> {
    let inv = vec4<f32>(-q.xyz, q.w);
    let d = quat_rotate(inv, camera_ray_dir(vec2<u32>(px)));
    let o = quat_rotate(inv, -p);
    let hit = ray_box(o, d, h);
    if (hit.x < 0.0) {
        return hit;
    }
    return vec4<f32>(hit.x, quat_rotate(q, hit.yzw));
}
