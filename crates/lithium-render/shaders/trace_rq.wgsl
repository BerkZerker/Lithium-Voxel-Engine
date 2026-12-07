// trace_rq.wgsl: the world trace of the hardware ray-query backend
// (ARCHITECTURE §5 "Trace backends", docs/systems/traversal.md
// §10b). Loaded in place of
// trace_backend.wgsl for pipelines built with TraceBackend::RayQuery
// (their source starts with `enable wgpu_ray_query;`); defines trace_world
// with the compute backend's signature, so trace(), trace_secondary() and
// trace_to_point() and every caller stay as they are. Objects are still
// traced by trace_objects after the world, as in the compute backend.
//
// Structures (Rust: lithium_render::accel): one TLAS with an instance per
// uniform, unloaded or non-empty pool chunk of every level window, masked
// by level (bit l: level l); a pool chunk's BLAS holds one AABB per
// non-empty brick, clamped to the brick's solid voxels (a uniform brick's
// is its cell). Hardware traversal has no LOD, so the level loop stays
// trace_world_dda's and each level segment [t, t_dda] is one query of
// that level's instances: a secondary ray's LOD stepping
// (trace_secondary_world, one trace_world per segment) costs one query
// per segment. (One query over every level, each candidate clipped to
// its level's segment, was 4x slower for bounce rays: the hardware
// cannot cull the finer levels' candidates past their segments.) In the
// candidate loop each AABB is resolved against the live level table and
// pools (the structure may be a few frames stale: a chunk that moved out
// of the window, emptied or changed reads as what the table holds now)
// and its brick walked from its entry; the nearest hit is committed.
// Unloaded chunks (except at the coarsest level), and pool chunks whose
// own structure is not built yet, are not hits: the nearest one before
// the hit ends the segment as the compute walk's unloaded run does, and
// the level loop falls back to the coarser level over it.
//
// Translucent voxels (TRACE_TRANSLUCENT with trace_skip_translucent): the
// candidate walk crosses them to the nearest opaque voxel; when it
// crossed any, a crossing pass of the same query over [t, hit] adds up
// the path through every translucent voxel on the way, as
// trace_level_crossing records them. Candidates arrive in any order but
// the sum is not order-free (a run's first voxels count thin at a coarse
// level), so the pass takes them in rounds, nearest first
// (traversal-math.md §17 "Crossing order"). Every pass shares one
// ray query object: a second query object and a nested crossing loop
// made the lighting pass 4x slower (registers).
//
// The agreement with the compute DDA is within a tolerance, not bit for
// bit (gpu_trace.rs ray_query_backend_matches_cpu_within_tolerance,
// traversal-math.md §17 "Tolerance"): the brick entry t comes from
// a slab test instead of the accumulated chunk walk, a crossing continues
// the voxel walk where the compute walk restarts past the crossed cell,
// and a ray grazing a brick box may be missed by the hardware box test.

// One instance's cell (Rust twin: accel::RqRecord, 16 bytes).
struct RqRecord {
    // Absolute chunk coordinate at the instance's level.
    chunk: vec3<i32>,
    // First entry of the chunk's brick list in rq_prims (primitive i is
    // brick rq_prims[prims + i]), or RQ_NO_PRIMS for a whole-chunk box.
    prims: u32,
}

@group(0) @binding(9) var<storage, read> rq_records: array<RqRecord>;
@group(0) @binding(10) var<storage, read> rq_prims: array<u32>;
// Every level's instances (Rust: Accel::tlas).
@group(0) @binding(12) var rq_tlas: acceleration_structure;

const RQ_NO_PRIMS: u32 = 0xFFFFFFFFu; // accel::NO_PRIMS
// Instance custom data: cell number below bit RQ_LEVEL_SHIFT, level above
// (accel::LEVEL_SHIFT).
const RQ_LEVEL_SHIFT: u32 = 21u;

