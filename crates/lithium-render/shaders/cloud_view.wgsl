// cloud_view.wgsl: the three-dimensional voxel cloud volume seen from the
// camera (sky-math §3, §5, §6). Rust twin: lithium_render::passes::clouds
// (`record_view`, `view.rs`). Two entries after the fog pass:
//
// `cloud_walk`, one thread per tile of CLOUD_TILE internal pixels (4x2),
// walks one pixel of the tile (CloudFrame.phase: the eight in turn over
// eight frames). Its primary ray is clipped to the layer's slab and to the
// G-buffer depth (sky pixels: the layer's far edge), then walks the
// window of each cloud level in turn (level k from where level k - 1
// ends, by horizontal distance, cloud_level_far): superblocks and blocks
// of columns whose highest cell lies below the ray are skipped whole
// (cloud_next_block), a DDA over the
// columns of the others skips columns with no cell in the ray's height
// range, and in the rest the ray steps through the column's cells. Each
// run of cloud cells is a segment of medium with `density` per metre of
// extinction (opaque after a few metres: the faces look like sharp
// cubes) whose light is the volumetric shading of the point the ray
// entered it (cloud_shade in sky.wgsl: the key light through a short
// march towards it, the sky's light dimmer towards the base), or of the
// cloud's interior when the camera is inside; a run that starts a short
// gap after the last one blends towards the last one's light (preventing
// outlined cell edges through translucent cloud). The walk stops when
// almost nothing gets through. The air (aerial perspective) and the
// froxel fog in front of the first cloud apply to the cloud's light.
//
// `cloud_resolve`, one thread per pixel, writes GBuffer::clouds: the
// walked pixel as walked; the others from last frame's resolved clouds,
// reprojected along their own ray at the distance the tile's walked
// pixel found and accepted when the distance last frame's walk found
// there reprojects to the same place; else (and after a history reset)
// the walked value. While the camera moves (CLOUD_MOVING) the history
// must also fit this frame's depth: a history cloud behind this pixel's
// surface (a tree or hill edge moved over the sky) or a history clipped
// at a nearer surface than this pixel's (the sky uncovered behind it) is
// dropped, as is one not walked for eight frames; such a pixel takes the
// nearest walked value that fits its depth the same way, its tile's or a
// neighbouring tile's, else walks itself (cloud_fallback). Output rgb:
// the light the clouds send towards the camera; a: their transmittance.
// shade.wgsl composites it: scene * a + rgb.
//
// Group 1 the frame, group 2 below, group 3 the sky (the window, the
// tables).

#include "common.wgsl"
#include "frame.wgsl"
#include "sky.wgsl"

// cloud_walk (Rust: view.rs walk_layout).
@group(2) @binding(0) var cv_depth: texture_2d<f32>;
// Integrated froxel fog (fog.wgsl): rgb in-scattered light, a
// transmittance, at each slice's far boundary (cloud_resolve too, for the
// pixels it walks itself).
@group(2) @binding(1) var cv_fog: texture_3d<f32>;
// Per tile: the walked pixel's clouds, and the distance of its first
// cloud (-1: none).
@group(2) @binding(2) var cv_walk_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(3) var cv_walk_t_out: texture_storage_2d<r32float, write>;

// cloud_resolve (Rust: view.rs resolve_layout).
@group(2) @binding(4) var cv_walk: texture_2d<f32>;
@group(2) @binding(5) var cv_walk_t: texture_2d<f32>;
// Last frame's resolved clouds, and its walked first-cloud distances.
@group(2) @binding(6) var cv_hist: texture_2d<f32>;
@group(2) @binding(7) var cv_prev_walk_t: texture_2d<f32>;
@group(2) @binding(8) var cv_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(9) var cv_hist_out: texture_storage_2d<rgba16float, write>;
// This frame's G-buffer depth; per resolved pixel the first cloud's
// distance (-1: none) and the distance its clouds were clipped at, last
// frame's and this frame's, as two f16 in a u32 (pack2x16float; capped
// at CLOUD_DIST_MAX).
@group(2) @binding(10) var cv_depth_r: texture_2d<f32>;
@group(2) @binding(11) var cv_hist_t: texture_2d<u32>;
@group(2) @binding(12) var cv_hist_t_out: texture_storage_2d<r32uint, write>;

