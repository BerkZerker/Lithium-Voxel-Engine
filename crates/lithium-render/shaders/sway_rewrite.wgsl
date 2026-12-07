// sway_rewrite.wgsl: the foliage sway, written into the GPU mirror
// (lithium_core::sway, docs/systems/wind.md §6, wind-math.md §8-§10).
//
// Every frame the sway is drawn, the pool bricks of levels 0 and 1 that
// may show a swayed voxel (their chunk's receive masks, chunk_sway) are
// rewritten to what World::swayed_voxel shows there, so every tracing
// pass walks the mirror as it is and pays nothing for the sway:
//
// - `check`, one thread per brick slot: the eight rows' displacements per
//   class of the brick's column and of its eight neighbours (one
//   amplitude and one ground per brick column, sway_field; a neighbour's
//   that brings none of its voxels into the brick, or any column's of a
//   class none of the brick's nine sources holds, as UNREACHED; the
//   classes found when the brick's place or content changed,
//   sway_classes), hashed into a signature, and their leaf flutters
//   packed beside it; a brick whose signature differs from the one it was last written with is queued,
//   its slot appended to `dirty` and the indirect dispatch count raised
//   (the CPU marks a brick whose content or neighbours changed with a
//   signature no brick has, nibbles of 8, so it is rewritten). The
//   signature is computed only where it may have changed: the brick was
//   marked, its place changed (`sway_key`), or the field pass found one of
//   the nine columns changed in a class its source holds (`column_state`);
//   elsewhere it would come out as stored. A slot that does not sway and
//   holds a rest brick's state (`sway_live` 0) is passed over;
// - `rewrite`, one workgroup per queued brick, a thread per row of eight
//   voxels (only the rows at heights where one of the nine columns'
//   displacements or flutter differ from last frame's field, unless the
//   check queued the brick whole: the rest are as that field made them):
//   each voxel from the rest content of the brick and of its eight
//   horizontal neighbours, a source moved by its own brick
//   column's displacement (World::swayed_voxel tries the nine columns in
//   sway::SOURCE_ORDER). The voxels of no sway class never move,
//   so a brick's current content holds them; `rest` holds the sway voxels
//   of every brick of levels 0 and 1 that has any (a brick without a copy
//   has none; one marked SWAY_FROZEN, or whose copy is marked frozen, has
//   some but no usable copy, and is never rewritten);
// - `pack`, one workgroup per queued (slot, rest index) pair, first: the
//   rest copy of a brick just uploaded (or newly placed in level 0 or 1),
//   packed from its content (at rest: an upload zeroes its signature).
//   The CPU sends only the pairs (Rust: gpu_world::sway, the pack list).
//
// Receiving bricks: an empty brick has no pool slot, so the CPU gives
// each empty brick its chunk's receive masks name a slot past the pool's (brick_capacity..brick_capacity + pack_list[0].y; Rust:
// gpu_world::sway::recv). It is checked and rewritten as any other brick
// (no rest copy: nothing in it is at rest); a rewrite that leaves voxels in
// it links it into its chunk (the brick reference, the occupancy bit, the
// chunk's brick box grown to it), one that leaves none unlinks it, and the
// check unlinks a slot whose owner changed or that no longer sways, so
// with nothing moved into them the chunks are the CPU's (`link`, `unlink`).
//
// Integer arithmetic only, as the Rust twins (World::swayed_voxel,
// SwayParams::displacement): the CPU raycast sees the same voxels.
//
// Bind group 0 (Rust twin: lithium_render::passes::sway::SwayRewrite):
// the pool written, the world read, the sway state.

#include "common.wgsl"