// What a candidate stands for, read from the live level table.
const RQ_SKIP: u32 = 0u;       // outside the window now, or empty
const RQ_UNLOADED: u32 = 1u;   // an unloaded chunk
const RQ_UNIFORM: u32 = 2u;    // a uniform chunk
const RQ_CHUNK: u32 = 3u;      // a pool chunk behind a box instance (stale:
                               // traced as unloaded until its BLAS is built)
const RQ_BRICK: u32 = 4u;      // a brick of a pool chunk

struct RqCell {
    kind: u32,
    // The live table entry.
    cref: u32,
    // Level-local chunk cell.
    cell: vec3<i32>,
    // Min voxel (level-local) and edge of the candidate's box.
    box_min: vec3<i32>,
    size: i32,
    // RQ_BRICK: the brick reference.
    bref: u32,
}

// Resolve primitive `prim` of the instance with custom data `rec_index`
// against level `l`'s live table.
fn rq_resolve(l: LevelInfo, rec_index: u32, prim: u32) -> RqCell {
    let rec = rq_records[rec_index];
    let chunk = rec.chunk;
    let first = rec.prims;
    let dims = vec3<i32>(l.dims);
    let cell = chunk - l.origin_chunk;
    var out = RqCell(RQ_SKIP, REF_EMPTY, cell, cell * CHUNK_SIZE, CHUNK_SIZE, REF_EMPTY);
    if (any(cell < vec3<i32>(0)) || any(cell >= dims)) {
        return out;
    }
    let cref = level_tables[l.table_offset + toroidal_slot(cell, l.origin_mod, dims)];
    out.cref = cref;
    if (cref == REF_UNLOADED) {
        out.kind = RQ_UNLOADED;
        return out;
    }
    if (cref >= REF_EMPTY_FAR) {
        return out;
    }
    if ((cref & REF_UNIFORM_FLAG) != 0u) {
        out.kind = RQ_UNIFORM;
        return out;
    }
    if (first == RQ_NO_PRIMS) {
        out.kind = RQ_CHUNK;
        return out;
    }
    let bi = rq_prims[first + prim];
    let bref = chunks[cref].bricks[bi];
    if (bref == REF_EMPTY) {
        return out;
    }
    let bc = vec3<i32>(vec3<u32>(bi, bi >> 3u, bi >> 6u) & vec3<u32>(7u));
    out.kind = RQ_BRICK;
    out.bref = bref;
    out.box_min = out.box_min + bc * BRICK_SIZE;
    out.size = BRICK_SIZE;
    return out;
}

// Entry and exit t of the candidate's box (level-local voxels).
fn rq_span(r: LevelRay, c: RqCell) -> vec2<f32> {
    let lo = vec3<f32>(c.box_min);
    let a = (lo - r.o) * r.inv_d;
    let b = (lo + vec3<f32>(f32(c.size)) - r.o) * r.inv_d;
    return vec2<f32>(max_component(min(a, b)), min_component(max(a, b)));
}

// Whether a crossing walk skipped a translucent voxel (rq_query's first
// pass).
var<private> rq_crossed: bool = false;