// The resolve's pipeline variant for a camera that moved since last frame
// (position, orientation or field of view, not the TAA jitter; Rust:
// CloudPass::moved, passes::clouds::MOVING_CONSTANT): only then is the
// history tested against this frame's depth and age, with the fallback.
// The still variant compiles without that code, so a still camera's
// resolve stays cheap.
override CLOUD_MOVING: bool = false;

// Most blocks one pixel walks the columns of, per cloud level.
const CLOUD_VIEW_BLOCKS: u32 = 32u;
// Most cells one pixel steps through in the columns it enters, per cloud
// level.
const CLOUD_VIEW_CELLS: u32 = 192u;
// Cap of the distances kept in the history (f16 range; a straight-up
// sky ray's far edge is longer). Compared capped on both sides.
const CLOUD_DIST_MAX: f32 = 60000.0;
// Transmittance below which the walk stops.
const CLOUD_OPAQUE: f32 = 0.01;
// Share of the last run's light above which a run starting just after
// it keeps that light without shading its own entry.
const CLOUD_RUN_KEEP: f32 = 0.99;

// The walk's running state.
struct CloudAccum {
    transmittance: f32,
    light: vec3<f32>,
    // Ray parameter of the first cloud (-1: none yet).
    first: f32,
    // Where the last cloud segment ended, and its light: a segment that
    // starts there continues the same run (no face between cells), one
    // that starts a gap later blends its own entry's light in by the gap.
    run_end: f32,
    run_light: vec3<f32>,
    cells: u32,
}

// A walked pixel's clouds (rgb light, a transmittance) and the distance
// of its first cloud (-1: none).
struct CloudSeen {
    value: vec4<f32>,
    first: f32,
}

// Walk the clouds in front of `pixel`, whose surface lies `depth` along
// its ray (the G-buffer depth; cloud_walk reads it from cv_depth,
// cloud_resolve from cv_depth_r).
fn cloud_walk_pixel(pixel: vec2<u32>, depth: f32) -> CloudSeen {
    let f0 = u_sky.clouds;
    var none: CloudSeen;
    none.value = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    none.first = -1.0;
    let o = u_camera.position;
    let d = camera_ray_dir(pixel);
    let h = max(length(d.xz), 1e-4);
    var acc: CloudAccum;
    acc.transmittance = 1.0;
    acc.light = vec3<f32>(0.0);
    acc.first = -1.0;
    acc.run_end = -1.0;
    acc.run_light = vec3<f32>(0.0);
    acc.cells = 0u;
    var done = false;
    var near = 0.0;
    for (var k = 0u; k < f0.levels && !done; k++) {
        // This level's part of the slab, clipped to the surface and to its
        // far edge (the coarsest level's: the layer's).
        let far = select(cloud_level_far(f0, k), f0.far_m, k + 1u == f0.levels) / h;
        let span = cloud_height_span(o, d, f0.base_y, f0.top_y, near, min(depth, far));
        near = far;
        if (span.x < span.y) {
            done = cloud_walk_level(cloud_lod(f0, k), o, d, span, &acc);
        }
    }
    if (acc.first < 0.0) {
        return none;
    }
    return cloud_seen(pixel, acc);
}

