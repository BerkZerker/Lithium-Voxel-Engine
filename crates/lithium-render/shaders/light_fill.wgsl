// light_fill.wgsl: the last two build passes of the light pages
// (light_build.wgsl, which includes it): `lpage_place` finds the free
// bits lpage_alloc ranked, and `lpage_fill` writes the page. A rebuild
// of a changed brick's neighbour copies the entries of the faces both
// exposures hold from the old page, then frees it. `lpage_seed` starts
// new entries from the next coarser level's light.

// Index of the `k`-th free bit of the bitmap at `bits` (`words` per
// segment, segment prefixes at `seg`; Rust twin: index::kth_free).
fn kth_free(bits: u32, words: u32, seg: u32, k: u32) -> u32 {
    var lo = 0u;
    var hi = LPAGE_SEGMENTS - 1u;
    while (lo < hi) {
        let mid = (lo + hi + 1u) / 2u;
        if (word(seg + mid) <= k) {
            lo = mid;
        } else {
            hi = mid - 1u;
        }
    }
    var r = k - word(seg + lo);
    for (var w = lo * words; w < (lo + 1u) * words; w++) {
        var free = ~word(bits + w);
        let n = countOneBits(free);
        if (r < n) {
            for (var j = 0u; j < r; j++) {
                free &= free - 1u;
            }
            return w * 32u + firstTrailingBit(free);
        }
        r -= n;
    }
    return LPAGE_NONE;
}

// One thread per (item, slot): slot 0 finds the item's page, slots 1..=24
// its blocks.
@compute @workgroup_size(64)
fn lpage_place(@builtin(global_invocation_id) gid: vec3<u32>) {
    let item = gid.x / 32u;
    let k = gid.x & 31u;
    if (item >= word(lw(LW_BUILD_LEN))) {
        return;
    }
    let s = lw_stage(item);
    if (word(s + ST_STATUS) != LPAGE_DIR_PAGE) {
        return;
    }
    if (k == 0u) {
        let words = u_cache.page_capacity / (32u * LPAGE_SEGMENTS);
        put(s + ST_PAGE, kth_free(u_cache.pbits_base, words, lw(LW_SEG_P), word(s + ST_RANK_P)));
    } else if (k <= word(s + ST_BLOCKS_N)) {
        let words = u_cache.block_capacity / (32u * LPAGE_SEGMENTS);
        let b = kth_free(u_cache.bbits_base, words, lw(LW_SEG_B), word(s + ST_RANK_B) + k - 1u);
        put(s + ST_BLOCKS + k - 1u, b);
    }
}

// The exposed faces of build stage `s` before its mask word `mw`.
fn stage_prefix(s: u32, mw: u32) -> u32 {
    return (word(s + 96u + (mw >> 1u)) >> ((mw & 1u) * 16u)) & 0xFFFFu;
}

// A rebuild's entry `e` of build stage `s`: the entry of the same face in
// old page `old`, or zero when the old page did not hold that face (newly
// exposed: it starts from zero).
fn lpage_carry(s: u32, old: u32, e: u32) -> vec4<u32> {
    var lo = 0u;
    var hi = 95u;
    while (lo < hi) {
        let mid = (lo + hi + 1u) / 2u;
        if (stage_prefix(s, mid) <= e) {
            lo = mid;
        } else {
            hi = mid - 1u;
        }
    }
    var m = word(s + lo);
    for (var r = e - stage_prefix(s, lo); r > 0u; r--) {
        m &= m - 1u;
    }
    let bit = 1u << firstTrailingBit(m);
    let oh = lpage_header(old);
    let om = lpage_word(oh + LPAGE_H_MASKS + lo);
    if ((om & bit) == 0u) {
        return vec4<u32>(0u);
    }
    let oe = lpage_prefix(oh, lo) + countOneBits(om & (bit - 1u));
    return lpage_entry(lpage_word(oh + LPAGE_H_BLOCKS + (oe >> 6u)) * LPAGE_BLOCK_ENTRIES + (oe & 63u));
}

