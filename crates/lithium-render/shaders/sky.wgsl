// sky.wgsl: sky radiance, ambient and aerial perspective from Hillaire's
// atmosphere, plus the stars and the volumetric voxel clouds' lighting
// (lighting only, no world structure). Bind group 3 (Rust
// twin: lithium_render::passes::sky::SkyPass::read_layout): the lookup
// tables sky_luts.wgsl writes at the start of the frame. The primary sky,
// the GI miss radiance, the ambient term and the haze on surfaces all
// read the same tables, so they always agree.

#include "atmosphere.wgsl"
#include "frame.wgsl"
#include "sky_frame.wgsl"

@group(3) @binding(0) var sky_transmittance: texture_2d<f32>;
@group(3) @binding(1) var sky_multiscatter: texture_2d<f32>;
// Sky radiance around the camera in final light units.
@group(3) @binding(2) var sky_view: texture_2d<f32>;
// rgb: in-scattered light from the camera to the froxel; a: 1 - mean
// transmittance.
@group(3) @binding(3) var sky_aerial: texture_3d<f32>;
@group(3) @binding(4) var sky_sampler: sampler;
@group(3) @binding(5) var<uniform> u_atmosphere: AtmosphereUniform;
// Irradiance / pi of the sky on faces facing +X, -X, +Y, -Y, +Z, -Z.
@group(3) @binding(6) var<storage, read> sky_ambient_cube: array<vec4<f32>, 6>;

@group(3) @binding(7) var<uniform> u_sky: SkyFrame;
// The voxel clouds' window of columns and block tops (clouds.wgsl writes
// it; cloud_window.wgsl).
@group(3) @binding(8) var<storage, read> cloud_cells: array<vec4<u32>>;
// The cloud transmittance map along the key light (r), one texel per
// window column, toroidal like the columns; one per cloud level, level k's
// in rows k W .. (k + 1) W.
@group(3) @binding(9) var cloud_shadow_map: texture_2d<f32>;
// Fire's smoke: the sun's transmittance from each block of 2x2x2 cells of
// levels 0 and 1 (smoke_step.wgsl), a texel per four blocks along x,
// toroidal like the cells.
@group(3) @binding(10) var smoke_light0: texture_3d<f32>;
@group(3) @binding(11) var smoke_light1: texture_3d<f32>;

#include "cloud_window.wgsl"

// passes::sky::SKY_FLAG_STARS
const SKY_FLAG_STARS: u32 = 1u;
// passes::sky::SKY_FLAG_CLOUDS
const SKY_FLAG_CLOUDS: u32 = 2u;
// passes::sky::SKY_FLAG_UNKNOWN: the camera is where no level has loaded
// the world.
const SKY_FLAG_UNKNOWN: u32 = 4u;
// passes::sky::SKY_FLAG_SMOKE: fire's smoke is drawn and its light field
// holds this frame's step.
const SKY_FLAG_SMOKE: u32 = 8u;

// The sun's transmittance through the smoke from window-local cell `w`
// of smoke level `k` (in the window): its block's.
fn smoke_light_cell(k: u32, w: vec3<i32>) -> f32 {
    let b = smoke_slot(u_sky.smoke.levels[k], w) >> vec3<u32>(1u);
    let t = smoke_light_texel(b);
    if (k == 0u) {
        return textureLoad(smoke_light0, t, 0)[b.x & 3u];
    }
    return textureLoad(smoke_light1, t, 0)[b.x & 3u];
}

// The light of window-local block `b` of level `k`, clamped into the
// window.
fn smoke_light_block(k: u32, b: vec3<i32>) -> f32 {
    let top = vec3<i32>(SMOKE_DIMS / 2u) - vec3<i32>(1);
    return smoke_light_cell(k, clamp(b, vec3<i32>(0), top) * 2);
}

// The sun's transmittance through the smoke at window-local cell-space
// point `q` of level `k`, in cell `w`: its block's, or with [smoke]
// smooth_light trilinear between the centres of the eight blocks round
// it.
fn smoke_light_at(k: u32, w: vec3<i32>, q: vec3<f32>) -> f32 {
    if (u_sky.smoke.smooth_light == 0u) {
        return smoke_light_cell(k, w);
    }
    let g = q * 0.5 - 0.5;
    let lo = vec3<i32>(floor(g));
    let a = g - floor(g);
    let x0 = mix(
        mix(smoke_light_block(k, lo), smoke_light_block(k, lo + vec3<i32>(1, 0, 0)), a.x),
        mix(smoke_light_block(k, lo + vec3<i32>(0, 1, 0)), smoke_light_block(k, lo + vec3<i32>(1, 1, 0)), a.x),
        a.y,
    );
    let x1 = mix(
        mix(smoke_light_block(k, lo + vec3<i32>(0, 0, 1)), smoke_light_block(k, lo + vec3<i32>(1, 0, 1)), a.x),
        mix(smoke_light_block(k, lo + vec3<i32>(0, 1, 1)), smoke_light_block(k, lo + vec3<i32>(1, 1, 1)), a.x),
        a.y,
    );
    return mix(x0, x1, a.z);
}

