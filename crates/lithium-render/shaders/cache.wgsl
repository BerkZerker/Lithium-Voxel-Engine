// cache.wgsl: the light pages' shared buffers and their sample queue.
// The pages themselves are in light_pages.wgsl (included below);
// light_queue.wgsl queues the page entries due for a sample,
// `cache_update` (lighting_cache.wgsl) traces each queued sample's bounce
// rays into the pending buffer, `cache_emissive` (emissive.wgsl) adds
// its emitter sample, and `lpage_apply_queue` (light_queue.wgsl) folds
// them in.
//
// Deterministic: the queue is built in block order by prefix sums, and
// samples are applied after all reads, so the same frames render the
// same bytes, as the rest of the renderer does.
//
// Bindings: group 2, 48, 49 and 53, the same numbers in every pass that
// uses them (Rust twin: lithium_render::passes::cache::RadianceCache::
// layout_entries). Needs common.wgsl, world.wgsl and frame.wgsl.

// Entries with at least this many samples are read by bounce samples
// (page_bounce_sample) and update rays.
const CACHE_MIN_SAMPLES: u32 = 2u;
// Samples at which a page entry counts as converged: it stops being
// queued every frame it is seen (class 1, light_queue.wgsl).
const CACHE_CONVERGED: u32 = 8u;
// Slots of the changed-brick set (passes::cache::DIRTY_SET_SIZE); the
// list of this frame's changed bricks follows it (CHANGED_LIST entries).
const CACHE_DIRTY_SET_SIZE: u32 = 16384u;
// A pending result that is no sample (the voxel left its level's window).
const CACHE_NO_SAMPLE: u32 = 0xFFFFFFFFu;

// Rust twin: lithium_render::passes::cache::CacheParams (144 bytes).
struct CacheParams {
    // CACHE_FLAG_PAGES (light_pages.wgsl) or 0.
    flags: u32,
    // Changed-brick set: entries in use, and slots - 1.
    dirty_count: u32,
    dirty_mask: u32,
    // cache_words regions: the work region (word 0 the queue length; the
    // queue from queue_base within it), pending samples, the
    // changed-brick set.
    queue_base: u32,
    work_base: u32,
    pending_base: u32,
    dirty_base: u32,
    // Light pages (light_pages.wgsl; zero while they are off): most page
    // items queued a frame.
    light_refresh: u32,
    // cache_words regions of the pages: the chunk directories' brick
    // words, the brick request bits, the table entries' owners (level,
    // chunk xyz, written by requesters), page and block bitmaps, block
    // words, the pages' work words.
    dir_base: u32,
    req_base: u32,
    owner_base: u32,
    pbits_base: u32,
    bbits_base: u32,
    bwords_base: u32,
    lwork_base: u32,
    // Level table entries (the directory has 512 words each), pages and
    // entry blocks.
    table_capacity: u32,
    page_capacity: u32,
    block_capacity: u32,
    // cache_data words of the page headers and of the entry blocks.
    data_base: u32,
    entry_base: u32,
    // Most pages built a frame, and blocks swept a frame (class 3).
    max_builds: u32,
    sweep_blocks: u32,
    // cache_words regions of the chunk directories: one word per level
    // table entry (0, or its chunk directory + 1), the chunk requests,
    // each chunk directory's owner (table entry | level << 28, chunk xyz)
    // and their bitmap; chunk directories in the pool.
    tdir_base: u32,
    treq_base: u32,
    cdown_base: u32,
    cdbits_base: u32,
    cd_capacity: u32,
    // Unused (converged page entries freeze); kept for layout padding.
    light_rate: f32,
    light_near: f32,
    // Static pixels on swaying foliage, or on faces whose baked emitter
    // light it stops, nearer than this (metres) trace their emitter light
    // live (RenderSettings::sway_shadow_near; emissive.wgsl).
    sway_near: f32,
    // Unused (the sun is never baked); kept for layout padding.
    direct_near: f32,
    // LPAGE_FLAG_*: static pixels' emitter light from the pages (the
    // denoiser reads the pages).
    page_flags: u32,
    // Parked light store (light_park.wgsl): data buffer words of the
    // park slot, the restore table and arena; the table's slots less one.
    park_base: u32,
    rtable_base: u32,
    rarena_base: u32,
    rtable_mask: u32,
}

