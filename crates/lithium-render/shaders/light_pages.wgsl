// light_pages.wgsl: the light pages (lighting.md "Light pages"): the
// light leaving each exposed voxel face, kept per brick in a page found
// through its chunk's directory. Included by cache.wgsl, so every pass
// that binds the cache can read them; the upkeep passes are in
// light_build.wgsl and light_queue.wgsl.
//
// Storage (offsets in CacheParams; Rust twin: passes::light_pages):
// - cache_words: a word per level table entry, 0 or its chunk directory
//   + 1 (chunk directories are allocated for the mixed chunks rays touch,
//   from a pool, in table order); the chunk directories, one word per
//   brick (`chunk directory * 512 + brick`): LPAGE_DIR_NONE (no page yet),
//   LPAGE_DIR_EMPTY (the brick has no exposed face: nothing stored),
//   LPAGE_DIR_FULL (the pool was full; retried every 64 frames), or the
//   page + LPAGE_DIR_PAGE. Then request bits per table entry and per
//   directory word, the owner of each table entry (level, chunk xyz;
//   written by the rays that request) and of each chunk directory, the
//   chunk directory, page and block bitmaps, seven words per block
//   (class 1, class 2 and settling refresh requests, 64 bits each, and the
//   block's page + 1 | its index in the page << 24) and the build's work
//   words.
// - cache_data from data_base: page headers of LPAGE_HEADER_WORDS words
//   (owner: chunk directory, level | brick << 4 | faces << 16, chunk xyz,
//   blocks; six 512-bit face masks, face-major in cache_face order; the
//   exposed faces before each mask word, 16 bits each; the block table),
//   then from entry_base the entry blocks, 64 entries of four words (one
//   vec4; static baked light only, invariant to moving objects): [0] the
//   emitters' light bounced to the face (torch light off the walls) per
//   unit albedo, RGB9E5; [1] the emitters' own light at the face, RGB9E5
//   (both without flicker, which readers apply); [2] the dominant emitter
//   (the one a sample's light came from, kept with a chance its share of
//   the light: its 4-voxel level 0 cell less the face's, 7 bits signed a
//   channel, bits 0..20), whether it flickers (bit 21) and is known (bit
//   22, within 63 cells), the exact samples (bits 24..31); [3] the sky
//   the face sees by bounces under a white sky of radiance 1 (the sky
//   transfer, sqrt-coded on 127 levels a channel, bits 0..20), the
//   openness, the share of its bounce rays that escape to the sky
//   (sqrt-coded, bits 21..27), whether a sample's emitter ray was stopped
//   by swaying foliage (bit 28). The sun is never stored: pixels trace it
//   live from their face's centre. An entry converges once and freezes;
//   only events (an edit or an emitter change in reach, light_build.wgsl
//   lpage_resolve) reopen it.
// A face's entry: the prefix of its mask word plus the exposed faces
// below it in the word (lpage_find; O(1)); the way back for the update
// rays is a binary search over the prefixes (lpage_entry_face).

