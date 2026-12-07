// atmosphere.wgsl: Hillaire's 2020 sky and atmosphere model ("A Scalable
// and Production Ready Sky and Atmosphere Rendering Technique", EGSR
// 2020, and its reference implementation sebh/UnrealEngineSkyAtmosphere). No bindings: the lookup tables are
// passed in, so sky_luts.wgsl (which writes them) and sky.wgsl (which
// reads them) share this code.
//
// Units: kilometres. The planet frame has y up and the planet's centre
// at the origin; world directions are used as they are (the planet is
// flat at the scale of a view).

#include "common.wgsl"

// Rust twin: lithium_render::passes::sky::AtmosphereUniform (144 bytes).
struct AtmosphereUniform {
    // Per km at the surface.
    rayleigh_scattering: vec3<f32>,
    bottom_radius: f32,
    mie_scattering: vec3<f32>,
    top_radius: f32,
    mie_absorption: vec3<f32>,
    // -1 / scale height.
    rayleigh_exp_scale: f32,
    ozone_absorption: vec3<f32>,
    mie_exp_scale: f32,
    ground_albedo: vec3<f32>,
    mie_g: f32,
    // pi * sun_intensity * sun colour above the atmosphere * sky_intensity:
    // the illuminance the sky is lit by, in Lithium's light units.
    sun_illuminance: vec3<f32>,
    ozone_center: f32,
    // Radiance added to the sky (moon and stars), times sky_intensity.
    night_sky: vec3<f32>,
    ozone_half_width: f32,
    // Camera distance from the planet's centre.
    camera_height: f32,
    // Aerial perspective: km of atmosphere per metre of world distance
    // (Atmosphere::aerial_distance_scale / 1000), and the depth of the
    // volume in those km.
    aerial_km_per_m: f32,
    aerial_max_km: f32,
    // How much of the sky the camera's surroundings see (0 to 1, Rust:
    // fog::CameraSky): scales the aerial perspective (none in a cave).
    aerial_open: f32,
    // The other body's illuminance towards -FrameUniform.sun_dir
    // (the moon by day, the sun by night), like sun_illuminance; zero
    // when it cannot light the sky (the tables then skip it).
    counter_illuminance: vec3<f32>,
    _pad1: f32,
}

// Lookup table sizes (Rust: passes::sky::*_SIZE).
const TRANSMITTANCE_W: f32 = 256.0;
const TRANSMITTANCE_H: f32 = 64.0;
const MULTISCATTER_SIZE: f32 = 32.0;
const SKY_VIEW_W: f32 = 192.0;
const SKY_VIEW_H: f32 = 108.0;
const AERIAL_SLICES: f32 = 32.0;

// Samples are kept this far above the surface (km), as in the reference.
const PLANET_RADIUS_OFFSET: f32 = 0.01;

// Distance to the nearest intersection of the ray (o, d) with the sphere
// of radius r around the origin in front of o, or -1.
fn ray_sphere_nearest(o: vec3<f32>, d: vec3<f32>, r: f32) -> f32 {
    let b = dot(o, d);
    let c = dot(o, o) - r * r;
    let disc = b * b - c;
    if (disc < 0.0) {
        return -1.0;
    }
    let s = sqrt(disc);
    let t0 = -b - s;
    let t1 = -b + s;
    if (t0 >= 0.0) {
        return t0;
    }
    if (t1 >= 0.0) {
        return t1;
    }
    return -1.0;
}

struct Medium {
    scattering_rayleigh: vec3<f32>,
    scattering_mie: vec3<f32>,
    scattering: vec3<f32>,
    extinction: vec3<f32>,
}

fn sample_medium(a: AtmosphereUniform, height: f32) -> Medium {
    let h = max(height, 0.0);
    let rayleigh = exp(a.rayleigh_exp_scale * h);
    let mie = exp(a.mie_exp_scale * h);
    let ozone = clamp(1.0 - abs(h - a.ozone_center) / a.ozone_half_width, 0.0, 1.0);
    var m: Medium;
    m.scattering_rayleigh = a.rayleigh_scattering * rayleigh;
    m.scattering_mie = a.mie_scattering * mie;
    m.scattering = m.scattering_rayleigh + m.scattering_mie;
    m.extinction = m.scattering + a.mie_absorption * mie + a.ozone_absorption * ozone;
    return m;
}

fn rayleigh_phase(cos_theta: f32) -> f32 {
    return 3.0 / (16.0 * PI) * (1.0 + cos_theta * cos_theta);
}