// Every atomic word of the pages in one buffer (keeping the lighting
// layout within Metal's 29-buffer limit), regions at the CacheParams
// offsets:
// - the work region from work_base: [0] the queue length, then the queue
//   of page entry ids from queue_base;
// - pending samples from pending_base, four words per queued item
//   (cache_pending_get, _set);
// - the changed bricks of this frame from dirty_base, four words each (xyz:
//   global brick coordinate, w: level; w = -1: empty), open addressing,
//   written by the CPU (cache_dirty_get), then the changed list;
// - the light pages' regions (light_pages.wgsl).
@group(2) @binding(48) var<storage, read_write> cache_words: array<atomic<u32>>;
// The light pages' headers and entry blocks from u_cache.data_base
// (light_pages.wgsl).
@group(2) @binding(49) var<storage, read_write> cache_data: array<vec4<u32>>;
@group(2) @binding(53) var<uniform> u_cache: CacheParams;

fn cache_pending_get(index: u32) -> vec4<u32> {
    let b = u_cache.pending_base + 4u * index;
    return vec4<u32>(atomicLoad(&cache_words[b]), atomicLoad(&cache_words[b + 1u]), atomicLoad(&cache_words[b + 2u]), atomicLoad(&cache_words[b + 3u]));
}

// Write component `c` (0..3) of queued request `index`'s pending sample.
fn cache_pending_set(index: u32, c: u32, v: u32) {
    atomicStore(&cache_words[u_cache.pending_base + 4u * index + c], v);
}

fn cache_dirty_get(i: u32) -> vec4<i32> {
    let b = u_cache.dirty_base + 4u * i;
    return bitcast<vec4<i32>>(vec4<u32>(atomicLoad(&cache_words[b]), atomicLoad(&cache_words[b + 1u]), atomicLoad(&cache_words[b + 2u]), atomicLoad(&cache_words[b + 3u])));
}

// Whether (level, brick) is in this frame's changed-brick set.
fn brick_changed(level: u32, brick: vec3<i32>) -> bool {
    let key = vec4<i32>(brick, i32(level));
    var i = pcg_hash(bitcast<u32>(brick.x) ^ pcg_hash(bitcast<u32>(brick.y) ^ pcg_hash(bitcast<u32>(brick.z) ^ pcg_hash(level)))) & u_cache.dirty_mask;
    for (var probe = 0u; probe <= u_cache.dirty_mask; probe++) {
        let e = cache_dirty_get(i);
        if (e.w < 0) {
            return false;
        }
        if (all(e == key)) {
            return true;
        }
        i = (i + 1u) & u_cache.dirty_mask;
    }
    return false;
}

// The absolute level voxel containing render-relative point `p` at
// `level` (the level's window maps absolute voxels to the render origin).
fn cache_voxel_at(p: vec3<f32>, level: u32) -> vec3<i32> {
    let lv = u_world.levels[level];
    let local = vec3<i32>(floor((p - lv.base_rel_m) * lv.voxels_per_m));
    return local + lv.origin_chunk * CHUNK_SIZE;
}

// Render-relative position of `local` (in voxels, fractions allowed) of
// absolute level voxel `voxel` at `level`; `ok` false when the voxel is
// outside the level's window.
struct CachePoint {
    p: vec3<f32>,
    ok: bool,
}

fn cache_point(voxel: vec3<i32>, level: u32, local: vec3<f32>) -> CachePoint {
    let lv = u_world.levels[level];
    let rel = voxel - lv.origin_chunk * CHUNK_SIZE;
    let size = vec3<i32>(lv.dims) * CHUNK_SIZE;
    var out: CachePoint;
    out.ok = all(rel >= vec3<i32>(0)) && all(rel < size);
    out.p = lv.base_rel_m + (vec3<f32>(rel) + local) / lv.voxels_per_m;
    return out;
}

#include "light_pages.wgsl"
