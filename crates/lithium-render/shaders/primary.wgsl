// primary.wgsl: one ray per pixel -> G-buffer (ARCHITECTURE §7 step 1).
// Bind group 2 (Rust twin: lithium_render::passes::primary): G-buffer
// storage textures, written.

#include "common.wgsl"
#include "trace.wgsl"
#include "frame.wgsl"
#include "sky.wgsl"
#include "material.wgsl"
#include "ggx.wgsl"
#include "water_surface.wgsl"
#include "water_waves.wgsl"
#include "water_falls.wgsl"
#include "water_moving.wgsl"

@group(2) @binding(0) var out_depth: texture_storage_2d<r32float, write>;
@group(2) @binding(1) var out_normal_material: texture_storage_2d<rgba16uint, write>;
// xy: motion; z: previous-frame distance of object points, else 0; w:
// the object index plus one, 0 for the world (voxel_face.wgsl)
// (Rust: gbuffer::MOTION_FORMAT).
@group(2) @binding(2) var out_motion: texture_storage_2d<rgba32float, write>;
@group(2) @binding(3) var out_albedo: texture_storage_2d<rgba16float, write>;
@group(2) @binding(4) var out_debug: texture_storage_2d<r32uint, write>;
// Conservative start distance per BEAM_TILE x BEAM_TILE tile (beam.wgsl).
@group(2) @binding(5) var beam_tiles: texture_2d<f32>;
// Set to 1 when a pixel sees a glossy material (ggx.wgsl is_glossy): the
// specular pass runs only then (Rust: GBuffer::glossy).
@group(2) @binding(6) var<storage, read_write> glossy_seen: atomic<u32>;
// Bindings 7-9 and 19: moving water (water_surface.wgsl,
// water_moving.wgsl); 14-18: the wave maps, the water columns and the
// ocean (water_waves.wgsl).
// Bindings 10-13: the lighting G-buffer at half-resolution lighting
// (FRAME_FLAG_LIGHT_HALF; Rust: PrimaryPass light_views), written for the top-left pixel of each 2x2 block, whose
// ray its lighting pixel traces (CameraUniform::for_lighting).
@group(2) @binding(10) var light_depth: texture_storage_2d<r32float, write>;
@group(2) @binding(11) var light_normal_material: texture_storage_2d<rgba16uint, write>;
@group(2) @binding(12) var light_motion: texture_storage_2d<rgba32float, write>;
@group(2) @binding(13) var light_albedo: texture_storage_2d<rgba16float, write>;

// Display level of level 0 liquid voxel `v` (water.md "Rendering"):
// q / 256 of the voxel is liquid, 0 when full or unknown
// (no level layer yet, or a uniform brick without an attribute page).
fn liquid_level(v: vec3<i32>) -> u32 {
    return liquid_attribute(v) & 0xFFu;
}

// Whether level 0 liquid voxel `v` is drawn: whole, or a partial top
// layer covering half of it or more (a still surface stands on whole
// voxels, as moving water's does; the level stays the physics').
fn liquid_drawn(v: vec3<i32>) -> bool {
    let q = liquid_level(v);
    return q == 0u || q >= 128u;
}

// The translucent material holding the camera, 0 when none does (or
// the camera is in a still liquid's top voxel it leaves undrawn): a
// point query, so it does not depend on how the trace reports a ray
// that starts inside a voxel.
fn camera_medium() -> u32 {
    let p = u_camera.position;
    let v = level0_voxel_at(p);
    let m = water_world_voxel(brick_ref_at(0u, v), v);
    if (m == 0u || (materials[m].flags & FLAG_TRANSLUCENT) == 0u) {
        // In moving water, which the world does not hold: the frame's
        // test of the camera against its pages (Rust: WaterGpu::upload).
        if (WATER_VOXELS && (u_water.flags & WATER_FLAG_UNDER) != 0u) {
            return u_water.liquid;
        }
        return 0u;
    }
    if (!liquid_drawn(v)) {
        return 0u;
    }
    return m;
}

// Where the view from under water leaves the water: where along the ray
// (below zero: not before its hit), the face it leaves by (towards the
// camera), the surface's own normal there when it has one (else zero),
// and how far the view ran through moving water, which the trace did not
// cross (metres).
struct UnderExit {
    t: f32,
    normal: vec3<i32>,
    curved: vec3<f32>,
    wet: f32,
}

