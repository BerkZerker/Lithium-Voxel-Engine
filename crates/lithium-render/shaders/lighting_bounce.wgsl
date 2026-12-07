// lighting_bounce.wgsl: entry `bounce` (part of lighting.wgsl), the
// one-bounce diffuse GI sample of a pixel per interleave block: the sky
// each voxel face sees is baked in its light page entry (baked_sky) and lit by the sky
// now, so the bounce ray carries only the sun its hit bounces; a face
// without a baked sky yet (no page, a young entry, the pages off) takes
// the sky its ray finds and its hit's sky too. Emitters never (their light
// and its bounces are baked per face or traced by ReSTIR DI,
// emissive.wgsl). Also the light pages' debug view.

// Pixel of block `block` (block size `bs`) that traces its bounce this
// frame: cycles through the block, diagonal first for 2x2.
fn bounce_pixel(block: vec2<u32>, bs: vec2<u32>) -> vec2<u32> {
    let f = u_frame.frame;
    var o = vec2<u32>(0u);
    if (bs.x == 2u && bs.y == 1u) {
        o = vec2<u32>(f & 1u, 0u);
    } else if (bs.x == 2u) {
        let k = array<u32, 4>(0u, 3u, 1u, 2u)[f & 3u];
        o = vec2<u32>(k & 1u, k >> 1u);
    }
    return block * bs + o;
}

// Entry `bounce` (GI on), one thread per block of FrameUniform.gi_interleave
// pixels (1: 1x1, 2: 2x1, 4: 2x2): traces the diffuse bounce for one pixel
// of the block and marks the others "no sample this frame" (alpha -1) for
// the temporal pass. Threads map to blocks, not pixels, so every lane of a
// wave traces (no idle lanes from a pixel mask).
@compute @workgroup_size(WG_X, WG_Y)
fn bounce(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    let interleave = u_frame.gi_interleave;
    let bs = vec2<u32>(select(1u, 2u, interleave >= 2u), select(1u, 2u, interleave >= 4u));
    let blocks = (size + bs - 1u) / bs;
    if (gid.x >= blocks.x || gid.y >= blocks.y) {
        return;
    }
    let pixel = bounce_pixel(gid.xy, bs);
    // Mark the block's other pixels.
    for (var j = 0u; j < bs.x * bs.y; j++) {
        let q = gid.xy * bs + vec2<u32>(j % bs.x, j / bs.x);
        if (all(q < size) && any(q != pixel)) {
            textureStore(out_indirect, q, vec4<f32>(0.0, 0.0, 0.0, -1.0));
        }
    }
    if (any(pixel >= size)) {
        return;
    }
    light_bounce(pixel);
}

