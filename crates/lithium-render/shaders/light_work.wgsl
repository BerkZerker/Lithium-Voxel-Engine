// light_work.wgsl: the light pages' work words and the helpers their
// upkeep passes share (light_build.wgsl, light_queue.wgsl): offsets from
// CacheParams.lwork_base (Rust twin: passes::light_pages::LightLayout), a
// header, the free-bit prefixes per segment of the page and block
// bitmaps, the chunk directory list, the build list, its staging, the
// request compaction's group counts, the queue's group counts and bases.
// Needs common.wgsl, world.wgsl, frame.wgsl and cache.wgsl.
const LW_BUILD_LEN: u32 = 0u;
const LW_BUILD_REQUESTED: u32 = 1u;
const LW_QUEUE_LEN: u32 = 2u;
const LW_QUEUE_REQUESTED: u32 = 3u;
const LW_BUILT: u32 = 4u;
const LW_FULL: u32 = 5u;
const LW_FREE_PAGES: u32 = 6u;
const LW_FREE_BLOCKS: u32 = 7u;
const LW_CD_CURSOR: u32 = 8u;
const LW_CD_MADE: u32 = 9u;
const LW_CD_REQUESTED: u32 = 10u;
// The last queue's requests per class (1, 2, 3), for the stats.
const LW_Q1: u32 = 11u;
const LW_Q2: u32 = 12u;
const LW_Q3: u32 = 13u;
// Request flags the camera rays set (light_pages.wgsl
// LPAGE_LW_ANY_REQ): 1 a brick asked for its page, 2 a table entry for
// its chunk directory; the upkeep passes skip their scans without them.
const LW_ANY_REQ: u32 = 14u;
// Upper bounds of the pages and blocks in use (the end of the last
// bitmap segment holding one; pages and blocks are handed out lowest
// first), the chunk directories in use, and the queue's block groups.
const LW_PAGE_HWM: u32 = 15u;
const LW_BLOCK_HWM: u32 = 16u;
const LW_CDS: u32 = 17u;
const LW_QG: u32 = 18u;
// Samples per queued entry this frame (passes::cache::pages LW_BATCH).
const LW_BATCH: u32 = 19u;
// Entries the last frame's builds seeded from a coarser level
// (passes::cache::pages LW_SEEDED).
const LW_SEEDED: u32 = 20u;
// The park slot's vec4s reserved and records written this frame (the CPU
// zeroes both before the frame; passes::cache::park), and the pages
// restored by the last builds.
const LW_PARK_USED: u32 = 21u;
const LW_PARK_PAGES: u32 = 22u;
const LW_RESTORED: u32 = 23u;
// The sky's light on the six axis faces as the bounce rays see it
// (RGB9E5, +X, -X, +Y, -Y, +Z, -Z; lighting_sun.wgsl sky_ambient_clouded;
// 0 before the first frame), words 24..30.
const LW_SKY_CUBE: u32 = 24u;
// Samples per queued class 2 entry (not ready yet) this frame, | those
// per settling entry << 16 (passes::cache::pages LW_BATCH_YOUNG);
// LW_BATCH is the other classes'. The settling entries' count is LW_QUEUE_REQUESTED less LW_Q1, LW_Q2 and LW_Q3.
const LW_BATCH_YOUNG: u32 = 31u;
const LW_SEG_P: u32 = 32u;
const LW_SEG_B: u32 = 288u;
const LW_CD_LIST: u32 = 544u;
const LW_LIST: u32 = 800u;
// Most chunk directories made a frame (passes::light_pages::CD_BUILDS).
const CD_BUILDS: u32 = 256u;
// passes::light_pages::SEGMENTS, STAGE_WORDS.
const LPAGE_SEGMENTS: u32 = 256u;
const LPAGE_STAGE_WORDS: u32 = 176u;
// Staging words of a build item: masks 0..96, prefix pairs 96..144, then
// these.
const ST_COUNT: u32 = 144u;
const ST_STATUS: u32 = 145u;
const ST_RANK_P: u32 = 146u;
const ST_RANK_B: u32 = 147u;
const ST_BLOCKS_N: u32 = 148u;
const ST_PAGE: u32 = 149u;
const ST_BLOCKS: u32 = 150u;
// A rebuild's old page, LPAGE_NONE for a build.
const ST_OLD: u32 = 174u;
// Build item status: invalid (the chunk slot changed hands or the brick
// has a page), and otherwise the directory value it ends with:
// LPAGE_DIR_EMPTY, LPAGE_DIR_FULL, or a page (LPAGE_DIR_PAGE).
const STATUS_INVALID: u32 = 0u;

