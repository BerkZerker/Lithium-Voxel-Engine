// sky_luts.wgsl: the lookup tables of Hillaire's sky, one entry point per
// table (Rust twin: lithium_render::passes::sky). Each entry has its own group 2 bindings (disjoint numbers), since
// a table it writes is a sampled input of a later one.
//
// - `transmittance_lut` (256x64): transmittance to the top of the
//   atmosphere by height and zenith cosine. When the atmosphere changes.
// - `multiscatter_lut` (32x32, 64 threads per texel): Hillaire's O(1)
//   multiple scattering term Psi_ms by height and sun zenith cosine. When
//   the atmosphere or the ground albedo changes.
// - `sky_view_lut` (192x108): sky radiance around the camera, in final
//   light units (sun illuminance and sky intensity applied, night sky
//   added, plus the body opposite the key light — the sun's twilight
//   under the moon — while it can light the sky). Every frame.
// - `ambient_cube` (one workgroup of 64): the cosine-weighted average of the
//   sky view over the hemisphere around each axis direction (irradiance
//   / pi), for sky_ambient. Every frame.
// - `aerial_lut` (32x32x32): in-scattered light and transmittance from
//   the camera to each froxel, for aerial perspective. Every frame.

#include "atmosphere.wgsl"
#include "frame.wgsl"

// ---- transmittance ----
@group(2) @binding(0) var tr_out: texture_storage_2d<rgba16float, write>;
@group(2) @binding(1) var<uniform> tr_atmo: AtmosphereUniform;

@compute @workgroup_size(8, 8)
fn transmittance_lut(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= u32(TRANSMITTANCE_W) || gid.y >= u32(TRANSMITTANCE_H)) {
        return;
    }
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(TRANSMITTANCE_W, TRANSMITTANCE_H);
    let p = transmittance_params(tr_atmo, uv);
    let t = exp(-optical_depth_to_top(tr_atmo, p.x, p.y));
    textureStore(tr_out, gid.xy, vec4<f32>(t, 1.0));
}

// ---- multiple scattering ----
@group(2) @binding(10) var ms_transmittance: texture_2d<f32>;
@group(2) @binding(11) var ms_sampler: sampler;
@group(2) @binding(12) var<uniform> ms_atmo: AtmosphereUniform;
@group(2) @binding(13) var ms_out: texture_storage_2d<rgba16float, write>;

var<workgroup> wg_ms_l: array<vec3<f32>, 64>;
var<workgroup> wg_ms_f: array<vec3<f32>, 64>;

// One workgroup per texel; its 64 threads integrate 8x8 directions over
// the sphere (uniform in solid angle) with unit sun illuminance and an
// isotropic phase, then sum: L_2nd and f_ms, and Psi = L_2nd / (1 - f_ms).
@compute @workgroup_size(64)
fn multiscatter_lut(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) li: u32) {
    let a = ms_atmo;
    var uv = (vec2<f32>(wg.xy) + 0.5) / MULTISCATTER_SIZE;
    uv = vec2<f32>(sub_uv_to_unit(uv.x, MULTISCATTER_SIZE), sub_uv_to_unit(uv.y, MULTISCATTER_SIZE));
    let mu_s = uv.x * 2.0 - 1.0;
    let sun_dir = vec3<f32>(sqrt(clamp(1.0 - mu_s * mu_s, 0.0, 1.0)), mu_s, 0.0);
    let r = a.bottom_radius + clamp(uv.y + PLANET_RADIUS_OFFSET, 0.0, 1.0) * (a.top_radius - a.bottom_radius - PLANET_RADIUS_OFFSET);
    let pos = vec3<f32>(0.0, r, 0.0);
    let i = 0.5 + f32(li / 8u);
    let j = 0.5 + f32(li % 8u);
    let theta = 2.0 * PI * i / 8.0;
    let phi = acos(1.0 - 2.0 * j / 8.0);
    let dir = vec3<f32>(cos(theta) * sin(phi), cos(phi), sin(theta) * sin(phi));
    let res = integrate_scattered_luminance(
        a, ms_transmittance, ms_transmittance, ms_sampler, false,
        pos, dir, sun_dir, vec3<f32>(1.0), true, 20.0, false, false, 9.0e6,
    );
    let weight = 4.0 * PI / 64.0;
    wg_ms_l[li] = res.luminance * weight;
    wg_ms_f[li] = res.multi_scat_as_1 * weight;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if (li < stride) {
            wg_ms_l[li] += wg_ms_l[li + stride];
            wg_ms_f[li] += wg_ms_f[li + stride];
        }
        workgroupBarrier();
    }
    if (li == 0u) {
        let isotropic = 1.0 / (4.0 * PI);
        let f_ms = wg_ms_f[0] * isotropic;
        let l2 = wg_ms_l[0] * isotropic;
        // The geometric series of every further scattering order.
        let psi = l2 / max(vec3<f32>(1.0) - f_ms, vec3<f32>(1e-3));
        textureStore(ms_out, wg.xy, vec4<f32>(psi, 1.0));
    }
}

