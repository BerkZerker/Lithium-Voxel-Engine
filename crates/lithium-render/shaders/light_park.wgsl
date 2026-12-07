// light_park.wgsl: baked light kept in RAM (Rust twin:
// passes::light_pages::park). lpage_resolve copies a page
// it frees for leaving the window (or under pool pressure) into the park
// slot, which the CPU reads back; lpage_seed copies a parked page's
// entries back from the restore table when the brick's new page has the
// same exposure. Included by light_build.wgsl.

// passes::light_pages::FLAG_PARK (park this frame), FLAG_RESTORE (the RAM
// store runs).
const LPAGE_FLAG_PARK: u32 = 0x40000000u;
const LPAGE_FLAG_RESTORE: u32 = 0x80000000u;
// passes::light_pages::park::{PARK_VEC4, MASK_WORDS, RECORD_HEAD_VEC4,
// RESTORE_PROBE, KEY_VALID, KEY_TOMB}.
const LPARK_SLOT_VEC4: u32 = 262144u;
const LPARK_MASK_WORDS: u32 = 112u;
const LPARK_HEAD_VEC4: u32 = 29u;
const LPARK_PROBE: u32 = 32u;
const LPARK_KEY_VALID: u32 = 0x80000000u;
const LPARK_KEY_TOMB: u32 = 1u;

fn lpark_now() -> bool {
    return (u_cache.page_flags & LPAGE_FLAG_PARK) != 0u;
}

fn lpark_on() -> bool {
    return (u_cache.page_flags & LPAGE_FLAG_RESTORE) != 0u;
}

// The restore table's key word of brick `brick` at `level` (Rust twin:
// park::PageKey::key_word).
fn lpark_key_word(level: u32, brick: u32) -> u32 {
    return LPARK_KEY_VALID | level | (brick << 4u);
}

// The slot probing starts at (Rust twin: park::PageKey::slot).
fn lpark_slot(kw: u32, chunk: vec3<i32>) -> u32 {
    let c = bitcast<vec3<u32>>(chunk);
    return pcg_hash(kw ^ pcg_hash(c.x ^ pcg_hash(c.y ^ pcg_hash(c.z)))) & u_cache.rtable_mask;
}

// Park page `p` (lpage_resolve, before it is freed): a record of its key,
// its mask words and its entries in this frame's park slot, when there is
// room. The records written are the first ones reserved, so the CPU reads
// LW_PARK_PAGES of them in order (park::records).
fn lpark_page(p: u32) {
    let h = lpage_header(p);
    let hmeta = lpage_word(h + 1u);
    let n = (hmeta >> 16u) & 0x7FFu;
    let need = LPARK_HEAD_VEC4 + n;
    let at = atomicAdd(&cache_words[lw(LW_PARK_USED)], need);
    if (at + need > LPARK_SLOT_VEC4) {
        return;
    }
    let base = (u_cache.park_base >> 2u) + at;
    cache_data[base] = vec4<u32>((hmeta & 0x1FFFu) | (n << 16u), lpage_word(h + 2u), lpage_word(h + 3u), lpage_word(h + 4u));
    let hv = (h + LPAGE_H_MASKS) >> 2u;
    for (var k = 0u; k < LPARK_MASK_WORDS / 4u; k++) {
        cache_data[base + 1u + k] = cache_data[hv + k];
    }
    for (var e = 0u; e < n; e++) {
        let block = lpage_word(h + LPAGE_H_BLOCKS + (e >> 6u));
        cache_data[base + LPARK_HEAD_VEC4 + e] = lpage_entry(block * LPAGE_BLOCK_ENTRIES + (e & 63u));
    }
    atomicAdd(&cache_words[lw(LW_PARK_PAGES)], 1u);
}

// The restore table slot holding page header `h`'s brick, or LPAGE_NONE.
fn lpark_find(h: u32) -> u32 {
    let hmeta = lpage_word(h + 1u);
    let kw = lpark_key_word(hmeta & 15u, (hmeta >> 4u) & 511u);
    let chunk = vec3<u32>(lpage_word(h + 2u), lpage_word(h + 3u), lpage_word(h + 4u));
    let first = lpark_slot(kw, bitcast<vec3<i32>>(chunk));
    for (var k = 0u; k < LPARK_PROBE; k++) {
        let s = (first + k) & u_cache.rtable_mask;
        let a = cache_data[(u_cache.rtable_base >> 2u) + 2u * s];
        if (a.x == 0u) {
            return LPAGE_NONE;
        }
        if (a.x == kw && all(a.yzw == chunk)) {
            let b = cache_data[(u_cache.rtable_base >> 2u) + 2u * s + 1u];
            // Same number of entries, or not this page's exposure.
            if (b.y != ((hmeta >> 16u) & 0x7FFu)) {
                return LPAGE_NONE;
            }
            return s;
        }
    }
    return LPAGE_NONE;
}

// Whether mask word `w` of slot `s`'s record equals page header `h`'s.
fn lpark_mask_equal(s: u32, h: u32, w: u32) -> bool {
    let b = cache_data[(u_cache.rtable_base >> 2u) + 2u * s + 1u];
    let rec = (u_cache.rarena_base >> 2u) + b.x;
    return cache_data[rec + (w >> 2u)][w & 3u] == lpage_word(h + LPAGE_H_MASKS + w);
}

// Entry `e` of slot `s`'s record, reopened as lpage_reopen does: the
// light's count drops to the record's cap so new samples move it again.
fn lpark_entry(s: u32, e: u32) -> vec4<u32> {
    let b = cache_data[(u_cache.rtable_base >> 2u) + 2u * s + 1u];
    var v = cache_data[(u_cache.rarena_base >> 2u) + b.x + LPARK_HEAD_VEC4 - 1u + e];
    let cap = (b.z >> 8u) & 255u;
    if (lpage_samples(v) > cap) {
        v.z = (v.z & 0xFFFFFFu) | (cap << 24u);
    }
    return v;
}

// The record of slot `s` was restored: it leaves the table (the CPU
// uploads it again when the chunk comes back).
fn lpark_consume(s: u32) {
    let i = (u_cache.rtable_base >> 2u) + 2u * s;
    cache_data[i] = vec4<u32>(LPARK_KEY_TOMB, 0u, 0u, 0u);
    atomicAdd(&cache_words[lw(LW_RESTORED)], 1u);
}