// Rust twin: lithium_core::Brick (common.wgsl Brick), written.
@group(0) @binding(0) var<storage, read_write> bricks: array<Brick>;
// The chunk pool (Rust: lithium_core::ChunkData, common.wgsl ChunkData) as
// words: the receiving bricks are linked and unlinked in place.
@group(0) @binding(1) var<storage, read_write> chunk_words: array<atomic<u32>>;
@group(0) @binding(2) var<storage, read> level_tables: array<u32>;
@group(0) @binding(3) var<uniform> u_world: WorldUniform;
// The sway field per brick column (world.wgsl sway_field).
// Last frame's field (world.wgsl sway_field_prev): at the same index while
// the windows stay (a moved window queues every brick whole).
@group(0) @binding(4) var<storage, read> field_prev: array<vec2<u32>>;
@group(0) @binding(5) var<storage, read> sway_field: array<vec2<u32>>;
@group(0) @binding(6) var<uniform> u_sway: SwayUniform;
// Rest copies of the sway voxels (Rust: gpu_world::sway::rest::pack_rest,
// REST_WORDS): 64 words of 4-bit palette indices (voxel i in word i / 8,
// bits (i % 8) * 4), then the palette's 16 material bytes (0: none).
@group(0) @binding(7) var<storage, read_write> rest: array<array<u32, 68>>;
// Per brick slot: its rest copy, SWAY_NONE without one, SWAY_FROZEN.
@group(0) @binding(8) var<storage, read_write> rest_index: array<u32>;
// Per brick slot: its chunk slot << 9 | its index in the chunk, SWAY_NONE.
@group(0) @binding(9) var<storage, read> sway_owner: array<u32>;
// Per chunk slot: its absolute chunk coordinate and level (w < 0: none).
@group(0) @binding(10) var<storage, read> sway_chunk: array<vec4<i32>>;
// Receive masks (world.wgsl chunk_sway).
struct ChunkSway {
    blade: array<vec2<u32>, 8>,
    tree: array<vec2<u32>, 8>,
}
@group(0) @binding(11) var<storage, read> chunk_sway: array<ChunkSway>;
// Per brick slot: the signature it was last written with (a hash of the
// nine columns' row displacements, UNREACHED where they cannot reach the
// brick; zero at rest, where nothing around it moves).
@group(0) @binding(12) var<storage, read_write> sway_sig: array<vec4<u32>>;
// The queued brick slots, DIRTY_FULL where every row is rewritten.
@group(0) @binding(13) var<storage, read_write> dirty: array<u32>;
// The rewrite's indirect dispatch (x: queued bricks; y, z: 1).
@group(0) @binding(14) var<storage, read_write> args: array<atomic<u32>, 3>;
// The rest copies to pack: [0].x the count, then (brick slot, rest index).
@group(0) @binding(15) var<storage, read> pack_list: array<vec2<u32>>;
// Per brick slot: the nine columns' leaf flutters it was last written with
// (flutter + 1 in bits 2k, column k = (dx + 1) + (dz + 1) * 3, 3 where
// its leaves cannot reach the brick; zero at rest).
@group(0) @binding(16) var<storage, read_write> flutter_sig: array<i32>;
// Per brick column (sway_column_index): its leaf flutter + 1 (bits 0-1),
// COLUMN_FRESH, last frame's flutter + 1 (bits 4-5), COLUMN_BLADE and
// COLUMN_TREE (sway_field.wgsl column_state).
@group(0) @binding(17) var<storage, read> column_state: array<u32>;
// Per brick slot: the place its signature was last computed at while it
// swayed (brick_key), SWAY_NONE otherwise.
@group(0) @binding(18) var<storage, read_write> sway_key: array<u32>;
// Per receiving brick (slot - brick_capacity): its chunk slot << 9 | index
// where it is linked, SWAY_NONE (Rust: SwayBuffers::link).
@group(0) @binding(19) var<storage, read_write> sway_link: array<u32>;
// The chunk pool's brick boxes (world.wgsl chunk_boxes; Rust:
// raycast::bounds::pack_brick_box), grown to the linked receiving bricks.
@group(0) @binding(20) var<storage, read_write> chunk_boxes: array<atomic<u32>>;
// Per brick slot: the sway classes of the nine bricks it draws from
// (neighbourhood_classes), found when its signature is computed whole and
// corrected by a rewrite that finds them otherwise.
@group(0) @binding(21) var<storage, read_write> sway_classes: array<u32>;
// Per brick slot, a byte (four to a word): 1 where its stored state
// (sway_key, sway_sig, flutter_sig) may differ from a brick at rest's
// (SWAY_NONE, zero, zero): the check stored one, or the CPU marked it
// (Rust: SwayBuffers::live). The check passes over a slot that does not
// sway while its byte is 0: it would store what the slot holds.
@group(0) @binding(23) var<storage, read_write> sway_live: array<atomic<u32>>;

// Whether slot `slot`'s byte of sway_live is set.
fn slot_live(slot: u32) -> bool {
    return ((atomicLoad(&sway_live[slot >> 2u]) >> ((slot & 3u) * 8u)) & 0xFFu) != 0u;
}

// Words of a ChunkData (Rust: size_of::<ChunkData>() / 4) and the first of
// its brick references (after the occupancy's 16).
const CHUNK_WORDS: u32 = 528u;
const CHUNK_REFS: u32 = 16u;

// Word w of brick slot `slot`'s voxels.
fn brick_word(slot: u32, w: u32) -> u32 {
    return bricks[slot].voxels[w];
}

fn set_brick_word(slot: u32, w: u32, v: u32) {
    bricks[slot].voxels[w] = v;
}

fn set_brick_occupancy(slot: u32, z: u32, v: vec2<u32>) {
    bricks[slot].occupancy[z] = v;
}

// The brick reference at index `bi` of chunk slot `ci`.
fn chunk_brick(ci: u32, bi: u32) -> u32 {
    return atomicLoad(&chunk_words[ci * CHUNK_WORDS + CHUNK_REFS + bi]);
}

// The occupancy word holding brick `bi` of chunk slot `ci` (vec2 words:
// bricks z * 64 + 0..32, then + 32..64).
fn chunk_occ_word(ci: u32, bi: u32) -> u32 {
    return ci * CHUNK_WORDS + (bi >> 6u) * 2u + ((bi & 63u) >> 5u);
}

// No rest copy, owner or chunk (Rust: gpu_world::SWAY_NONE).
const SWAY_NONE: u32 = 0xFFFFFFFFu;
// Sway voxels without a rest copy (Rust: gpu_world::sway::rest::SWAY_FROZEN).
const SWAY_FROZEN: u32 = 0xFFFFFFFEu;
// A signature word the CPU marks a brick with (Rust:
// gpu_world::sway::SIG_DIRTY in every byte).
const SIG_DIRTY_WORD: u32 = 0x88888888u;
// field_prev holds no last frame's field of the column at its index:
// every row around it counts as changed (sway_field.wgsl COLUMN_FRESH).
const COLUMN_FRESH: u32 = 8u;
// The column's blade or tree displacements changed at some height
// (sway_field.wgsl COLUMN_BLADE, COLUMN_TREE).
const COLUMN_BLADE: u32 = 64u;
const COLUMN_TREE: u32 = 128u;
// neighbourhood_classes bits per source: blades, trunks and branches,
// leaves (either flutter phase).
const HAS_BLADE: u32 = 1u;
const HAS_TREE: u32 = 2u;
const HAS_LEAVES: u32 = 4u;
// A dirty entry's flag: the brick's content or place changed (or it
// stopped swaying), so every row is rewritten.
const DIRTY_FULL: u32 = 0x80000000u;

// The sway material rest copy `r` holds at voxel index `i` (0: none).
fn rest_material(r: u32, i: u32) -> u32 {
    let p = (rest[r][i >> 3u] >> ((i & 7u) * 4u)) & 15u;
    if (p == 0u) {
        return 0u;
    }
    return (rest[r][64u + (p >> 2u)] >> ((p & 3u) * 8u)) & 0xFFu;
}

