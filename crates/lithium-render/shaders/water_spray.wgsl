// water_spray.wgsl: the water's GPU visual spray (water.md "Spray, white
// rings, finer edges and waves"). Drops live only here: `fly` moves every live one
// (gravity and drag on the water's clock), collides it with the
// renderer's bricks (a wall turns its horizontal speed upward, the splash
// run-up; a floor or still water ends it) and lists the ones in view for
// the spray pass (spray_water.wgsl draws them as voxels); `draw_args`
// writes the indirect dispatch sizes; `spawn` writes the frame's new
// drops from the water's events into the ring, and the spray a storm
// blows off the sea's white crests (columns of level 0's wave map sampled
// around the camera, wave_map.wgsl). Presentation only: no drop creates
// water and nothing is read back. 32-bit atomics only (the list's count).
// Bind group 2 (Rust twin: passes::spray::water::WaterSpray).

#include "common.wgsl"
#include "trace.wgsl"
#include "frame.wgsl"
#include "wave_texels.wgsl"

// Rust twin: passes::spray::water::SprayWaterUniform (96 bytes).
struct SprayWaterUniform {
    // Absolute level 0 voxel the drops are measured from.
    anchor: vec3<i32>,
    // Drops spawned this frame.
    spawns: u32,
    // What every live drop moves by as the anchor moved (voxels).
    shift: vec3<i32>,
    // Ring slot of the frame's first spawn.
    head: u32,
    // Water seconds this frame, gravity (voxels per s^2), drag (per s),
    // the run-up's share of the horizontal speed.
    dt: f32,
    gravity: f32,
    drag: f32,
    runup: f32,
    // Spawn groups this frame, the frame's seed.
    groups: u32,
    seed: u32,
    // Drop edge (voxels), drawn at its voxel's centre (1), farthest drawn
    // (metres), ring slots.
    size: f32,
    snap: u32,
    max_distance_m: f32,
    cap: u32,
    // Crest samples this frame (their drops follow the groups' spawns).
    crest: u32,
    _pad: u32,
    // The wind over the sea: direction (x, z, unit), speed (voxels a
    // second), unused.
    wind: vec4<f32>,
}

// Rust twin: passes::spray::water::SpawnGroup (64 bytes).
struct SpawnGroup {
    // Voxels from the anchor (an arc's exit, else the centre), its first
    // drop among the frame's spawns.
    pos: vec3<f32>,
    first: u32,
    // Voxels a water second, its drops.
    vel: vec3<f32>,
    count: u32,
    // KIND_*, voxels across, an arc's water (water seconds after its
    // exit), strength.
    kind: u32,
    width: f32,
    start: f32,
    end: f32,
    strength: f32,
    _p0: u32,
    _p1: u32,
    _p2: u32,
}

// One drop (32 bytes, Rust: water::DROP_BYTES): voxels from the anchor,
// water seconds left (<= 0: none), voxels a water second, foam (bits
// 0-7) and run-ups (bits 8-11).
struct Drop {
    pos: vec3<f32>,
    life: f32,
    vel: vec3<f32>,
    info: u32,
}

// The drops in view (Rust: WaterSpray::draw; read by spray_water.wgsl as
// WaterDrawList): per drop its render-relative centre (f32 bits) and its
// foam | edge in 1/32 voxels << 8 | ring slot << 16 (the slot orders
// drops that tie on depth; the ring is at most 40,960 slots).
struct DrawList {
    count: atomic<u32>,
    _p0: u32,
    _p1: u32,
    _p2: u32,
    items: array<vec4<u32>>,
}

@group(2) @binding(0) var<uniform> u_ws: SprayWaterUniform;
@group(2) @binding(1) var<storage, read_write> drops: array<Drop>;
@group(2) @binding(2) var<storage, read> spawn_groups: array<SpawnGroup>;
@group(2) @binding(3) var<storage, read_write> draw_list: DrawList;
// Indirect dispatch sizes: one workgroup per listed drop (words 0-2), one
// thread per listed drop in workgroups of WG (words 4-6).
@group(2) @binding(4) var<storage, read_write> ws_args: array<u32>;
// The wave maps (Rust: lithium_render::water::WaveMap; level 0's layer).
@group(2) @binding(5) var wave_maps: texture_2d_array<u32>;