// Henyey-Greenstein (the reference's default; Cornette-Shanks differs by
// under 1 % at g = 0.8).
fn mie_phase(g: f32, cos_theta: f32) -> f32 {
    let denom = 1.0 + g * g - 2.0 * g * cos_theta;
    return (1.0 - g * g) / (4.0 * PI * denom * sqrt(denom));
}

// Bruneton's transmittance table parametrisation (height, zenith cosine).
fn transmittance_uv(a: AtmosphereUniform, r: f32, mu: f32) -> vec2<f32> {
    let h = sqrt(max(a.top_radius * a.top_radius - a.bottom_radius * a.bottom_radius, 0.0));
    let rho = sqrt(max(r * r - a.bottom_radius * a.bottom_radius, 0.0));
    let disc = r * r * (mu * mu - 1.0) + a.top_radius * a.top_radius;
    let d = max(-r * mu + sqrt(max(disc, 0.0)), 0.0);
    let d_min = a.top_radius - r;
    let d_max = rho + h;
    return vec2<f32>((d - d_min) / (d_max - d_min), rho / h);
}

fn transmittance_params(a: AtmosphereUniform, uv: vec2<f32>) -> vec2<f32> {
    let h = sqrt(a.top_radius * a.top_radius - a.bottom_radius * a.bottom_radius);
    let rho = h * uv.y;
    let r = sqrt(rho * rho + a.bottom_radius * a.bottom_radius);
    let d_min = a.top_radius - r;
    let d_max = rho + h;
    let d = d_min + uv.x * (d_max - d_min);
    var mu = 1.0;
    if (d > 0.0) {
        mu = clamp((h * h - rho * rho - d * d) / (2.0 * r * d), -1.0, 1.0);
    }
    return vec2<f32>(r, mu);
}

// Optical depth from height r (from the centre) along zenith cosine mu to
// the top of the atmosphere: 40 midpoint samples spaced quadratically,
// the integral sun::sun_transmittance evaluates on the CPU.
fn optical_depth_to_top(a: AtmosphereUniform, r: f32, mu: f32) -> vec3<f32> {
    let disc = r * r * (mu * mu - 1.0) + a.top_radius * a.top_radius;
    let len = max(-r * mu + sqrt(max(disc, 0.0)), 0.0);
    var depth = vec3<f32>(0.0);
    for (var i = 0u; i < 40u; i++) {
        let u0 = f32(i) / 40.0;
        let u1 = f32(i + 1u) / 40.0;
        let t0 = len * u0 * u0;
        let t1 = len * u1 * u1;
        let t = 0.5 * (t0 + t1);
        let height = sqrt(r * r + t * t + 2.0 * r * mu * t) - a.bottom_radius;
        depth += sample_medium(a, height).extinction * (t1 - t0);
    }
    return depth;
}

// Map [0, 1] to texel centres of a `size` texel axis and back (keeps the
// end values on texel centres).
fn unit_to_sub_uv(u: f32, size: f32) -> f32 {
    return (u + 0.5 / size) * (size / (size + 1.0));
}

fn sub_uv_to_unit(u: f32, size: f32) -> f32 {
    return (u - 0.5 / size) * (size / (size - 1.0));
}

fn transmittance_to_sun(a: AtmosphereUniform, t_lut: texture_2d<f32>, s: sampler, r: f32, mu: f32) -> vec3<f32> {
    return textureSampleLevel(t_lut, s, transmittance_uv(a, r, mu), 0.0).rgb;
}

fn multiple_scattering(a: AtmosphereUniform, ms_lut: texture_2d<f32>, s: sampler, r: f32, mu_s: f32) -> vec3<f32> {
    let u = clamp(vec2<f32>(mu_s * 0.5 + 0.5, (r - a.bottom_radius) / (a.top_radius - a.bottom_radius)), vec2<f32>(0.0), vec2<f32>(1.0));
    let uv = vec2<f32>(unit_to_sub_uv(u.x, MULTISCATTER_SIZE), unit_to_sub_uv(u.y, MULTISCATTER_SIZE));
    return textureSampleLevel(ms_lut, s, uv, 0.0).rgb;
}

struct ScatterResult {
    // In-scattered radiance per unit sun illuminance (times `illuminance`).
    luminance: vec3<f32>,
    transmittance: vec3<f32>,
    // Multiple scattering transfer f_ms (the multiple scattering table only).
    multi_scat_as_1: vec3<f32>,
}