// Whether rest index `r` is a usable copy (not SWAY_NONE or SWAY_FROZEN;
// `pack` freezes a brick of more than 15 sway materials).
fn rest_usable(r: u32) -> bool {
    return r < SWAY_FROZEN;
}

fn word_bit(w: vec2<u32>, i: u32) -> bool {
    let b = i & 63u;
    let word = select(w.y, w.x, b < 32u);
    return ((word >> (b & 31u)) & 1u) != 0u;
}

fn toroidal_slot(cell: vec3<i32>, origin_mod: vec3<i32>, d: vec3<i32>) -> u32 {
    let w0 = cell + origin_mod;
    let w = select(w0, w0 - d, w0 >= d);
    return u32(w.x + w.y * d.x + w.z * d.x * d.y);
}

fn sway_column_index(li: u32, bx: i32, bz: i32) -> u32 {
    let d0 = u_world.levels[0].dims;
    var base = 0u;
    var w = d0.x * 8u;
    if (li == 1u) {
        base = w * d0.z * 8u;
        w = u_world.levels[1].dims.x * 8u;
    }
    return base + u32(bz) * w + u32(bx);
}

// Sway class of material m: 1 blade, 2 tree, 3 flutter, 4 the opposite
// flutter, 0 none (Rust: SwayClass::of_flags).
fn sway_class(m: u32) -> u32 {
    let w = m >> 5u;
    let bit = m & 31u;
    let blade = (u_world.sway_blade[w >> 2u][w & 3u] >> bit) & 1u;
    let tree = (u_world.sway_tree[w >> 2u][w & 3u] >> bit) & 1u;
    let fa = (u_world.sway_flutter[w >> 2u][w & 3u] >> bit) & 1u;
    let fb = (u_world.sway_flutter_b[w >> 2u][w & 3u] >> bit) & 1u;
    if (blade != 0u) {
        return 1u;
    }
    return select(select(select(0u, 2u, tree != 0u), 3u, fa != 0u), 4u, fb != 0u);
}

fn sway_byte(w: u32, shift: u32) -> i32 {
    return bitcast<i32>(w << (24u - shift)) >> 24u;
}

// SwayParams::displacement (trace.wgsl sway_disp) from a field entry.
fn displacement(kind: u32, lod: u32, amps: u32, ground: i32, y: i32) -> vec2<i32> {
    let p = u_sway;
    var shift = 0u;
    var r = p.blade_height_r;
    var top = p.blade_height_q6;
    var mx = p.blade_max;
    var curve = p.blade_curve;
    if (kind == 2u) {
        shift = 16u;
        r = p.tree_height_r;
        top = p.tree_height_q6;
        mx = p.tree_max;
        curve = p.tree_curve;
    }
    if (lod == 1u) {
        // Level 1's own profile height.
        r = select(p.blade_height1_r, p.tree_height1_r, kind == 2u);
        top = select(p.blade_height1_q6, p.tree_height1_q6, kind == 2u);
    }
    let ax = sway_byte(amps, shift) * 64;
    let az = sway_byte(amps, shift + 8u) * 64;
    let h0 = clamp(y - ground, 0, 16384) << (6u + lod);
    let hn = (min(h0, top) * r) >> 16u;
    let wq = select(hn, (hn * hn) >> 12u, curve != 0u);
    let half = 1 << (21u + lod);
    // No further than the height above the ground (each voxel within a
    // voxel of the one below).
    let m = min((mx + (1 << lod) - 1) >> lod, max(y - ground, 0));
    let sh = 22u + lod;
    return clamp(vec2<i32>((ax * wq + half) >> sh, (az * wq + half) >> sh), vec2<i32>(-m), vec2<i32>(m));
}

// The brick a slot's owner names, if it is a live pool brick of a
// swaying level in its level's window: (level, level-local brick
// coordinate, chunk slot, index in the chunk); level SWAY_NONE otherwise.
struct Place {
    level: u32,
    brick: vec3<i32>,
    chunk: u32,
    index: u32,
}

fn place_of(slot: u32) -> Place {
    var out = Place(SWAY_NONE, vec3<i32>(0), 0u, 0u);
    let own = sway_owner[slot];
    if (own == SWAY_NONE) {
        return out;
    }
    let ci = own >> 9u;
    let bi = own & 511u;
    let ch = sway_chunk[ci];
    if (ch.w < 0 || u32(ch.w) >= min(u_world.level_count, SWAY_LEVELS)) {
        return out;
    }
    // A receiving brick is in place while its brick is empty or linked.
    let r = chunk_brick(ci, bi);
    if (!(r == slot || (r == REF_EMPTY && slot >= u_world.brick_capacity))) {
        return out;
    }
    let li = u32(ch.w);
    let l = u_world.levels[li];
    let dims = vec3<i32>(l.dims);
    let cell = ch.xyz - l.origin_chunk;
    if (any(cell < vec3<i32>(0)) || any(cell >= dims)) {
        return out;
    }
    if (level_tables[l.table_offset + toroidal_slot(cell, l.origin_mod, dims)] != ci) {
        return out;
    }
    let b = vec3<i32>(vec3<u32>(bi & 7u, (bi >> 3u) & 7u, bi >> 6u));
    return Place(li, cell * 8 + b, ci, bi);
}

// The 4-bit fields of displacement `u` (x then z).
fn pack_u(u: vec2<i32>) -> u32 {
    let b = bitcast<vec2<u32>>(u) & vec2<u32>(15u);
    return b.x | (b.y << 4u);
}

