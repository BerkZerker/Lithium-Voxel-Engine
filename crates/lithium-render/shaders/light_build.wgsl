// light_build.wgsl: the light pages' upkeep (light_pages.wgsl), in frame
// order:
//
// - `lpage_resolve` (start of the frame, one thread per page and chunk
//   directory): frees the chunk directories and pages whose table entry
//   no longer holds their chunk (the window moved, the chunk went
//   uniform, empty or unloaded, a level change) and the pages whose brick
//   is in this frame's changed-brick set, with their blocks (only the
//   changed bricks' own pages; their neighbours keep theirs and ask for a
//   re-exposure); turns the "no exposed face" marks of changed bricks and
//   their neighbours back into "no page yet"; and turns one 64th of the
//   pool-full marks back into requests, so a full pool retries every 64
//   frames; lists the kept pages this frame's events reopen, which
//   `lpage_lines_args` and `lpage_reopen_lines` (one workgroup per listed
//   page) reopen after it.
// - After the lighting passes, which asked for chunk directories and
//   pages where there were none and marked the entries they used:
//   `lpage_cd_alloc` makes the chunk directories in table order;
//   `lpage_req_count`, `_scan` and `_scatter` compact the request bits in
//   directory order into the build list (at most CacheParams.max_builds);
//   `lpage_expose` (one workgroup per brick, light_expose.wgsl) classes
//   the brick's 10^3 voxels with their neighbours and writes its face
//   masks and prefixes; `lpage_alloc` (one workgroup) gives each brick
//   its page rank and block ranks among the free bits of the pools
//   (prefix sums, deterministic across runs); `lpage_place` finds those
//   free bits; `lpage_fill` writes the header, zeroes the entries (a
//   rebuild copies the surviving faces' entries) and points the directory
//   at the page (light_fill.wgsl).
// The refresh queue follows in light_queue.wgsl.
//
// Group 2: the cache bindings only (Rust twin: passes::light_pages).

#include "common.wgsl"
#include "world.wgsl"
#include "foliage.wgsl"
#include "frame.wgsl"
#include "cache.wgsl"
#include "light_work.wgsl"

// passes::cache::CHANGED_LIST: a full list may have dropped bricks.
const LPAGE_CHANGED_LIST: u32 = 256u;

// This frame's changed brick `i` of the list (xyz: global brick, w: level).
fn lpage_changed(i: u32) -> vec4<i32> {
    let list = u_cache.dirty_base + 4u * CACHE_DIRTY_SET_SIZE + 4u * i;
    return bitcast<vec4<i32>>(vec4<u32>(word(list), word(list + 1u), word(list + 2u), word(list + 3u)));
}

// Whether the page of global brick `gb` at `level`, in the changed-brick
// set, is a neighbour's that keeps its entries: the complete list, and
// `gb` not in it.
fn lpage_keeps(level: u32, gb: vec3<i32>) -> bool {
    let n = lpage_changed_count();
    if (n >= LPAGE_CHANGED_LIST) {
        return false;
    }
    for (var k = 0u; k < n; k++) {
        if (all(lpage_changed(k) == vec4<i32>(gb, i32(level)))) {
            return false;
        }
    }
    return true;
}

// Neighbour `i % 27` of changed brick `i / 27` loses a "no exposed face"
// mark, so the next ray that uses it asks for a page (the change may have
// exposed faces; otherwise such a brick would stay without a page until
// its chunk directory went).
fn lpage_unmark_empty(i: u32) {
    let c = lpage_changed(i / 27u);
    let o = i % 27u;
    let gb = c.xyz + vec3<i32>(i32(o % 3u) - 1, i32((o / 3u) % 3u) - 1, i32(o / 9u) - 1);
    let level = u32(c.w);
    if (level >= u_world.level_count) {
        return;
    }
    let te = lpage_table_entry(level, gb >> vec3<u32>(3u));
    if (te == LPAGE_NONE) {
        return;
    }
    let cdw = word(u_cache.tdir_base + te);
    if (cdw == 0u) {
        return;
    }
    let b = gb & vec3<i32>(7);
    let d = u_cache.dir_base + (cdw - 1u) * 512u + u32(b.x + b.y * 8 + b.z * 64);
    if (word(d) == LPAGE_DIR_EMPTY) {
        put(d, LPAGE_DIR_NONE);
    }
}

