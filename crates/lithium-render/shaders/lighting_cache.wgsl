// lighting_cache.wgsl: entry `cache_update` (part of lighting.wgsl), the
// bounce rays of each queued light page sample (cache.wgsl,
// light_pages.wgsl).

// The openness of the page entry cache_update's sample `index` refreshes,
// or unknown_openness() while it has fewer than CACHE_MIN_SAMPLES
// samples.
fn cache_origin_openness(index: u32) -> f32 {
    let pe = lpage_entry(atomicLoad(&cache_words[u_cache.work_base + u_cache.queue_base + index]));
    if (lpage_samples(pe) < CACHE_MIN_SAMPLES) {
        return unknown_openness();
    }
    return lpage_openness(pe);
}

// Entry `cache_update`, one thread per queued page sample (an indirect
// dispatch sized by lpage_queue_scan, 64 a workgroup): no sun ray,
// LPAGE_BOUNCE_RAYS bounces through the static world for the emitters'
// bounced light and the sky transfer (page_bounce_sample) into the
// pending sample; cache_emissive adds the emitters' own light and
// lpage_apply_queue folds it in.
@compute @workgroup_size(64)
fn cache_update(@builtin(global_invocation_id) gid: vec3<u32>) {
    let index = gid.x;
    if (index >= atomicLoad(&cache_words[u_cache.work_base + 0])) {
        return;
    }
    let o = cache_sample_origin(index);
    let n = o.n;
    let unit = o.unit;
    // The voxel left its level's window: no sample. A frozen entry takes
    // no ray, nor a sample of its run that would find it frozen.
    let item = atomicLoad(&cache_words[u_cache.work_base + u_cache.queue_base + index]);
    if (!o.ok || !lpage_light_wants(lpage_entry(item), o.run)) {
        cache_pending_set(index, 0u, CACHE_NO_SAMPLE);
        return;
    }
    // The entry's stratified sequence (lpage_sample_origin), and
    // LPAGE_BOUNCE_RAYS directions a sample (the second at the opposite
    // corner of the unit square).
    var acc = PageBounce(vec3<f32>(0.0), vec3<f32>(0.0), 0.0, 0.0);
    for (var r = 0u; r < LPAGE_BOUNCE_RAYS; r++) {
        let b = page_bounce_sample(o.p, o.level, cosine_sample(n, fract(unit.zw + vec2<f32>(0.5 * f32(r)))), index);
        acc.emit += b.emit;
        acc.sky += b.sky;
        acc.escaped += b.escaped;
        acc.ao += b.ao;
    }
    let k = 1.0 / f32(LPAGE_BOUNCE_RAYS);
    cache_pending_set(index, 0u, lpage_pending_word0(acc.escaped * k));
    let ao = lpage_pending_ao_bits(acc.ao * k);
    cache_pending_set(index, 1u, (ao & 7u) << 29u);
    cache_pending_set(index, 2u, lpage_pack_rgb8e5(acc.emit * k, vec3<f32>(0.5)) | ((ao >> 3u) << 29u));
    cache_pending_set(index, 3u, lpage_pack_rgb9e5(acc.sky * k, vec3<f32>(0.5)));
}

// Most emitter light one light page bounce sample brings back, in
// luminance: a lit wall a metre or so from a torch flame. A bounce ray
// that lands on a face beside a flame (hundreds of times brighter)
// is rare, and once the entry froze that one sample stayed a bright
// face among dark ones; with many torches every far wall caught some.
// MAX_BOUNCE_LUMINANCE (24) let them through.
const PAGE_MAX_EMIT_BOUNCE: f32 = 1.0;

// What one bounce of a light page sample brings back: the emitters' light
// (their own and bounced, per unit albedo of the sampling face), the sky
// under a white sky of radiance 1 off what it hits (the sky transfer), 1
// when it escaped to the sky, and its short-range AO (the AO pass's
// measure: an opaque hit at t within LookUniform.ao_radius voxels counts
// t / radius open, anything else 1).
struct PageBounce {
    emit: vec3<f32>,
    sky: vec3<f32>,
    escaped: f32,
    ao: f32,
}

// A light page sample's bounce from `p` (level `level`) in direction `d`
// through the static world: the hit face's baked emitter light and sky
// (its entry, read only: one more bounce per sample), or for a face
// without a converging entry the sky guessed from the sampling entry's
// own openness.
fn page_bounce_sample(p: vec3<f32>, level: u32, d: vec3<f32>, index: u32) -> PageBounce {
    var out = PageBounce(vec3<f32>(0.0), vec3<f32>(0.0), 0.0, 1.0);
    if (TRACE_TRANSLUCENT) {
        trace_translucent_begin(true);
    }
    let h = trace_secondary_world(p, d, CACHE_BOUNCE_DISTANCE, level, BOUNCE_SEGMENT_VOXELS);
    if (h.hit && (materials[h.material].flags & FLAG_TRANSLUCENT) == 0u) {
        out.ao = clamp(h.t / (u_frame.look.ao_radius * lod_voxel_size(level)), 0.0, 1.0);
    }
    var tint = vec3<f32>(1.0);
    if (TRACE_TRANSLUCENT) {
        tint = trace_transmittance();
        trace_translucent_begin(false);
    }
    if (!h.hit) {
        // The sky itself counts in the openness; the transfer holds only
        // what the sky lights.
        if (trace_escapes(p + d * CACHE_BOUNCE_DISTANCE, d)) {
            out.escaped = luminance(tint);
        }
        return out;
    }
    let hn = hit_world_normal(h);
    let albedo = surface_albedo(h.material, h.voxel, h.level);
    let hp = p + d * h.t;
    // Emitters the light list holds reach the sample through emissive.wgsl's
    // cache_emissive; those past its reach glow here.
    out.emit = bounce_emission(h, hp);
    let id = lpage_find_shown(h.level, h.voxel, cache_face(hn), h.material, false);
    var known = false;
    if (id != LPAGE_NONE) {
        let pe = lpage_entry(id);
        if (lpage_samples(pe) >= CACHE_MIN_SAMPLES) {
            out.emit += albedo * (lpage_emitted(pe) + lpage_emit_bounce(pe));
            out.sky = albedo * (lpage_openness(pe) + lpage_sky_bounce(pe));
            known = true;
        }
    }
    if (!known) {
        // A face no camera ray has seen: the sky it sees is guessed from
        // how open this entry's own face is.
        out.sky = albedo * cache_origin_openness(index);
    }
    out.emit *= tint;
    out.sky *= tint;
    let lum = luminance(out.emit);
    if (lum > PAGE_MAX_EMIT_BOUNCE) {
        out.emit *= PAGE_MAX_EMIT_BOUNCE / lum;
    }
    return out;
}