// trace_brick for the ray-query candidates: with `skip`, voxels of
// translucent materials are crossed, not hit, and with `acc` the path
// through them is added up (trace_skip_translucent's crossing as one walk,
// where the compute walk restarts past each crossed cell).
fn rq_brick(r: LevelRay, pi: u32, brick_min: vec3<i32>, t0: f32, t1: f32, it: ptr<function, u32>, skip: bool, acc: bool) -> Hit {
    let bmin = vec3<f32>(brick_min);
    let p = r.o + r.d * t0 - bmin;
    var cell = clamp(vec3<i32>(floor(p)), vec3<i32>(0), vec3<i32>(7));
    var t_next = first_t_next(r.o, r.inv_d, r.step, bmin + vec3<f32>(cell), 1.0);
    let t_delta = abs(r.inv_d);
    var t_enter = t0;
    var normal = vec3<i32>(0);
    var word = brick_occupancy(pi, cell.z);
    for (var n_step = 0u; n_step < MAX_VOXEL_STEPS; n_step++) {
        if (t_enter > t1 || *it >= MAX_TOTAL_ITERATIONS) {
            break;
        }
        *it += 1u;
        let i = u32(cell.x + cell.y * 8 + cell.z * 64);
        if (word_bit(word, i)) {
            let material = brick_material(pi, i);
            if (!(skip && is_translucent(material))) {
                var n = normal;
                if (all(n == vec3<i32>(0))) {
                    n = entry_face(t_next, t_delta, r.step);
                }
                return Hit(true, t_enter, n, material, r.level, brick_min + cell + r.origin_voxel, *it, OBJECT_NONE);
            } else {
                rq_crossed = true;
                if (acc) {
                    cross_translucent(material, t_enter, min(min_component(t_next), t1), r.level);
                }
            }
        }
        let m = argmin_mask(t_next);
        t_enter = min_component(t_next);
        cell += select(vec3<i32>(0), r.step, m);
        t_next += select(vec3<f32>(0.0), t_delta, m);
        normal = select(vec3<i32>(0), -r.step, m);
        if (any(cell < vec3<i32>(0)) || any(cell > vec3<i32>(7))) {
            break;
        }
        if (m.z) {
            word = brick_occupancy(pi, cell.z);
        }
    }
    return miss(*it);
}

// The first hit inside candidate `c` between t0 and t1 (the compute
// walk's cell hit, entered with an unknown normal: the hit derives it);
// `skip` and `acc` as rq_brick, for whole translucent cells too.
fn rq_candidate(r: LevelRay, c: RqCell, t0: f32, t1: f32, it: ptr<function, u32>, skip: bool, acc: bool) -> Hit {
    let uniform = c.kind == RQ_UNIFORM || (c.bref & REF_UNIFORM_FLAG) != 0u;
    if (uniform) {
        let m = select(c.bref, c.cref, c.kind == RQ_UNIFORM) & 0xFFu;
        if (skip && is_translucent(m)) {
            rq_crossed = true;
            if (acc) {
                cross_translucent(m, t0, t1, r.level);
            }
            return miss(*it);
        }
        return uniform_cell_hit(r, c.box_min, c.size, t0, vec3<i32>(0), m, *it);
    }
    return rq_brick(r, c.bref, c.box_min, t0, t1, it, skip, acc);
}

// The level-local ray of level `li` (as trace_level's).
fn rq_level_ray(li: u32, o: vec3<f32>, d: vec3<f32>) -> LevelRay {
    let l = u_world.levels[li];
    let s = l.voxels_per_m;
    var r: LevelRay;
    r.o = (o - l.base_rel_m) * s;
    r.d = d * s;
    r.inv_d = 1.0 / r.d;
    r.step = vec3<i32>(sign(r.d));
    r.level = li;
    r.origin_voxel = l.origin_chunk * CHUNK_SIZE;
    return r;
}

// Candidates the crossing pass takes per query round, nearest first.
const RQ_ORDER_K: u32 = 4u;
// Query rounds of the crossing pass at most (RQ_ORDER_K candidates each);
// candidates past them are left out of the path.
const RQ_ORDER_ROUNDS: u32 = 64u;

// Whether candidate key (t, instance, primitive) a sorts before b: by
// entry t, then instance, then primitive (a total order, so a round can
// take the candidates after the last key the round before took).
fn rq_key_less(at: f32, ac: u32, ap: u32, bt: f32, bc: u32, bp: u32) -> bool {
    return at < bt || (at == bt && (ac < bc || (ac == bc && ap < bp)));
}