// The work of `bounce` at `pixel`.
fn light_bounce(pixel: vec2<u32>) {
    let s = load_surface(pixel);
    if (!s.valid) {
        store_indirect(pixel, vec4<f32>(0.0));
        return;
    }
    if (DEFER_TRANSLUCENT) {
        if ((materials[s.material].flags & FLAG_TRANSLUCENT) != 0u) {
            store_indirect(pixel, vec4<f32>(0.0, 0.0, 0.0, -1.0));
            return;
        }
    }
    if (TRACE_TRANSLUCENT) {
        if ((materials[s.material].flags & FLAG_TRANSLUCENT) != 0u) {
            // Lit whole in `main`: no bounce sample (and none for the
            // history mip chain).
            store_indirect(pixel, vec4<f32>(0.0, 0.0, 0.0, -1.0));
            return;
        }
    }
    if (u_frame.debug_view == DEBUG_PAGES) {
        // The light page's baked light at this pixel's own voxel face: the
        // emitters' and their bounces, and the sky; black where the face
        // has no page or no sample yet.
        var c = vec3<f32>(0.0);
        if (lpage_on()) {
            let id = lpage_find_shown(s.level, surface_voxel(s), cache_face(s.n), s.material, true);
            if (id != LPAGE_NONE) {
                let e = lpage_entry(id);
                lpage_mark(id, e, CACHE_CONVERGED);
                if (lpage_samples(e) > 0u) {
                    c = lpage_emitted(e) + lpage_emit_bounce(e) + lpage_sky(e, s.n);
                }
            }
        }
        store_indirect(pixel, vec4<f32>(c, 0.0));
        return;
    }
    if (skip_lighting(s.material)) {
        // A bright emitter: lit by its own light alone.
        store_indirect(pixel, vec4<f32>(0.0, 0.0, 0.0, u_frame.gi_distance));
        return;
    }
    // The face's sky baked: the sky comes from the entry and only the
    // sun's bounce is live (at night there is none). It joins the
    // indirect light so the look's occlusion and shadow tint treat it as
    // the sky a bounce ray finds.
    let baked = baked_sky(s);
    let sky_baked = baked.ready;
    if (sky_baked && u_frame.sun_intensity <= 0.0) {
        store_indirect(pixel, vec4<f32>(baked.sky, baked.weight));
        return;
    }
    var indirect = vec3<f32>(0.0);
    let rays = select(max(u_frame.gi_rays, 1u), GI_RAYS, GI_RAYS != 0u);
    for (var i = 0u; i < rays; i++) {
        let d = cosine_sample(s.n, sample2(pixel, 1u + 2u * i));
        if (TRACE_TRANSLUCENT) {
            // Bounce light through translucent voxels, tinted.
            trace_translucent_begin(true);
        }
        let h = trace_lighting(s.origin, d, u_frame.gi_distance, s.level, BOUNCE_SEGMENT_VOXELS);
        if (DEFER_TRANSLUCENT && lighting_deferred) {
            defer_push(DEFER_BOUNCE, pixel);
            return;
        }
        var tint = vec3<f32>(1.0);
        if (TRACE_TRANSLUCENT) {
            tint = trace_transmittance();
            trace_translucent_begin(false);
        }
        var l = vec3<f32>(0.0);
        if (!h.hit) {
            if (!sky_baked) {
                // A face whose entry is on its way to ready sees the sky as
                // the entry will (lpage_sky: its openness times the ambient
                // at its normal), so its light does not jump at ready.
                let sky_d = select(sky_without_sun(d), sky_ambient_clouded(s.n), baked.entry);
                l = select(vec3<f32>(0.0), sky_d, trace_escapes(s.origin + d * u_frame.gi_distance, d));
            }
        } else {
            let hn = hit_world_normal(h);
            let albedo = surface_albedo(h.material, h.voxel, h.level);
            let hp = s.origin + d * h.t;
            let sp = hp + hn * (SPAWN_OFFSET_VOXELS * lod_voxel_size(h.level));
            let sun = sun_light(sp, hn, h.level, sample2(pixel, 2u + 2u * i), BOUNCE_SHADOW_DISTANCE, BOUNCE_SHADOW_SEGMENT_VOXELS, h.material);
            if (DEFER_TRANSLUCENT && lighting_deferred) {
                defer_push(DEFER_BOUNCE, pixel);
                return;
            }
            var sky = vec3<f32>(0.0);
            if (!sky_baked) {
                if (baked.entry) {
                    // As the face's entry will see it (page_bounce_sample).
                    sky = hit_sky_as_entry(h, hn);
                } else {
                    sky = sky_ambient_clouded(hn) * hit_openness(h, hn, baked.guess);
                }
            }
            l = albedo * (sun + sky) + bounce_emission(h, hp);
        }
        if (TRACE_TRANSLUCENT) {
            l *= tint;
        }
        let lum = luminance(l);
        if (lum > MAX_BOUNCE_LUMINANCE) {
            l *= MAX_BOUNCE_LUMINANCE / lum;
        }
        indirect += l;
    }
    indirect /= f32(rays);
    if (sky_baked) {
        indirect += baked.sky;
    }
    store_indirect(pixel, vec4<f32>(indirect, baked.weight));
}

// The sky a light page sample's bounce brings back off hit `h` (normal
// `hn`), per unit albedo: page_bounce_sample's model, for a face whose
// entry is on its way to ready (no sky off a face not known yet).
fn hit_sky_as_entry(h: Hit, hn: vec3<f32>) -> vec3<f32> {
    if (h.object != OBJECT_NONE) {
        return vec3<f32>(0.0);
    }
    let id = lpage_find_shown(h.level, h.voxel, cache_face(hn), h.material, false);
    if (id == LPAGE_NONE) {
        return vec3<f32>(0.0);
    }
    let e = lpage_entry(id);
    if (lpage_samples(e) < CACHE_MIN_SAMPLES) {
        return vec3<f32>(0.0);
    }
    return (lpage_openness(e) + lpage_sky_bounce(e)) * sky_ambient_clouded(vec3<f32>(0.0, 1.0, 0.0));
}

// How open bounce hit `h`'s face (normal `hn`) is: its light page entry's
// baked openness once it has converged, else `guess` (BakedSky::guess).
fn hit_openness(h: Hit, hn: vec3<f32>, guess: f32) -> f32 {
    if (lpage_on() && h.object == OBJECT_NONE) {
        let id = lpage_find_shown(h.level, h.voxel, cache_face(hn), h.material, false);
        if (id != LPAGE_NONE) {
            let e = lpage_entry(id);
            if (lpage_samples(e) >= CACHE_CONVERGED) {
                return lpage_openness(e);
            }
        }
    }
    return guess;
}