// passes::light_pages::index::HEADER_WORDS, H_MASKS, H_PREFIX, H_BLOCKS.
const LPAGE_HEADER_WORDS: u32 = 176u;
const LPAGE_H_MASKS: u32 = 8u;
// Header word of the frame a camera ray last used the page (the third
// word of the second vec4: written as a fixed component).
const LPAGE_H_USED: u32 = 6u;
// A page no camera ray used for this many frames is freed while the pool
// is under pressure (less than an eighth free; passes::light_pages::
// IDLE_FRAMES).
const LPAGE_IDLE_FRAMES: u32 = 600u;
const LPAGE_H_PREFIX: u32 = 104u;
const LPAGE_H_BLOCKS: u32 = 152u;
// passes::light_pages::index::BLOCK_ENTRIES, MAX_BLOCKS.
const LPAGE_BLOCK_ENTRIES: u32 = 64u;
const LPAGE_MAX_BLOCKS: u32 = 24u;
// passes::light_pages::BLOCK_WORDS: class 1 lo/hi, class 2 (not ready
// yet) lo/hi, settling (ready, fewer than LPAGE_SETTLED_SAMPLES) lo/hi,
// meta.
const LPAGE_BLOCK_WORDS: u32 = 7u;
const LPAGE_BLOCK_META: u32 = 6u;
// Samples below which a ready entry is still settling and is queued
// after class 2, before class 1 (passes::light_pages::SETTLED_SAMPLES).
const LPAGE_SETTLED_SAMPLES: u32 = 64u;
// No entry (and the build's invalid item).
const LPAGE_NONE: u32 = 0xFFFFFFFFu;
// Directory values (passes::light_pages::DIR_*).
const LPAGE_DIR_NONE: u32 = 0u;
const LPAGE_DIR_EMPTY: u32 = 1u;
const LPAGE_DIR_FULL: u32 = 2u;
const LPAGE_DIR_PAGE: u32 = 3u;
// Work word of the request flags (light_work.wgsl LW_ANY_REQ).
const LPAGE_LW_ANY_REQ: u32 = 14u;
// Work words of the sky cube (light_work.wgsl LW_SKY_CUBE).
const LPAGE_LW_SKY_CUBE: u32 = 24u;
// The emitter list changed through changed bricks this frame
// (passes::light_pages::FLAG_EMIT_CHANGED; lpage_resolve reopens entries).
const LPAGE_FLAG_EMIT_CHANGED: u32 = 4u;
// Bounce rays a page sample averages while its light converges (one
// trace each; the stratified direction and the opposite corner of the
// unit square).
const LPAGE_BOUNCE_RAYS: u32 = 2u;
// The count a reopened entry's light keeps (readers keep reading it, the
// old value weighs as 8 samples against the new ones).
const LPAGE_REOPEN_SAMPLES: u32 = 8u;
// Padding (metres) of a dynamic object's box in the mover tests: a voxel
// of margin and the spread of a light's area. At most OBJECT_GRID_PAD
// (the object grid's lists hold boxes padded by that).
const LPAGE_MOVER_PAD: f32 = 0.25;
// CacheParams.flags: the light pages run (passes::cache::CACHE_FLAG_PAGES).
const CACHE_FLAG_PAGES: u32 = 16u;
// Samples at which an entry's light counts as converged enough for static
// pixels to read it (emissive.wgsl, the baked sky).
const LPAGE_MAX_SAMPLES: u32 = 15u;
// Most samples an entry takes a frame (passes::light_pages::MAX_BATCH).
const LPAGE_MAX_BATCH: u32 = 8u;
// The first LPAGE_WARMUP samples of an entry count as one in its means
// once it has more: they are taken while the faces their bounce rays hit
// have no light yet, so their transfer is the guess from the entry's own
// openness (lighting-math "Static bake"), and at 8 of 64 they held a
// newly revealed face too bright for a hundred frames.
const LPAGE_WARMUP: u32 = 8u;
// Word 2: the dominant emitter's offset is known, it flickers; word 3: a
// sample's emitter ray was stopped by swaying foliage.
const LPAGE_DOM_KNOWN: u32 = 0x400000u;
const LPAGE_DOM_FLICKER: u32 = 0x200000u;
const LPAGE_SWAY: u32 = 0x10000000u;
// Most 4-voxel cells the dominant emitter's offset holds a channel.
const LPAGE_DOM_REACH: i32 = 63;
// A pending page sample's word 0 (cache_update, cache_emissive): the
// escape of its bounce rays (bits 0..6, of 127), the sway bit (7), the
// dominant candidate's offset (8..28), whether it flickers (29) and is
// known (30); bit 31 stays clear (CACHE_NO_SAMPLE).
const LPAGE_P_SWAY: u32 = 0x80u;
const LPAGE_P_FLICKER: u32 = 0x20000000u;
const LPAGE_P_KNOWN: u32 = 0x40000000u;
// Samples a converging entry takes a frame while the refresh budget has
// room (CacheParams.page_flags bits 25..28,
// passes::light_pages::BATCH_SHIFT): at most this many.
fn lpage_batch() -> u32 {
    return clamp((u_cache.page_flags >> 25u) & 15u, 1u, LPAGE_MAX_BATCH);
}
// The samples at which an entry's light freezes (CacheParams.page_flags
// bits 8..15, passes::light_pages::LIGHT_SAMPLES; at most 255, the
// count's bits).
fn lpage_light_samples() -> u32 {
    return (u_cache.page_flags >> 8u) & 255u;
}
// This frame's changed bricks in the list after the changed-brick set
// (CacheParams.page_flags bits 16..24; passes::cache::CHANGED_LIST).
fn lpage_changed_count() -> u32 {
    return (u_cache.page_flags >> 16u) & 511u;
}
// passes::light_pages::index::RGB9E5_MAX.
const LPAGE_RGB9E5_MAX: f32 = 65408.0;