// Free page `p`: its blocks (bitmap bits and block words) and its bit.
// The caller clears the directory word.
fn lpage_free_page(p: u32) {
    let h = lpage_header(p);
    let nb = lpage_word(h + 5u);
    for (var k = 0u; k < nb; k++) {
        let b = lpage_word(h + LPAGE_H_BLOCKS + k);
        atomicAnd(&cache_words[u_cache.bbits_base + (b >> 5u)], ~(1u << (b & 31u)));
        let bw = u_cache.bwords_base + b * LPAGE_BLOCK_WORDS;
        for (var j = 0u; j < LPAGE_BLOCK_WORDS; j++) {
            put(bw + j, 0u);
        }
    }
    atomicAnd(&cache_words[u_cache.pbits_base + (p >> 5u)], ~(1u << (p & 31u)));
}

@compute @workgroup_size(256)
fn lpage_resolve(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (u_cache.dirty_count > 0u && i < lpage_changed_count() * 27u) {
        lpage_unmark_empty(i);
    }
    // Chunk directories whose table entry no longer holds their chunk go,
    // with their brick words and requests (their pages go below).
    if (i < u_cache.cd_capacity && (word(u_cache.cdbits_base + (i >> 5u)) & (1u << (i & 31u))) != 0u) {
        let c = cd_owner(i);
        if (!cd_valid(c)) {
            if (word(u_cache.tdir_base + c.te) == i + 1u) {
                put(u_cache.tdir_base + c.te, 0u);
            }
            for (var j = 0u; j < 512u; j++) {
                put(u_cache.dir_base + i * 512u + j, 0u);
            }
            for (var j = 0u; j < 16u; j++) {
                put(u_cache.req_base + i * 16u + j, 0u);
            }
            atomicAnd(&cache_words[u_cache.cdbits_base + (i >> 5u)], ~(1u << (i & 31u)));
            atomicSub(&cache_words[lw(LW_CDS)], 1u);
        }
    }
    let slice = u_cache.cd_capacity * 8u;
    if (i < slice) {
        let d = u_cache.dir_base + (u_frame.frame & 63u) * slice + i;
        if (word(d) == LPAGE_DIR_FULL) {
            put(d, LPAGE_DIR_NONE);
        }
    }
    if (i >= u_cache.page_capacity) {
        return;
    }
    let pw = u_cache.pbits_base + (i >> 5u);
    let pb = 1u << (i & 31u);
    if ((word(pw) & pb) == 0u) {
        return;
    }
    let h = lpage_header(i);
    let cd = lpage_word(h);
    let hmeta = lpage_word(h + 1u);
    let level = hmeta & 15u;
    let brick = (hmeta >> 4u) & 511u;
    let chunk = bitcast<vec3<i32>>(vec3<u32>(lpage_word(h + 2u), lpage_word(h + 3u), lpage_word(h + 4u)));
    var free = level >= u_world.level_count;
    if (!free) {
        free = lpage_table_entry(level, chunk) != cd_owner(cd).te;
    }
    if (!free) {
        // Pool pressure (less than an eighth of the pages or blocks free
        // at the last allocation): pages no camera ray used lately go.
        let pressure = word(lw(LW_FREE_PAGES)) < u_cache.page_capacity / 8u
            || word(lw(LW_FREE_BLOCKS)) < u_cache.block_capacity / 8u;
        free = pressure && u_frame.frame - lpage_word(h + LPAGE_H_USED) > LPAGE_IDLE_FRAMES;
        // With the RAM store, pressure frees on park frames only, so the
        // pages it frees are kept.
        free = free && (!lpark_on() || lpark_now());
    }
    let gb = lpage_page_brick(h);
    // A page leaving the window or pushed out by pressure is parked for
    // the RAM store; a changed brick's is not (its light is stale).
    let park = free && lpark_now() && !(u_cache.dirty_count > 0u && level < u_world.level_count
        && brick_changed(level, gb));
    if (!free && u_cache.dirty_count > 0u && brick_changed(level, gb)) {
        if (lpage_keeps(level, gb)) {
            // A changed brick's neighbour (f2): its faces on the changed
            // side may have appeared or gone; ask for a re-exposure
            // (lpage_expose, lpage_fill), keep the entries meanwhile.
            lpage_request(cd * 512u + brick);
        } else {
            free = true;
        }
    }
    if (!free) {
        lpage_list_reopen(i, level, gb);
        return;
    }
    let d = u_cache.dir_base + cd * 512u + brick;
    if (word(d) == i + LPAGE_DIR_PAGE) {
        put(d, LPAGE_DIR_NONE);
    }
    if (park) {
        lpark_page(i);
    }
    lpage_free_page(i);
}