@group(3) @binding(0) var<storage, read_write> lpage_args: array<u32>;

// Write dispatch arguments row `at`: `x` workgroups.
fn set_args(at: u32, x: u32) {
    lpage_args[at] = x;
    lpage_args[at + 1u] = 1u;
    lpage_args[at + 2u] = 1u;
}

// The upkeep's indirect dispatch arguments (group 3, the cache's argument
// buffer; Rust twin: passes::light_pages::ARGS_*), written by the passes
// that plan (lpage_queue_scan for row 0, lpage_cd_alloc, lpage_req_scan,
// lpage_alloc, lpage_lines_args), each three words (x, 1, 1) on a
// four-word row: the queued samples, the resolve, the request compaction,
// the exposure, placing and filling of the builds, the queue, the reopen
// of the listed pages.
const LA_RESOLVE: u32 = 4u;
const LA_REQ: u32 = 8u;
const LA_EXPOSE: u32 = 12u;
const LA_PLACE: u32 = 16u;
const LA_FILL: u32 = 20u;
const LA_QUEUE: u32 = 24u;
// The reopen of the listed pages' entries (lpage_lines_args).
const LA_LINES: u32 = 28u;

fn lw(i: u32) -> u32 {
    return u_cache.lwork_base + i;
}

fn lw_stage(item: u32) -> u32 {
    return lw(LW_LIST + u_cache.max_builds + item * LPAGE_STAGE_WORDS);
}

fn lw_req_groups() -> u32 {
    return lw(LW_LIST + u_cache.max_builds * (1u + LPAGE_STAGE_WORDS));
}

fn req_words() -> u32 {
    return u_cache.cd_capacity * 16u;
}

// The chunk directory `cd`'s owner: table entry, level, chunk.
struct CdOwner {
    te: u32,
    level: u32,
    chunk: vec3<i32>,
}

fn cd_owner(cd: u32) -> CdOwner {
    let o = u_cache.cdown_base + 4u * cd;
    let tl = word(o);
    return CdOwner(tl & 0xFFFFFFFu, tl >> 28u, bitcast<vec3<i32>>(vec3<u32>(word(o + 1u), word(o + 2u), word(o + 3u))));
}

// Whether chunk directory `cd`'s table entry still holds its chunk.
fn cd_valid(c: CdOwner) -> bool {
    return c.level < u_world.level_count && lpage_table_entry(c.level, c.chunk) == c.te;
}

fn lw_queue_groups() -> u32 {
    return lw_req_groups() + (req_words() + 255u) / 256u;
}

fn queue_groups() -> u32 {
    return u_cache.block_capacity / 256u;
}

// Block groups the queue passes walk this frame (lpage_alloc: the groups
// up to the highest block in use).
fn queue_active_groups() -> u32 {
    return min(word(lw(LW_QG)), queue_groups());
}

fn word(i: u32) -> u32 {
    return atomicLoad(&cache_words[i]);
}

fn put(i: u32, v: u32) {
    atomicStore(&cache_words[i], v);
}

var<workgroup> wg_scan: array<u32, 256>;

// Inclusive prefix sum of `v` over the workgroup (Hillis-Steele; call in
// uniform control flow).
fn wg_prefix(lid: u32, v: u32) -> u32 {
    wg_scan[lid] = v;
    workgroupBarrier();
    for (var o = 1u; o < 256u; o <<= 1u) {
        var t = 0u;
        if (lid >= o) {
            t = wg_scan[lid - o];
        }
        workgroupBarrier();
        wg_scan[lid] += t;
        workgroupBarrier();
    }
    return wg_scan[lid];
}

// The workgroup total of the last wg_prefix; a barrier follows so the
// next wg_prefix may overwrite it.
fn wg_total() -> u32 {
    let t = wg_scan[255];
    workgroupBarrier();
    return t;
}