fn lpage_on() -> bool {
    return (u_cache.flags & CACHE_FLAG_PAGES) != 0u;
}

// Whether entry `e`'s light is frozen.
fn lpage_light_frozen(e: vec4<u32>) -> bool {
    return lpage_samples(e) >= lpage_light_samples();
}

// Whether sample `j` of entry `e`'s run this frame (an entry queued k
// times takes k consecutive samples) still finds its light converging.
fn lpage_light_wants(e: vec4<u32>, j: u32) -> bool {
    return lpage_samples(e) + j < lpage_light_samples();
}

// Whether entry `e`'s light is converged enough for static pixels to read
// it (emissive.wgsl, the baked sky).
fn lpage_ready(e: vec4<u32>) -> bool {
    return lpage_samples(e) >= LPAGE_MAX_SAMPLES;
}

fn lpage_word(w: u32) -> u32 {
    return cache_data[w >> 2u][w & 3u];
}

fn lpage_header(page: u32) -> u32 {
    return u_cache.data_base + page * LPAGE_HEADER_WORDS;
}

// The exposed faces of a page before its mask word `mw` (0..96).
fn lpage_prefix(h: u32, mw: u32) -> u32 {
    return (lpage_word(h + LPAGE_H_PREFIX + (mw >> 1u)) >> ((mw & 1u) * 16u)) & 0xFFFFu;
}

// Entry `id` (block * 64 + index): one vec4.
fn lpage_entry(id: u32) -> vec4<u32> {
    return cache_data[(u_cache.entry_base >> 2u) + id];
}

fn lpage_entry_store(id: u32, e: vec4<u32>) {
    cache_data[(u_cache.entry_base >> 2u) + id] = e;
}

// The exact samples in entry `e`'s indirect and emitter light.
fn lpage_samples(e: vec4<u32>) -> u32 {
    return e.z >> 24u;
}

// The emitters' light bounced to the face (torch light off the walls),
// without flicker.
fn lpage_emit_bounce(e: vec4<u32>) -> vec3<f32> {
    return lpage_unpack_rgb8e5(e.x);
}

// The emitters' own light at the face (the torch on the wall), without
// flicker.
fn lpage_emitted(e: vec4<u32>) -> vec3<f32> {
    return lpage_unpack_rgb8e5(e.y);
}

// The face's short-range ambient occlusion (1 open, 0 enclosed; the AO
// pass's measure, from the samples' bounce rays): 8 bits spread over the
// spare top bits of words 0, 1 (3 each) and 3 (2).
fn lpage_ao(e: vec4<u32>) -> f32 {
    let b = (e.x >> 29u) | ((e.y >> 29u) << 3u) | (((e.w >> 29u) & 3u) << 6u);
    return f32(b) / 255.0;
}

// The share of the face's bounce rays that escape to the sky.
fn lpage_openness(e: vec4<u32>) -> f32 {
    let v = f32((e.w >> 21u) & 127u) / 127.0;
    return v * v;
}