fn unpack_u(w: u32) -> vec2<i32> {
    return vec2<i32>(bitcast<i32>(w << 28u) >> 28u, bitcast<i32>(w << 24u) >> 28u);
}

// Whether the brick at `p` is drawn swayed this frame: a live brick of a
// swaying level in its chunk's receive masks, with a usable or no rest
// copy, while the sway is on.
fn swaying(p: Place, slot: u32) -> bool {
    if (p.level == SWAY_NONE) {
        return false;
    }
    let ri = rest_index[slot];
    if (!(ri == SWAY_NONE || rest_usable(ri)) || (u_sway.flags & SWAY_FLAG_ON) == 0u) {
        return false;
    }
    let z = p.index >> 6u;
    let receive = chunk_sway[p.chunk].blade[z] | chunk_sway[p.chunk].tree[z];
    return word_bit(receive, p.index);
}

// Column k (0..9, (dx + 1) + (dz + 1) * 3) around the brick at `p`, as a
// level-local brick column, and whether it is in the level's window.
fn column_of(p: Place, k: u32) -> vec3<i32> {
    let c = p.brick.xz + vec2<i32>(i32(k % 3u) - 1, i32(k / 3u) - 1);
    let d = vec2<i32>(u_world.levels[p.level].dims.xz) * 8;
    return vec3<i32>(c, select(0, 1, all(c >= vec2<i32>(0)) && all(c < d)));
}

// The blade and tree displacements of brick column `c` (in the window) at
// level-local voxel height `y`: pack_u(blade) | pack_u(tree) << 8.
fn column_row(level: u32, c: vec2<i32>, y: i32) -> u32 {
    return field_row(sway_field[sway_column_index(level, c.x, c.y)], u_world.levels[level].lod, y);
}

// The blade and tree displacements at level-local voxel height `y` of a
// level `lod` brick column whose field entry is `f` (ground, amplitudes):
// pack_u(blade) | pack_u(tree) << 8.
fn field_row(f: vec2<u32>, lod: u32, y: i32) -> u32 {
    let g = bitcast<i32>(f.x);
    return pack_u(displacement(1u, lod, f.y, g, y)) | (pack_u(displacement(2u, lod, f.y, g, y)) << 8u);
}

// The leaf flutter of brick column `c` of level `level` (0 off level 0) as
// the field pass left it (sway_field.wgsl).
fn column_flutter(level: u32, c: vec2<i32>) -> i32 {
    return i32(column_state[sway_column_index(level, c.x, c.y)] & 3u) - 1;
}

// The place of brick `p`: its column and height (unique among both
// levels' bricks while the windows stay; the Rust side checks the bits
// suffice, passes::sway::SwayPass::prepare).
fn brick_key(p: Place) -> u32 {
    return (sway_column_index(p.level, p.brick.x, p.brick.z) << 10u) | u32(p.brick.y);
}

// A row's class displacement that brings no voxel into the brick (no
// pack_u gives 8 in a field).
const UNREACHED: u32 = 0x88u;

// Whether displacement `u` of the column at offset `d` (each -1..=1) from
// the brick moves some of its voxels into the brick: towards it on each
// axis it is off by.
fn reaches(u: vec2<i32>, d: vec2<i32>) -> bool {
    return all(d * u + abs(d) <= vec2<i32>(0));
}

// One column's four words (rows 2j, 2j + 1 in word j) mixed into the
// signature hash `h`.
fn sig_mix(h: vec4<u32>, w: vec4<u32>) -> vec4<u32> {
    var a = (h ^ w) * 0x9E3779B1u;
    a ^= a.yzwx >> vec4<u32>(13u);
    a *= 0x85EBCA77u;
    return a ^ (a >> vec4<u32>(16u));
}

// Unlink receiving brick `slot` from where `link` (chunk slot << 9 | index)
// names, if it is still linked there.
fn unlink(link: u32, slot: u32) {
    let ci = link >> 9u;
    let bi = link & 511u;
    let w = ci * CHUNK_WORDS + CHUNK_REFS + bi;
    if (atomicLoad(&chunk_words[w]) != slot) {
        return;
    }
    atomicStore(&chunk_words[w], REF_EMPTY);
    atomicAnd(&chunk_words[chunk_occ_word(ci, bi)], ~(1u << (bi & 31u)));
}

// Link receiving brick `slot` into its place `p`: its reference, its
// occupancy bit, and the chunk's brick box grown to it. False (nothing
// done) if another brick holds the place.
fn link(p: Place, slot: u32) -> bool {
    let w = p.chunk * CHUNK_WORDS + CHUNK_REFS + p.index;
    let r = atomicLoad(&chunk_words[w]);
    if (r == slot) {
        return true;
    }
    if (r != REF_EMPTY) {
        return false;
    }
    atomicStore(&chunk_words[w], slot);
    atomicOr(&chunk_words[chunk_occ_word(p.chunk, p.index)], 1u << (p.index & 31u));
    let b = vec3<u32>(p.index & 7u, (p.index >> 3u) & 7u, p.index >> 6u);
    for (var n = 0u; n < 64u; n++) {
        let old = atomicLoad(&chunk_boxes[p.chunk]);
        let lo = min((vec3<u32>(old) >> vec3<u32>(0u, 3u, 6u)) & vec3<u32>(7u), b);
        let hi = max((vec3<u32>(old) >> vec3<u32>(9u, 12u, 15u)) & vec3<u32>(7u), b);
        let grown = lo.x | (lo.y << 3u) | (lo.z << 6u) | (hi.x << 9u) | (hi.y << 12u) | (hi.z << 15u);
        if (grown == old || atomicCompareExchangeWeak(&chunk_boxes[p.chunk], old, grown).exchanged) {
            break;
        }
    }
    return true;
}