// The way of the view along `dir` from the camera, in medium `medium`,
// through still and moving water in turn, up to its opaque hit `h`.
// The world's water is the trace's runs of translucent
// voxels `runs` (trace.wgsl trace_runs); a run that ends where moving
// water begins is not left, and moving water is walked from inside
// (water_moving.wgsl water_leave) to its surface from below, or to a side
// with still water beyond it. A few stretches at most. The camera in
// moving water (WATER_FLAG_UNDER, no run from the start) is known to be
// in it; elsewhere the walk asks.
fn under_exit(dir: vec3<f32>, h: Hit, runs: vec4<f32>, medium: u32) -> UnderExit {
    var out = UnderExit(-1.0, vec3<i32>(0), vec3<f32>(0.0), 0.0);
    let o = u_camera.position;
    let l = u_world.levels[0];
    let eps = 0.05 / l.voxels_per_m;
    // A run that starts within half a voxel goes on from here.
    let join = 0.5 / l.voxels_per_m;
    let t_end = select(INF, h.t, h.hit);
    var t = 0.0;
    // Whether the stretch before this point was a run of the world's.
    var ran = false;
    for (var seg = 0u; seg < 6u; seg++) {
        // Through a run of the world's water, and the next where it
        // starts at once (a view along a voxel's face crosses the same
        // water as two runs).
        var run_end = -1.0;
        if (runs.x >= 0.0 && runs.x <= t + join && t < runs.y) {
            run_end = runs.y;
        } else if (runs.z >= 0.0 && runs.z <= t + join && t < runs.w) {
            run_end = runs.w;
        }
        if (run_end >= 0.0) {
            t = run_end;
            if (t >= t_end - eps) {
                return out;
            }
            ran = true;
            continue;
        }
        let start = t + select(0.0, eps, ran);
        let left = water_leave(o, dir, start, t_end, seg == 0u);
        if (left.kind == LEFT_NOT_IN) {
            if (seg == 0u) {
                // In no water after all.
                return out;
            }
            out.t = t;
            let p = o + dir * t;
            if (ran) {
                // Out of the world's water: by its top under the waves'
                // own normal there.
                let inside = level0_voxel_at(o + dir * max(t - eps, 0.0));
                out.normal = exit_normal(p, dir, inside, medium);
                if (out.normal.y < 0) {
                    out.curved = -wave_surface_at(0u, p).xyz;
                }
            } else {
                // Out of the moving water by a side: the cell's or the
                // brick's the point lies on.
                let q = (p - l.base_rel_m) * l.voxels_per_m;
                let gap = vec3<f32>(abs(q.x / 4.0 - round(q.x / 4.0)) * 4.0, abs(q.y / 8.0 - round(q.y / 8.0)) * 8.0,
                    abs(q.z / 4.0 - round(q.z / 4.0)) * 4.0);
                out.normal = select(vec3<i32>(0), -vec3<i32>(sign(safe_dir(dir))), argmin_mask(gap));
            }
            return out;
        }
        out.wet += left.t - t;
        if (left.kind == LEFT_SURFACE) {
            out.t = left.t;
            out.normal = vec3<i32>(0, -1, 0);
            out.curved = -left.normal;
            return out;
        }
        if (left.kind == LEFT_WITHIN) {
            return out;
        }
        t = left.t;
        ran = false;
    }
    return out;
}

// Face normal (towards the camera) of the face through which a view
// along `d` leaves medium `medium` at point `p`, `inside` the last level
// 0 voxel of the medium on the view: of the faces of `inside` the view
// leaves through, the nearest to `p` whose voxel beyond is not the medium. The crossing walk may end a crossing at a side face just
// short of the top (its restart margin can step past a thin sliver of the
// next voxel), so the nearest face alone would light a hairline at every
// voxel edge with a side normal.
fn exit_normal(p: vec3<f32>, d: vec3<f32>, inside: vec3<i32>, medium: u32) -> vec3<i32> {
    let l = u_world.levels[0];
    let q = (p - l.base_rel_m) * l.voxels_per_m;
    let v = inside - l.origin_chunk * 64;
    var n = vec3<i32>(0, 0, 0);
    var best = 1e30;
    var nearest = vec3<i32>(0, 0, 0);
    var nearest_gap = 1e30;
    for (var a = 0; a < 3; a++) {
        if (d[a] == 0.0) {
            continue;
        }
        let s = select(-1, 1, d[a] > 0.0);
        let plane = f32(v[a] + select(0, 1, s > 0));
        let gap = abs(plane - q[a]);
        var face = vec3<i32>(0, 0, 0);
        face[a] = -s;
        if (gap < nearest_gap) {
            nearest_gap = gap;
            nearest = face;
        }
        var beyond = inside;
        beyond[a] += s;
        if (water_world_voxel(brick_ref_at(0u, beyond), beyond) == medium) {
            continue;
        }
        if (gap < best) {
            best = gap;
            n = face;
        }
    }
    return select(n, nearest, best == 1e30);
}