// The sky the face sees by bounces under a white sky of radiance 1 (the
// sky transfer: walls and ground lit by the sky, per unit albedo).
fn lpage_sky_bounce(e: vec4<u32>) -> vec3<f32> {
    let v = vec3<f32>(vec3<u32>(e.w, e.w >> 7u, e.w >> 14u) & vec3<u32>(127u)) / 127.0;
    return v * v;
}

// Whether a sample's emitter ray from the face was stopped by swaying
// foliage (its baked emitter shadow moves with the wind).
fn lpage_swayed(e: vec4<u32>) -> bool {
    return (e.w & LPAGE_SWAY) != 0u;
}

// 7-bit signed channels (bits 0..20 of `w`) as a cell offset.
fn lpage_unpack_offset(w: u32) -> vec3<i32> {
    let u = vec3<u32>(w, w >> 7u, w >> 14u) & vec3<u32>(127u);
    return vec3<i32>(u) - select(vec3<i32>(0), vec3<i32>(128), u >= vec3<u32>(64u));
}

fn lpage_pack_offset(o: vec3<i32>) -> u32 {
    let u = bitcast<vec3<u32>>(o) & vec3<u32>(127u);
    return u.x | (u.y << 7u) | (u.z << 14u);
}

// The 4-voxel level 0 cell of absolute voxel `voxel` at `level` (the
// cells the emitters' flicker phases are drawn for, light_list.wgsl).
fn lpage_cell(voxel: vec3<i32>, level: u32) -> vec3<i32> {
    return (voxel << vec3<u32>(level)) >> vec3<u32>(2u);
}

// `c` as RGB9E5 (Rust twin: index::pack_rgb9e5): a shared exponent from
// the largest channel, each 9-bit mantissa rounded down after adding its
// dither `u` in [0, 1).
fn lpage_pack_rgb9e5(c: vec3<f32>, u: vec3<f32>) -> u32 {
    let rc = clamp(c, vec3<f32>(0.0), vec3<f32>(LPAGE_RGB9E5_MAX));
    let maxc = max(rc.x, max(rc.y, rc.z));
    let e = max(i32((bitcast<u32>(maxc) >> 23u) & 0xFFu) - 127, -16);
    let shared_exp = u32(e + 16);
    let scale = exp2(f32(24 - i32(shared_exp)));
    let m = min(vec3<u32>(floor(rc * scale + u)), vec3<u32>(511u));
    return m.x | (m.y << 9u) | (m.z << 18u) | (shared_exp << 27u);
}

// Rust twin: index::unpack_rgb9e5.
fn lpage_unpack_rgb9e5(w: u32) -> vec3<f32> {
    let scale = exp2(f32(i32(w >> 27u) - 24));
    return vec3<f32>(vec3<u32>(w, w >> 9u, w >> 18u) & vec3<u32>(511u)) * scale;
}

// `c` as an entry's emitter word (Rust twin: index::pack_rgb8e5): like
// RGB9E5 with 8-bit mantissas (bits 0..23) and the exponent in bits
// 24..28, leaving bits 29..31 to the face's AO (lpage_ao).
fn lpage_pack_rgb8e5(c: vec3<f32>, u: vec3<f32>) -> u32 {
    let rc = clamp(c, vec3<f32>(0.0), vec3<f32>(LPAGE_RGB9E5_MAX));
    let maxc = max(rc.x, max(rc.y, rc.z));
    let e = max(i32((bitcast<u32>(maxc) >> 23u) & 0xFFu) - 127, -16);
    let shared_exp = u32(e + 16);
    let scale = exp2(f32(23 - i32(shared_exp)));
    let m = min(vec3<u32>(floor(rc * scale + u)), vec3<u32>(255u));
    return m.x | (m.y << 8u) | (m.z << 16u) | (shared_exp << 24u);
}

// Rust twin: index::unpack_rgb8e5.
fn lpage_unpack_rgb8e5(w: u32) -> vec3<f32> {
    let scale = exp2(f32(i32((w >> 24u) & 31u) - 23));
    return vec3<f32>(vec3<u32>(w, w >> 8u, w >> 16u) & vec3<u32>(255u)) * scale;
}