// Ray march single scattering (and, with `use_ms`, the multiple
// scattering approximation) from `pos` along `dir` to the atmosphere's
// edge, the ground or `t_max_max`. `ground` adds the sunlit ground where
// the ray ends on the planet. `mie_ray_phase` uses the real phase
// functions (isotropic otherwise, for the multiple scattering table).
// Sample counts: `samples`, or with `variable` between 4 and `samples`
// by length with a quadratic distribution (the reference's sky view).
fn integrate_scattered_luminance(
    a: AtmosphereUniform,
    t_lut: texture_2d<f32>,
    ms_lut: texture_2d<f32>,
    s: sampler,
    use_ms: bool,
    pos: vec3<f32>,
    dir: vec3<f32>,
    sun_dir: vec3<f32>,
    illuminance: vec3<f32>,
    ground: bool,
    samples: f32,
    variable: bool,
    mie_ray_phase: bool,
    t_max_max: f32,
) -> ScatterResult {
    var res: ScatterResult;
    res.luminance = vec3<f32>(0.0);
    res.transmittance = vec3<f32>(1.0);
    res.multi_scat_as_1 = vec3<f32>(0.0);
    let t_bottom = ray_sphere_nearest(pos, dir, a.bottom_radius);
    let t_top = ray_sphere_nearest(pos, dir, a.top_radius);
    var t_max = 0.0;
    if (t_bottom < 0.0) {
        if (t_top < 0.0) {
            return res;
        }
        t_max = t_top;
    } else if (t_top > 0.0) {
        t_max = min(t_top, t_bottom);
    }
    t_max = min(t_max, t_max_max);

    var count = samples;
    var count_floor = samples;
    var t_max_floor = t_max;
    if (variable) {
        count = mix(4.0, samples, clamp(t_max * 0.01, 0.0, 1.0));
        count_floor = floor(count);
        t_max_floor = t_max * count_floor / count;
    }
    let cos_theta = dot(sun_dir, dir);
    let mie_p = mie_phase(a.mie_g, cos_theta);
    let ray_p = rayleigh_phase(cos_theta);
    let uniform_phase = 1.0 / (4.0 * PI);

    var luminance = vec3<f32>(0.0);
    var throughput = vec3<f32>(1.0);
    var t = 0.0;
    var dt = 0.0;
    let segment = 0.3;
    for (var i = 0.0; i < count; i += 1.0) {
        if (variable) {
            var t0 = i / count_floor;
            var t1 = (i + 1.0) / count_floor;
            t0 = t0 * t0;
            t1 = t1 * t1;
            t0 = t_max_floor * t0;
            if (t1 > 1.0) {
                t1 = t_max;
            } else {
                t1 = t_max_floor * t1;
            }
            t = t0 + (t1 - t0) * segment;
            dt = t1 - t0;
        } else {
            let new_t = t_max * (i + segment) / count;
            dt = new_t - t;
            t = new_t;
        }
        let p = pos + t * dir;
        let height = length(p);
        let medium = sample_medium(a, height - a.bottom_radius);
        let sample_transmittance = exp(-medium.extinction * dt);
        let up = p / height;
        let mu_s = dot(sun_dir, up);
        let to_sun = transmittance_to_sun(a, t_lut, s, height, mu_s);
        var phase_scattering: vec3<f32>;
        if (mie_ray_phase) {
            phase_scattering = medium.scattering_mie * mie_p + medium.scattering_rayleigh * ray_p;
        } else {
            phase_scattering = medium.scattering * uniform_phase;
        }
        // The planet's shadow.
        let t_earth = ray_sphere_nearest(p, sun_dir, a.bottom_radius + PLANET_RADIUS_OFFSET);
        let earth_shadow = select(1.0, 0.0, t_earth >= 0.0);
        var ms = vec3<f32>(0.0);
        if (use_ms) {
            ms = multiple_scattering(a, ms_lut, s, height, mu_s);
        }
        let sc = illuminance * (earth_shadow * to_sun * phase_scattering + ms * medium.scattering);
        // Energy-conserving integration over the segment (Hillaire 2015).
        let ext = max(medium.extinction, vec3<f32>(1e-9));
        res.multi_scat_as_1 += throughput * (medium.scattering - medium.scattering * sample_transmittance) / ext;
        luminance += throughput * (sc - sc * sample_transmittance) / ext;
        throughput *= sample_transmittance;
    }
    if (ground && t_bottom > 0.0 && t_max == t_bottom) {
        // Sunlit ground at the end of the ray.
        let p = pos + t_bottom * dir;
        let height = length(p);
        let up = p / height;
        let mu_s = dot(sun_dir, up);
        let to_sun = transmittance_to_sun(a, t_lut, s, height, mu_s);
        luminance += illuminance * to_sun * throughput * max(mu_s, 0.0) * a.ground_albedo / PI;
    }
    res.luminance = luminance;
    res.transmittance = throughput;
    return res;
}