// Whether tree displacement `u` with leaf flutter `fa` (along the axis)
// moves some leaves of the column at offset `d` into the brick.
fn tree_reaches(u: vec2<i32>, fa: vec2<i32>, d: vec2<i32>) -> bool {
    return reaches(u, d) || reaches(clamp(u + fa, vec2<i32>(-7), vec2<i32>(7)), d) || reaches(clamp(u - fa, vec2<i32>(-7), vec2<i32>(7)), d);
}

// Whether a column of state `st` may have changed what a brick draws
// from a source holding classes `ck` (HAS_*): fresh, a displacement of a
// class it holds, or the flutter while it holds leaves.
fn column_stale(st: u32, ck: u32) -> bool {
    let flutter = ((st >> 4u) & 3u) != (st & 3u);
    return (st & COLUMN_FRESH) != 0u
        || ((st & COLUMN_BLADE) != 0u && (ck & HAS_BLADE) != 0u)
        || ((st & COLUMN_TREE) != 0u && (ck & (HAS_TREE | HAS_LEAVES)) != 0u)
        || (flutter && (ck & HAS_LEAVES) != 0u);
}

// What the brick at `p` draws column k's (0..9) voxels from (the rewrite's
// sources): SRC_NONE, SRC_UNIFORM | a sway material, or a rest copy index.
fn source_of(p: Place, k: u32) -> u32 {
    let l = u_world.levels[p.level];
    let dims = vec3<i32>(l.dims);
    let b = p.brick + vec3<i32>(i32(k % 3u) - 1, 0, i32(k / 3u) - 1);
    let cell = b >> vec3<u32>(3u);
    if (any(cell < vec3<i32>(0)) || any(cell >= dims)) {
        return SRC_NONE;
    }
    let cref = level_tables[l.table_offset + toroidal_slot(cell, l.origin_mod, dims)];
    var bref = REF_EMPTY;
    if (cref < REF_UNIFORM_FLAG) {
        let q = b & vec3<i32>(7);
        bref = chunk_brick(cref, u32(q.x + q.y * 8 + q.z * 64));
    } else if (cref < REF_EMPTY_FAR) {
        bref = cref;
    }
    if (bref != REF_EMPTY && (bref & REF_UNIFORM_FLAG) != 0u) {
        if (sway_class(bref & 0xFFu) != 0u) {
            return SRC_UNIFORM | (bref & 0xFFu);
        }
    } else if (bref != REF_EMPTY && rest_usable(rest_index[bref])) {
        return rest_index[bref];
    }
    return SRC_NONE;
}

// The sway classes source `src` holds (bit c: class c, sway_class).
fn source_classes(src: u32) -> u32 {
    if (src == SRC_NONE) {
        return 0u;
    }
    if ((src & SRC_UNIFORM) != 0u) {
        return 1u << sway_class(src & 0xFFu);
    }
    var cls = 0u;
    for (var w = 0u; w < 4u; w++) {
        let pal = rest[src][64u + w];
        for (var b = 0u; b < 32u; b += 8u) {
            let m = (pal >> b) & 0xFFu;
            if (m != 0u) {
                cls |= 1u << sway_class(m);
            }
        }
    }
    return cls;
}

// HAS_* of sway classes `c` (source_classes).
fn has_of(c: u32) -> u32 {
    return select(0u, HAS_BLADE, (c & 2u) != 0u) | select(0u, HAS_TREE, (c & 4u) != 0u) | select(0u, HAS_LEAVES, (c & 24u) != 0u);
}

// HAS_* of the nine bricks the brick at `p` draws from, 3 bits per column
// k (sway_classes).
fn neighbourhood_classes(p: Place) -> u32 {
    var out = 0u;
    for (var k = 0u; k < 9u; k++) {
        out |= has_of(source_classes(source_of(p, k))) << (3u * k);
    }
    return out;
}