// A page sample's short-range AO on 63 levels, carried in the spare top
// bits of its pending emitter words 1 (bits 0..2) and 2 (3..5), both
// RGB8E5 (cache_update, cache_emissive keeps word 1's).
fn lpage_pending_ao_bits(ao: f32) -> u32 {
    return u32(round(clamp(ao, 0.0, 1.0) * 63.0));
}

fn lpage_pending_ao(p: vec4<u32>) -> f32 {
    return f32((p.y >> 29u) | ((p.z >> 29u) << 3u)) / 63.0;
}

// `v` in [0, 1] on `levels` steps, dithered by `u` (Rust twin:
// index::quantize).
fn lpage_quantize(v: f32, levels: u32, u: f32) -> u32 {
    return min(u32(floor(clamp(v, 0.0, 1.0) * f32(levels) + u)), levels);
}

// The directory key of absolute level chunk `chunk` at `level`, or
// LPAGE_NONE: outside the traced box, or an empty, far or unloaded chunk
// (no brick of it has a page). The key is the chunk's level table entry
// as a table of the traced boxes alone would hold it (the levels' boxes
// one after another, each addressed toroidally like a window): without a
// simulation margin exactly the level table entry, and with one
// the keys, the pages and their samples are those of a world without it.
// The directory is indexed by it, not by chunk pool slot: the table
// position of a chunk follows from its coordinate, while pool slots are
// handed out in the order streaming finishes, so a slot-ordered build
// would differ from run to run.
fn lpage_table_entry(level: u32, chunk: vec3<i32>) -> u32 {
    let l = u_world.levels[level];
    let dims = vec3<i32>(l.dims);
    let td = level_traced_dims(l);
    let cell = chunk - l.origin_chunk;
    if (any(cell < vec3<i32>(0)) || any(cell >= td)) {
        return LPAGE_NONE;
    }
    let w0 = cell + l.origin_mod;
    let w = select(w0, w0 - dims, w0 >= dims);
    let cref = level_tables[l.table_offset + u32(w.x + w.y * dims.x + w.z * dims.x * dims.y)];
    // A uniform solid chunk keeps its entry: the faces that an edit or the
    // terrain next door exposes on it have pages too (lpage_material reads
    // its voxels). Empty, far and unloaded chunks have none.
    if (cref >= REF_EMPTY_FAR || (cref >= REF_UNIFORM_FLAG && (cref & 0xFFu) == 0u)) {
        return LPAGE_NONE;
    }
    let om = ((l.origin_chunk % td) + td) % td;
    let k0 = cell + om;
    let k = select(k0, k0 - td, k0 >= td);
    var base = 0u;
    for (var i = 0u; i < level; i++) {
        let n = level_traced_dims(u_world.levels[i]);
        base += u32(n.x * n.y * n.z);
    }
    return base + u32(k.x + k.y * td.x + k.z * td.x * td.y);
}

// Ask for the page of directory word `d`.
fn lpage_request(d: u32) {
    let rw = u_cache.req_base + (d >> 5u);
    let rb = 1u << (d & 31u);
    if ((atomicLoad(&cache_words[rw]) & rb) == 0u) {
        if ((atomicOr(&cache_words[rw], rb) & rb) == 0u) {
            atomicOr(&cache_words[u_cache.lwork_base + LPAGE_LW_ANY_REQ], 1u);
        }
    }
}

// Ask for a chunk directory for level table entry `te` (absolute chunk
// `chunk` at `level`): its request bit, and the entry's owner for the
// allocation (every requester writes the same values).
fn lpage_request_chunk(te: u32, level: u32, chunk: vec3<i32>) {
    let rw = u_cache.treq_base + (te >> 5u);
    let rb = 1u << (te & 31u);
    if ((atomicLoad(&cache_words[rw]) & rb) != 0u) {
        return;
    }
    if ((atomicOr(&cache_words[rw], rb) & rb) == 0u) {
        atomicOr(&cache_words[u_cache.lwork_base + LPAGE_LW_ANY_REQ], 2u);
    }
    let o = u_cache.owner_base + 4u * te;
    let c = bitcast<vec3<u32>>(chunk);
    atomicStore(&cache_words[o], level);
    atomicStore(&cache_words[o + 1u], c.x);
    atomicStore(&cache_words[o + 2u], c.y);
    atomicStore(&cache_words[o + 3u], c.z);
}