override WG: u32 = 64u;

// Spawn kinds (Rust: water::kind_code).
const KIND_ARC: u32 = 0u;
const KIND_LANDING: u32 = 1u;
const KIND_IMPACT: u32 = 2u;
// Longest a drop lives, water seconds (Rust: water::MAX_LIFE_S).
const DROP_LIFE: f32 = 3.0;
// The fastest a drop runs up a wall, voxels a second (4.5 m/s: about a
// metre high, matching an impact crown without launching drops skyward).
const RUNUP_MAX: f32 = 72.0;

// Walls a drop runs up before it is gone.
const RUNUPS_MAX: u32 = 3u;

// The crests' spray (Rust: water::CREST_DROPS): drops a sample throws;
// how far in front of the camera it samples (level 0 columns, nearer
// ones likelier) and how far to each side of the view (radians); the
// how white the water is (wave_map.wgsl's foam) to throw any.
const CREST_DROPS: u32 = 4u;
const CREST_REACH: f32 = 512.0;
const CREST_SIDE: f32 = 0.9;
const CREST_MIN_FOAM: f32 = 0.4;

fn ws_rand(s: ptr<function, u32>) -> f32 {
    *s = pcg_hash(*s);
    return f32(*s >> 8u) / 16777216.0;
}

fn ws_dir(s: ptr<function, u32>) -> vec3<f32> {
    let z = ws_rand(s) * 2.0 - 1.0;
    let a = ws_rand(s) * 6.2831853;
    let r = sqrt(max(0.0, 1.0 - z * z));
    return vec3<f32>(r * cos(a), z, r * sin(a));
}

// What absolute level 0 voxel `v` is to a drop: 0 air (grass blades
// too), 1 solid, 2 liquid.
fn drop_cell(v: vec3<i32>) -> u32 {
    let m = material_at(0u, v);
    if (m == 0u || (materials[m].flags & FLAG_BLADE) != 0u) {
        return 0u;
    }
    if ((materials[m].flags & FLAG_LIQUID) != 0u) {
        return 2u;
    }
    return 1u;
}

@compute @workgroup_size(WG)
fn fly(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u_ws.cap) {
        return;
    }
    var d = drops[i];
    if (d.life <= 0.0) {
        return;
    }
    let dt = u_ws.dt;
    let a = u_ws.anchor;
    var p = d.pos + vec3<f32>(u_ws.shift);
    var v = d.vel;
    v.y -= u_ws.gravity * dt;
    v *= 1.0 / (1.0 + u_ws.drag * dt);
    let np = p + v * dt;
    let cp = vec3<i32>(floor(p));
    let cn = vec3<i32>(floor(np));
    var alive = true;
    let hit = drop_cell(a + cn);
    if (hit == 2u) {
        // Into still water.
        alive = false;
    } else if (hit == 1u) {
        let runs = (d.info >> 8u) & 15u;
        if ((cn.y < cp.y && drop_cell(a + vec3<i32>(cp.x, cn.y, cp.z)) != 0u) || runs >= RUNUPS_MAX) {
            // A floor (or its last wall).
            alive = false;
        } else {
            // A wall: the horizontal speed into it runs up it (visual
            // splash run-up).
            let h = length(v.xz);
            var q = np;
            if (cn.x != cp.x && drop_cell(a + vec3<i32>(cn.x, cp.y, cp.z)) != 0u) {
                q.x = p.x;
                v.x *= -0.15;
            }
            if (cn.z != cp.z && drop_cell(a + vec3<i32>(cp.x, cp.y, cn.z)) != 0u) {
                q.z = p.z;
                v.z *= -0.15;
            }
            if (cn.y > cp.y && drop_cell(a + vec3<i32>(cp.x, cn.y, cp.z)) != 0u) {
                q.y = p.y;
                v.y = 0.0;
            }
            // At most a splash's rise (a metre, as an impact's crown).
            v.y = max(v.y, min(h * u_ws.runup, RUNUP_MAX));
            d.info = (d.info & ~(15u << 8u)) | ((runs + 1u) << 8u);
            p = q;
            alive = drop_cell(a + vec3<i32>(floor(p))) == 0u;
        }
    } else {
        p = np;
    }
    d.life -= dt;
    if (!alive || d.life <= 0.0) {
        drops[i].life = 0.0;
        return;
    }
    d.pos = p;
    d.vel = v;
    drops[i] = d;
    // List it when it is in view.
    let l = u_world.levels[0];
    var c = p;
    if (u_ws.snap != 0u) {
        c = floor(p) + vec3<f32>(0.5);
    }
    let rel = l.base_rel_m + (vec3<f32>(a - l.origin_chunk * 64) + c) / l.voxels_per_m;
    let off = rel - u_camera.position;
    let clip = u_camera.view_proj * vec4<f32>(off, 1.0);
    if (clip.w <= u_camera.near || dot(off, off) > u_ws.max_distance_m * u_ws.max_distance_m) {
        return;
    }
    if (any(abs(clip.xy) > vec2<f32>(1.2 * clip.w))) {
        return;
    }
    let k = atomicAdd(&draw_list.count, 1u);
    if (k < u_ws.cap) {
        let size = u32(clamp(round(u_ws.size * 32.0), 1.0, 255.0));
        draw_list.items[k] = vec4<u32>(bitcast<vec3<u32>>(rel), (d.info & 0xFFu) | (size << 8u) | (i << 16u));
    }
}