// Metres within which an edit reopens a page's entries, an emitter change
// their light, an edit the entries whose main emitter it may shadow, and
// an edit above a page (its sky) the page's entries
// (passes::light_pages::REACH_M, EMITTER_REACH_M, SKY_REACH_M).
const LPAGE_REACH_M: f32 = 2.0;
const LPAGE_EMITTER_REACH_M: f32 = 16.0;
const LPAGE_SKY_REACH_M: f32 = 32.0;

// Global brick of page header `h`.
fn lpage_page_brick(h: u32) -> vec3<i32> {
    let brick = (lpage_word(h + 1u) >> 4u) & 511u;
    let chunk = bitcast<vec3<i32>>(vec3<u32>(lpage_word(h + 2u), lpage_word(h + 3u), lpage_word(h + 4u)));
    return chunk * 8 + vec3<i32>(vec3<u32>(brick & 7u, (brick >> 3u) & 7u, brick >> 6u));
}

// The kept pages this frame's events reopen, listed by the resolve for
// `lpage_reopen_lines` (the end of passes::light_pages::LightLayout's
// work words): the count the resolve appends to, the count the lines
// pass reads, then the pages (bit 31: every entry).
fn lw_lines() -> u32 {
    return lw_queue_groups() + 8u * queue_groups();
}
const LPAGE_LINES_ALL: u32 = 0x80000000u;

// List page `p` (global brick `gb` at `level`) when this frame's events
// touch its entries. A changed brick within LPAGE_REACH_M, an emitter change
// within LPAGE_EMITTER_REACH_M, or a changed brick above the page within
// LPAGE_SKY_REACH_M (inside a 45 degree cone: the sky it sees) reopens
// every entry; a changed brick within LPAGE_EMITTER_REACH_M reopens the
// entries whose dominant emitter's line passes it (a new shadow of the
// torch; `lpage_reopen_lines`). A reopened entry keeps its light at
// LPAGE_REOPEN_SAMPLES and climbs back to the freeze count; a frozen
// entry otherwise never changes.
fn lpage_list_reopen(p: u32, level: u32, gb: vec3<i32>) {
    let n = lpage_changed_count();
    let m = 8.0 * lod_voxel_size(level);
    let emit = (u_cache.page_flags & LPAGE_FLAG_EMIT_CHANGED) != 0u;
    var all = false;
    var near = false;
    for (var i = 0u; i < n; i++) {
        let c = lpage_changed(i);
        if (u32(c.w) != level) {
            continue;
        }
        let v = vec3<f32>(c.xyz - gb) * m;
        let d = length(v);
        if (d <= LPAGE_REACH_M + m || (emit && d <= LPAGE_EMITTER_REACH_M)) {
            all = true;
        }
        if (v.y > 0.0 && d <= LPAGE_SKY_REACH_M && length(v.xz) <= v.y + 1.5 * m) {
            all = true;
        }
        if (d <= LPAGE_EMITTER_REACH_M + m) {
            near = true;
        }
    }
    if (!all && !near) {
        return;
    }
    let at = atomicAdd(&cache_words[lw_lines()], 1u);
    put(lw_lines() + 2u + at, p | select(0u, LPAGE_LINES_ALL, all));
}