// A primary hit on still liquid, past the partial top-layer voxels the
// liquid leaves undrawn (liquid_drawn; at most four in a row).
fn liquid_top(o: vec3<f32>, d: vec3<f32>, first: Hit) -> Hit {
    var h = first;
    for (var k = 0u; k < 4u; k++) {
        if (!h.hit || h.level != 0u || h.object != OBJECT_NONE
            || (materials[h.material].flags & FLAG_LIQUID) == 0u || liquid_drawn(h.voxel)) {
            return h;
        }
        let l = u_world.levels[0];
        let vs = 1.0 / l.voxels_per_m;
        let lo = l.base_rel_m + vec3<f32>(h.voxel - l.origin_chunk * 64) * vs;
        let t_exit = ray_box_exit(o, 1.0 / safe_dir(d), lo, lo + vec3<f32>(vs));
        h = trace(o, d, t_exit + 1e-4 * vs, INF, 0u);
    }
    return h;
}

// The hand-over blend's cut for `pixel` this frame (trace.wgsl
// trace_lod_cut): interleaved gradient noise (Jimenez 2014), its pattern
// moved each frame by a step of the golden ratio's conjugate, so a
// pixel's cuts are spread over [0, 1) within a few frames and its
// neighbours' within one, which the TAA resolves.
fn lod_blend_noise(pixel: vec2<u32>) -> f32 {
    let p = vec2<f32>(pixel);
    let g = fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
    return fract(g + f32(u_frame.frame % 1024u) * 0.618034);
}

// Pixels per beam tile edge (Rust: passes::beam::BEAM_TILE).
const BEAM_TILE_PX: u32 = 8u;

override WG_X: u32 = 8u;
override WG_Y: u32 = 8u;
// Whether the pass writes each pixel's iterations (Rust:
// passes::primary::ITERATIONS_CONSTANT).
override ITERATIONS: bool = false;

