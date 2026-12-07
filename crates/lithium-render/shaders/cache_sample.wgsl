// cache_sample.wgsl: where a queued light page sample traces from,
// shared by lighting.wgsl's cache_update and emissive.wgsl's
// cache_emissive. Needs common.wgsl, world.wgsl, frame.wgsl,
// secondary.wgsl (SPAWN_OFFSET_VOXELS) and cache.wgsl.
// Where queued sample `index` traces from: a jittered point of its page
// entry's voxel face, pushed off it (`ok` false when the voxel left its
// level's window), and the sample's random numbers (no screen position).
// lighting.wgsl's cache_update and emissive.wgsl's cache_emissive trace
// from the same point.
struct CacheSampleOrigin {
    p: vec3<f32>,
    n: vec3<f32>,
    level: u32,
    unit: vec4<f32>,
    ok: bool,
    // The entry's voxel (absolute, at `level`) where the sway shows it.
    voxel: vec3<i32>,
    // The item's place in its entry's run of consecutive items.
    run: u32,
}

// The place of queue item `index` (page entry `slot`) in its
// entry's run: an entry queued k times a frame sits in k consecutive
// items, the j-th taking point count + j of its sequence.
fn lpage_run_index(index: u32, slot: u32) -> u32 {
    var j = 0u;
    loop {
        if (j >= index || j + 1u >= LPAGE_MAX_BATCH) {
            break;
        }
        if (atomicLoad(&cache_words[u_cache.work_base + u_cache.queue_base + index - 1u - j]) != slot) {
            break;
        }
        j += 1u;
    }
    return j;
}

fn cache_sample_origin(index: u32) -> CacheSampleOrigin {
    let id = atomicLoad(&cache_words[u_cache.work_base + u_cache.queue_base + index]);
    return lpage_sample_origin(id, lpage_run_index(index, id));
}

// cache_sample_origin of light page entry `id` (light_pages.wgsl), the
// `j`-th sample of its run this frame: its face through the inverse
// index, random numbers from the entry and the frame. While it converges,
// its k-th sample (k: the light's count plus `j`) takes point k of a 4D
// Kronecker sequence shifted per entry, so its face points and bounce
// directions are stratified.
fn lpage_sample_origin(id: u32, j: u32) -> CacheSampleOrigin {
    let f = lpage_entry_face(id);
    var out: CacheSampleOrigin;
    out.n = cache_face_normal(f.face);
    out.level = f.level;
    // A swaying face samples from where the wind has taken it.
    out.voxel = sway_shown_voxel(f.level, f.voxel);
    out.run = j;
    let pe = lpage_entry(id);
    let stratified = lpage_light_wants(pe, j);
    let k = lpage_samples(pe) + j;
    let frame = select(u_frame.frame ^ (j * 0x9E3779B9u), 0u, stratified);
    let r0 = pcg_hash(id ^ pcg_hash(0x51ED270Bu ^ pcg_hash(frame)));
    let r1 = pcg_hash(r0);
    let r2 = pcg_hash(r1);
    out.unit = vec4<f32>(vec4<u32>(r0, r1, r2, pcg_hash(r2)) >> vec4<u32>(8u)) / 16777216.0;
    if (stratified) {
        // The generalised golden ratio of dimension 4 (x^5 = x + 1).
        let g = 1.1673039782614187;
        let alpha = vec4<f32>(1.0 / g, 1.0 / (g * g), 1.0 / (g * g * g), 1.0 / (g * g * g * g));
        out.unit = fract(out.unit + alpha * f32(k));
    }
    let b = basis(out.n);
    let jitter = (b[0] * (out.unit.x - 0.5) + b[1] * (out.unit.y - 0.5)) * 0.98;
    let at = cache_point(out.voxel, f.level, vec3<f32>(0.5) + out.n * (0.5 + SPAWN_OFFSET_VOXELS) + jitter);
    out.p = at.p;
    out.ok = f.ok && f.level < u_world.level_count && at.ok;
    return out;
}