// Sky view table parametrisation (the reference's): x is the azimuth
// from the sun (squared towards the sun), y the zenith angle with the
// horizon in the middle and resolution concentrated near it.
fn sky_view_uv(a: AtmosphereUniform, intersects_ground: bool, view_zenith_cos: f32, light_view_cos: f32, r: f32) -> vec2<f32> {
    let v_horizon = sqrt(max(r * r - a.bottom_radius * a.bottom_radius, 0.0));
    let beta = acos(clamp(v_horizon / r, -1.0, 1.0));
    let zenith_horizon = PI - beta;
    var uv: vec2<f32>;
    if (!intersects_ground) {
        var coord = acos(clamp(view_zenith_cos, -1.0, 1.0)) / zenith_horizon;
        coord = 1.0 - sqrt(max(1.0 - coord, 0.0));
        uv.y = coord * 0.5;
    } else {
        let coord = (acos(clamp(view_zenith_cos, -1.0, 1.0)) - zenith_horizon) / beta;
        uv.y = sqrt(max(coord, 0.0)) * 0.5 + 0.5;
    }
    uv.x = sqrt(clamp(-light_view_cos * 0.5 + 0.5, 0.0, 1.0));
    return vec2<f32>(unit_to_sub_uv(uv.x, SKY_VIEW_W), unit_to_sub_uv(uv.y, SKY_VIEW_H));
}

// The inverse: (view zenith cosine, light-view azimuth cosine).
fn sky_view_params(a: AtmosphereUniform, uv_in: vec2<f32>, r: f32) -> vec2<f32> {
    let uv = vec2<f32>(sub_uv_to_unit(uv_in.x, SKY_VIEW_W), sub_uv_to_unit(uv_in.y, SKY_VIEW_H));
    let v_horizon = sqrt(max(r * r - a.bottom_radius * a.bottom_radius, 0.0));
    let beta = acos(clamp(v_horizon / r, -1.0, 1.0));
    let zenith_horizon = PI - beta;
    var view_zenith_cos: f32;
    if (uv.y < 0.5) {
        var coord = 1.0 - 2.0 * uv.y;
        coord = 1.0 - coord * coord;
        view_zenith_cos = cos(zenith_horizon * coord);
    } else {
        var coord = uv.y * 2.0 - 1.0;
        coord *= coord;
        view_zenith_cos = cos(zenith_horizon + beta * coord);
    }
    let x = uv.x * uv.x;
    return vec2<f32>(view_zenith_cos, -(x * 2.0 - 1.0));
}

// Sky view table coordinates of world direction `dir` (y up) seen from
// height r, with the sun towards `sun_dir`.
fn sky_view_uv_of(a: AtmosphereUniform, dir: vec3<f32>, sun_dir: vec3<f32>, r: f32) -> vec2<f32> {
    let up = vec3<f32>(0.0, 1.0, 0.0);
    let view_zenith_cos = dir.y;
    var light_view_cos = 1.0;
    let side_raw = cross(up, dir);
    if (dot(side_raw, side_raw) > 1e-12) {
        let side = normalize(side_raw);
        let forward = normalize(cross(side, up));
        let on_plane = vec2<f32>(dot(sun_dir, forward), dot(sun_dir, side));
        if (dot(on_plane, on_plane) > 1e-12) {
            light_view_cos = normalize(on_plane).x;
        }
    }
    let ground = ray_sphere_nearest(vec3<f32>(0.0, r, 0.0), dir, a.bottom_radius) >= 0.0;
    return sky_view_uv(a, ground, view_zenith_cos, light_view_cos, r);
}

// Aerial perspective volume: slice coordinate in [0, 1] of a distance
// (km of atmosphere) and the inverse, squared for detail near the camera.
fn aerial_w(a: AtmosphereUniform, km: f32) -> f32 {
    return sqrt(clamp(km / a.aerial_max_km, 0.0, 1.0));
}

fn aerial_km(a: AtmosphereUniform, w: f32) -> f32 {
    return w * w * a.aerial_max_km;
}
