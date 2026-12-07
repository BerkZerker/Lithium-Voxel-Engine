// lighting_sun.wgsl: sun light (part of lighting.wgsl): the jittered
// shadow ray of a surface point, the live ray from a pixel's voxel face
// centre (the sun is never baked, and one value per face gives
// voxel-snapped shadows), sun through transmitting materials
// (TRANSMISSION), and the sky a light page entry bakes.

// Sun light (per unit albedo) at a surface point `origin` (already offset
// off the surface) with normal `n` of material `material`, found at
// clipmap level `level`: one shadow ray towards jittered sun point `u`,
// starting at that level. With TRANSMISSION a face of a transmitting
// material turned away from the sun gets the sun its voxel lets through:
// the ray starts where it leaves the face's voxel, so it crosses the leaf
// the face belongs to and nothing else of it, and the light is
// `transmission * transmission_tint * sun * (-n.l)`, the sun on the far
// face.
fn sun_light(origin: vec3<f32>, n: vec3<f32>, level: u32, u: vec2<f32>, t_max: f32, segment_voxels: f32, material: u32) -> vec3<f32> {
    var ndl = dot(n, u_frame.sun_dir);
    var back = false;
    if (TRANSMISSION) {
        back = ndl < 0.0 && transmits(material);
    }
    if ((ndl <= 0.0 && !back) || u_frame.sun_intensity <= 0.0) {
        return vec3<f32>(0.0);
    }
    let l = sun_sample(u);
    if (back) {
        if (dot(n, l) >= 0.0) {
            return vec3<f32>(0.0);
        }
        ndl = -ndl;
    } else if (dot(n, l) <= 0.0) {
        return vec3<f32>(0.0);
    }
    let path = sun_path(origin, n, level, l, back, t_max, segment_voxels, material);
    var sun = u_frame.sun_color * path.gain * (u_frame.sun_intensity * ndl);
    if (TRACE_TRANSLUCENT) {
        sun *= trace_transmittance();
        trace_translucent_begin(false);
    }
    if ((u_sky.flags & SKY_FLAG_CLOUDS) != 0u) {
        // Through the cloud layer.
        sun *= cloud_shadow(path.start);
    }
    if ((u_sky.flags & SKY_FLAG_SMOKE) != 0u) {
        // Through fire's smoke.
        sun *= smoke_shadow(path.start);
    }
    return sun;
}

// The sun along `l` from a surface point (sun_path): the share that
// arrives (0: blocked; less through transmitting voxels) and where the ray
// left the last one.
struct SunPath {
    gain: vec3<f32>,
    start: vec3<f32>,
}

// The shadow ray of sun_light from `origin` (normal `n`, level `level`,
// material `material`) along `l`, through a back face's own leaf when
// `back`. With TRACE_TRANSLUCENT the translucent trace is left running:
// the caller takes trace_transmittance() and ends it.
fn sun_path(origin: vec3<f32>, n: vec3<f32>, level: u32, l: vec3<f32>, back: bool, t_max: f32, segment_voxels: f32, material: u32) -> SunPath {
    var out = SunPath(vec3<f32>(1.0), origin);
    if (back) {
        let vs = lod_voxel_size(level);
        let offset = SPAWN_OFFSET_VOXELS * vs;
        let face = origin - n * offset;
        let lo = cache_point(cache_voxel_at(face - n * (0.5 * vs), level), level, vec3<f32>(0.0)).p;
        let t_exit = ray_box_exit(face, 1.0 / safe_dir(l), lo, lo + vec3<f32>(vs));
        out.start = face + l * (max(t_exit, 0.0) + offset);
        let m = materials[material];
        out.gain = m.transmission_tint * m.transmission;
    }
    if (TRACE_TRANSLUCENT) {
        // Through translucent voxels, tinted by them.
        trace_translucent_begin(true);
    }
    // A transmitting surface's ray passes up to TRANSMISSION_LAYERS
    // transmitting voxels (the leaves in front of a leaf), each taking its
    // share.
    var through = 0u;
    if (TRANSMISSION) {
        through = select(0u, TRANSMISSION_LAYERS, transmits(material));
    }
    var lvl = level;
    loop {
        let s = trace_lighting(out.start, l, t_max, lvl, segment_voxels);
        if (!s.hit) {
            if (t_max < INF && !trace_escapes(out.start + l * t_max, l)) {
                out.gain = vec3<f32>(0.0);
            }
            break;
        }
        if (through == 0u || s.object != OBJECT_NONE || !transmits(s.material)) {
            out.gain = vec3<f32>(0.0);
            break;
        }
        through -= 1u;
        let hv = lod_voxel_size(s.level);
        let lo = cache_point(s.voxel, s.level, vec3<f32>(0.0)).p;
        out.start += l * (max(ray_box_exit(out.start, 1.0 / safe_dir(l), lo, lo + vec3<f32>(hv)), 0.0) + SPAWN_OFFSET_VOXELS * hv);
        let m = materials[s.material];
        out.gain *= m.transmission_tint * m.transmission;
        lvl = s.level;
    }
    return out;
}