// The entry id of absolute voxel `voxel`'s face `face` (cache_face) at
// `level`, or LPAGE_NONE: no page (a uniform or empty chunk, a brick
// without one yet, without an exposed face or with a full pool) or a
// face the page does not hold. `request` (camera rays only): ask for the
// brick's page when it has none yet, and mark the page used.
fn lpage_find(level: u32, voxel: vec3<i32>, face: u32, request: bool) -> u32 {
    if (level >= u_world.level_count) {
        return LPAGE_NONE;
    }
    let chunk = voxel >> vec3<u32>(6u);
    let te = lpage_table_entry(level, chunk);
    if (te == LPAGE_NONE) {
        return LPAGE_NONE;
    }
    let cdw = atomicLoad(&cache_words[u_cache.tdir_base + te]);
    if (cdw == 0u) {
        if (request) {
            lpage_request_chunk(te, level, chunk);
        }
        return LPAGE_NONE;
    }
    let b = (voxel >> vec3<u32>(3u)) & vec3<i32>(7);
    let d = (cdw - 1u) * 512u + u32(b.x + b.y * 8 + b.z * 64);
    let dir = atomicLoad(&cache_words[u_cache.dir_base + d]);
    if (dir < LPAGE_DIR_PAGE) {
        if (request && dir == LPAGE_DIR_NONE) {
            lpage_request(d);
        }
        return LPAGE_NONE;
    }
    let h = lpage_header(dir - LPAGE_DIR_PAGE);
    if (request && lpage_word(h + LPAGE_H_USED) != u_frame.frame) {
        // A camera ray used the page this frame (pressure eviction,
        // light_build.wgsl). Every writer writes the same value.
        cache_data[(h >> 2u) + 1u].z = u_frame.frame;
    }
    let q = voxel & vec3<i32>(7);
    let i = u32(q.x + q.y * 8 + q.z * 64);
    let mw = face * 16u + (i >> 5u);
    let bit = 1u << (i & 31u);
    let m = lpage_word(h + LPAGE_H_MASKS + mw);
    if ((m & bit) == 0u) {
        return LPAGE_NONE;
    }
    let e = lpage_prefix(h, mw) + countOneBits(m & (bit - 1u));
    let block = lpage_word(h + LPAGE_H_BLOCKS + (e >> 6u));
    return block * LPAGE_BLOCK_ENTRIES + (e & 63u);
}

// Uniform in [0, 1) from entry `id` and the frame: its draw for a refresh.
fn lpage_draw(id: u32) -> f32 {
    return f32(pcg_hash(id ^ 0x68E31DA4u ^ pcg_hash(u_frame.frame)) >> 8u) / 16777216.0;
}

// A camera ray used entry `id` (words `e`) this frame: ask for its
// refresh while its light is short of the freeze count, as class 2 while
// it is not ready yet (fewer than LPAGE_MAX_SAMPLES samples: its pixels
// still trace their own sky), as settling while it has fewer than
// LPAGE_SETTLED_SAMPLES (its light still visibly noisy), class 1 after.
// Far faces take as many samples as near ones: they bake once and are
// done. `need` (what a static pixel wants to read it) is at most that.
// A frozen entry is never refreshed: only events reopen it.
fn lpage_mark(id: u32, e: vec4<u32>, need: u32) {
    let n = lpage_samples(e);
    if (n >= max(lpage_light_samples(), need)) {
        return;
    }
    let tier = select(select(0u, 4u, n < LPAGE_SETTLED_SAMPLES), 2u, n < LPAGE_MAX_SAMPLES);
    let w = u_cache.bwords_base + (id >> 6u) * LPAGE_BLOCK_WORDS + tier + ((id >> 5u) & 1u);
    let bit = 1u << (id & 31u);
    if ((atomicLoad(&cache_words[w]) & bit) == 0u) {
        atomicOr(&cache_words[w], bit);
    }
}

