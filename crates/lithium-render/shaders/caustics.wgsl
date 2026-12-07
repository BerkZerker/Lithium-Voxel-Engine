// caustics.wgsl: the sunlight a rippled water surface focuses on the
// surfaces under it (water.md "Caustics"; water-math §15c).
// A procedural network: two layers of animated cells whose borders are
// bright, sampled where the refracted sun ray through the point met the
// surface, per level 0 voxel (the voxel look). Included by translucent.
// wgsl (a bed seen through the surface) and shade.wgsl (a bed seen from
// under water); needs u_frame.

// Mean of caustic_network over the plane (measured; the gain keeps the
// mean light).
const CAUSTIC_MEAN: f32 = 0.225;
// Width of a bright border, in cells.
const CAUSTIC_LINE: f32 = 0.22;
// Depth (m) over which caustics form below the surface, and the depth
// scale over which they blur out.
const CAUSTIC_FORM_M: f32 = 0.25;
const CAUSTIC_FADE_M: f32 = 6.0;
// Index of refraction for the sun's path into water.
const CAUSTIC_IOR: f32 = 1.33;

fn caustic_hash(c: vec2<i32>) -> vec2<f32> {
    var n = (u32(c.x) * 1597334677u) ^ (u32(c.y) * 3812015801u);
    n = n * 1597334677u;
    n = n ^ (n >> 16u);
    return vec2<f32>(f32(n & 0xFFFFu) / 65536.0, f32(n * 747796405u) / 4294967296.0);
}

// Distance from `p` (cells from whole cell `cell0`) to the nearest
// border of the animated cells.
fn caustic_cells(p: vec2<f32>, cell0: vec2<i32>, t: f32) -> f32 {
    let c = floor(p);
    let f = p - c;
    var d1 = 8.0;
    var d2 = 8.0;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let o = vec2<f32>(f32(i), f32(j));
            let h = caustic_hash(vec2<i32>(c) + cell0 + vec2<i32>(i, j));
            let q = o + 0.5 + 0.4 * sin(vec2<f32>(t, 1.3 * t) + 6.2831853 * h);
            let d = length(q - f);
            if (d < d1) {
                d2 = d1;
                d1 = d;
            } else if (d < d2) {
                d2 = d;
            }
        }
    }
    return d2 - d1;
}

// The caustic network at surface point `p` (cells from the render
// origin), time `t`: 0 in the dark cells, about 1 on the bright lines.
// The layers are anchored to the world (u_frame.caustic): the second is
// the first scaled by 1.6 and offset by (3.1, 7.7) cells.
fn caustic_network(p: vec2<f32>, t: f32) -> f32 {
    let o = u_frame.caustic;
    let a = caustic_cells(p + o.frac_a, o.cell_a, t);
    let b = caustic_cells(p * 1.6 + o.frac_b, o.cell_b, 1.4 * t);
    let la = pow(clamp(1.0 - a / CAUSTIC_LINE, 0.0, 1.0), 3.0);
    let lb = pow(clamp(1.0 - b / CAUSTIC_LINE, 0.0, 1.0), 3.0);
    return min(la + 0.7 * lb, 1.6);
}

// Gain on the sunlight at point `p` (metres, render-relative) `depth`
// metres under a still surface, with normal `n`: 1 on average, from about
// half in the dark cells to three times the mean on the lines at
// strength 1; 1 when caustics are off or the sun is down.
fn caustic_gain(p: vec3<f32>, depth: f32, n: vec3<f32>) -> f32 {
    let k = u_frame.look.caustics;
    let sun = u_frame.sun_dir;
    if (k <= 0.0 || depth <= 0.0 || sun.y <= 0.0) {
        return 1.0;
    }
    // The voxel's centre, then up the refracted sun ray to the surface.
    let vp = (floor(p * 16.0) + 0.5) / 16.0;
    let r = refract(-sun, vec3<f32>(0.0, 1.0, 0.0), 1.0 / CAUSTIC_IOR);
    let at = vp.xz + r.xz * (depth / r.y);
    let c = caustic_network(at / u_frame.look.caustic_size, u_frame.wind.time * u_frame.look.caustic_speed * 6.2831853);
    let fade = (1.0 - exp(-depth / CAUSTIC_FORM_M)) * exp(-depth / CAUSTIC_FADE_M) * max(n.y, 0.0);
    return max(1.0 + 0.5 * k * fade * (c / CAUSTIC_MEAN - 1.0), 0.0);
}