// One query of level li's instances between t0 and t1 (trace_level for
// the ray-query backend): the nearest hit, or a miss with `*run` = the
// nearest unloaded chunk before any hit (entry, exit) when the level has
// a coarser one to fall back to.
// A crossing ray walks through translucent voxels to the first opaque
// one; if it met any, the crossing pass adds up the path through every
// translucent voxel before the hit in t order, as trace_level_crossing
// records them (a run of translucent cells counts its first voxels thin
// at a coarse level, so the order matters): rounds of the same
// query each take the RQ_ORDER_K nearest candidates after the last one
// taken and walk them in order. One ray query object serves every pass
// (a second one and a nested crossing loop cost the lighting pass 4x:
// registers).
// d must be zero-fixed (safe_dir).
fn rq_query(li: u32, o: vec3<f32>, d: vec3<f32>, t0: f32, t1: f32, it: ptr<function, u32>, run: ptr<function, vec2<f32>>) -> Hit {
    let crossing = TRACE_TRANSLUCENT && trace_skip_translucent;
    let l = u_world.levels[li];
    let r = rq_level_ray(li, o, d);
    let can_fall_back = li + 1u < u_world.level_count;
    let cell_mask = (1u << RQ_LEVEL_SHIFT) - 1u;
    var rq: ray_query;
    var best = miss(0u);
    var best_t = t1;
    var unloaded = vec2<f32>(INF);
    rq_crossed = false;
    rayQueryInitialize(&rq, rq_tlas, RayDesc(RAY_FLAG_NONE, 1u << li, t0, t1, o + u_world.rq_offset, d));
    while (rayQueryProceed(&rq)) {
        let cand = rayQueryGetCandidateIntersection(&rq);
        if (cand.kind != RAY_QUERY_INTERSECTION_AABB) {
            continue;
        }
        let c = rq_resolve(l, cand.instance_custom_data & cell_mask, cand.primitive_index);
        if (c.kind == RQ_SKIP) {
            continue;
        }
        let span = rq_span(r, c);
        let te = max(span.x, t0);
        if (c.kind == RQ_UNLOADED || c.kind == RQ_CHUNK) {
            let ux = min(span.y, t1);
            if (can_fall_back && te <= ux && te < unloaded.x) {
                unloaded = vec2<f32>(te, ux);
            }
            continue;
        }
        let tx = min(span.y, best_t);
        if (te > tx) {
            continue;
        }
        let h = rq_candidate(r, c, te, tx, it, crossing, false);
        if (h.hit && h.t <= best_t) {
            best = h;
            // A `let`: naga 30 does not flush pending expressions before
            // rayQueryGenerateIntersection.
            let hit_t = h.t;
            best_t = hit_t;
            rayQueryGenerateIntersection(&rq, hit_t);
        }
    }
    // The crossing pass, only for a walk that crossed something.
    let end = min(best_t, unloaded.x);
    if (rq_crossed && end > t0) {
        var after_t = -INF;
        var after_c = 0u;
        var after_p = 0u;
        for (var round = 0u; round < RQ_ORDER_ROUNDS; round++) {
            // The nearest RQ_ORDER_K candidates after the last one taken,
            // sorted (empty slots at INF).
            var kt = array<f32, RQ_ORDER_K>(INF, INF, INF, INF);
            var kc = array<u32, RQ_ORDER_K>(0u, 0u, 0u, 0u);
            var kp = array<u32, RQ_ORDER_K>(0u, 0u, 0u, 0u);
            rayQueryInitialize(&rq, rq_tlas, RayDesc(RAY_FLAG_NONE, 1u << li, max(t0, after_t), end, o + u_world.rq_offset, d));
            while (rayQueryProceed(&rq)) {
                let cand = rayQueryGetCandidateIntersection(&rq);
                if (cand.kind != RAY_QUERY_INTERSECTION_AABB) {
                    continue;
                }
                let ci = cand.instance_custom_data & cell_mask;
                let pi = cand.primitive_index;
                let c = rq_resolve(l, ci, pi);
                if (c.kind != RQ_BRICK && c.kind != RQ_UNIFORM) {
                    continue;
                }
                let span = rq_span(r, c);
                let te = max(span.x, t0);
                if (te > min(span.y, end)
                    || !rq_key_less(after_t, after_c, after_p, te, ci, pi)
                    || !rq_key_less(te, ci, pi, kt[RQ_ORDER_K - 1u], kc[RQ_ORDER_K - 1u], kp[RQ_ORDER_K - 1u])) {
                    continue;
                }
                kt[RQ_ORDER_K - 1u] = te;
                kc[RQ_ORDER_K - 1u] = ci;
                kp[RQ_ORDER_K - 1u] = pi;
                for (var j = RQ_ORDER_K - 1u; j > 0u; j--) {
                    if (rq_key_less(kt[j], kc[j], kp[j], kt[j - 1u], kc[j - 1u], kp[j - 1u])) {
                        let st = kt[j];
                        let sc = kc[j];
                        let sp = kp[j];
                        kt[j] = kt[j - 1u];
                        kc[j] = kc[j - 1u];
                        kp[j] = kp[j - 1u];
                        kt[j - 1u] = st;
                        kc[j - 1u] = sc;
                        kp[j - 1u] = sp;
                    }
                }
            }
            for (var i = 0u; i < RQ_ORDER_K; i++) {
                if (kt[i] >= INF) {
                    break;
                }
                let c = rq_resolve(l, kc[i], kp[i]);
                let tx = min(rq_span(r, c).y, end);
                rq_candidate(r, c, kt[i], tx, it, true, true);
            }
            if (kt[RQ_ORDER_K - 1u] >= INF || *it >= MAX_TOTAL_ITERATIONS) {
                break;
            }
            after_t = kt[RQ_ORDER_K - 1u];
            after_c = kc[RQ_ORDER_K - 1u];
            after_p = kp[RQ_ORDER_K - 1u];
        }
    }
    if (unloaded.x < best_t) {
        *run = unloaded;
        return miss(*it);
    }
    best.iterations = *it;
    return best;
}