// Transmittance of fire's smoke between render-relative point `p` and the
// key light (1 without smoke, outside its windows or with [smoke] shadow
// off): the light field's in the finest level holding it (smoke_light_at:
// hard-edged like the blocks, or smooth).
fn smoke_shadow(p: vec3<f32>) -> f32 {
    let f = u_sky.smoke;
    if ((u_sky.flags & SKY_FLAG_SMOKE) == 0u || f.shadow == 0u) {
        return 1.0;
    }
    for (var k = 0u; k < f.count; k++) {
        let l = f.levels[k];
        let w = smoke_local(l, p);
        if (smoke_in_window(w)) {
            return smoke_light_at(k, w, (p - l.corner) * l.inv_cell);
        }
    }
    return 1.0;
}

// The shadow map's texel of window-local column `w` of the level of `f`
// (1 outside).
fn cloud_shadow_texel(f: CloudFrame, w: vec2<i32>) -> f32 {
    if (!cloud_in_window(f, w)) {
        return 1.0;
    }
    let m = bitcast<vec2<u32>>(f.origin + w) & vec2<u32>(f.window - 1u);
    return textureLoad(cloud_shadow_map, vec2<i32>(m + vec2<u32>(0u, f.lod * f.window)), 0).r;
}

// Transmittance of the cloud layer between render-origin-relative point
// `p` and the key light (1 without clouds): `p` projected along the light
// onto the layer's base, looked up in the shadow map of the finest level
// that reaches that point (bilinear between column centres; 1 outside
// the window).
fn cloud_shadow(p: vec3<f32>) -> f32 {
    let l = u_frame.sun_dir;
    if ((u_sky.flags & SKY_FLAG_CLOUDS) == 0u || l.y <= 0.01) {
        return 1.0;
    }
    var f = u_sky.clouds;
    let s = (f.base_y - p.y) / l.y;
    let at = p.xz + l.xz * s;
    if (f.levels > 1u) {
        f = cloud_lod(f, cloud_level_at(f, length(at - u_camera.position.xz)));
    }
    let q = (at - f.corner) * f.inv_cell - 0.5;
    let w = vec2<i32>(floor(q));
    let a = q - floor(q);
    let t00 = cloud_shadow_texel(f, w);
    let t10 = cloud_shadow_texel(f, w + vec2<i32>(1, 0));
    let t01 = cloud_shadow_texel(f, w + vec2<i32>(0, 1));
    let t11 = cloud_shadow_texel(f, w + vec2<i32>(1, 1));
    let t = mix(mix(t00, t10, a.x), mix(t01, t11, a.x), a.y);
    return mix(1.0, t, f.shadow_fade);
}

// Share of the sky light inside a cloud cell that comes from above.
const CLOUD_INSIDE_UP: f32 = 0.85;

fn cloud_hg(c: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / (4.0 * PI * pow(max(1.0 + g2 - 2.0 * g * c, 1e-4), 1.5));
}

// Share of the key light a cloud point scatters towards the viewer
// through optical depth `od` towards the light, at cos(angle) `c`
// between the view ray and the light (sky-math §5): three octaves of
// multiple scattering (Wrenninge), each a forward lobe (the silver lining
// of thin edges against the sun) blended with an isotropic one, scaled so
// a sunlit face seen with the sun behind the viewer gets about 1.
fn cloud_scatter(od: f32, c: f32) -> f32 {
    var s = 0.0;
    var a = 1.0;
    var b = 1.0;
    var e = 1.0;
    for (var o = 0; o < 3; o++) {
        let phase = mix(cloud_hg(c, 0.8 * e), 1.0 / (4.0 * PI), 0.6);
        s += a * phase * exp(-od * b);
        a *= 0.6;
        b *= 0.2;
        e *= 0.5;
    }
    return min(s * 10.0, 4.0);
}