// ---- sky view ----
@group(2) @binding(20) var sv_transmittance: texture_2d<f32>;
@group(2) @binding(21) var sv_multiscatter: texture_2d<f32>;
@group(2) @binding(22) var sv_sampler: sampler;
@group(2) @binding(23) var<uniform> sv_atmo: AtmosphereUniform;
@group(2) @binding(24) var sv_out: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn sky_view_lut(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= u32(SKY_VIEW_W) || gid.y >= u32(SKY_VIEW_H)) {
        return;
    }
    let a = sv_atmo;
    let r = a.camera_height;
    let uv = (vec2<f32>(gid.xy) + 0.5) / vec2<f32>(SKY_VIEW_W, SKY_VIEW_H);
    let params = sky_view_params(a, uv, r);
    let view_zenith_cos = params.x;
    let light_view_cos = params.y;
    let mu_s = u_frame.sun_dir.y;
    let sun_dir = vec3<f32>(sqrt(clamp(1.0 - mu_s * mu_s, 0.0, 1.0)), mu_s, 0.0);
    let sin_v = sqrt(clamp(1.0 - view_zenith_cos * view_zenith_cos, 0.0, 1.0));
    let dir = vec3<f32>(sin_v * light_view_cos, view_zenith_cos, sin_v * sqrt(clamp(1.0 - light_view_cos * light_view_cos, 0.0, 1.0)));
    let res = integrate_scattered_luminance(
        a, sv_transmittance, sv_multiscatter, sv_sampler, true,
        vec3<f32>(0.0, r, 0.0), dir, sun_dir, a.sun_illuminance, true, 30.0, true, true, 9.0e6,
    );
    var luminance = res.luminance;
    if (any(a.counter_illuminance > vec3<f32>(0.0))) {
        let counter = integrate_scattered_luminance(
            a, sv_transmittance, sv_multiscatter, sv_sampler, true,
            vec3<f32>(0.0, r, 0.0), dir, -sun_dir, a.counter_illuminance, true, 30.0, true, true, 9.0e6,
        );
        luminance += counter.luminance;
    }
    textureStore(sv_out, gid.xy, vec4<f32>(luminance + a.night_sky, 1.0));
}

// ---- ambient cube ----
@group(2) @binding(30) var am_sky_view: texture_2d<f32>;
@group(2) @binding(31) var am_sampler: sampler;
@group(2) @binding(32) var<uniform> am_atmo: AtmosphereUniform;
// +X, -X, +Y, -Y, +Z, -Z: irradiance / pi of a face with that normal.
@group(2) @binding(33) var<storage, read_write> am_out: array<vec4<f32>, 6>;

// Directions sampled: AMBIENT_SAMPLES_U x AMBIENT_SAMPLES_V, uniform in
// solid angle; the 64 threads take 16 columns of 4 and 4 rows of 8.
const AMBIENT_SAMPLES_U: u32 = 64u;
const AMBIENT_SAMPLES_V: u32 = 32u;

var<workgroup> wg_am: array<array<vec3<f32>, 6>, 64>;