// Walk one cloud level's window (the level of `f`) along `o + d t` for
// t in `span` into `acc`; returns whether the clouds went opaque.
fn cloud_walk_level(f: CloudFrame, o: vec3<f32>, d: vec3<f32>, span: vec2<f32>, accp: ptr<function, CloudAccum>) -> bool {
    var acc = *accp;
    acc.cells = 0u;
    let step_y = select(-1, 1, d.y > 0.0);
    var t = span.x;
    var done = false;
    for (var i = 0u; i < CLOUD_VIEW_BLOCKS && t < span.y && !done; i++) {
        let blk = cloud_next_block(f, o, d, t, span.y);
        if (blk.x >= span.y) {
            break;
        }
        var c = cloud_dda(f, o, d, blk.x, 1.0);
        var tc = blk.x;
        // The face the walk entered the block through: the slab (or the
        // camera) at the start, else the column boundary the entry point
        // lies on.
        var caxis = 2u;
        if (blk.x > span.x) {
            let q = (o.xz + d.xz * blk.x - f.corner) * f.inv_cell;
            let off = abs(q - round(q));
            caxis = select(1u, 0u, off.x < off.y);
        }
        for (var j = 0u; j < 2u * f.block + 2u && tc < blk.y && !done; j++) {
            let te = min(min(c.next.x, c.next.y), blk.y);
            let m = cloud_column_at(f, c.cell);
            let va = cloud_level(f, o.y + d.y * tc);
            let vb = cloud_level(f, o.y + d.y * te);
            if (cloud_any(m, i32(floor(min(va, vb))), i32(floor(max(va, vb))))) {
                // Step through the column's cells along the ray.
                var k = i32(floor(va));
                if (d.y < 0.0 && va == floor(va)) {
                    k -= 1;
                }
                var ts = tc;
                loop {
                    var tx = te;
                    if (d.y != 0.0) {
                        let edge = f.base_y + f32(select(k, k + 1, d.y > 0.0)) * f.cell_m;
                        tx = min((edge - o.y) / d.y, te);
                    }
                    if (cloud_bit(m, k) && tx > ts) {
                        var n = vec3<f32>(0.0);
                        let inside = ts == 0.0;
                        if (ts > tc) {
                            // Through the cell's bottom (rising) or top.
                            n = vec3<f32>(0.0, f32(-step_y), 0.0);
                        } else if (caxis < 2u) {
                            let s = f32(select(c.step.y, c.step.x, caxis == 0u));
                            n = select(vec3<f32>(0.0, 0.0, -s), vec3<f32>(-s, 0.0, 0.0), caxis == 0u);
                        } else if (!inside) {
                            // The slab's bottom or top at the walk's start.
                            n = vec3<f32>(0.0, f32(-step_y), 0.0);
                        }
                        // A run's light is its entry face's; a run that starts a
                        // hair after the last one (a cell corner grazed, a
                        // block wall, a step of the base) keeps most of the
                        // last run's light, else every such edge would be
                        // outlined through translucent cloud.
                        if (ts != acc.run_end) {
                            let keep = select(exp((acc.run_end - ts) * f.inv_cell), 0.0, acc.run_end < 0.0);
                            if (keep < CLOUD_RUN_KEEP) {
                                acc.run_light = mix(cloud_shade(f, o + d * ts, n, d), acc.run_light, keep);
                            }
                        }
                        let mid = d.xz * (0.5 * (ts + tx));
                        let fade = 1.0 - smoothstep(f.fade_m, f.far_m, length(mid));
                        let tr = exp(-f.density * fade * (tx - ts));
                        acc.light += acc.transmittance * (1.0 - tr) * acc.run_light;
                        acc.transmittance *= tr;
                        acc.run_end = tx;
                        if (acc.first < 0.0) {
                            acc.first = ts;
                        }
                        if (acc.transmittance < CLOUD_OPAQUE) {
                            done = true;
                            break;
                        }
                    }
                    acc.cells += 1u;
                    if (tx >= te || acc.cells >= CLOUD_VIEW_CELLS) {
                        break;
                    }
                    ts = tx;
                    k += step_y;
                }
                if (acc.cells >= CLOUD_VIEW_CELLS) {
                    done = true;
                }
            }
            tc = te;
            caxis = cloud_dda_step(&c);
        }
        // A hair past the block, as cloud_next_block steps (else the
        // wall's rounding may find the same block again).
        t = blk.y + 1e-3;
    }
    *accp = acc;
    return done;
}