// Metres of cloud along the key light from render-relative `p`: point
// samples of the cells over seven doubling segments, 63.5 cells in all
// (a short march; Beer's law per cell).
fn cloud_light_depth(f: CloudFrame, p: vec3<f32>, l: vec3<f32>) -> f32 {
    var len = 0.0;
    var s = 0.0;
    var seg = 0.5 * f.cell_m;
    for (var i = 0; i < 7; i++) {
        if (cloud_inside(f, p + l * (s + 0.5 * seg))) {
            len += seg;
        }
        s += seg;
        seg *= 2.0;
    }
    return len;
}

// Light a cloud point `p` sends along view direction `v` (sky-math §5):
// `n` the face the view ray entered through (zero: inside the cloud). The key light through a short
// march towards it (dark where the cloud lies between, a bright rim at
// thin edges against it), and the sky's light, dimmer towards the
// layer's base (dark bellies).
fn cloud_shade(f: CloudFrame, p: vec3<f32>, n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    let l = u_frame.sun_dir;
    let key = u_frame.sun_color * u_frame.sun_intensity;
    var direct = vec3<f32>(0.0);
    if (l.y > -0.1 && u_frame.sun_intensity > 0.0) {
        let od = f.light_density * cloud_light_depth(f, p, l);
        direct = key * cloud_scatter(od, dot(v, l));
    }
    // Sky light: from above on tops, from below on bases, dimmed towards
    // the layer's base (the cloud above hides the sky: dark bellies).
    let hf = clamp((p.y - f.base_y) / max(f.top_y - f.base_y, 1.0), 0.0, 1.0);
    // The sky above lights the cloud as it is SEEN (the look's sky_view
    // gain): clouds are part of the sky's picture, and with the physical
    // sky their shaded sides read dim beige against the brighter sky.
    // The ground's light below keeps its radiance.
    let up = sky_ambient(vec3<f32>(0.0, 1.0, 0.0)) * u_frame.look.sky_view;
    let down = sky_ambient(vec3<f32>(0.0, -1.0, 0.0));
    // Inside a cell (no face) the light around is the cloud's own,
    // scattered from above, not the ground's below (otherwise in-cloud
    // fog reads brown).
    let w_up = select(0.5 + 0.5 * n.y, CLOUD_INSIDE_UP, all(n == vec3<f32>(0.0)));
    let amb = mix(down, up, w_up) * mix(0.35, 1.0, sqrt(hf));
    return cloud_white(f, f.albedo * (direct + amb * f.ambient));
}

// Cloud light `c` with CloudFrame.white of it turned to a neutral grey of
// the same luminance (keeps clouds white under a warm sun above green
// ground).
fn cloud_white(f: CloudFrame, c: vec3<f32>) -> vec3<f32> {
    return mix(c, vec3<f32>(luminance(c)), f.white);
}