// Reopen entry `id` after an event (lpage_resolve): the light's count
// drops to at most `count`, so new samples move it again (the old value
// weighs as that many samples, so readers keep reading it).
fn lpage_reopen(id: u32, count: u32) {
    var e = lpage_entry(id);
    if (lpage_samples(e) > count) {
        e.z = (e.z & 0xFFFFFFu) | (count << 24u);
        lpage_entry_store(id, e);
    }
}

// Entry id -> its face: the block's page and place in it, a binary search
// over the page's prefixes for the mask word, then the rank's set bit
// (Rust twin: index::Exposure::inverse).
struct LpageFace {
    level: u32,
    voxel: vec3<i32>,
    face: u32,
    ok: bool,
}

fn lpage_entry_face(id: u32) -> LpageFace {
    var out: LpageFace;
    let bmeta = atomicLoad(&cache_words[u_cache.bwords_base + (id >> 6u) * LPAGE_BLOCK_WORDS + LPAGE_BLOCK_META]);
    out.ok = (bmeta & 0xFFFFFFu) != 0u;
    if (!out.ok) {
        return out;
    }
    let h = lpage_header((bmeta & 0xFFFFFFu) - 1u);
    let e = (bmeta >> 24u) * LPAGE_BLOCK_ENTRIES + (id & 63u);
    var lo = 0u;
    var hi = 95u;
    while (lo < hi) {
        let mid = (lo + hi + 1u) / 2u;
        if (lpage_prefix(h, mid) <= e) {
            lo = mid;
        } else {
            hi = mid - 1u;
        }
    }
    var m = lpage_word(h + LPAGE_H_MASKS + lo);
    for (var r = e - lpage_prefix(h, lo); r > 0u; r--) {
        m &= m - 1u;
    }
    let i = (lo & 15u) * 32u + firstTrailingBit(m);
    out.face = lo >> 4u;
    let hmeta = lpage_word(h + 1u);
    out.level = hmeta & 15u;
    let brick = (hmeta >> 4u) & 511u;
    let chunk = bitcast<vec3<i32>>(vec3<u32>(lpage_word(h + 2u), lpage_word(h + 3u), lpage_word(h + 4u)));
    let local = vec3<u32>(brick & 7u, (brick >> 3u) & 7u, brick >> 6u) * 8u + vec3<u32>(i & 7u, (i >> 3u) & 7u, i >> 6u);
    out.voxel = chunk * 64 + vec3<i32>(local);
    return out;
}

// A page item's pending sample (cache_pending_*): word 0 the escape of
// its bounce rays, the sway bit and the dominant candidate (LPAGE_P_*;
// cache_update, cache_emissive), word 1 the emitter light (RGB8E5,
// cache_emissive), word 2 the emitter light its bounces brought back
// (RGB8E5), the top bits of both the sample's AO (lpage_pending_ao),
// word 3 the sky transfer they brought back (RGB9E5).
fn lpage_pending_word0(escape: f32) -> u32 {
    return u32(round(clamp(escape, 0.0, 1.0) * 127.0));
}

// `v` in [0, 1] sqrt-coded on 127 levels (lpage_openness,
// lpage_sky_bounce), dithered by `u`.
fn lpage_quantize_sqrt(v: f32, u: f32) -> u32 {
    return lpage_quantize(sqrt(max(v, 0.0)), 127u, u);
}