// A walked pixel's clouds from its walk `acc` (with a cloud): the air
// and the froxel fog in front of the first cloud.
fn cloud_seen(pixel: vec2<u32>, acc: CloudAccum) -> CloudSeen {
    var light = acc.light;
    let alpha = 1.0 - acc.transmittance;
    let uv = (vec2<f32>(pixel) + 0.5) * u_camera.inv_resolution;
    // The air in front of the first cloud (sky.wgsl aerial_perspective,
    // with its in-scatter weighted by the cloud's opacity).
    if (u_atmosphere.aerial_km_per_m > 0.0) {
        let w = aerial_w(u_atmosphere, acc.first * u_atmosphere.aerial_km_per_m);
        let ap = textureSampleLevel(sky_aerial, sky_sampler, vec3<f32>(uv, w), 0.0);
        light = light * (1.0 - ap.a) + alpha * ap.rgb;
    }
    // The froxel fog in front of it (shade.wgsl apply_fog, the same way).
    if ((u_frame.flags & FRAME_FLAG_FOG) != 0u) {
        let k = fog_distance_slice(min(acc.first, FOG_FAR)) - 1.0;
        let nz = f32(FOG_SIZE_Z);
        let w = clamp((k + 0.5) / nz, 0.5 / nz, 1.0 - 0.5 / nz);
        let fog = textureSampleLevel(cv_fog, sky_sampler, vec3<f32>(uv, w), 0.0);
        light = light * fog.a + alpha * fog.rgb;
    }
    var seen: CloudSeen;
    seen.value = vec4<f32>(light, acc.transmittance);
    seen.first = acc.first;
    return seen;
}

// Pixels per walk tile (Rust: passes::clouds::view::TILE).
const CLOUD_TILE: vec2<u32> = vec2<u32>(4u, 2u);

// The tile pixel walked this frame (CloudFrame.phase: the eight in turn,
// far apart from one frame to the next).
fn cloud_phase_offset(phase: u32) -> vec2<u32> {
    return array<vec2<u32>, 8>(
        vec2<u32>(0u, 0u), vec2<u32>(2u, 1u), vec2<u32>(1u, 0u), vec2<u32>(3u, 1u),
        vec2<u32>(2u, 0u), vec2<u32>(0u, 1u), vec2<u32>(3u, 0u), vec2<u32>(1u, 1u),
    )[phase & 7u];
}

@compute @workgroup_size(8, 8, 1)
fn cloud_walk(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (any(gid.xy * CLOUD_TILE >= size)) {
        return;
    }
    let pixel = min(gid.xy * CLOUD_TILE + cloud_phase_offset(u_sky.clouds.phase), size - 1u);
    let seen = cloud_walk_pixel(pixel, textureLoad(cv_depth, pixel, 0).x);
    textureStore(cv_walk_out, gid.xy, seen.value);
    textureStore(cv_walk_t_out, gid.xy, vec4<f32>(seen.first, 0.0, 0.0, 0.0));
}

// The previous frame's pixel that saw the point `t` metres along this
// frame's ray `d` (camera-relative matrices, as primary.wgsl).
fn cloud_prev_pixel(d: vec3<f32>, t: f32) -> vec2<i32> {
    let prev_off = d * t + u_camera.position - u_camera.prev_position;
    let c = u_camera.prev_view_proj * vec4<f32>(prev_off, 1.0);
    if (c.w <= 1e-6) {
        return vec2<i32>(-1);
    }
    // Without the change of TAA jitter between the frames (the matrices
    // hold it), so a still camera maps every pixel onto itself instead of
    // drifting its history by a pixel now and then.
    let uv = clip_to_uv(c) + u_camera.jitter - u_camera.prev_jitter;
    return vec2<i32>(floor(uv * u_camera.resolution));
}