@compute @workgroup_size(64)
fn check(@builtin(global_invocation_id) gid: vec3<u32>) {
    // The pool's slots ever handed out, then the receiving bricks handed
    // out: the pool has one fixed size, and a thread per slot of it would
    // pay for the slots no brick was ever in.
    let i = gid.x + gid.y * 65536u;
    let high = u_world.brick_high;
    if (i >= high + pack_list[0].y) {
        return;
    }
    let slot = select(u_world.brick_capacity + (i - high), i, i < high);
    let p = place_of(slot);
    if (slot >= u_world.brick_capacity) {
        // A receiving brick linked where it no longer belongs (its owner
        // changed, or it sways no more) leaves its chunk as the CPU has it.
        let ri = slot - u_world.brick_capacity;
        let was = sway_link[ri];
        if (was != SWAY_NONE && (was != sway_owner[slot] || !swaying(p, slot))) {
            unlink(was, slot);
            sway_link[ri] = SWAY_NONE;
        }
    }
    // Most slots: a brick at rest that does not sway (skipping them avoids
    // reading 40 bytes per slot across the whole pool every frame).
    let sways = swaying(p, slot);
    let live = slot_live(slot);
    if (!sways && !live) {
        return;
    }
    var sig = vec4<u32>(0u);
    var flutter = 0u;
    var key = SWAY_NONE;
    let marked = all(sway_sig[slot] == vec4<u32>(SIG_DIRTY_WORD));
    if (sways) {
        key = brick_key(p);
        // The classes around it change only with the content, which marks
        // it (the CPU resets the bricks around a changed brick or cell), or
        // its place; a fresh field (a moved window, keys that may not be
        // unique, new parameters) recomputes them too.
        var cls = 0u;
        var stale = key != sway_key[slot] || marked || (column_state[sway_column_index(p.level, p.brick.x, p.brick.z)] & COLUMN_FRESH) != 0u;
        if (stale) {
            cls = neighbourhood_classes(p);
            sway_classes[slot] = cls;
        } else {
            cls = sway_classes[slot];
        }
        for (var k = 0u; k < 9u && !stale; k++) {
            let c = column_of(p, k);
            stale = c.z != 0 && column_stale(column_state[sway_column_index(p.level, c.x, c.y)], (cls >> (3u * k)) & 7u);
        }
        // Nothing it depends on changed: the signature stands.
        if (!stale) {
            return;
        }
        sig = vec4<u32>(0x243F6A88u, 0x85A308D3u, 0x13198A2Eu, 0x03707344u);
        var moving = 0u;
        let axis = sway_flutter_axis(u_sway);
        for (var k = 0u; k < 9u; k++) {
            let c = column_of(p, k);
            var w = vec4<u32>(0u);
            var f = 0;
            if (c.z != 0) {
                f = column_flutter(p.level, c.xy);
            }
            // A class displacement that brings none of the column's voxels
            // of that class into this brick (a neighbour's pointing away,
            // the leaves' with either flutter; any column's whose brick
            // holds none of the class) is UNREACHED, and then so is its
            // flutter: the brick's content does not depend on them.
            let d = vec2<i32>(i32(k % 3u) - 1, i32(k / 3u) - 1);
            let fa = axis * f;
            let ck = (cls >> (3u * k)) & 7u;
            let own = k == 4u;
            var leaves = false;
            for (var row = 0u; row < 8u; row++) {
                var r = 0u;
                if (c.z != 0) {
                    r = column_row(p.level, c.xy, p.brick.y * 8 + i32(row));
                }
                let ub = unpack_u(r);
                let ut = unpack_u(r >> 8u);
                let blade = (ck & HAS_BLADE) != 0u && (own || reaches(ub, d));
                let trunk = (ck & HAS_TREE) != 0u && (own || reaches(ut, d));
                let leaf = (ck & HAS_LEAVES) != 0u && (own || tree_reaches(ut, fa, d));
                leaves = leaves || leaf;
                r = select(UNREACHED, r & 0xFFu, blade) | select(UNREACHED << 8u, r & 0xFF00u, trunk || leaf);
                moving |= r & ~(select(0u, 0xFFu, (r & 0xFFu) == UNREACHED) | select(0u, 0xFF00u, (r >> 8u) == UNREACHED));
                w[row >> 1u] |= r << ((row & 1u) * 16u);
            }
            moving |= u32(f != 0 && leaves);
            sig = sig_mix(sig, w);
            flutter |= select(3u, u32(f + 1), leaves) << (2u * k);
        }
        // Nothing around moves: the brick shows its rest content, as off.
        if (moving == 0u) {
            sig = vec4<u32>(0u);
            flutter = 0u;
        }
    }
    // Last frame's field made the content of a brick in the same place
    // that was not marked: only the rows its columns changed differ.
    let full = marked || key != sway_key[slot] || (key != SWAY_NONE && (column_state[sway_column_index(p.level, p.brick.x, p.brick.z)] & COLUMN_FRESH) != 0u);
    if (key != sway_key[slot]) {
        sway_key[slot] = key;
    }
    if (any(sig != sway_sig[slot]) || bitcast<i32>(flutter) != flutter_sig[slot]) {
        sway_sig[slot] = sig;
        flutter_sig[slot] = bitcast<i32>(flutter);
        let k = atomicAdd(&args[0], 1u);
        dirty[k] = slot | select(0u, DIRTY_FULL, full);
    }
    let rest = key == SWAY_NONE && all(sig == vec4<u32>(0u)) && flutter == 0u;
    let byte = 1u << ((slot & 3u) * 8u);
    if (rest && live) {
        atomicAnd(&sway_live[slot >> 2u], ~byte);
    } else if (!rest && !live) {
        atomicOr(&sway_live[slot >> 2u], byte);
    }
}

// What a rewrite reads where: per horizontal neighbour (dx + 1 + (dz + 1)
// * 3), SRC_NONE, SRC_UNIFORM | a sway material, or a rest copy index.
const SRC_NONE: u32 = 0xFFFFFFFFu;
const SRC_UNIFORM: u32 = 0x80000000u;
var<workgroup> sources: array<u32, 9>;
var<workgroup> occupancy: array<atomic<u32>, 16>;
// Per column k around the brick and row y (k * 8 + y): its blade and tree
// displacements at the row's height (field_row: pack_u(blade) |
// pack_u(tree) << 8).
var<workgroup> disp: array<u32, 72>;
// Per column k: its leaf flutter along the flutter axis.
var<workgroup> flut: array<vec2<i32>, 9>;
// Per column k: the sway classes its source brick holds (bit c).
var<workgroup> src_classes: array<u32, 9>;
// The brick's rows y (bit y) to rewrite.
var<workgroup> rows_due: atomic<u32>;

// Material of brick-local voxel `q` (each in -8..16 horizontally) as a
// source: from the neighbour's rest copy or uniform material.
fn source_material(q: vec3<i32>) -> u32 {
    let n = (q >> vec3<u32>(3u)) + vec3<i32>(1);
    let s = sources[u32(n.x + n.z * 3)];
    if (s == SRC_NONE) {
        return 0u;
    }
    if ((s & SRC_UNIFORM) != 0u) {
        return s & 0xFFu;
    }
    let l = q & vec3<i32>(7);
    return rest_material(s, u32(l.x + l.y * 8 + l.z * 64));
}

// Bit i set where nibble i of `w` is non-zero.
fn nibbles_set(w: u32) -> u32 {
    var n = (w | (w >> 1u) | (w >> 2u) | (w >> 3u)) & 0x11111111u;
    n = (n | (n >> 3u)) & 0x03030303u;
    n = (n | (n >> 6u)) & 0x000F000Fu;
    return (n | (n >> 12u)) & 0xFFu;
}