// Motion vectors (current uv - previous uv). Both camera positions are
// relative to the *current* render origin (CameraUniform.prev_position is
// re-expressed after a level 0 recentre) and the matrices are
// camera-centred, so a shifting origin never shows up as motion. Object
// pixels also follow their object's motion (GpuObject.prev_local_to_world).
@compute @workgroup_size(WG_X, WG_Y)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    let pixel = gid.xy;
    if (pixel.x >= size.x || pixel.y >= size.y) {
        return;
    }
    let dir = camera_ray_dir(pixel);
    if ((u_frame.flags & FRAME_FLAG_LOD_BLEND) != 0u) {
        trace_lod_cut = lod_blend_noise(pixel);
    }
    if ((u_frame.flags & FRAME_FLAG_BEAM) != 0u) {
        // Margin against rounding between the beam's box tests and the
        // tracer's cell exit distances.
        let s = textureLoad(beam_tiles, pixel / BEAM_TILE_PX, 0).x;
        trace_skip_t = max(s * (1.0 - 1e-4) - 2e-3, 0.0);
    }
    var h = trace(u_camera.position, dir, 0.0, INF, 0u);
    // What the camera sees through: 1, or the transmittance of the
    // translucent voxels the camera is inside (under water).
    var seen = vec3<f32>(1.0);
    // The translucent material the camera is inside (0: none), and where
    // the view leaves it.
    var medium = 0u;
    var exits = false;
    // Moving water (water_moving.wgsl) and its foam.
    var moving = false;
    var foam = 0.0;
    // Still water's surface under the waves (water_waves.wgsl): in a
    // trough, the voxels of water the world holds over the point; the
    // surface's own normal there (moving water's too). On a piece of
    // falling water: the voxels of it the ray runs through instead.
    var trough = 0u;
    var wave_normal = vec3<f32>(0.0);
    if (TRACE_TRANSLUCENT) {
        medium = camera_medium();
        // The camera in the air of a wave's trough, in voxels the world
        // holds as water (Rust: WaterWaves::over_m), is not in the water.
        let over = medium != 0u && u_water.over_m > 0.0;
        if (over) {
            medium = 0u;
        }
        if (medium != 0u) {
            // The camera is inside a translucent voxel (under water): look
            // through the medium (no beam restart: the skipped span may
            // hold water). A view that leaves it before its first opaque
            // surface stops where it leaves: that pixel is the surface
            // seen from inside, which the lighting pass shades with the
            // light through it (translucent.wgsl).
            trace_skip_t = 0.0;
            trace_translucent_begin(true);
            h = trace(u_camera.position, dir, 0.0, INF, 0u);
            seen = trace_transmittance();
            let path = trace_translucent_t;
            let runs = trace_runs;
            trace_translucent_begin(false);
            let eps = 0.05 / u_world.levels[0].voxels_per_m;
            if (WATER_VOXELS) {
                // With moving water about, the view's way through still
                // and moving water in turn.
                let x = under_exit(dir, h, runs, medium);
                seen *= exp(-material_extinction(materials[medium]) * x.wet);
                if (x.t >= 0.0) {
                    exits = true;
                    let inside = level0_voxel_at(u_camera.position + dir * max(x.t - eps, 0.0));
                    h = Hit(true, x.t, x.normal, medium, 0u, inside, h.iterations, OBJECT_NONE);
                    wave_normal = x.curved;
                }
            } else if (path > 0.0 && (!h.hit || h.t > path + eps)) {
                exits = true;
                let inside = level0_voxel_at(u_camera.position + dir * max(path - eps, 0.0));
                let leaves = u_camera.position + dir * path;
                h = Hit(true, path, exit_normal(leaves, dir, inside, medium), medium, 0u, inside, h.iterations, OBJECT_NONE);
                if (h.normal.y < 0) {
                    // The surface from below, under the waves' own
                    // normal there.
                    wave_normal = -wave_surface_at(0u, leaves).xyz;
                }
            }
        } else {
            if (over) {
                // The view runs through that water as through air: to the
                // first thing in it that is not water, else out of its
                // flat top and on. The waves' surface is found below.
                trace_skip_t = 0.0;
                let rise = u_water.over_m + 0.05 / u_world.levels[0].voxels_per_m;
                let t_top = select(INF, rise / dir.y, dir.y > 1e-6);
                trace_translucent_begin(true);
                h = trace(u_camera.position, dir, 0.0, t_top, 0u);
                trace_translucent_begin(false);
                if (!h.hit && t_top < INF) {
                    h = trace(u_camera.position, dir, t_top, INF, 0u);
                }
            }
            if (WATER_VOXELS) {
                let w = water_moving(u_camera.position, dir, h);
                h = w.h;
                moving = w.moving;
                foam = w.foam;
                if (w.curved) {
                    wave_normal = w.normal;
                }
                trough = trough_steps(w.through);
            }
            if (!moving) {
                // Still water: its drawn top, and its surface under the
                // waves where the ray meets that first.
                h = liquid_top(u_camera.position, dir, h);
                let flat = h;
                let wave = wave_hit(u_camera.position, dir, h);
                h = wave.h;
                trough = wave.trough;
                foam = max(foam, wave.foam);
                if (wave.curved) {
                    wave_normal = wave.normal;
                }
                if (TRACE_OBJECTS && flat.hit && flat.object == OBJECT_NONE
                    && (!h.hit || h.t > flat.t)) {
                    // In a trough the view runs on under the flat
                    // surface, through voxels the world holds as water
                    // and the trace stopped at: what floats there stands
                    // in the air over the waves. Its light starts over
                    // that water, as the trough's own does
                    // (lighting.wgsl load_surface).
                    let ob = trace_objects(u_camera.position, dir, flat.t, select(INF, h.t, h.hit));
                    if (ob.hit) {
                        h = Hit(true, ob.t, ob.normal, ob.material, ob.level, ob.voxel, h.iterations + ob.iterations, ob.object);
                        let deep = max(-dir.y * (ob.t - flat.t), 0.0) * u_world.levels[0].voxels_per_m;
                        trough = trough_steps(deep);
                        foam = 0.0;
                        wave_normal = vec3<f32>(0.0);
                    }
                }
                if (TRACE_OBJECTS && over && h.hit && h.object != OBJECT_NONE) {
                    // Seen from a trough, a float in it the same way.
                    let deep = (u_water.over_m - dir.y * h.t) * u_world.levels[0].voxels_per_m;
                    if (deep > 0.0) {
                        trough = trough_steps(deep);
                    }
                }
            }
        }
    }
    store_debug(pixel, h.iterations);
    let uv = (vec2<f32>(pixel) + 0.5) * u_camera.inv_resolution;
    if (!h.hit) {
        // Points at infinity: only the camera rotation moves them.
        let prev_uv = clip_to_uv(u_camera.prev_view_proj * vec4<f32>(dir, 0.0));
        store_gbuffer(pixel, INF, vec4<u32>(0u, 0u, 0u, SKY_LEVEL), vec4<f32>(uv - prev_uv, 0.0, 0.0), vec4<f32>(min(sky_radiance(dir), vec3<f32>(1.0)), 1.0));
        return;
    }
    let offset = dir * h.t; // hit point relative to the camera
    var prev_off = offset + u_camera.position - u_camera.prev_position;
    // World pixels leave z at 0: the temporal pass derives their previous
    // distance from the depth, which holds for static geometry only.
    var prev_dist = 0.0;
    if (TRACE_OBJECTS && h.object != OBJECT_NONE) {
        // A moving object: where this point of it was last frame.
        prev_off = hit_prev_point(h.object, u_camera.position + offset) - u_camera.prev_position;
        prev_dist = length(prev_off);
    }
    // Swaying foliage: the voxel shown here was displaced by a different
    // amount last frame (zero while the sway is off and while it did not
    // move), so its previous distance is not the static one.
    let swayed = sway_motion(h.level, h.voxel, h.material, h.object);
    if (any(swayed != vec3<f32>(0.0))) {
        prev_off -= swayed;
        prev_dist = length(prev_off);
    }
    let prev_uv = clip_to_uv(u_camera.prev_view_proj * vec4<f32>(prev_off, 1.0));
    var normal = hit_world_normal(h);
    if (any(wave_normal != vec3<f32>(0.0))) {
        normal = wave_normal;
    }
    var albedo = surface_albedo(h.material, h.voxel, h.level);
    if (u_world.wear_layer != ATTR_NONE && h.level == 0u && h.object == OBJECT_NONE) {
        // Wear cracks and chips: only once anything was worn.
        let wear = wear_attribute(h.voxel);
        if (wear != 0u) {
            let l0 = u_world.levels[0];
            let local = (u_camera.position + offset - l0.base_rel_m) * l0.voxels_per_m
                - vec3<f32>(h.voxel - l0.origin_chunk * 64);
            albedo = wear_albedo(albedo, wear, h.voxel, clamp(local, vec3<f32>(0.0), vec3<f32>(1.0)), h.normal);
        }
    }
    if (wind_shades(h.material) && h.object == OBJECT_NONE) {
        // Shading wind (material.wgsl), weighted by the hit's height
        // above the ground (trace.wgsl foliage_clearance).
        var w = WIND_CANOPY_WEIGHT;
        if ((materials[h.material].flags & FLAG_BLADE) != 0u) {
            w = wind_weight(foliage_clearance(h.level, h.voxel, wind_search_steps(h.level)), h.level);
        }
        albedo = wind_albedo(albedo, h.voxel << vec3<u32>(h.level), w);
    }
    let shimmer_from = f32(u_sway.shimmer_from_cm) * 0.01;
    if (u_sway.shimmer != 0 && h.t > shimmer_from && h.object == OBJECT_NONE) {
        // Grass shimmer (foliage.wgsl): where blades shrink below a few
        // pixels, blades and grass-covered ground (levels 2 and up carry no blades) swing their albedo.
        let flags = materials[h.material].flags;
        if ((flags & (FLAG_BLADE | FLAG_SHIMMER)) != 0u) {
            let ramp = clamp((h.t - shimmer_from) / (f32(u_sway.shimmer_full_cm) * 0.01 - shimmer_from), 0.0, 1.0);
            albedo = sway_shimmer(albedo, vec2<i32>((h.voxel << vec3<u32>(h.level)).xz), ramp);
        }
    }
    if (TRACE_TRANSLUCENT) {
        albedo *= seen;
        if (exits) {
            // The surface seen from inside: the lighting pass writes its
            // whole light, which the water before it attenuates.
            albedo = seen;
        } else if ((materials[h.material].flags & FLAG_TRANSLUCENT) != 0u) {
            // The lighting pass writes a translucent pixel's whole light
            // to its direct texture (translucent.wgsl): white albedo.
            albedo = vec3<f32>(1.0);
        }
    }
    if (is_glossy(materials[h.material])) {
        atomicStore(&glossy_seen, 1u);
    }
    // White rings on water's top faces.
    foam = water_white(foam, h);
    let enc = oct_encode(normal);
    let enc16 = vec2<u32>(round(enc * 65535.0));
    // Albedo alpha: 1 - the foam of a still surface's white ring, plus
    // MOVING_ALBEDO_ALPHA on a voxel of moving water (translucent.wgsl
    // mixes the foam in, and counts the moving water under the surface
    // that the world does not hold), plus TROUGH_ALBEDO_ALPHA per step
    // of water over a point of the surface in a wave's trough (its
    // reflection starts over them) or of an object floating in one (its
    // light does), minus the medium's material id when the camera is inside one
    // (shade.wgsl adds its in-scattered light along the view,
    // translucent.wgsl shades the surface from inside), 1 everywhere else.
    let lit = 1.0 - foam + select(0.0, MOVING_ALBEDO_ALPHA, moving) + f32(trough) * TROUGH_ALBEDO_ALPHA;
    let alpha = select(lit, -f32(medium), medium != 0u);
    // w: the object index plus one (voxel_face.wgsl motion_object), 0 for
    // the world.
    let object_tag = select(0.0, f32(h.object + 1u), TRACE_OBJECTS && h.object != OBJECT_NONE);
    store_gbuffer(pixel, h.t, vec4<u32>(enc16, h.material, h.level), vec4<f32>(uv - prev_uv, prev_dist, object_tag), vec4<f32>(albedo, alpha));
}