@compute @workgroup_size(1)
fn draw_args() {
    let n = min(atomicLoad(&draw_list.count), u_ws.cap);
    // The spray pass's kernels read the count as the list's length.
    atomicStore(&draw_list.count, n);
    ws_args[0] = n;
    ws_args[1] = 1u;
    ws_args[2] = 1u;
    ws_args[4] = (n + WG - 1u) / WG;
    ws_args[5] = 1u;
    ws_args[6] = 1u;
}

@compute @workgroup_size(WG)
fn spawn(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u_ws.spawns) {
        return;
    }
    let crest_first = u_ws.spawns - u_ws.crest * CREST_DROPS;
    if (i >= crest_first) {
        drops[(u_ws.head + i) % u_ws.cap] = crest_drop(i - crest_first);
        return;
    }
    if (u_ws.groups == 0u) {
        return;
    }
    // The group holding spawn `i`.
    var lo = 0u;
    var hi = u_ws.groups;
    while (hi - lo > 1u) {
        let mid = (lo + hi) / 2u;
        if (spawn_groups[mid].first <= i) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let g = spawn_groups[lo];
    var s = pcg_hash(i * 0x9E3779B9u ^ (u_ws.seed * 0x85EBCA6Bu));
    let grav = vec3<f32>(0.0, -u_ws.gravity, 0.0);
    var d = Drop(vec3<f32>(0.0), 0.0, vec3<f32>(0.0), 255u);
    switch g.kind {
        case KIND_ARC: {
            // On the arc where its water is, across the sheet, thrown a
            // little off it: the sheet of voxel spray along a fall.
            let t = mix(g.start, g.end, ws_rand(&s));
            var p = g.pos + g.vel * t + 0.5 * grav * t * t;
            let h = vec2<f32>(g.vel.x, g.vel.z);
            if (dot(h, h) > 1e-6) {
                let n = normalize(h);
                p += vec3<f32>(-n.y, 0.0, n.x) * ((ws_rand(&s) - 0.5) * g.width);
            } else {
                // A vertical stream: the square of its sub-columns.
                let side = sqrt(g.width);
                p += vec3<f32>(ws_rand(&s) - 0.5, 0.0, ws_rand(&s) - 0.5) * side;
            }
            let v = g.vel + grav * t + ws_dir(&s) * (8.0 + 16.0 * ws_rand(&s));
            d = Drop(p, 0.12 + 0.3 * ws_rand(&s), v, 200u + u32(55.0 * ws_rand(&s)));
        }
        case KIND_LANDING: {
            // Thrown up and out of the landing.
            let r = sqrt(ws_rand(&s)) * g.width * 0.5 + 0.5;
            let ang = ws_rand(&s) * 6.2831853;
            let out = vec3<f32>(cos(ang), 0.0, sin(ang));
            let p = g.pos + out * r + vec3<f32>(0.0, 0.6, 0.0);
            let up = (0.4 + 0.6 * ws_rand(&s)) * g.strength * 48.0;
            let v = out * ((8.0 + 24.0 * ws_rand(&s)) * g.strength)
                + vec3<f32>(g.vel.x, 0.0, g.vel.z) * 0.25 + vec3<f32>(0.0, up, 0.0);
            d = Drop(p, DROP_LIFE, v, 255u);
        }
        case KIND_IMPACT: {
            // A crown around the strike.
            let ang = ws_rand(&s) * 6.2831853;
            let out = vec3<f32>(cos(ang), 0.0, sin(ang));
            let p = g.pos + out * (g.width * (0.6 + 0.4 * ws_rand(&s))) + vec3<f32>(0.0, 0.6, 0.0);
            // A splash rises to a fraction of the strike's speed, at most
            // about a metre (4.5 m/s).
            let speed = min(length(g.vel) * (0.15 + 0.25 * ws_rand(&s)), 72.0);
            let v = out * (speed * (0.3 + 0.4 * ws_rand(&s))) + vec3<f32>(0.0, speed, 0.0);
            d = Drop(p, DROP_LIFE, v, 255u);
        }
        default: {
            // Off a fast surface, with the flow.
            let p = g.pos + vec3<f32>((ws_rand(&s) - 0.5) * g.width, 0.6, (ws_rand(&s) - 0.5) * g.width);
            let v = g.vel * (0.7 + 0.5 * ws_rand(&s))
                + vec3<f32>(0.0, (0.3 + 0.7 * ws_rand(&s)) * 24.0 * g.strength, 0.0)
                + ws_dir(&s) * 4.0;
            d = Drop(p, 1.2, v, 160u + u32(95.0 * ws_rand(&s)));
        }
    }
    drops[(u_ws.head + i) % u_ws.cap] = d;
}