// The eight voxels `w` (two words) of a row with voxel `x` (empty before)
// set to `m`.
fn put_voxel(w: vec2<u32>, x: u32, m: u32) -> vec2<u32> {
    if (x < 4u) {
        return vec2<u32>(w.x | (m << (x * 8u)), w.y);
    }
    return vec2<u32>(w.x, w.y | (m << ((x - 4u) * 8u)));
}

@compute @workgroup_size(64)
fn rewrite(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) t: u32) {
    let entry = dirty[wid.x];
    let slot = entry & ~DIRTY_FULL;
    let full = (entry & DIRTY_FULL) != 0u;
    let p = place_of(slot);
    if (t < 9u) {
        var s = SRC_NONE;
        if (p.level != SWAY_NONE) {
            s = source_of(p, t);
        }
        sources[t] = s;
        src_classes[t] = source_classes(s);
    }
    if (t < 16u) {
        atomicStore(&occupancy[t], 0u);
    }
    if (t == 0u) {
        atomicStore(&rows_due, select(0u, 0xFFu, full));
    }
    workgroupBarrier();
    // Sources other than the check took them for: the content is not last
    // frame's field's of these, so every row is redone (a safety net: the
    // CPU resets such bricks).
    if (t == 0u && p.level != SWAY_NONE) {
        var has = 0u;
        for (var k = 0u; k < 9u; k++) {
            has |= has_of(src_classes[k]) << (3u * k);
        }
        if (has != sway_classes[slot]) {
            sway_classes[slot] = has;
            atomicStore(&rows_due, 0xFFu);
        }
    }
    // Only a column with a source brick moves anything here (source_material
    // reads nothing elsewhere).
    let live = swaying(p, slot);
    for (var i = t; i < 72u; i += 64u) {
        var d = 0u;
        if (live && sources[i >> 3u] != SRC_NONE) {
            let c = column_of(p, i >> 3u);
            if (c.z != 0) {
                let y = p.brick.y * 8 + i32(i & 7u);
                d = column_row(p.level, c.xy, y);
                // Row y changed if this column's displacements there of a
                // class its source holds, or its flutter with leaves there,
                // differ from last frame's.
                let ci = sway_column_index(p.level, c.x, c.y);
                let st = column_state[ci];
                let ck = has_of(src_classes[i >> 3u]);
                var changed = full || (st & COLUMN_FRESH) != 0u || (((st >> 4u) & 3u) != (st & 3u) && (ck & HAS_LEAVES) != 0u);
                if (!changed) {
                    let was = field_row(field_prev[ci], u_world.levels[p.level].lod, y);
                    let mask = select(0u, 0xFFu, (ck & HAS_BLADE) != 0u) | select(0u, 0xFF00u, (ck & (HAS_TREE | HAS_LEAVES)) != 0u);
                    changed = ((d ^ was) & mask) != 0u;
                }
                if (changed) {
                    atomicOr(&rows_due, 1u << (i & 7u));
                }
            }
        }
        disp[i] = d;
    }
    if (t < 9u) {
        var f = 0;
        if (live && sources[t] != SRC_NONE) {
            let c = column_of(p, t);
            if (c.z != 0) {
                f = column_flutter(p.level, c.xy);
            }
        }
        flut[t] = sway_flutter_axis(u_sway) * f;
    }
    workgroupBarrier();
    let y = t & 7u;
    let z = t >> 3u;
    let base = y * 8u + z * 64u;
    let own_rest = rest_index[slot];
    // A frozen brick (sway voxels, no usable copy) keeps its content: it is
    // never swayed, so its content is its rest content.
    let frozen = own_rest == SWAY_FROZEN;
    var words = vec2<u32>(0u);
    var row = 0u;
    // The voxels of the row whose source is still to find (bit x).
    var need = 0u;
    // A row no changed displacement reaches stays as it is.
    let keep = (atomicLoad(&rows_due) & (1u << y)) == 0u;
    if (keep) {
        words = vec2<u32>(brick_word(slot, base >> 2u), brick_word(slot, (base >> 2u) + 1u));
        for (var x = 0u; x < 8u; x++) {
            row |= select(0u, 1u << x, eight_at(words, x) != 0u);
        }
    }
    for (var x = 0u; x < 8u && !keep; x++) {
        let i = base + x;
        // The rest voxel: the current one unless of a sway class (those
        // were written by the sway), else the rest copy's.
        let current = (brick_word(slot, i >> 2u) >> ((i & 3u) * 8u)) & 0xFFu;
        var own = current;
        if (sway_class(own) != 0u) {
            own = 0u;
        }
        if (own == 0u && rest_usable(own_rest)) {
            own = rest_material(own_rest, i);
        }
        var shown = 0u;
        if (frozen) {
            shown = current;
        } else if (own != 0u && sway_class(own) == 0u) {
            shown = own;
        } else {
            need |= 1u << x;
        }
        words = put_voxel(words, x, shown);
        row |= select(0u, 1u << x, shown != 0u);
    }
    // Each class, then each column a source can lie in, the brick's own
    // first (Rust: sway::SOURCE_ORDER): the voxel its own column's
    // displacement brings here. A column's displacement is the same along
    // the row, so the voxels whose source lies in that column are a run
    // of x; each voxel takes the first match in that order.
    for (var c = 1u; c <= 4u && need != 0u; c++) {
        for (var j = 0u; j < 9u && need != 0u; j++) {
            let k = select(j - 1u, 4u, j == 0u) + select(0u, 1u, j > 4u);
            if ((src_classes[k] & (1u << c)) == 0u) {
                continue;
            }
            // Leaves: the tree's bend plus or minus the flutter.
            var u = unpack_u(disp[k * 8u + y] >> (min(c - 1u, 1u) * 8u));
            if (c == 3u) {
                u = clamp(u + flut[k], vec2<i32>(-7), vec2<i32>(7));
            } else if (c == 4u) {
                u = clamp(u - flut[k], vec2<i32>(-7), vec2<i32>(7));
            }
            // The source must lie in the column whose field moved it.
            let qz = i32(z) - u.y;
            if ((qz >> 3u) + 1 != i32(k / 3u)) {
                continue;
            }
            let x0 = (i32(k % 3u) - 1) * 8 + u.x;
            let lo = max(x0, 0);
            let hi = min(x0 + 7, 7);
            if (lo > hi) {
                continue;
            }
            var run = need & ((2u << u32(hi)) - 1u) & ~((1u << u32(lo)) - 1u);
            // Only the voxels whose source in the column's rest copy holds a
            // sway voxel (its row's nibbles, one load) are probed.
            let src = sources[k];
            if ((src & SRC_UNIFORM) == 0u) {
                let occ = nibbles_set(rest[src][y + u32(qz & 7) * 8u]);
                run &= select(occ >> u32(-x0), occ << u32(x0), x0 >= 0);
            }
            while (run != 0u) {
                let x = firstTrailingBit(run);
                run &= run - 1u;
                let m = source_material(vec3<i32>(i32(x) - u.x, i32(y), qz));
                if (m != 0u && sway_class(m) == c) {
                    words = put_voxel(words, x, m);
                    row |= 1u << x;
                    need &= ~(1u << x);
                }
            }
        }
    }
    if (!keep) {
        set_brick_word(slot, base >> 2u, words.x);
        set_brick_word(slot, (base >> 2u) + 1u, words.y);
    }
    atomicOr(&occupancy[z * 2u + (y >> 2u)], row << ((y & 3u) * 8u));
    workgroupBarrier();
    if (t < 8u) {
        set_brick_occupancy(slot, t, vec2<u32>(atomicLoad(&occupancy[t * 2u]), atomicLoad(&occupancy[t * 2u + 1u])));
    }
    if (t == 0u && slot >= u_world.brick_capacity) {
        // A receiving brick is linked while it holds voxels.
        var any = 0u;
        for (var k = 0u; k < 16u; k++) {
            any |= atomicLoad(&occupancy[k]);
        }
        let ri = slot - u_world.brick_capacity;
        if (p.level == SWAY_NONE) {
            // The check unlinked it.
        } else if (any != 0u && link(p, slot)) {
            sway_link[ri] = (p.chunk << 9u) | p.index;
        } else {
            unlink((p.chunk << 9u) | p.index, slot);
            sway_link[ri] = SWAY_NONE;
        }
    }
}

