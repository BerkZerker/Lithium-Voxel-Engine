// reflect.wgsl: the lighting pass's entry `specular`, the reflection ray
// of every glossy pixel (lobe-core sampling, glass in reflections,
// per-voxel reflections). Included by lighting.wgsl, whose bindings
// (out_specular), helpers (load_surface, sample2, Surface) and includes
// (ggx, cache, translucent) it uses: a part of that module, in a file of
// its own to keep lighting.wgsl small.

// Share of the GGX visible normals a reflection ray samples: the lobe's
// core, radially (u.x scaled into [0, SPEC_LOBE_CORE)). The tail of a
// near-mirror's lobe found bright emitters a few pixels at a time,
// producing fireflies the resolve could not average away (speckles round
// a torch's reflection in a polished floor); clamping to the core makes a
// glossy surface read as a mirror blurred by its roughness.
const SPEC_LOBE_CORE: f32 = 0.5;

// Entry `specular`, one thread per pixel: glossy opaque pixels (ggx.wgsl
// is_glossy) trace one reflection ray along a GGX visible-normal sample, shaded like a water reflection
// (translucent_hit_light: the sun and sky ambient at the hit, the sky
// without the sun on a miss), weighted by Smith G1 of the reflected
// direction (the VNDF estimator of BRDF * cos / pdf without Fresnel).
// The sun's lobe is added by the resolve (specular.wgsl), Fresnel by the
// composite (shade.wgsl). Other pixels write alpha -1.
@compute @workgroup_size(WG_X, WG_Y)
fn specular(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let pixel = gid.xy;
    let s = load_surface(pixel);
    if (!s.valid || !is_glossy(materials[s.material])) {
        textureStore(out_specular, pixel, vec4<f32>(0.0, 0.0, 0.0, -1.0));
        return;
    }
    let m = materials[s.material];
    let v = -camera_ray_dir(pixel);
    let n = s.n;
    let origin = s.origin;
    let u = sample2(pixel, 5u);
    let a = ggx_alpha(m.roughness);
    let b = basis(n);
    let ve = vec3<f32>(dot(v, b[0]), dot(v, b[1]), dot(v, b[2]));
    let h = b * sample_vndf(ve, a, vec2<f32>(u.x * SPEC_LOBE_CORE, u.y));
    let l = reflect(-v, h);
    let nl = dot(n, l);
    var e = vec3<f32>(0.0);
    var dist = REFLECT_DISTANCE;
    if (nl > 0.0) {
        if (TRACE_TRANSLUCENT) {
            // Through glass and water, tinted (otherwise a pane stops the
            // ray and shows its dark albedo, so a polished floor reflects
            // dark windows).
            trace_translucent_begin(true);
        }
        let hr = trace_view(origin, l, REFLECT_DISTANCE, s.level);
        let entry = liquid_entry();
        if (TRACE_TRANSLUCENT) {
            trace_translucent_begin(false);
        }
        var li: vec3<f32>;
        let wr = view_water(origin, l, hr);
        if (wr.h.hit) {
            li = translucent_hit_light(origin, l, wr, sample2(pixel, 6u), false);
            dist = wr.h.t;
        } else {
            li = sky_without_sun(l);
        }
        if (TRACE_TRANSLUCENT) {
            // Still water the ray crossed shows its surface
            // (water_view.wgsl).
            let sun = select(1.0, translucent_hit_sun, wr.h.hit);
            li = view_through(origin, l, entry, select(INF, wr.h.t, wr.h.hit), li, sun);
        }
        let lum = luminance(li);
        if (lum > MAX_REFLECTION_LUMINANCE) {
            li *= MAX_REFLECTION_LUMINANCE / lum;
        }
        e = li * smith_g1(nl, a);
    }
    textureStore(out_specular, pixel, vec4<f32>(e, dist));
}