// The lines pass's workgroups: the listed pages, one at a time each.
@compute @workgroup_size(1)
fn lpage_lines_args() {
    let n = word(lw_lines());
    put(lw_lines(), 0u);
    put(lw_lines() + 1u, n);
    set_args(LA_LINES, min(n, 65535u));
}

var<workgroup> wg_item: u32;
var<workgroup> wg_near_n: atomic<u32>;
// This page's level's changed bricks, their centres from the page's
// (metres).
var<workgroup> wg_near: array<vec4<f32>, LPAGE_CHANGED_LIST>;

// Reopen the listed pages' entries, a workgroup per page and a thread per
// entry (one thread per page serialised up to 2,047 entries across all
// changed bricks).
@compute @workgroup_size(64)
fn lpage_reopen_lines(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    if (lid == 0u) {
        wg_item = word(lw_lines() + 1u);
    }
    let pages = workgroupUniformLoad(&wg_item);
    for (var k = wid.x; k < pages; k += groups.x) {
        if (lid == 0u) {
            wg_item = word(lw_lines() + 2u + k);
            atomicStore(&wg_near_n, 0u);
        }
        let item = workgroupUniformLoad(&wg_item);
        lpage_reopen_entries(item & ~LPAGE_LINES_ALL, (item & LPAGE_LINES_ALL) != 0u, lid);
        workgroupBarrier();
    }
}

// Page `p`'s entries: every one when `all`, else those whose dominant
// emitter's line passes within 1.5 bricks of a changed brick (the
// workgroup's thread `lid`'s share).
fn lpage_reopen_entries(p: u32, all: bool, lid: u32) {
    let h = lpage_header(p);
    let level = lpage_word(h + 1u) & 15u;
    let gb = lpage_page_brick(h);
    let m = 8.0 * lod_voxel_size(level);
    // The page's centre in level 0 cells of 4 voxels, and the page's
    // centre (metres, relative to the brick's corner) per cell.
    let cell_m = 4.0 * lod_voxel_size(0u);
    let centre = vec3<f32>(gb * 8 + 4) * m / 8.0;
    if (!all) {
        for (var i = lid; i < lpage_changed_count(); i += 64u) {
            let c = lpage_changed(i);
            if (u32(c.w) == level) {
                wg_near[atomicAdd(&wg_near_n, 1u)] = vec4<f32>((vec3<f32>(c.xyz * 8 + 4) * m / 8.0) - centre, 0.0);
            }
        }
    }
    workgroupBarrier();
    let n = atomicLoad(&wg_near_n);
    let faces = (lpage_word(h + 1u) >> 16u) & 0x7FFu;
    for (var e = lid; e < faces; e += 64u) {
        let id = lpage_word(h + LPAGE_H_BLOCKS + (e >> 6u)) * LPAGE_BLOCK_ENTRIES + (e & 63u);
        var open = all;
        if (!open) {
            let ent = lpage_entry(id);
            if ((ent.z & LPAGE_DOM_KNOWN) != 0u) {
                // The line from the page's centre to the dominant emitter
                // (its offset is from the entry's own cell: a brick's
                // cells differ by at most a brick).
                let to = vec3<f32>(lpage_unpack_offset(ent.z)) * cell_m;
                let len2 = max(dot(to, to), 1e-6);
                for (var i = 0u; i < n; i++) {
                    let v = wg_near[i].xyz;
                    let t = clamp(dot(v, to) / len2, 0.0, 1.0);
                    if (length(v - t * to) <= 1.5 * m) {
                        open = true;
                        break;
                    }
                }
            }
        }
        if (open) {
            lpage_reopen(id, LPAGE_REOPEN_SAMPLES);
        }
    }
}

// One workgroup: the table entries that asked for a chunk directory, in
// table order (at most CD_BUILDS a frame), then one thread hands out free
// directories from a cursor that moves through the bitmap, so the same
// requests get the same directories every run.
var<workgroup> wg_flags: u32;

