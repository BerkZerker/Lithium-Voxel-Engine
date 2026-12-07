// spray_water.wgsl: the spray pass's kernels for the water's GPU drops
// (included by spray.wgsl, water.md "Spray, white rings, finer edges and
// waves").
// water_spray.wgsl lists the drops in view; here each is a voxel, an
// axis-aligned cube of its edge (all water is rendered as voxels, no flat
// sprites): `water_light` lights it as `light` does
// a box (the sun with one shadow ray, the sky and a ground bounce
// estimate), `water_splat` and `water_resolve` splat it one workgroup
// per drop (a ray-box test per pixel) into the spray buffers, its index
// word `WATER_DROP_BASE + slot + 1` (its ring slot) with the face's sun and sky shares, as
// a box's. All three are dispatched indirectly from the list's count.

// Rust twin: passes::spray::water::WaterSpray::draw (DrawList in
// water_spray.wgsl, which writes it): per drop its render-relative
// centre (f32 bits) and its foam | edge in 1/32 voxels << 8 | ring slot
// << 16.
struct WaterDrawList {
    count: u32,
    _p0: u32,
    _p1: u32,
    _p2: u32,
    items: array<vec4<u32>>,
}

@group(2) @binding(6) var<storage, read> water_draw: WaterDrawList;

// Colour slot of the first drop (Rust: passes::spray::DROP_BASE) and
// the drops listed at most (Rust: passes::spray::water::WATER_SPRAY_MAX;
// draw_args clamps the list's count to the ring's slots).
const WATER_DROP_BASE: u32 = 4352u;
const WATER_DROP_CAP: u32 = 40960u;

// Render-relative centre of listed drop `k` (metres).
fn water_drop_centre(k: u32) -> vec3<f32> {
    let e = water_draw.items[k];
    return bitcast<vec3<f32>>(e.xyz);
}

// The ring slot of listed drop `k` (the draw list's order changes run to
// run; the slot does not).
fn water_drop_slot(k: u32) -> u32 {
    return water_draw.items[k].w >> 16u;
}

// Half the edge of listed drop `k` (metres).
fn water_drop_half(k: u32) -> f32 {
    let e = water_draw.items[k];
    return f32((e.w >> 8u) & 0xFFu) / 64.0 / u_world.levels[0].voxels_per_m;
}

// The pixel rectangle of a drop at camera-relative `p` of half edge `h`.
fn water_drop_splat(p: vec3<f32>, h: f32) -> Splat {
    return box_rect(p, h * 1.7320508);
}

fn water_drops() -> u32 {
    return min(water_draw.count, WATER_DROP_CAP);
}

// One thread per listed drop.
@compute @workgroup_size(WG)
fn water_light(@builtin(global_invocation_id) gid: vec3<u32>) {
    let k = gid.x;
    if (k >= water_drops()) {
        return;
    }
    let at = 2u * (WATER_DROP_BASE + water_drop_slot(k));
    let c = water_drop_centre(k);
    let s = water_drop_splat(c - u_camera.position, water_drop_half(k));
    if (!s.visible) {
        spray_color[at] = vec4<f32>(0.0, 0.0, 0.0, -1.0);
        return;
    }
    let sun = u_frame.sun_dir;
    var vis = 0.0;
    if (sun.y > 0.0) {
        let h = trace(c, sun, 0.0, SPRAY_SHADOW_DISTANCE, 0u);
        vis = select(1.0, 0.0, h.hit);
    }
    let foam = f32(water_draw.items[k].w & 0xFFu) / 255.0;
    let albedo = u_spray.foam * (0.6 + 0.4 * foam);
    let sunlight = u_frame.sun_color * (u_frame.sun_intensity * vis);
    let sky = sky_ambient(vec3<f32>(0.0, 1.0, 0.0));
    let bounce = u_frame.sun_color * (u_frame.sun_intensity * max(sun.y, 0.0) * BOUNCE_ALBEDO);
    spray_color[at] = vec4<f32>(albedo * sunlight, s.dist);
    spray_color[at + 1u] = vec4<f32>(albedo * (sky + bounce), 0.0);
}

// One workgroup per listed drop.
@compute @workgroup_size(WG)
fn water_splat(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let k = wid.x;
    if (k >= water_drops() || spray_color[2u * (WATER_DROP_BASE + water_drop_slot(k))].a < 0.0) {
        return;
    }
    let p = water_drop_centre(k) - u_camera.position;
    let h = vec3<f32>(water_drop_half(k));
    let s = water_drop_splat(p, h.x);
    let w = i32(u_frame.internal_size.x);
    let span = s.hi - s.lo + vec2<i32>(1);
    let n = u32(span.x * span.y);
    for (var j = lid; j < n; j += WG) {
        let px = s.lo + vec2<i32>(i32(j % u32(span.x)), i32(j / u32(span.x)));
        let hit = ray_box(-p, camera_ray_dir(vec2<u32>(px)), h);
        if (hit.x < 0.0) {
            continue;
        }
        let depth = textureLoad(gbuffer_depth, px, 0).x;
        if (hit.x < depth) {
            atomicMax(&spray_depth[u32(px.x + px.y * w)], ~bitcast<u32>(hit.x));
        }
    }
}

// One workgroup per listed drop.
@compute @workgroup_size(WG)
fn water_resolve(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let k = wid.x;
    if (k >= water_drops() || spray_color[2u * (WATER_DROP_BASE + water_drop_slot(k))].a < 0.0) {
        return;
    }
    let p = water_drop_centre(k) - u_camera.position;
    let h = vec3<f32>(water_drop_half(k));
    let s = water_drop_splat(p, h.x);
    let sun = u_frame.sun_dir;
    let w = i32(u_frame.internal_size.x);
    let span = s.hi - s.lo + vec2<i32>(1);
    let n = u32(span.x * span.y);
    for (var j = lid; j < n; j += WG) {
        let px = s.lo + vec2<i32>(i32(j % u32(span.x)), i32(j / u32(span.x)));
        let hit = ray_box(-p, camera_ray_dir(vec2<u32>(px)), h);
        if (hit.x < 0.0) {
            continue;
        }
        let at = u32(px.x + px.y * w);
        // As `resolve`: a tolerance, the two pipelines may round the
        // hit differently.
        let best = bitcast<f32>(~atomicLoad(&spray_depth[at]));
        if (abs(best - hit.x) <= hit.x * 1e-5) {
            let nrm = hit.yzw;
            let ndl = max(dot(nrm, sun), 0.0);
            let amb = 0.35 + 0.65 * (nrm.y * 0.5 + 0.5);
            atomicMax(&spray_index[at], spray_word(WATER_DROP_BASE + water_drop_slot(k), ndl, amb));
        }
    }
}