// The cloud layer towards `dir` from the camera without walking the
// cells (bounce rays that escape, reflections): the column where the
// ray crosses the layer's base, seen from below (rgb light, a
// transmittance). Clear when the clouds are off, the camera is in or
// above the layer or `dir` does not rise into it.
fn cloud_flat(dir: vec3<f32>) -> vec4<f32> {
    let f = u_sky.clouds;
    let o = u_camera.position;
    if ((u_sky.flags & SKY_FLAG_CLOUDS) == 0u || dir.y <= 0.02 || o.y >= f.base_y) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let t = (f.base_y - o.y) / dir.y;
    let q = o.xz + dir.xz * t;
    let far = length(q - o.xz);
    if (far >= f.far_m) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    // The finest level that reaches the column.
    let g = cloud_lod(f, cloud_level_at(f, far));
    let m = cloud_column_at(g, cloud_window_cell(g, q));
    let n = cloud_count(m);
    if (n == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let fade = 1.0 - smoothstep(f.fade_m, f.far_m, far);
    let thick = f32(n) * g.cell_m;
    let a = (1.0 - exp(-f.density * thick / dir.y)) * fade;
    let l = u_frame.sun_dir;
    let key = u_frame.sun_color * u_frame.sun_intensity;
    let direct = key * cloud_scatter(f.light_density * thick / max(l.y, 0.1), dot(dir, l));
    let amb = sky_ambient(vec3<f32>(0.0, -1.0, 0.0));
    let light = cloud_white(f, f.albedo * (select(vec3<f32>(0.0), direct, l.y > -0.1) + amb * f.ambient));
    return vec4<f32>(light * a, 1.0 - a);
}

// Star cells per cube face edge (about a third of a degree each).
const STAR_CELLS: f32 = 256.0;
// Flux (radiance times solid angle) of the faintest and brightest stars;
// the count of stars brighter than f falls as f^-1.5 between them.
const STAR_FLUX_MIN: f32 = 2.0e-8;
const STAR_FLUX_MAX: f32 = 4.0e-6;

// Starlight towards `dir` (before the atmosphere): a hashed point per
// star-sphere cell, drawn as a Gaussian one pixel wide so it neither
// flickers nor vanishes between pixels; colours from blue-white to
// orange. The sphere turns with the hour (SkyFrame.star_*).
fn star_field(dir: vec3<f32>) -> vec3<f32> {
    let c = vec3<f32>(dot(u_sky.star_x.xyz, dir), dot(u_sky.star_y.xyz, dir), dot(u_sky.star_z.xyz, dir));
    let a = abs(c);
    var face = 0u;
    var uv = vec2<f32>(0.0);
    var major = 1.0;
    if (a.x >= a.y && a.x >= a.z) {
        face = select(1u, 0u, c.x > 0.0);
        uv = c.yz / a.x;
        major = a.x;
    } else if (a.y >= a.z) {
        face = select(3u, 2u, c.y > 0.0);
        uv = c.xz / a.y;
        major = a.y;
    } else {
        face = select(5u, 4u, c.z > 0.0);
        uv = c.xy / a.z;
        major = a.z;
    }
    let g = (uv * 0.5 + 0.5) * STAR_CELLS;
    let cell = vec2<u32>(clamp(floor(g), vec2<f32>(0.0), vec2<f32>(STAR_CELLS - 1.0)));
    let h0 = pcg_hash(cell.x + cell.y * 256u + face * 65536u + 0x51A2u);
    if (f32(h0 & 0xFFFFu) / 65536.0 >= u_sky.star_density) {
        return vec3<f32>(0.0);
    }
    let h1 = pcg_hash(h0);
    let centre = vec2<f32>(cell) + 0.15 + 0.7 * vec2<f32>(f32(h1 & 0xFFFFu), f32(h1 >> 16u)) / 65536.0;
    // Radians per cell near this point of the face (gnomonic grid).
    let cell_angle = (2.0 / STAR_CELLS) * major * major;
    let d = length(g - centre) * cell_angle;
    let sigma = max(u_sky.pixel_angle * 0.6, 1e-5);
    let h2 = pcg_hash(h1);
    let u = max(f32(h2 & 0xFFFFu) / 65536.0, 1e-4);
    let flux = min(STAR_FLUX_MIN * pow(u, -0.6667), STAR_FLUX_MAX);
    let warmth = f32(h2 >> 16u) / 65536.0;
    let tint = mix(vec3<f32>(0.75, 0.85, 1.0), vec3<f32>(1.0, 0.8, 0.6), warmth * warmth);
    let spread = exp(-0.5 * d * d / (sigma * sigma)) / (2.0 * PI * sigma * sigma);
    return tint * (flux * spread * u_sky.star_intensity);
}

// The clear sky's radiance towards `dir` (the sky-view table).
fn sky_clear(dir: vec3<f32>) -> vec3<f32> {
    let uv = sky_view_uv_of(u_atmosphere, dir, u_frame.sun_dir, u_atmosphere.camera_height);
    let c = textureSampleLevel(sky_view, sky_sampler, uv, 0.0).rgb;
    let blend = u_frame.look.horizon_blend;
    if (dir.y >= 0.0 || blend <= 0.0) {
        return warm_horizon(c, dir.y);
    }
    // Below the horizon: the planet's ground seen past the world's edge
    // fades into the horizon's haze over a few degrees, as the aerial
    // perspective fades the far terrain, instead of standing as a flat
    // plane.
    let h = normalize(vec3<f32>(dir.x, HORIZON_LIFT, dir.z));
    let huv = sky_view_uv_of(u_atmosphere, h, u_frame.sun_dir, u_atmosphere.camera_height);
    let hc = textureSampleLevel(sky_view, sky_sampler, huv, 0.0).rgb;
    return mix(c, warm_horizon(hc, 0.0), blend * exp(dir.y * HORIZON_FALLOFF));
}

// Sky light `c` towards a direction `y` high, its horizon band turned
// towards the sun's hue like the haze (haze_tint): fully at the horizon,
// a third left about 8 degrees up.
fn warm_horizon(c: vec3<f32>, y: f32) -> vec3<f32> {
    if (u_frame.look.haze_tint <= 0.0) {
        return c;
    }
    return mix(c, haze_tint(c), exp(-max(y, 0.0) * HORIZON_WARM_FALLOFF));
}

const HORIZON_WARM_FALLOFF: f32 = 8.0;

// Direction (y) of the horizon colour sky_clear fades the ground into,
// and how fast the fade falls off below the horizon (per unit of -dir.y:
// a third left about 4 degrees down at 16).
const HORIZON_LIFT: f32 = 0.01;
const HORIZON_FALLOFF: f32 = 16.0;

// Sky radiance towards `dir` without the sun disc: what a bounce ray that
// escapes the world receives (the sun ray counts the sun itself),
// clouds included (cloud_flat).
fn sky_without_sun(dir: vec3<f32>) -> vec3<f32> {
    var c = sky_clear(dir);
    if ((u_sky.flags & SKY_FLAG_CLOUDS) != 0u) {
        let cl = cloud_flat(dir);
        c = c * cl.a + cl.rgb;
    }
    return c;
}

// Radiance seen along a primary ray that missed the world: the sky plus
// the sun disc (FrameUniform.sun_color is already the colour after the
// atmosphere) and the stars; the voxel clouds in front are composited by
// shade.wgsl from the cloud view (cloud_view.wgsl).
fn sky_radiance(dir: vec3<f32>) -> vec3<f32> {
    // The look's gain on the sky as seen (a brighter, paler sky); the
    // sky's light (sky_ambient, the cache's misses) keeps the physical
    // radiance.
    var c = sky_clear(dir) * u_frame.look.sky_view;
    if (dot(dir, u_frame.sun_dir) > u_frame.sun_disc_cos) {
        c += u_frame.sun_color * u_frame.sun_intensity * 20.0;
    }
    if ((u_sky.flags & SKY_FLAG_STARS) != 0u && dir.y > 0.0) {
        // Stars through the air above the camera.
        let t = transmittance_to_sun(u_atmosphere, sky_transmittance, sky_sampler, u_atmosphere.camera_height, dir.y);
        c += star_field(dir) * t;
    }
    return c;
}

// sky_radiance with the cloud layer in front (cloud_flat): what a
// reflected or refracted ray that leaves the world sees.
fn sky_radiance_clouded(dir: vec3<f32>) -> vec3<f32> {
    var c = sky_radiance(dir);
    if ((u_sky.flags & SKY_FLAG_CLOUDS) != 0u) {
        let cl = cloud_flat(dir);
        c = c * cl.a + cl.rgb;
    }
    return c;
}

// Unoccluded sky irradiance / pi on a surface with normal `n`: the
// ambient cube (exact for the world's axis-aligned normals, weighted by
// the squared normal components otherwise).
fn sky_ambient(n: vec3<f32>) -> vec3<f32> {
    let n2 = n * n;
    let x = select(sky_ambient_cube[1].rgb, sky_ambient_cube[0].rgb, n.x >= 0.0);
    let y = select(sky_ambient_cube[3].rgb, sky_ambient_cube[2].rgb, n.y >= 0.0);
    let z = select(sky_ambient_cube[5].rgb, sky_ambient_cube[4].rgb, n.z >= 0.0);
    return n2.x * x + n2.y * y + n2.z * z;
}

// `color` of a surface `t` metres away seen through pixel uv `uv`
// (screen, [0, 1]^2), with the atmosphere between it and the camera.
fn aerial_perspective(color: vec3<f32>, uv: vec2<f32>, t: f32) -> vec3<f32> {
    if (u_atmosphere.aerial_km_per_m <= 0.0) {
        return color;
    }
    let w = aerial_w(u_atmosphere, t * u_atmosphere.aerial_km_per_m);
    // The air between is lit by the sky only as far as the camera's
    // surroundings see it (a sealed cave: none).
    let ap = textureSampleLevel(sky_aerial, sky_sampler, vec3<f32>(uv, w), 0.0) * u_atmosphere.aerial_open;
    return color * (1.0 - ap.a) + haze_tint(ap.rgb);
}

// Haze light `c` with LookUniform.haze_tint of its colour turned to the
// key light's hue at the same luminance (warms the air towards the sun:
// pink-orange at low sun, cream at noon). 0 leaves the atmosphere's
// colour.
fn haze_tint(c: vec3<f32>) -> vec3<f32> {
    let k = u_frame.look.haze_tint;
    if (k <= 0.0) {
        return c;
    }
    let s = u_frame.sun_color;
    let hue = s / max(luminance(s), 1e-6);
    return mix(c, luminance(c) * hue, k);
}