@compute @workgroup_size(64)
fn lpage_fill(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wid: vec3<u32>) {
    let item = wid.x;
    if (item >= word(lw(LW_BUILD_LEN))) {
        return;
    }
    let s = lw_stage(item);
    let status = word(s + ST_STATUS);
    let d = word(lw(LW_LIST) + item);
    if (status == STATUS_INVALID) {
        return;
    }
    let old = word(s + ST_OLD);
    if (status != LPAGE_DIR_PAGE) {
        // A rebuild with a full pool keeps its old page (its faces on the
        // changed side may be stale until the brick is rebuilt).
        if (lid == 0u && (old == LPAGE_NONE || status == LPAGE_DIR_EMPTY)) {
            put(u_cache.dir_base + d, status);
            if (old != LPAGE_NONE) {
                lpage_free_page(old);
            }
        }
        return;
    }
    let page = word(s + ST_PAGE);
    let nb = word(s + ST_BLOCKS_N);
    let h = lpage_header(page);
    let cd = d >> 9u;
    let own = cd_owner(cd);
    // Whole vec4s, one thread each: threads writing single words of one
    // vec4 could race where a backend stores a dynamic component as a
    // read-modify-write of the vector.
    if (lid < LPAGE_HEADER_WORDS / 4u) {
        var q = vec4<u32>(0u);
        for (var c = 0u; c < 4u; c++) {
            let w = lid * 4u + c;
            var v = 0u;
            if (w == 0u) {
                v = cd;
            } else if (w == 1u) {
                v = own.level | ((d & 511u) << 4u) | (word(s + ST_COUNT) << 16u);
            } else if (w < 5u) {
                let chunk = own.chunk;
                v = bitcast<u32>(chunk[w - 2u]);
            } else if (w == 5u) {
                v = nb;
            } else if (w == LPAGE_H_USED) {
                v = u_frame.frame;
            } else if (w >= LPAGE_H_MASKS && w < LPAGE_H_BLOCKS) {
                v = word(s + w - LPAGE_H_MASKS);
            } else if (w >= LPAGE_H_BLOCKS && w - LPAGE_H_BLOCKS < nb) {
                v = word(s + ST_BLOCKS + w - LPAGE_H_BLOCKS);
            }
            q[c] = v;
        }
        cache_data[(h >> 2u) + lid] = q;
    }
    let count = word(s + ST_COUNT);
    for (var k = 0u; k < nb; k++) {
        let b = word(s + ST_BLOCKS + k);
        // 64 entries of one vec4: zero, or a rebuild's surviving face's.
        var v = vec4<u32>(0u);
        let e = k * LPAGE_BLOCK_ENTRIES + lid;
        if (old != LPAGE_NONE && e < count) {
            v = lpage_carry(s, old, e);
        }
        cache_data[(u_cache.entry_base >> 2u) + b * LPAGE_BLOCK_ENTRIES + lid] = v;
        if (lid == 0u) {
            atomicOr(&cache_words[u_cache.bbits_base + (b >> 5u)], 1u << (b & 31u));
            let bw = u_cache.bwords_base + b * LPAGE_BLOCK_WORDS;
            for (var j = 0u; j < LPAGE_BLOCK_META; j++) {
                put(bw + j, 0u);
            }
            put(bw + LPAGE_BLOCK_META, (page + 1u) | (k << 24u));
        }
    }
    if (lid == 0u) {
        atomicOr(&cache_words[u_cache.pbits_base + (page >> 5u)], 1u << (page & 31u));
        put(u_cache.dir_base + d, page + LPAGE_DIR_PAGE);
        if (old != LPAGE_NONE) {
            lpage_free_page(old);
        }
    }
}

// The coarser level's entry for new entry `f`: the voxel at half the
// coordinates, the same face (LPAGE_NONE: none).
fn lpage_seed_source(f: LpageFace) -> u32 {
    return lpage_find(f.level + 1u, f.voxel >> vec3<u32>(1u), f.face, false);
}