// The multi-level world trace by ray queries: trace_world_dda's level
// loop (level selection, windows, trace distances, the solid-top cut and
// the unloaded fallback) with one query per level segment.
fn trace_world(origin: vec3<f32>, dir: vec3<f32>, t_min: f32, t_max: f32, min_level: u32) -> Hit {
    let d = safe_dir(dir);
    let inv_d = 1.0 / d;
    var it = 0u;
    var t = t_min;
    var floor_level = min_level;
    var resume_t = INF;
    let outside = TRACE_OUTSIDE && starts_outside(origin, min_level);
    for (var n_step = 0u; n_step < MAX_LEVEL_SWITCHES; n_step++) {
        if (t > t_max) {
            break;
        }
        if (t >= resume_t) {
            floor_level = min_level;
            resume_t = INF;
        }
        let li = select_level(origin + d * t, t, floor_level);
        if (li < 0) {
            if (resume_t == INF) {
                break;
            }
            t = resume_t;
            continue;
        }
        let l = u_world.levels[li];
        let t_window = ray_box_exit(origin, inv_d, l.base_rel_m, l.base_rel_m + l.extent_m);
        var t_exit = min(min(min(t_max, t_window), level_reach(l)), resume_t);
        if (outside && u32(li) > floor_level) {
            t_exit = min(t_exit, finer_entry(origin, inv_d, t, u32(li) - 1u));
        }
        let eps = LEVEL_SWITCH_EPS_VOXELS / l.voxels_per_m;
        var t_dda = t_exit;
        if (d.y > 0.0) {
            t_dda = min(t_exit, (l.solid_top_m - origin.y) * inv_d.y + eps);
        }
        var run = vec2<f32>(INF);
        if (t <= t_dda) {
            let h = rq_query(u32(li), origin, d, t, t_dda, &it, &run);
            if (h.hit) {
                return h;
            }
        }
        if (run.x < INF) {
            floor_level = u32(li) + 1u;
            resume_t = min(resume_t, run.y + eps);
            t = run.x + eps;
        } else {
            t = t_exit + eps;
        }
        if (it >= MAX_TOTAL_ITERATIONS) {
            break;
        }
    }
    return miss(it);
}
