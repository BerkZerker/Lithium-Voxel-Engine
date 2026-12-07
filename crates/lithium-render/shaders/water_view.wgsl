// water_view.wgsl: water as a view ray of the lighting module meets it
// (water.md "What else sees the surface"). Included by
// lighting.wgsl after the water's files (water_surface.wgsl,
// water_waves.wgsl, water_falls.wgsl, water_moving.wgsl), whose bindings
// the lighting pass binds under the primary pass's numbers.
//
// Only the primary ray walks the waves' shape. A view ray (the
// reflection off water, glass or a glossy floor; the ray through glass)
// goes through trace(), where still water is voxels up to its flat rest
// surface and moving water is air. view_water turns its hit into what
// the primary ray would have drawn there, as far as a second ray needs:
// still water's rest surface with the waves' own normal at that column
// (the wave maps the primary pass reads), and, in the pipelines built
// with WATER_VOXELS (bound while there is moving water), the moving
// water's surface or falling piece before that hit. The caller shades a
// water hit as water (view_water_light).
//
// A view ray that crosses translucent voxels (through glass, off a glossy
// floor) goes through still water to its bed. view_through puts the
// surface it crossed back: the trace notes the first liquid the ray
// entered from the air (trace.wgsl trace_liquid_t), and there the light
// from beyond takes the water's tint and body colour and shares with the
// mirrored sky by the surface's Fresnel term, the waves' normal and foam
// as above. No ray of its own, and the ray runs on straight (not bent).

// What a view ray met: the hit (water's, or the trace's unchanged),
// whether it is a liquid's surface from outside, its normal there and
// its foam (0..1).
struct ViewWater {
    h: Hit,
    water: bool,
    normal: vec3<f32>,
    foam: f32,
}

// What the view ray `o + d t` (metres, render-relative) meets of water
// before or at `h`, its hit by trace_view with translucent voxels
// stopping it.
fn view_water(o: vec3<f32>, d: vec3<f32>, h: Hit) -> ViewWater {
    var out = ViewWater(h, false, vec3<f32>(0.0, 1.0, 0.0), 0.0);
    if (WATER_VOXELS) {
        let w = water_moving(o, d, h);
        if (w.moving) {
            out.h = w.h;
            out.water = true;
            out.foam = w.foam;
            out.normal = vec3<f32>(w.h.normal);
            if (w.curved) {
                out.normal = w.normal;
            }
            return out;
        }
    }
    if (h.hit && h.object == OBJECT_NONE && (materials[h.material].flags & FLAG_LIQUID) != 0u) {
        out.water = true;
        out.normal = vec3<f32>(h.normal);
        if (h.normal.y > 0) {
            let wave = wave_surface_at(h.level, o + d * h.t);
            out.normal = wave.xyz;
            out.foam = wave.w;
        }
    }
    return out;
}

// Light leaving a surface of water of material `m` with normal `n`, met
// from outside by a ray along `d`: `body` for the share that goes into
// it (`white` where it foams, `foam` 0..1), the sky in the mirrored
// direction for the share the surface turns back.
fn view_water_light(d: vec3<f32>, n: vec3<f32>, m: GpuMaterial, foam: f32, body: vec3<f32>, white: vec3<f32>) -> vec3<f32> {
    var r = reflect(d, n);
    if (r.y < WAVE_GRAZE) {
        // A mirror image that would dive under the water: the horizon.
        r = normalize(vec3<f32>(r.x, WAVE_GRAZE, r.z));
    }
    let f = fresnel_schlick(m.reflectance, max(dot(-d, n), 0.0)) * (1.0 - foam);
    return mix(mix(body, white, foam), sky_radiance_clouded(r), f);
}

// The first liquid a crossing view ray entered from the air, and all it
// crossed (trace.wgsl): taken right after the ray's trace, as the next
// ray clears them.
struct LiquidEntry {
    // Ray parameter of the entry; below zero: none.
    t: f32,
    // Its material (low 16 bits) and level.
    at: u32,
    // Optical depth (xyz) and path (w) before it, and of the whole ray.
    before: vec4<f32>,
    total: vec4<f32>,
}

fn liquid_entry() -> LiquidEntry {
    return LiquidEntry(trace_liquid_t, trace_liquid_at, trace_liquid_before, vec4<f32>(trace_optical_depth, trace_translucent_t));
}

// Light arriving at the start of the crossing view ray `o + d t` (metres,
// render-relative) whose trace noted `e`: `beyond`, the light leaving
// what it met at `t_end` (INF: the sky), through what it crossed. Still
// water it entered from the air before `t_end` shows its surface (see
// the top); `sun`: the share of the sun that reaches the water (0..1).
fn view_through(o: vec3<f32>, d: vec3<f32>, e: LiquidEntry, t_end: f32, beyond: vec3<f32>, sun: f32) -> vec3<f32> {
    if (e.t < 0.0) {
        return exp(-e.total.xyz) * beyond;
    }
    let before = exp(-e.before.xyz);
    if (e.t >= t_end) {
        // Moving water stands before it.
        return before * beyond;
    }
    let m = materials[e.at & 0xffffu];
    let li = e.at >> 16u;
    let p = o + d * e.t;
    // The face the ray came in by: the voxel boundary the point lies on.
    let l = u_world.levels[li];
    let a = (p - l.base_rel_m) * l.voxels_per_m;
    let off = abs(a - round(a));
    var n = vec3<f32>(0.0, -sign(d.y), 0.0);
    var foam = 0.0;
    if (off.y <= min(off.x, off.z)) {
        if (d.y < 0.0) {
            let wave = wave_surface_at(li, p);
            n = wave.xyz;
            foam = wave.w;
        }
    } else if (off.x <= off.z) {
        n = vec3<f32>(-sign(d.x), 0.0, 0.0);
    } else {
        n = vec3<f32>(0.0, 0.0, -sign(d.z));
    }
    // The water between the surface and what lies beyond: its tint on
    // that light, and the light it scatters itself (translucent.wgsl's
    // model of the view into water, water-math §15).
    let within = e.total - e.before;
    let lit = u_frame.sun_color * (u_frame.sun_intensity * sun);
    let e_amb = sky_ambient(vec3<f32>(0.0, 1.0, 0.0)) + lit * step(0.0, u_frame.sun_dir.y);
    let body = exp(-within.xyz) * beyond + m.body * e_amb * (vec3<f32>(1.0) - exp(-m.scattering * within.w));
    let white = m.foam * (sky_ambient(n) + lit * max(dot(n, u_frame.sun_dir), 0.0)) * u_frame.look.wave_foam_light;
    return before * view_water_light(d, n, m, foam, body, white);
}