@compute @workgroup_size(8, 8, 1)
fn cloud_resolve(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (any(gid.xy >= size)) {
        return;
    }
    let f = u_sky.clouds;
    let pixel = gid.xy;
    let tile = pixel / CLOUD_TILE;
    var value = textureLoad(cv_walk, tile, 0);
    let first = textureLoad(cv_walk_t, tile, 0).x;
    let walked = all(pixel == min(tile * CLOUD_TILE + cloud_phase_offset(f.phase), size - 1u));
    let d = camera_ray_dir(pixel);
    let far = f.far_m / max(length(d.xz), 1e-4);
    // Where this pixel's clouds end: its surface, or the layer's far edge.
    let clip = min(textureLoad(cv_depth_r, pixel, 0).x, far);
    let moved = CLOUD_MOVING;
    var aux = vec2<f32>(first, clip);
    var age = 0u;
    if (!walked) {
        var from_history = false;
        if (f.history == 1u && (u_frame.flags & FRAME_FLAG_HISTORY_RESET) == 0u) {
            // Where last frame saw this pixel's cloud: along its own ray at
            // the tile's distance (the far edge without one), confirmed by
            // the history texel's own distance landing on the same texel.
            let q = cloud_prev_pixel(d, select(far, first, first >= 0.0));
            if (all(q >= vec2<i32>(0)) && all(q < vec2<i32>(size))) {
                let ht = textureLoad(cv_prev_walk_t, vec2<u32>(q) / CLOUD_TILE, 0).x;
                let q2 = cloud_prev_pixel(d, select(far, ht, ht >= 0.0));
                if (all(abs(q2 - q) <= vec2<i32>(1))) {
                    let packed = textureLoad(cv_hist_t, q, 0).x;
                    let h = cloud_unpack_dist(packed);
                    let h_age = cloud_unpack_age(packed);
                    // A still camera keeps every history (the TAA jitter
                    // alone moves silhouettes by a pixel); a moving one
                    // only a history that fits this pixel's depth and was
                    // walked within the last eight frames.
                    if (!moved || (h_age < CLOUD_AGE_MAX && cloud_history_fits(h, clip, f.cell_m))) {
                        value = textureLoad(cv_hist, q, 0);
                        aux = h;
                        age = min(h_age + 1u, CLOUD_AGE_MAX);
                        from_history = true;
                    }
                }
            }
        }
        if (!from_history && moved) {
            let fb = cloud_fallback(pixel, tile, first, clip, far, f.cell_m);
            value = fb.value;
            aux = fb.aux;
            age = fb.age;
        }
    }
    textureStore(cv_out, pixel, value);
    textureStore(cv_hist_out, pixel, value);
    textureStore(cv_hist_t_out, pixel, vec4<u32>(cloud_pack(aux, age), 0u, 0u, 0u));
}

// Bits of a history_t texel's clip distance (the low mantissa bits of its
// f16, at most 0.8 % of it, under the depth slack) holding the frames since
// the pixel was walked.
const CLOUD_AGE_SHIFT: u32 = 16u;
const CLOUD_AGE_MASK: u32 = 7u;
// Age at which a moving camera drops a history: every pixel is walked once
// in eight frames, so an older history followed a reprojection chain that
// never met a walked pixel.
const CLOUD_AGE_MAX: u32 = 7u;

fn cloud_pack(aux: vec2<f32>, age: u32) -> u32 {
    let p = pack2x16float(min(aux, vec2<f32>(CLOUD_DIST_MAX)));
    return (p & ~(CLOUD_AGE_MASK << CLOUD_AGE_SHIFT)) | (age << CLOUD_AGE_SHIFT);
}

fn cloud_unpack_dist(p: u32) -> vec2<f32> {
    return unpack2x16float(p & ~(CLOUD_AGE_MASK << CLOUD_AGE_SHIFT));
}

fn cloud_unpack_age(p: u32) -> u32 {
    return (p >> CLOUD_AGE_SHIFT) & CLOUD_AGE_MASK;
}

// A moving camera's pixel without a history that fits: its clouds, first
// cloud and clip distances, and age.
struct CloudFallback {
    value: vec4<f32>,
    aux: vec2<f32>,
    age: u32,
}

// The walked pixel of tile `t` this frame.
fn cloud_walked_pixel(t: vec2<u32>) -> vec2<u32> {
    return min(t * CLOUD_TILE + cloud_phase_offset(u_sky.clouds.phase), u_frame.internal_size - 1u);
}