@compute @workgroup_size(256)
fn lpage_cd_alloc(@builtin(local_invocation_index) lid: u32) {
    if (lid == 0u) {
        wg_flags = word(lw(LW_ANY_REQ));
    }
    let flags = workgroupUniformLoad(&wg_flags);
    var total = 0u;
    if ((flags & 2u) != 0u) {
        let words = (u_cache.table_capacity + 31u) / 32u;
        let per = (words + 255u) / 256u;
        var n = 0u;
        for (var j = 0u; j < per; j++) {
            let w = lid * per + j;
            if (w < words) {
                n += countOneBits(word(u_cache.treq_base + w));
            }
        }
        var pos = wg_prefix(lid, n) - n;
        total = wg_total();
        for (var j = 0u; j < per; j++) {
            let w = lid * per + j;
            if (w < words && pos < CD_BUILDS) {
                var m = word(u_cache.treq_base + w);
                var taken = 0u;
                while (m != 0u && pos < CD_BUILDS) {
                    let bit = firstTrailingBit(m);
                    put(lw(LW_CD_LIST) + pos, w * 32u + bit);
                    taken |= 1u << bit;
                    m &= m - 1u;
                    pos += 1u;
                }
                if (taken != 0u) {
                    atomicAnd(&cache_words[u_cache.treq_base + w], ~taken);
                }
            }
        }
    }
    storageBarrier();
    if (lid != 0u) {
        return;
    }
    // Requests left for the next frame keep their flag.
    var next = select(0u, 2u, total > CD_BUILDS);
    let cdw = u_cache.cd_capacity / 32u;
    var cursor = word(lw(LW_CD_CURSOR)) % cdw;
    var made = 0u;
    for (var k = 0u; k < min(total, CD_BUILDS); k++) {
        let te = word(lw(LW_CD_LIST) + k);
        let o = u_cache.owner_base + 4u * te;
        let c = CdOwner(te, word(o), bitcast<vec3<i32>>(vec3<u32>(word(o + 1u), word(o + 2u), word(o + 3u))));
        if (!cd_valid(c) || word(u_cache.tdir_base + te) != 0u) {
            continue;
        }
        var cd = LPAGE_NONE;
        for (var step = 0u; step < cdw; step++) {
            let w = (cursor + step) % cdw;
            let free = ~word(u_cache.cdbits_base + w);
            if (free != 0u) {
                cd = w * 32u + firstTrailingBit(free);
                cursor = w;
                break;
            }
        }
        if (cd == LPAGE_NONE) {
            // The pool is full: ask again next frame.
            atomicOr(&cache_words[u_cache.treq_base + (te >> 5u)], 1u << (te & 31u));
            next = 2u;
            continue;
        }
        atomicOr(&cache_words[u_cache.cdbits_base + (cd >> 5u)], 1u << (cd & 31u));
        let co = u_cache.cdown_base + 4u * cd;
        let chunk = bitcast<vec3<u32>>(c.chunk);
        put(co, te | (c.level << 28u));
        put(co + 1u, chunk.x);
        put(co + 2u, chunk.y);
        put(co + 3u, chunk.z);
        put(u_cache.tdir_base + te, cd + 1u);
        made += 1u;
    }
    put(lw(LW_CD_CURSOR), cursor);
    put(lw(LW_CD_MADE), made);
    put(lw(LW_CD_REQUESTED), total);
    // Chunk directories in use (the resolve frees and counts down).
    put(lw(LW_CDS), word(lw(LW_CDS)) + made);
    // The brick requests' compaction runs only when a camera ray asked
    // (lpage_req_scan re-flags what it leaves); the builds only after it.
    put(lw(LW_ANY_REQ), next);
    set_args(LA_REQ, select(0u, (req_words() + 255u) / 256u, (flags & 1u) != 0u));
    set_args(LA_EXPOSE, 0u);
    set_args(LA_PLACE, 0u);
    set_args(LA_FILL, 0u);
}