// Drop `k` of the crests' spray this frame: its sample's column of level
// 0's wave map (the same for its CREST_DROPS drops), and when that is a
// white crest or surf, a drop thrown off it downwind; else a dead drop (its slot stays empty).
fn crest_drop(k: u32) -> Drop {
    let dead = Drop(vec3<f32>(0.0), 0.0, vec3<f32>(0.0), 0u);
    let l = u_world.levels[0];
    if (textureNumLayers(wave_maps) == 0u) {
        return dead;
    }
    var s = pcg_hash((k / CREST_DROPS) * 0x9E3779B9u ^ (u_ws.seed * 0x85EBCA6Bu) ^ 0x5EA5u);
    // In front of the camera (view_proj's w row is the view direction),
    // nearer columns likelier: radius CREST_REACH u^1.5.
    let m = u_camera.view_proj;
    let ahead = vec2<f32>(m[0].w, m[2].w);
    let r = CREST_REACH * pow(ws_rand(&s), 1.5);
    let ang = atan2(ahead.y, ahead.x) + (ws_rand(&s) * 2.0 - 1.0) * CREST_SIDE;
    let cam = (u_camera.position - l.base_rel_m) * l.voxels_per_m;
    let c = vec2<i32>(floor(cam.xz + r * vec2<f32>(cos(ang), sin(ang)))) + l.origin_chunk.xz * 64;
    let v = textureLoad(wave_maps, wave_texel(c), 0, 0).x;
    if ((v & WAVE_WET) == 0u || wave_foam(v) < CREST_MIN_FOAM) {
        return dead;
    }
    // This drop's own randomness.
    var d = pcg_hash(k * 0x27D4EB2Du ^ (u_ws.seed * 0x165667B1u));
    let base = l.origin_chunk.y * 64;
    let a = u_ws.anchor;
    let p = vec3<f32>(f32(c.x - a.x) + ws_rand(&d), f32(base - a.y) + wave_height(v, base) + ws_rand(&d),
        f32(c.y - a.z) + ws_rand(&d));
    // Downwind at a third to two thirds of the wind, up a metre or two a
    // second, scattered.
    let wind = vec3<f32>(u_ws.wind.x, 0.0, u_ws.wind.y) * u_ws.wind.z;
    let vel = wind * (0.33 + 0.33 * ws_rand(&d)) + vec3<f32>(0.0, 16.0 + 24.0 * ws_rand(&d), 0.0) + ws_dir(&d) * 8.0;
    return Drop(p, 0.5 + 0.7 * ws_rand(&d), vel, 255u);
}