@compute @workgroup_size(64)
fn ambient_cube(@builtin(local_invocation_index) li: u32) {
    let a = am_atmo;
    var acc = array<vec3<f32>, 6>();
    let tu = li % 16u;
    let tv = li / 16u;
    for (var du = 0u; du < 4u; du++) {
        for (var dv = 0u; dv < 8u; dv++) {
            let u = (f32(tu * 4u + du) + 0.5) / f32(AMBIENT_SAMPLES_U);
            let v = (f32(tv * 8u + dv) + 0.5) / f32(AMBIENT_SAMPLES_V);
            let y = 1.0 - 2.0 * v;
            let s = sqrt(max(1.0 - y * y, 0.0));
            let phi = 2.0 * PI * u;
            let d = vec3<f32>(s * cos(phi), y, s * sin(phi));
            let uv = sky_view_uv_of(a, d, u_frame.sun_dir, a.camera_height);
            let l = textureSampleLevel(am_sky_view, am_sampler, uv, 0.0).rgb;
            acc[0] += l * max(d.x, 0.0);
            acc[1] += l * max(-d.x, 0.0);
            acc[2] += l * max(d.y, 0.0);
            acc[3] += l * max(-d.y, 0.0);
            acc[4] += l * max(d.z, 0.0);
            acc[5] += l * max(-d.z, 0.0);
        }
    }
    wg_am[li] = acc;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if (li < stride) {
            for (var k = 0u; k < 6u; k++) {
                wg_am[li][k] += wg_am[li + stride][k];
            }
        }
        workgroupBarrier();
    }
    if (li < 6u) {
        // (1/pi) * sum L max(n.w, 0) * (4 pi / N).
        let n = f32(AMBIENT_SAMPLES_U * AMBIENT_SAMPLES_V);
        am_out[li] = vec4<f32>(wg_am[0][li] * (4.0 / n), 0.0);
    }
}

// ---- aerial perspective ----
@group(2) @binding(40) var ap_transmittance: texture_2d<f32>;
@group(2) @binding(41) var ap_multiscatter: texture_2d<f32>;
@group(2) @binding(42) var ap_sampler: sampler;
@group(2) @binding(43) var<uniform> ap_atmo: AtmosphereUniform;
@group(2) @binding(44) var ap_out: texture_storage_3d<rgba16float, write>;

@compute @workgroup_size(4, 4, 4)
fn aerial_lut(@builtin(global_invocation_id) gid: vec3<u32>) {
    let n = u32(AERIAL_SLICES);
    if (any(gid >= vec3<u32>(n))) {
        return;
    }
    let a = ap_atmo;
    // The froxel's direction from the camera (camera-centred matrices).
    let uv = (vec2<f32>(gid.xy) + 0.5) / AERIAL_SLICES;
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let ph = u_camera.inv_view_proj * vec4<f32>(ndc, 1.0, 1.0);
    var dir = normalize(ph.xyz / ph.w);
    let cam = vec3<f32>(0.0, a.camera_height, 0.0);
    var t_max = aerial_km(a, (f32(gid.z) + 0.5) / AERIAL_SLICES);
    // A froxel under the planet's surface is moved onto it.
    var end = cam + t_max * dir;
    if (length(end) <= a.bottom_radius + PLANET_RADIUS_OFFSET) {
        end = normalize(end) * (a.bottom_radius + PLANET_RADIUS_OFFSET + 0.001);
        dir = normalize(end - cam);
        t_max = length(end - cam);
    }
    let samples = max(1.0, f32(gid.z + 1u) * 2.0);
    let res = integrate_scattered_luminance(
        a, ap_transmittance, ap_multiscatter, ap_sampler, true,
        cam, dir, u_frame.sun_dir, a.sun_illuminance, false, samples, false, true, t_max,
    );
    var luminance = res.luminance;
    if (any(a.counter_illuminance > vec3<f32>(0.0))) {
        let counter = integrate_scattered_luminance(
            a, ap_transmittance, ap_multiscatter, ap_sampler, true,
            cam, dir, -u_frame.sun_dir, a.counter_illuminance, false, samples, false, true, t_max,
        );
        luminance += counter.luminance;
    }
    let transmittance = dot(res.transmittance, vec3<f32>(1.0 / 3.0));
    textureStore(ap_out, gid, vec4<f32>(luminance, 1.0 - transmittance));
}