// The voxel (absolute, at the surface's level) whose face surface `s`
// lies on.
fn surface_voxel(s: Surface) -> vec3<i32> {
    return cache_voxel_at(s.origin - s.n * (0.5 + SPAWN_OFFSET_VOXELS) * lod_voxel_size(s.level), s.level);
}

// Whether the sun reaches the face of normal `n` and material `material`
// at all (front faces turned to it, transmitting back faces).
fn face_sees_sun(n: vec3<f32>, material: u32) -> bool {
    if (u_frame.sun_intensity <= 0.0) {
        return false;
    }
    let ndl = dot(n, u_frame.sun_dir);
    return ndl > 0.0 || (TRANSMISSION && ndl < 0.0 && transmits(material));
}

// The live sun light of voxel `voxel`'s face of normal `n` (level
// `level`, material `material`): one ray from the face's centre towards
// the sun's centre through the world and objects as they are this frame
// (swaying grass, moving things), times |n.l|, the sun's colour and
// intensity and the cloud shadow. One value per face keeps shadows
// snapped to voxels.
fn face_sun_light(voxel: vec3<i32>, level: u32, n: vec3<f32>, material: u32) -> vec3<f32> {
    let l = u_frame.sun_dir;
    let ndl = dot(n, l);
    let back = TRANSMISSION && ndl < 0.0 && transmits(material);
    if (u_frame.sun_intensity <= 0.0 || (ndl <= 0.0 && !back)) {
        return vec3<f32>(0.0);
    }
    let at = cache_point(voxel, level, vec3<f32>(0.5) + n * (0.5 + SPAWN_OFFSET_VOXELS));
    let path = sun_path(at.p, n, level, l, back, INF, SUN_SEGMENT_VOXELS, material);
    var sun = path.gain * u_frame.sun_color * (u_frame.sun_intensity * abs(ndl));
    if (TRACE_TRANSLUCENT) {
        sun *= trace_transmittance();
        trace_translucent_begin(false);
    }
    if ((u_sky.flags & SKY_FLAG_CLOUDS) != 0u) {
        sun *= cloud_shadow(path.start);
    }
    if ((u_sky.flags & SKY_FLAG_SMOKE) != 0u) {
        sun *= smoke_shadow(path.start);
    }
    return sun;
}

// Directions sky_cube_update averages per axis (cosine-weighted).
const SKY_CUBE_SAMPLES: u32 = 64u;

// The six axis directions of the sky cube: +X, -X, +Y, -Y, +Z, -Z.
fn sky_cube_axis(k: u32) -> vec3<f32> {
    var a = vec3<f32>(0.0);
    a[k / 2u] = select(1.0, -1.0, (k & 1u) != 0u);
    return a;
}