// Write the G-buffer texels of `pixel`. At half-resolution lighting a
// pixel at even coordinates also writes its lighting pixel, the motion
// rescaled to lighting uv: uv_l = (uv_f + 0.5 / full) / s with s = 2 *
// light / full (lighting-math "Half-resolution lighting"); with the
// lighting checker a pixel with x + y even writes lighting pixel
// (x / 2, y), its motion as it is (the lighting camera is this one).
fn store_gbuffer(pixel: vec2<u32>, depth: f32, nm: vec4<u32>, motion: vec4<f32>, albedo: vec4<f32>) {
    textureStore(out_depth, pixel, vec4<f32>(depth));
    textureStore(out_normal_material, pixel, nm);
    textureStore(out_motion, pixel, motion);
    textureStore(out_albedo, pixel, albedo);
    if ((u_frame.flags & FRAME_FLAG_LIGHT_HALF) != 0u && all((pixel & vec2<u32>(1u)) == vec2<u32>(0u))) {
        let lp = pixel / 2u;
        let s = 2.0 * vec2<f32>(textureDimensions(light_depth)) / vec2<f32>(u_frame.internal_size);
        textureStore(light_depth, lp, vec4<f32>(depth));
        textureStore(light_normal_material, lp, nm);
        textureStore(light_motion, lp, vec4<f32>(motion.xy / s, motion.zw));
        textureStore(light_albedo, lp, albedo);
    }
    if ((u_frame.flags & FRAME_FLAG_LIGHT_CHECKER) != 0u && ((pixel.x + pixel.y) & 1u) == 0u) {
        let lp = vec2<u32>(pixel.x / 2u, pixel.y);
        textureStore(light_depth, lp, vec4<f32>(depth));
        textureStore(light_normal_material, lp, nm);
        textureStore(light_motion, lp, motion);
        textureStore(light_albedo, lp, albedo);
    }
}

// The debug texel (primary iterations), in the heat map's pipelines
// only (ITERATIONS: without the store the walk's count is dead code).
fn store_debug(pixel: vec2<u32>, iterations: u32) {
    if (ITERATIONS) {
        textureStore(out_debug, pixel, vec4<u32>(iterations, 0u, 0u, 0u));
    }
}
