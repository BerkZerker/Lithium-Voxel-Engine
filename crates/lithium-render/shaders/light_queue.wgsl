// light_queue.wgsl: the light pages' refresh queue (light_pages.wgsl):
// `lpage_queue_count`, `_scan` and `_scatter` put the page entries due
// for a refresh into the sample queue (cache.wgsl), and
// `lpage_apply_queue` folds the samples in after cache_update: class 2
// (on screen and not ready yet, fewer than LPAGE_MAX_SAMPLES samples),
// settling (on screen, ready, fewer than LPAGE_SETTLED_SAMPLES), class 1
// (on screen, short of the freeze count), class 3 (the live entries of
// CacheParams.sweep_blocks blocks a frame, a slow sweep), in that order;
// per group of 256 blocks in an order rotating with the frame, at most
// CacheParams.light_refresh items. The count and scatter passes are
// dispatched indirectly over the block groups up to the highest block in
// use (lpage_alloc), none while there is no page. While the budget has
// room every queued entry takes up to lpage_batch() samples a frame,
// queued as consecutive items (cache_sample.wgsl, lpage_apply_run).
// Class 2 takes its share first: a face the camera just turned to shows
// its pixels' own noisy sky until it is ready, so it gets
// k2 = min(lpage_batch(), budget / n2) samples; settling entries take
// theirs from what is left, the same way, and the rest of the budget is
// shared out as before. Group 2: the cache bindings only; group 3: the
// dispatch arguments (Rust twin: passes::light_pages).

#include "common.wgsl"
#include "world.wgsl"
#include "frame.wgsl"
#include "cache.wgsl"
#include "light_work.wgsl"

// Block `b`'s queue masks (lo, hi words): class 1, class 2 (not ready
// yet; not in 1), settling (in neither), class 3 (the sweep: live entries
// in none).
struct BlockMasks {
    c1: vec2<u32>,
    c2: vec2<u32>,
    cs: vec2<u32>,
    c3: vec2<u32>,
}

fn block_masks(b: u32) -> BlockMasks {
    var out: BlockMasks;
    if (b >= u_cache.block_capacity) {
        return out;
    }
    let bw = u_cache.bwords_base + b * LPAGE_BLOCK_WORDS;
    let bmeta = word(bw + LPAGE_BLOCK_META);
    if ((bmeta & 0xFFFFFFu) == 0u) {
        return out;
    }
    // Only live entries are ever marked (lpage_find), so the page's face
    // count (a read of its header) is needed for the sweep alone.
    out.c1 = vec2<u32>(word(bw), word(bw + 1u));
    out.c2 = vec2<u32>(word(bw + 2u), word(bw + 3u)) & ~out.c1;
    out.cs = vec2<u32>(word(bw + 4u), word(bw + 5u)) & ~out.c1 & ~out.c2;
    // The sweep walks the blocks up to the highest in use.
    let span = max(queue_active_groups() * 256u, 1u);
    let start = (u_frame.frame * u_cache.sweep_blocks) % span;
    if ((b + span - start) % span < u_cache.sweep_blocks) {
        let faces = (lpage_word(lpage_header((bmeta & 0xFFFFFFu) - 1u) + 1u) >> 16u) & 0x7FFu;
        let n = min(faces - (bmeta >> 24u) * LPAGE_BLOCK_ENTRIES, 64u);
        let live = vec2<u32>(select((1u << min(n, 31u)) - 1u, 0xFFFFFFFFu, n >= 32u), select((1u << (max(n, 32u) - 32u)) - 1u, 0xFFFFFFFFu, n >= 64u));
        out.c3 = live & ~out.c1 & ~out.c2 & ~out.cs;
    }
    return out;
}

// Group `g`'s counts: class 1, class 2, class 3, settling.
fn group_counts(counts: u32, g: u32) -> vec4<u32> {
    return vec4<u32>(word(counts + 4u * g), word(counts + 4u * g + 1u), word(counts + 4u * g + 2u), word(counts + 4u * g + 3u));
}

fn count2(m: vec2<u32>) -> u32 {
    return countOneBits(m.x) + countOneBits(m.y);
}

@compute @workgroup_size(256)
fn lpage_queue_count(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let m = block_masks(gid.x);
    let t12 = wg_prefix(lid, count2(m.c1) | (count2(m.c2) << 16u));
    _ = wg_total();
    let t3s = wg_prefix(lid, count2(m.c3) | (count2(m.cs) << 16u));
    if (lid == 255u) {
        let g = lw_queue_groups() + 4u * wid.x;
        put(g, t12 & 0xFFFFu);
        put(g + 1u, t12 >> 16u);
        put(g + 2u, t3s & 0xFFFFu);
        put(g + 3u, t3s >> 16u);
    }
}

