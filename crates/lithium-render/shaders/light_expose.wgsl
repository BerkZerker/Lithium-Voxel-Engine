// light_expose.wgsl: the light pages' exposure pass (light_build.wgsl,
// which includes it): one workgroup per requested brick classes its
// voxels with their one-voxel apron and writes its face masks and
// prefixes to the build stage. A rebuild of a changed brick's neighbour
// compares the new masks with its page's.

// Material of absolute voxel `v` at `level` (0 outside the window and in
// empty or unloaded chunks), as trace.wgsl's material_at.
fn lpage_material(level: u32, v: vec3<i32>) -> u32 {
    let l = u_world.levels[level];
    let dims = vec3<i32>(l.dims);
    let cell = (v >> vec3<u32>(6u)) - l.origin_chunk;
    if (any(cell < vec3<i32>(0)) || any(cell >= dims)) {
        return 0u;
    }
    let w0 = cell + l.origin_mod;
    let w = select(w0, w0 - dims, w0 >= dims);
    let cref = level_tables[l.table_offset + u32(w.x + w.y * dims.x + w.z * dims.x * dims.y)];
    if (cref >= REF_EMPTY_FAR) {
        return 0u;
    }
    if ((cref & REF_UNIFORM_FLAG) != 0u) {
        return cref & 0xFFu;
    }
    let b = (v >> vec3<u32>(3u)) & vec3<i32>(7);
    let bref = chunks[cref].bricks[u32(b.x + b.y * 8 + b.z * 64)];
    if (bref == REF_EMPTY) {
        return 0u;
    }
    if ((bref & REF_UNIFORM_FLAG) != 0u) {
        return bref & 0xFFu;
    }
    let q = v & vec3<i32>(7);
    let i = u32(q.x + q.y * 8 + q.z * 64);
    return brick_material(bref, i);
}

// Material of absolute voxel `v` at `level` in the world at rest:
// the light pages describe it, and swaying voxels look up their rest
// place (light_sway.wgsl). A still voxel is the mirror's;
// a place the sway may have rewritten holds the sway voxel the rewrite
// shows its own column's shift away (receiving bricks hold nothing at
// rest). A voxel lost under another source there is missed.
fn lpage_rest_material(level: u32, v: vec3<i32>) -> u32 {
    let m = lpage_material(level, v);
    if (!sway_moves(level, v)) {
        return m;
    }
    if (m != 0u && sway_source_class(m) == 0u) {
        return m;
    }
    if (brick_ref_at(level, v) >= u_world.brick_capacity) {
        return 0u;
    }
    return sway_shown(level, v, m, sway_shifts(level, v)).material;
}

fn lpage_translucent(m: u32) -> bool {
    return ((u_world.translucent[m >> 7u][(m >> 5u) & 3u] >> (m & 31u)) & 1u) != 0u;
}

// Voxel classes of the brick and its one-voxel apron (x + y*10 + z*100):
// 0 empty, 1 opaque, 2 translucent (Rust twin: index::VoxelClass).
var<workgroup> wg_class: array<u32, 1000>;
var<workgroup> wg_masks: array<atomic<u32>, 96>;
var<workgroup> wg_ok: u32;
var<workgroup> wg_level: u32;
var<workgroup> wg_origin: vec3<i32>;
// A rebuild's old page (LPAGE_NONE for a build) and whether its masks
// differ from the new ones.
var<workgroup> wg_old: u32;
var<workgroup> wg_differs: atomic<u32>;

@compute @workgroup_size(256)
fn lpage_expose(@builtin(local_invocation_index) lid: u32, @builtin(workgroup_id) wid: vec3<u32>) {
    let item = wid.x;
    if (lid == 0u) {
        var ok = 0u;
        if (item < word(lw(LW_BUILD_LEN))) {
            let d = word(lw(LW_LIST) + item);
            let c = cd_owner(d >> 9u);
            let level = c.level;
            let chunk = c.chunk;
            // A request on a word holding a page is a rebuild (f2: the
            // resolve asked for a changed brick's neighbour).
            let dv = word(u_cache.dir_base + d);
            let rebuild = dv >= LPAGE_DIR_PAGE;
            wg_old = select(LPAGE_NONE, dv - LPAGE_DIR_PAGE, rebuild);
            if (dv == LPAGE_DIR_NONE || rebuild) {
                if (cd_valid(c)) {
                    ok = 1u;
                    let brick = d & 511u;
                    let b = vec3<i32>(vec3<u32>(brick & 7u, (brick >> 3u) & 7u, brick >> 6u));
                    wg_level = level;
                    wg_origin = chunk * 64 + b * 8 - vec3<i32>(1);
                }
            }
            if (ok == 0u) {
                put(lw_stage(item) + ST_COUNT, LPAGE_NONE);
            }
        }
        wg_ok = ok;
    }
    if (workgroupUniformLoad(&wg_ok) == 0u) {
        return;
    }
    let level = wg_level;
    let origin = wg_origin;
    for (var k = lid; k < 1000u; k += 256u) {
        let p = vec3<i32>(i32(k % 10u), i32((k / 10u) % 10u), i32(k / 100u));
        let m = lpage_rest_material(level, origin + p);
        wg_class[k] = select(select(1u, 2u, lpage_translucent(m)), 0u, m == 0u);
    }
    if (lid < 96u) {
        atomicStore(&wg_masks[lid], 0u);
    }
    if (lid == 0u) {
        atomicStore(&wg_differs, 0u);
    }
    workgroupBarrier();
    for (var v = lid; v < 512u; v += 256u) {
        let c = (v & 7u) + 1u + (((v >> 3u) & 7u) + 1u) * 10u + ((v >> 6u) + 1u) * 100u;
        let cv = wg_class[c];
        if (cv != 0u) {
            var n = array<u32, 6>(c + 1u, c - 1u, c + 10u, c - 10u, c + 100u, c - 100u);
            for (var f = 0u; f < 6u; f++) {
                let cn = wg_class[n[f]];
                if ((cv == 1u && cn != 1u) || (cv == 2u && cn == 0u)) {
                    atomicOr(&wg_masks[f * 16u + (v >> 5u)], 1u << (v & 31u));
                }
            }
        }
    }
    workgroupBarrier();
    var mask = 0u;
    let old = wg_old;
    if (lid < 96u) {
        mask = atomicLoad(&wg_masks[lid]);
        if (old != LPAGE_NONE && mask != lpage_word(lpage_header(old) + LPAGE_H_MASKS + lid)) {
            atomicOr(&wg_differs, 1u);
        }
    }
    let cnt = countOneBits(mask);
    let incl = wg_prefix(lid, cnt);
    let stage = lw_stage(item);
    if (lid < 96u) {
        put(stage + lid, mask);
        if ((lid & 1u) == 0u) {
            // This word's prefix and the next one's (= this inclusive).
            put(stage + 96u + lid / 2u, (incl - cnt) | (incl << 16u));
        }
        if (lid == 95u) {
            // A rebuild whose faces did not change has nothing to do (its
            // entries were reopened by the resolve): an invalid item.
            let same = old != LPAGE_NONE && atomicLoad(&wg_differs) == 0u;
            put(stage + ST_COUNT, select(incl, LPAGE_NONE, same));
            put(stage + ST_OLD, old);
        }
    }
}

