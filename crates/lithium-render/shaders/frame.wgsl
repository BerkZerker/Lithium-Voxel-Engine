// frame.wgsl: bind group 1, per-frame camera and settings uniforms.
// Rust twin: the `frame` bind group layout in lithium_render::renderer
// (Renderer::new; CameraUniform, FrameUniform).

#include "common.wgsl"

@group(1) @binding(0) var<uniform> u_camera: CameraUniform;
@group(1) @binding(1) var<uniform> u_frame: FrameUniform;

// Unit direction of the primary ray through the centre of internal-resolution
// pixel `pixel`. The inverse view-projection is camera-centred, so the
// near-plane point (reverse-Z: depth 1) is the direction scaled by `near`.
fn camera_ray_dir(pixel: vec2<u32>) -> vec3<f32> {
    return view_ray_dir(view_pixel(pixel));
}

// The ray through camera pixel `c`'s centre (camera_ray_dir without the
// lighting checker's mapping).
fn view_ray_dir(c: vec2<u32>) -> vec3<f32> {
    let uv = (vec2<f32>(c) + 0.5) * u_camera.inv_resolution;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let p = u_camera.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    return normalize(p.xyz / p.w);
}

// ---- lighting checker (Rust: RenderSettings::lighting_checker,
// FRAME_FLAG_CHECKER_SPACE) ----
// The lighting passes run in a compact image half as wide as the internal
// one: lighting pixel p is internal pixel (2 p.x + (p.y & 1), p.y), a
// fixed checker of every other pixel. The camera stays the internal one;
// these helpers map between the two.

fn checker_space() -> bool {
    return (u_frame.flags & FRAME_FLAG_CHECKER_SPACE) != 0u;
}

// The camera pixel of pass pixel `p`.
fn view_pixel(p: vec2<u32>) -> vec2<u32> {
    return select(p, vec2<u32>(2u * p.x + (p.y & 1u), p.y), checker_space());
}

// The screen uv of pass pixel `p`'s centre.
fn pixel_uv(p: vec2<u32>) -> vec2<f32> {
    return (vec2<f32>(view_pixel(p)) + 0.5) * u_camera.inv_resolution;
}

// The pass pixel holding screen point `uv` (may lie outside the image).
fn uv_pixel(uv: vec2<f32>) -> vec2<i32> {
    let c = vec2<i32>(floor(uv * u_camera.resolution));
    return select(c, vec2<i32>(c.x >> 1u, c.y), checker_space());
}

// Bilinear history tap `j` (0..3) around screen point `uv`: the pass
// pixel and its weight. In the checker each row is shifted by its parity,
// so the taps are found row by row.
struct HistoryTap {
    q: vec2<i32>,
    w: f32,
}

fn history_tap(uv: vec2<f32>, j: i32) -> HistoryTap {
    let pp = uv * u_camera.resolution - 0.5;
    let o = vec2<i32>(j & 1, j >> 1u);
    var out: HistoryTap;
    if (!checker_space()) {
        let f = pp - floor(pp);
        let wv = select(1.0 - f, f, o == vec2<i32>(1));
        out.q = vec2<i32>(floor(pp)) + o;
        out.w = wv.x * wv.y;
        return out;
    }
    let y0 = floor(pp.y);
    let fy = pp.y - y0;
    let row = i32(y0) + o.y;
    let xr = (pp.x - f32(row & 1)) * 0.5;
    let fx = xr - floor(xr);
    out.q = vec2<i32>(i32(floor(xr)) + o.x, row);
    out.w = select(1.0 - fx, fx, o.x == 1) * select(1.0 - fy, fy, o.y == 1);
    return out;
}

// Screen uv ([0,1]^2, y down) of a camera-centred clip position.
fn clip_to_uv(c: vec4<f32>) -> vec2<f32> {
    let ndc = c.xy / c.w;
    return vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
}

// ---- wind (wind-math §3, §6) ----

// Value of a wind lattice point in [0, 1): common.wgsl wind_hash's top 24
// bits (Rust twin: lithium_core::wind::lattice_value).
fn wind_lattice(seed: u32, x: i32, z: i32) -> f32 {
    return f32(wind_hash(seed, x, z) >> 8u) / 16777216.0;
}

// Value noise in [-1, 1) at lattice point cell + frac, frac in [0, 1)
// (Rust twin: lithium_core::wind::value_noise).
fn wind_noise(seed: u32, cell: vec2<i32>, frac: vec2<f32>) -> f32 {
    let s = frac * frac * (3.0 - 2.0 * frac);
    let c1 = cell + vec2<i32>(1);
    let v00 = wind_lattice(seed, cell.x, cell.y);
    let v10 = wind_lattice(seed, c1.x, cell.y);
    let v01 = wind_lattice(seed, cell.x, c1.y);
    let v11 = wind_lattice(seed, c1.x, c1.y);
    let a = v00 + (v10 - v00) * s.x;
    let b = v01 + (v11 - v01) * s.x;
    return 2.0 * (a + (b - a) * s.y) - 1.0;
}

// One octave at level 0 voxel column `x` (xz) on a lattice of `scale`
// voxels scrolled by `cell + frac` lattice cells: integer lattice
// arithmetic, only the fraction in f32 (Rust twin: wind.rs `octave`).
fn wind_octave(seed: u32, x: vec2<i32>, scale: u32, cell: vec2<i32>, frac: vec2<f32>) -> f32 {
    let s = i32(scale);
    // Floor division (WGSL `/` truncates towards zero).
    let q = (x - select(vec2<i32>(0), vec2<i32>(s - 1), x < vec2<i32>(0))) / s;
    let r = x - q * s;
    var f = vec2<f32>(r) / f32(s) - frac;
    var n = q - cell;
    let neg = f < vec2<f32>(0.0);
    f += select(vec2<f32>(0.0), vec2<f32>(1.0), neg);
    n -= select(vec2<i32>(0), vec2<i32>(1), neg);
    return wind_noise(seed, n, clamp(f, vec2<f32>(0.0), vec2<f32>(1.0)));
}

// Gust strength in [-1, 1) at level 0 voxel column `x`: the gust octave
// (wind-math §7). The turbulence octave is left to the CPU sway: four
// more hashes per foliage pixel measured 0.02 ms at 1080p.
fn wind_gust(x: vec2<i32>) -> f32 {
    let w = u_frame.wind;
    return wind_octave(w.gust_seed, x, w.gust_scale, w.gust_cell, w.gust_frac);
}