// The sky's light on a face of normal `n` open to all of it (irradiance /
// pi) as the bounce rays see it (sky_without_sun: the warm horizon, the
// ground past the world's edge, the clouds), from this frame's cube
// (sky_cube_update), weighted like sky_ambient; sky_ambient (the clear
// sky view alone) while the pages are off or before a frame.
fn sky_ambient_clouded(n: vec3<f32>) -> vec3<f32> {
    if (!lpage_on()) {
        return sky_ambient(n);
    }
    let w = u_cache.lwork_base + LPAGE_LW_SKY_CUBE;
    if (atomicLoad(&cache_words[w]) == 0u) {
        return sky_ambient(n);
    }
    let n2 = n * n;
    let x = lpage_unpack_rgb9e5(atomicLoad(&cache_words[w + select(1u, 0u, n.x >= 0.0)]));
    let y = lpage_unpack_rgb9e5(atomicLoad(&cache_words[w + select(3u, 2u, n.y >= 0.0)]));
    let z = lpage_unpack_rgb9e5(atomicLoad(&cache_words[w + select(5u, 4u, n.z >= 0.0)]));
    return n2.x * x + n2.y * y + n2.z * z;
}

// Threads 0..5 of the lighting pass's first row, once a frame: axis `k`'s
// cosine-weighted average of sky_without_sun into the cube
// (sky_ambient_clouded; the bounces later this frame read it).
fn sky_cube_update(k: u32) {
    if (!lpage_on()) {
        return;
    }
    let axis = sky_cube_axis(k);
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < SKY_CUBE_SAMPLES; i++) {
        let u = vec2<f32>((f32(i) + 0.5) / f32(SKY_CUBE_SAMPLES), fract(f32(i) * 0.618034));
        sum += sky_without_sun(cosine_sample(axis, u));
    }
    // Never 0: a zero word means "no cube yet".
    let c = max(sum / f32(SKY_CUBE_SAMPLES), vec3<f32>(1e-6));
    atomicStore(&cache_words[u_cache.lwork_base + LPAGE_LW_SKY_CUBE + k], lpage_pack_rgb9e5(c, vec3<f32>(0.5)));
}

// The sky a light page entry `e` bakes for a face of normal `n`: its openness times the sky's light on that face now, and
// its sky transfer (the sky off walls and ground) times the light of the
// sky from above now. Both are baked under a white sky, so the sky's
// colour over the day and its clouds are applied here, never baked.
fn lpage_sky(e: vec4<u32>, n: vec3<f32>) -> vec3<f32> {
    return lpage_openness(e) * sky_ambient_clouded(n) + lpage_sky_bounce(e) * sky_ambient_clouded(vec3<f32>(0.0, 1.0, 0.0));
}

// Surface `s`'s face as its light page entry knows it (baked_sky).
struct BakedSky {
    // The face's baked sky, when `ready`.
    sky: vec3<f32>,
    ready: bool,
    // Samples its light weighs as, when `ready` (the warm-up's first
    // LPAGE_WARMUP weigh one): the temporal pass follows a face still
    // settling faster.
    weight: f32,
    // The openness a bounce hit on a face not known yet is guessed at:
    // none while this face's own entry is on its way to ready (a few
    // frames: a face just seen has its bounce hits on faces just seen,
    // which under a canopy or in a hollow see little sky, and any guess
    // would light them too bright), else unknown_openness() (no entry:
    // the pages off, or an object).
    guess: f32,
    // The face has an entry (not ready yet, or ready).
    entry: bool,
}

// The baked sky of surface `s`'s face, not `ready` while it has none (no
// page yet, a young entry, the pages off): such pixels take their sky
// from their own bounce ray (light_bounce). Asks for the entry's page and
// refreshes it (once a frame, the bounce pass).
fn baked_sky(s: Surface) -> BakedSky {
    var b = BakedSky(vec3<f32>(0.0), false, 0.0, unknown_openness(), false);
    if (!lpage_on()) {
        return b;
    }
    let id = lpage_find_shown(s.level, surface_voxel(s), cache_face(s.n), s.material, true);
    if (id == LPAGE_NONE) {
        return b;
    }
    let e = lpage_entry(id);
    lpage_mark(id, e, LPAGE_MAX_SAMPLES);
    b.guess = 0.0;
    b.entry = true;
    if (lpage_ready(e)) {
        b.sky = lpage_sky(e, s.n);
        b.ready = true;
        let n = lpage_samples(e);
        b.weight = f32(select(n, n + 1u - LPAGE_WARMUP, n >= LPAGE_WARMUP));
    }
    return b;
}

// Whether material `material` lets the sun through faces turned away from
// it (TRANSMISSION).
fn transmits(material: u32) -> bool {
    return TRANSMISSION && materials[material].transmission > 0.0;
}