// ---- pack: rest copies from the bricks just uploaded ----

// The sway materials present in the brick being packed (bit m).
var<workgroup> seen: array<atomic<u32>, 8>;

// Pairs per row of the pack dispatch (Rust: passes::sway::PACK_ROW).
const PACK_ROW: u32 = 1024u;

// Voxel `b` (0..8) of the eight voxels `w` (two words) of a brick.
fn eight_at(w: vec2<u32>, b: u32) -> u32 {
    return (select(w.y, w.x, b < 4u) >> ((b & 3u) * 8u)) & 0xFFu;
}

@compute @workgroup_size(64)
fn pack(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) t: u32) {
    let k = 1u + wid.x + wid.y * PACK_ROW;
    if (k > pack_list[0].x) {
        return;
    }
    let e = pack_list[k];
    let slot = e.x;
    let r = e.y;
    if (t < 8u) {
        atomicStore(&seen[t], 0u);
    }
    workgroupBarrier();
    // Thread t: voxels 8t..8t + 8 (words 2t, 2t + 1; output word t).
    let w = vec2<u32>(brick_word(slot, 2u * t), brick_word(slot, 2u * t + 1u));
    for (var b = 0u; b < 8u; b++) {
        let m = eight_at(w, b);
        if (sway_class(m) != 0u) {
            atomicOr(&seen[m >> 5u], 1u << (m & 31u));
        }
    }
    workgroupBarrier();
    // The palette: the brick's sway materials in id order, from entry 1.
    var before: array<u32, 8>;
    var present: array<u32, 8>;
    var total = 0u;
    for (var i = 0u; i < 8u; i++) {
        present[i] = atomicLoad(&seen[i]);
        before[i] = total;
        total += countOneBits(present[i]);
    }
    if (total > 15u) {
        // Too many for the palette: the brick is frozen (the CPU writes its
        // rest index again only when it changes the brick).
        if (t == 0u) {
            rest_index[slot] = SWAY_FROZEN;
        }
        return;
    }
    var word = 0u;
    for (var b = 0u; b < 8u; b++) {
        let m = eight_at(w, b);
        if (sway_class(m) != 0u) {
            let i = m >> 5u;
            let rank = before[i] + countOneBits(present[i] & ((1u << (m & 31u)) - 1u)) + 1u;
            word |= rank << (b * 4u);
        }
    }
    rest[r][t] = word;
    if (t < 4u) {
        var pal = 0u;
        for (var q = 0u; q < 4u; q++) {
            let p = t * 4u + q;
            if (p == 0u || p > total) {
                continue;
            }
            // The material of rank p: the (p - 1 - before[i])-th set bit of
            // the word holding it.
            for (var i = 0u; i < 8u; i++) {
                if (p - 1u >= before[i] && p - 1u < before[i] + countOneBits(present[i])) {
                    var bits = present[i];
                    for (var n = before[i]; n < p - 1u; n++) {
                        bits &= bits - 1u;
                    }
                    pal |= (i * 32u + firstTrailingBit(bits)) << (q * 8u);
                }
            }
        }
        rest[r][64u + t] = pal;
    }
}