// Clouds for a pixel whose history a moving camera dropped: a walked
// value fits when its cloud does not start behind this pixel's surface
// and its walk was not clipped at a nearer surface than this
// pixel's (`cloud_history_fits`). The tile's own walked value when it fits,
// else the nearest fitting one of the eight neighbouring tiles (at a leaf's
// edge the tile's walked pixel often hit the leaf while the sky just
// uncovered beside it needs the clouds behind). With none: no cloud when
// the tile's walk found its cloud behind this surface, else no cloud for
// now, kept as unknown (clipped at 0) so the next frame tries again.
fn cloud_fallback(pixel: vec2<u32>, tile: vec2<u32>, first: f32, clip: f32, far: f32, cell: f32) -> CloudFallback {
    var out: CloudFallback;
    out.value = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    out.age = 0u;
    // The walked pixels' clip distances take this pixel's far edge (a few
    // pixels away it differs by well under the slack).
    let own = cloud_walked_pixel(tile);
    let own_clip = min(textureLoad(cv_depth_r, own, 0).x, far);
    if (cloud_history_fits(vec2<f32>(first, own_clip), clip, cell)) {
        out.value = textureLoad(cv_walk, tile, 0);
        out.aux = vec2<f32>(first, clip);
        return out;
    }
    let tiles = vec2<i32>((u_frame.internal_size + CLOUD_TILE - 1u) / CLOUD_TILE);
    var best = vec2<i32>(-1);
    var best_d = 0xffffffffu;
    var best_first = -1.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let n = vec2<i32>(tile) + vec2<i32>(dx, dy);
            if ((dx == 0 && dy == 0) || any(n < vec2<i32>(0)) || any(n >= tiles)) {
                continue;
            }
            let wp = cloud_walked_pixel(vec2<u32>(n));
            let o = vec2<i32>(wp) - vec2<i32>(pixel);
            let dist = u32(o.x * o.x + o.y * o.y);
            if (dist >= best_d) {
                continue;
            }
            let nf = textureLoad(cv_walk_t, vec2<u32>(n), 0).x;
            let nc = min(textureLoad(cv_depth_r, wp, 0).x, far);
            if (cloud_history_fits(vec2<f32>(nf, nc), clip, cell)) {
                best = n;
                best_d = dist;
                best_first = nf;
            }
        }
    }
    if (best.x >= 0) {
        out.value = textureLoad(cv_walk, vec2<u32>(best), 0);
        out.aux = vec2<f32>(best_first, clip);
    } else if (first >= 0.0 && first > clip + cloud_depth_slack(clip, cell)) {
        // The tile's walked cloud starts behind this pixel's surface.
        out.aux = vec2<f32>(-1.0, clip);
    } else {
        // Nothing walked nearby saw this pixel's surface (a gap in the
        // leaves just uncovered): walk it now.
        let seen = cloud_walk_pixel(pixel, textureLoad(cv_depth_r, pixel, 0).x);
        out.value = seen.value;
        out.aux = vec2<f32>(seen.first, clip);
    }
    return out;
}

// How far two distances along a ray may differ and still count as the
// same surface: a cell, or 3 % of the distance (the history's distances
// are last frame's, from last frame's camera).
fn cloud_depth_slack(t: f32, cell: f32) -> f32 {
    return max(cell, 0.03 * t);
}

// Whether a history pixel with first cloud `h.x` (-1: none), clipped at
// `h.y`, fits a pixel whose clouds end at `clip` this frame: its cloud
// must not lie behind this surface, and it must not have been cut off by
// a nearer surface than this one (the clouds between would be
// missing).
fn cloud_history_fits(h: vec2<f32>, clip: f32, cell: f32) -> bool {
    let c = min(clip, CLOUD_DIST_MAX);
    let slack = cloud_depth_slack(c, cell);
    let behind = h.x >= 0.0 && h.x > c + slack;
    let cut = h.y < c - slack;
    return !behind && !cut;
}