@compute @workgroup_size(256)
fn lpage_req_count(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    var c = 0u;
    if (gid.x < req_words()) {
        c = countOneBits(word(u_cache.req_base + gid.x));
    }
    let total = wg_prefix(lid, c);
    if (lid == 255u) {
        put(lw_req_groups() + wid.x, total);
    }
}

@compute @workgroup_size(256)
fn lpage_req_scan(@builtin(local_invocation_index) lid: u32) {
    // No compaction this frame (no camera ray asked): no builds.
    let groups = select(0u, (req_words() + 255u) / 256u, lpage_args[LA_REQ] != 0u);
    let per = (groups + 255u) / 256u;
    let base = lw_req_groups();
    var sum = 0u;
    for (var j = 0u; j < per; j++) {
        let g = lid * per + j;
        if (g < groups) {
            sum += word(base + g);
        }
    }
    let incl = wg_prefix(lid, sum);
    var run = incl - sum;
    for (var j = 0u; j < per; j++) {
        let g = lid * per + j;
        if (g < groups) {
            let c = word(base + g);
            put(base + g, run);
            run += c;
        }
    }
    if (lid == 255u) {
        let len = min(incl, u_cache.max_builds);
        put(lw(LW_BUILD_LEN), len);
        put(lw(LW_BUILD_REQUESTED), incl);
        put(lw(LW_BUILT), 0u);
        put(lw(LW_SEEDED), 0u);
        put(lw(LW_RESTORED), 0u);
        put(lw(LW_FULL), 0u);
        if (incl > len) {
            // Requests past the budget wait for the next frame.
            atomicOr(&cache_words[lw(LW_ANY_REQ)], 1u);
        }
        set_args(LA_EXPOSE, len);
        set_args(LA_PLACE, (len * 32u + 63u) / 64u);
        set_args(LA_FILL, len);
    }
}

@compute @workgroup_size(256)
fn lpage_req_scatter(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    var m = 0u;
    if (gid.x < req_words()) {
        m = word(u_cache.req_base + gid.x);
    }
    let incl = wg_prefix(lid, countOneBits(m));
    var pos = word(lw_req_groups() + wid.x) + incl - countOneBits(m);
    let len = word(lw(LW_BUILD_LEN));
    var taken = 0u;
    while (m != 0u && pos < len) {
        let bit = firstTrailingBit(m);
        put(lw(LW_LIST) + pos, gid.x * 32u + bit);
        taken |= 1u << bit;
        m &= m - 1u;
        pos += 1u;
    }
    if (taken != 0u) {
        atomicAnd(&cache_words[u_cache.req_base + gid.x], ~taken);
    }
}

// Next frame's resolve: the pages up to `pages_hwm`, and while chunk
// directories exist, their walk (cd_capacity * 8 threads).
fn plan_resolve(pages_hwm: u32) {
    let walk = max(pages_hwm, select(0u, u_cache.cd_capacity * 8u, word(lw(LW_CDS)) > 0u));
    set_args(LA_RESOLVE, (walk + 255u) / 256u);
}

var<workgroup> wg_len: u32;