@compute @workgroup_size(256)
fn lpage_queue_scan(@builtin(local_invocation_index) lid: u32) {
    // The groups up to the highest block in use (lpage_alloc; none: the
    // count and scatter passes did not run).
    let groups = queue_active_groups();
    let per = (groups + 255u) / 256u;
    let rot = (u_frame.frame * 40503u) % max(groups, 1u);
    let counts = lw_queue_groups();
    let bases = counts + 4u * queue_groups();
    var sum = vec4<u32>(0u);
    for (var j = 0u; j < per; j++) {
        let i = lid * per + j;
        if (i < groups) {
            sum += group_counts(counts, (rot + i) % groups);
        }
    }
    let i1 = wg_prefix(lid, sum.x);
    let t1 = wg_total();
    let i2 = wg_prefix(lid, sum.y);
    let t2 = wg_total();
    let i3 = wg_prefix(lid, sum.z);
    let t3 = wg_total();
    let is = wg_prefix(lid, sum.w);
    let ts = wg_total();
    // Samples per entry this frame: as many as the budget holds, at most
    // lpage_batch(); class 2 first, then settling, queued ahead of the
    // others (Rust twin: passes::light_pages::queue_batches).
    let total = t1 + t2 + ts + t3;
    let budget = u_cache.light_refresh;
    let k2 = clamp(budget / max(t2, 1u), 1u, lpage_batch());
    let left = budget - min(budget, t2 * k2);
    let ks = clamp(left / max(ts, 1u), 1u, lpage_batch());
    let rest = left - min(left, ts * ks);
    let k = clamp(rest / max(t1 + t3, 1u), 1u, lpage_batch());
    let ahead = t2 * k2 + ts * ks;
    var run = vec4<u32>(ahead + (i1 - sum.x) * k, (i2 - sum.y) * k2, ahead + (t1 + i3 - sum.z) * k, t2 * k2 + (is - sum.w) * ks);
    let per_item = vec4<u32>(k, k2, k, ks);
    for (var j = 0u; j < per; j++) {
        let i = lid * per + j;
        if (i < groups) {
            let g = (rot + i) % groups;
            for (var c = 0u; c < 4u; c++) {
                put(bases + 4u * g + c, run[c]);
            }
            run += group_counts(counts, g) * per_item;
        }
    }
    if (lid == 0u) {
        let len = min(ahead + (t1 + t3) * k, budget);
        put(lw(LW_QUEUE_LEN), len);
        put(lw(LW_QUEUE_REQUESTED), total);
        put(lw(LW_BATCH), k);
        put(lw(LW_BATCH_YOUNG), k2 | (ks << 16u));
        put(lw(LW_Q1), t1);
        put(lw(LW_Q2), t2);
        put(lw(LW_Q3), t3);
        // The queue's length and the dispatch of cache_update,
        // cache_emissive and lpage_apply_queue (64 items a workgroup).
        put(u_cache.work_base, len);
        set_args(0u, (len + 63u) / 64u);
    }
}

// Queue `m`'s entries of block `b` from position `pos`, `k` items each,
// up to `len`.
fn push_mask(m: vec2<u32>, b: u32, pos: u32, len: u32, k: u32) {
    var p = pos;
    for (var h = 0u; h < 2u; h++) {
        var bits = m[h];
        while (bits != 0u && p < len) {
            let item = b * LPAGE_BLOCK_ENTRIES + h * 32u + firstTrailingBit(bits);
            for (var r = 0u; r < k && p < len; r++) {
                put(u_cache.work_base + u_cache.queue_base + p, item);
                p += 1u;
            }
            bits &= bits - 1u;
        }
    }
}

@compute @workgroup_size(256)
fn lpage_queue_scatter(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let b = gid.x;
    let m = block_masks(b);
    let n12 = count2(m.c1) | (count2(m.c2) << 16u);
    let i12 = wg_prefix(lid, n12) - n12;
    _ = wg_total();
    let n3s = count2(m.c3) | (count2(m.cs) << 16u);
    let i3s = wg_prefix(lid, n3s) - n3s;
    if (b >= u_cache.block_capacity) {
        return;
    }
    let base = lw_queue_groups() + 4u * queue_groups() + 4u * wid.x;
    let len = word(lw(LW_QUEUE_LEN));
    let k = word(lw(LW_BATCH));
    let k2 = word(lw(LW_BATCH_YOUNG)) & 0xFFFFu;
    let ks = word(lw(LW_BATCH_YOUNG)) >> 16u;
    push_mask(m.c1, b, word(base) + (i12 & 0xFFFFu) * k, len, k);
    push_mask(m.c2, b, word(base + 1u) + (i12 >> 16u) * k2, len, k2);
    push_mask(m.c3, b, word(base + 2u) + (i3s & 0xFFFFu) * k, len, k);
    push_mask(m.cs, b, word(base + 3u) + (i3s >> 16u) * ks, len, ks);
    let bw = u_cache.bwords_base + b * LPAGE_BLOCK_WORDS;
    var marked = 0u;
    for (var j = 0u; j < LPAGE_BLOCK_META; j++) {
        marked |= word(bw + j);
    }
    if (marked != 0u) {
        for (var j = 0u; j < LPAGE_BLOCK_META; j++) {
            put(bw + j, 0u);
        }
    }
}

// Entry `lpage_apply_queue`, one thread per queued item after
// cache_update and cache_emissive: the first item of each entry's run
// folds the run's samples into the entry (lpage_apply_run).
@compute @workgroup_size(64)
fn lpage_apply_queue(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= word(u_cache.work_base)) {
        return;
    }
    lpage_apply_run(gid.x, word(u_cache.work_base + u_cache.queue_base + gid.x));
}