// Fold pending sample `p` into entry `id`: running means with weight
// 1 / (n + 1) up to the freeze count, the first LPAGE_WARMUP samples
// together weighing one from then on, stored with a dither drawn from the
// entry and its count (so the same samples fold to the same bytes however
// they fall in frames). The sample's emitter replaces the dominant one
// with a chance its share of the light so far.
fn lpage_apply(id: u32, p: vec4<u32>) {
    let e = lpage_entry(id);
    let n = lpage_samples(e);
    if (n >= lpage_light_samples()) {
        return;
    }
    let l0 = pcg_hash(id ^ pcg_hash((n << 8u) ^ 0xA511E9B3u));
    let l1 = pcg_hash(l0);
    let l2 = pcg_hash(l1);
    let u0 = vec4<f32>(vec4<u32>(l0, l1, l2, pcg_hash(l2)) >> vec4<u32>(8u)) / 16777216.0;
    let u2 = fract(u0.yxwz + vec4<f32>(0.4142136, 0.7320508, 0.2360680, 0.6457513));
    let u3 = fract(u0.zwxy + vec4<f32>(0.6180340, 0.3247180, 0.5698403, 0.7548777));
    let a = 1.0 / f32(select(n + 1u, n + 2u - LPAGE_WARMUP, n >= LPAGE_WARMUP));
    let sample_emit = lpage_unpack_rgb8e5(p.y);
    let emitted = mix(lpage_emitted(e), sample_emit, a);
    let bounce = mix(lpage_emit_bounce(e), lpage_unpack_rgb8e5(p.z), a);
    let sky = mix(lpage_sky_bounce(e), min(lpage_unpack_rgb9e5(p.w), vec3<f32>(1.0)), a);
    let open = mix(lpage_openness(e), f32(p.x & 127u) / 127.0, a);
    let ao = mix(lpage_ao(e), lpage_pending_ao(p), a);
    let aob = lpage_quantize(ao, 255u, u3.w);
    var w: vec4<u32>;
    w.x = lpage_pack_rgb8e5(bounce, u0.xyz) | ((aob & 7u) << 29u);
    w.y = lpage_pack_rgb8e5(emitted, u2.xyz) | (((aob >> 3u) & 7u) << 29u);
    var dom = e.z & 0xFFFFFFu;
    let ce = luminance(sample_emit);
    if ((p.x & LPAGE_P_KNOWN) != 0u || ce > 0.0) {
        let total = luminance(lpage_emitted(e)) * f32(n);
        if (u2.w * (total + ce) < ce) {
            dom = ((p.x >> 8u) & 0x1FFFFFu) | select(0u, LPAGE_DOM_FLICKER, (p.x & LPAGE_P_FLICKER) != 0u)
                | select(0u, LPAGE_DOM_KNOWN, (p.x & LPAGE_P_KNOWN) != 0u);
        }
    }
    w.z = dom | ((n + 1u) << 24u);
    w.w = lpage_quantize_sqrt(sky.x, u3.x) | (lpage_quantize_sqrt(sky.y, u3.y) << 7u)
        | (lpage_quantize_sqrt(sky.z, u3.z) << 14u) | (lpage_quantize_sqrt(open, u0.w) << 21u)
        | (e.w & LPAGE_SWAY) | select(0u, LPAGE_SWAY, (p.x & LPAGE_P_SWAY) != 0u)
        | ((aob >> 6u) << 29u);
    lpage_entry_store(id, w);
}

// lpage_apply_queue's work at queue item `index`, page entry `slot`: an
// entry queued k times sits in k consecutive items; the first folds their
// samples in order, the others return.
fn lpage_apply_run(index: u32, slot: u32) {
    let q0 = u_cache.work_base + u_cache.queue_base;
    if (index > 0u && atomicLoad(&cache_words[q0 + index - 1u]) == slot) {
        return;
    }
    let total = atomicLoad(&cache_words[u_cache.work_base + 0]);
    for (var j = 0u; j < LPAGE_MAX_BATCH; j++) {
        let q = index + j;
        if (q >= total || atomicLoad(&cache_words[q0 + q]) != slot) {
            break;
        }
        let p = cache_pending_get(q);
        if (p.x != CACHE_NO_SAMPLE) {
            lpage_apply(slot, p);
        }
    }
}