// After lpage_fill (a dispatch apart, so the pages it reads are whole),
// one workgroup per built page. A page whose brick has a parked record
// with the same exposure (the restore table, every mask word equal) takes
// its entries back and is done. Otherwise each new entry without samples
// takes the baked light (emitters, their bounces, the sky) of the next coarser level's entry covering it,
// weighted as LPAGE_REOPEN_SAMPLES samples (it weighs 8 against the
// freeze count's 255 samples). A
// source needs more than LPAGE_REOPEN_SAMPLES samples, so an entry seeded
// in this pass never seeds another (the result does not depend on the
// order of workgroups).
var<workgroup> wg_seed_page: u32;
var<workgroup> wg_seed_slot: u32;
var<workgroup> wg_seed_miss: atomic<u32>;

@compute @workgroup_size(64)
fn lpage_seed(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wid: vec3<u32>) {
    let item = wid.x;
    if (lid == 0u) {
        var h = LPAGE_NONE;
        var slot = LPAGE_NONE;
        if (item < word(lw(LW_BUILD_LEN))) {
            let s = lw_stage(item);
            if (word(s + ST_STATUS) == LPAGE_DIR_PAGE) {
                h = lpage_header(word(s + ST_PAGE));
                if (lpark_on() && word(s + ST_OLD) == LPAGE_NONE) {
                    slot = lpark_find(h);
                }
            }
        }
        wg_seed_page = h;
        wg_seed_slot = slot;
        atomicStore(&wg_seed_miss, 0u);
    }
    let h = workgroupUniformLoad(&wg_seed_page);
    if (h == LPAGE_NONE) {
        return;
    }
    let slot = workgroupUniformLoad(&wg_seed_slot);
    if (slot != LPAGE_NONE) {
        for (var w = lid; w < LPARK_MASK_WORDS; w += 64u) {
            if (!lpark_mask_equal(slot, h, w)) {
                atomicStore(&wg_seed_miss, 1u);
            }
        }
    }
    workgroupBarrier();
    let count = (lpage_word(h + 1u) >> 16u) & 0x7FFu;
    let nb = lpage_word(h + 5u);
    if (slot != LPAGE_NONE && atomicLoad(&wg_seed_miss) == 0u) {
        for (var k = 0u; k < nb; k++) {
            let e = k * LPAGE_BLOCK_ENTRIES + lid;
            if (e >= count) {
                break;
            }
            let id = lpage_word(h + LPAGE_H_BLOCKS + k) * LPAGE_BLOCK_ENTRIES + lid;
            lpage_entry_store(id, lpark_entry(slot, e));
        }
        if (lid == 0u) {
            lpark_consume(slot);
        }
        return;
    }
    var seeded = 0u;
    for (var k = 0u; k < nb; k++) {
        if (k * LPAGE_BLOCK_ENTRIES + lid >= count) {
            break;
        }
        let id = lpage_word(h + LPAGE_H_BLOCKS + k) * LPAGE_BLOCK_ENTRIES + lid;
        let v = lpage_entry(id);
        if (lpage_samples(v) != 0u) {
            continue;
        }
        let f = lpage_entry_face(id);
        if (!f.ok || f.level + 1u >= u_world.level_count) {
            continue;
        }
        let c = lpage_seed_source(f);
        if (c == LPAGE_NONE) {
            continue;
        }
        let ce = lpage_entry(c);
        if (lpage_samples(ce) <= LPAGE_REOPEN_SAMPLES) {
            continue;
        }
        // Every term, the dominant emitter's offset included (the coarser
        // face's cell is within a cell or two of this one's).
        var w = ce;
        w.z = (ce.z & 0xFFFFFFu) | (LPAGE_REOPEN_SAMPLES << 24u);
        lpage_entry_store(id, w);
        seeded += 1u;
    }
    if (seeded > 0u) {
        atomicAdd(&cache_words[lw(LW_SEEDED)], seeded);
    }
}