@compute @workgroup_size(256)
fn lpage_alloc(@builtin(local_invocation_index) lid: u32) {
    if (lid == 0u) {
        wg_len = word(lw(LW_BUILD_LEN));
    }
    if (workgroupUniformLoad(&wg_len) == 0u) {
        // Nothing to place: the bounds of the last allocation still hold
        // (the resolve only frees), and so do the free counts the
        // pressure rule reads, up to what was freed since.
        if (lid == 0u) {
            plan_resolve(word(lw(LW_PAGE_HWM)));
        }
        return;
    }
    // Free bits per segment of the two bitmaps, as exclusive prefixes.
    let pw = u_cache.page_capacity / (32u * LPAGE_SEGMENTS);
    var free_p = 0u;
    for (var j = 0u; j < pw; j++) {
        free_p += countOneBits(~word(u_cache.pbits_base + lid * pw + j));
    }
    let incl_p = wg_prefix(lid, free_p);
    put(lw(LW_SEG_P) + lid, incl_p - free_p);
    let total_p = wg_total();
    let bw = u_cache.block_capacity / (32u * LPAGE_SEGMENTS);
    var free_b = 0u;
    for (var j = 0u; j < bw; j++) {
        free_b += countOneBits(~word(u_cache.bbits_base + lid * bw + j));
    }
    let incl_b = wg_prefix(lid, free_b);
    put(lw(LW_SEG_B) + lid, incl_b - free_b);
    let total_b = wg_total();
    // Each thread's items: their pages and blocks, then the ranks.
    let len = word(lw(LW_BUILD_LEN));
    let per = (u_cache.max_builds + 255u) / 256u;
    var pages = 0u;
    var blocks = 0u;
    for (var j = 0u; j < per; j++) {
        let item = lid * per + j;
        if (item < len) {
            let c = word(lw_stage(item) + ST_COUNT);
            if (c != LPAGE_NONE && c > 0u) {
                pages += 1u;
                blocks += (c + 63u) / 64u;
            }
        }
    }
    var rank_p = wg_prefix(lid, pages) - pages;
    let new_p = min(wg_total(), total_p);
    var rank_b = wg_prefix(lid, blocks) - blocks;
    let new_b = min(wg_total(), total_b);
    // The highest segment holding a page (block) in use or one of this
    // frame's, which take the lowest free bits: the walks of the next
    // frames stop there.
    var hp = 0u;
    if (free_p < pw * 32u || (free_p > 0u && incl_p - free_p < new_p)) {
        hp = lid + 1u;
    }
    var hb = 0u;
    if (free_b < bw * 32u || (free_b > 0u && incl_b - free_b < new_b)) {
        hb = lid + 1u;
    }
    if (lid == 0u) {
        atomicStore(&wg_hwm[0], 0u);
        atomicStore(&wg_hwm[1], 0u);
    }
    workgroupBarrier();
    atomicMax(&wg_hwm[0], hp);
    atomicMax(&wg_hwm[1], hb);
    workgroupBarrier();
    var built = 0u;
    var full = 0u;
    for (var j = 0u; j < per; j++) {
        let item = lid * per + j;
        if (item < len) {
            let s = lw_stage(item);
            let c = word(s + ST_COUNT);
            var status = STATUS_INVALID;
            if (c == 0u) {
                status = LPAGE_DIR_EMPTY;
            } else if (c != LPAGE_NONE) {
                let nb = (c + 63u) / 64u;
                if (rank_p < total_p && rank_b + nb <= total_b) {
                    status = LPAGE_DIR_PAGE;
                    put(s + ST_RANK_P, rank_p);
                    put(s + ST_RANK_B, rank_b);
                    put(s + ST_BLOCKS_N, nb);
                    built += 1u;
                } else {
                    status = LPAGE_DIR_FULL;
                    full += 1u;
                }
                rank_p += 1u;
                rank_b += nb;
            }
            put(s + ST_STATUS, status);
        }
    }
    atomicAdd(&cache_words[lw(LW_BUILT)], built);
    atomicAdd(&cache_words[lw(LW_FULL)], full);
    if (lid == 0u) {
        put(lw(LW_FREE_PAGES), total_p);
        put(lw(LW_FREE_BLOCKS), total_b);
        let pages_hwm = atomicLoad(&wg_hwm[0]) * pw * 32u;
        let blocks_hwm = atomicLoad(&wg_hwm[1]) * bw * 32u;
        put(lw(LW_PAGE_HWM), pages_hwm);
        put(lw(LW_BLOCK_HWM), blocks_hwm);
        let qg = (blocks_hwm + 255u) / 256u;
        put(lw(LW_QG), qg);
        set_args(LA_QUEUE, qg);
        plan_resolve(pages_hwm);
    }
}

var<workgroup> wg_hwm: array<atomic<u32>, 2>;

#include "light_expose.wgsl"
#include "light_fill.wgsl"
#include "light_park.wgsl"
