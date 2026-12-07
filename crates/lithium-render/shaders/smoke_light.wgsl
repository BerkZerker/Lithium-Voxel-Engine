// smoke_light.wgsl: the smoke step's light fields (part of
// smoke_step.wgsl, which includes it; lighting-math "Smoke"): the entries
// smoke_shadow_list1, smoke_light1, smoke_shadow_list0 and smoke_light0,
// the sun's transmittance per block of 2x2x2 cells. Rust twin:
// lithium_render::passes::smoke (`record_step`).

// Whether a brick of level `k` (window-local `wb`) or one between it and
// the sun holds smoke.
fn brick_shaded(k: u32, l: SmokeLevel, wb: vec3<i32>) -> bool {
    let d = u_step.sun;
    let step = vec3<i32>(sign(d));
    let inv = 1.0 / max(abs(d), vec3<f32>(1e-6));
    var tmax = vec3<f32>(0.5) * inv;
    var c = wb;
    for (var i = 0u; i < SMOKE_LIGHT_BRICKS; i++) {
        if (!brick_in_window(c)) {
            return false;
        }
        if (brick_max(brick_index(k, l, c)) >= u_step.cutoff) {
            return true;
        }
        if (tmax.x <= tmax.y && tmax.x <= tmax.z) {
            c.x += step.x;
            tmax.x += inv.x;
        } else if (tmax.y <= tmax.z) {
            c.y += step.y;
            tmax.y += inv.y;
        } else {
            c.z += step.z;
            tmax.z += inv.z;
        }
    }
    return false;
}

// List brick `b` of level `k` for its light: computed when `need`, set
// to 1 when it was computed last step and is not needed now.
fn list_light(k: u32, b: u32, need: bool) {
    let was = bricks[b].lit != 0u;
    bricks[b].lit = u32(need);
    if (need || was) {
        let i = atomicAdd(&smoke_args[SMOKE_ARGS_LIGHT + 3u * k], 1u);
        lists[SMOKE_LIST_LIGHT + k * SMOKE_LEVEL_BRICKS + i] = b | select(SMOKE_ZERO, 0u, need);
    }
}

@compute @workgroup_size(64)
fn smoke_shadow_list1(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (u_step.count < 2u || gid.x >= SMOKE_LEVEL_BRICKS) {
        return;
    }
    let b = SMOKE_LEVEL_BRICKS + gid.x;
    let l = u_step.levels[1];
    list_light(1u, b, brick_shaded(1u, l, brick_local(l, b)));
}

// Level 1's light at render-relative point `p` (1 outside its window or
// without it).
fn light1_at(p: vec3<f32>) -> f32 {
    let l = u_step.levels[1];
    let w = smoke_local(l, p);
    if (u_step.count < 2u || !smoke_in_window(w)) {
        return 1.0;
    }
    let b = smoke_slot(l, w) >> vec3<u32>(1u);
    return textureLoad(light1_in, smoke_light_texel(b), 0)[b.x & 3u];
}

@compute @workgroup_size(64)
fn smoke_shadow_list0(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= SMOKE_LEVEL_BRICKS) {
        return;
    }
    let b = gid.x;
    let l = u_step.levels[0];
    let wb = brick_local(l, b);
    let centre = l.corner + (vec3<f32>(wb * 8) + 4.0) * l.cell_m;
    let need = brick_shaded(0u, l, wb) || light1_at(centre) < 1.0;
    list_light(0u, b, need);
}

// The sun's transmittance from cell-space point `p` of level `k`, and
// where (cell space) its ray left the window.
struct LightRay {
    transmittance: f32,
    exit: vec3<f32>,
}

fn march_light(k: u32, l: SmokeLevel, p: vec3<f32>) -> LightRay {
    let d = u_step.sun;
    let step = vec3<i32>(sign(d));
    // Positive: an axis the ray does not move along is never crossed.
    let inv = 1.0 / max(abs(d), vec3<f32>(1e-6));
    let src = 1u - u_step.parity;
    var tau = 0.0;
    var t = 0.0;
    for (var i = 0u; i < SMOKE_LIGHT_BRICKS && tau < SMOKE_DARK; i++) {
        var c = vec3<i32>(floor(p + d * t));
        if (!smoke_in_window(c)) {
            break;
        }
        let wb = c >> vec3<u32>(3u);
        let lo = vec3<f32>(wb * 8);
        let far = select(p - lo, lo + 8.0 - p, d > vec3<f32>(0.0)) * inv;
        let t_out = min(min(far.x, far.y), far.z);
        if (brick_max(brick_index(k, l, wb)) >= u_step.cutoff) {
            let cf = vec3<f32>(c);
            var tmax = select(p - cf, cf + 1.0 - p, d > vec3<f32>(0.0)) * inv;
            for (var j = 0u; j < SMOKE_LIGHT_CELLS; j++) {
                let te = min(min(min(tmax.x, tmax.y), tmax.z), t_out);
                let v = cell_at(src, k, l, c);
                if (v >= u_step.cutoff) {
                    tau += v * (te - t);
                }
                t = te;
                if (te >= t_out) {
                    break;
                }
                if (tmax.x <= tmax.y && tmax.x <= tmax.z) {
                    c.x += step.x;
                    tmax.x += inv.x;
                } else if (tmax.y <= tmax.z) {
                    c.y += step.y;
                    tmax.y += inv.y;
                } else {
                    c.z += step.z;
                    tmax.z += inv.z;
                }
            }
        }
        t = t_out + 1e-3;
    }
    var out: LightRay;
    out.transmittance = exp(-tau * u_step.density * l.cell_m);
    out.exit = p + d * t;
    return out;
}

// Block `i` (x + y*4 + z*16) of brick `b` of level `l`: the cell-space
// centre of its 2x2x2 cells.
fn block_centre(l: SmokeLevel, b: u32, i: u32) -> vec3<f32> {
    let o = vec3<u32>(i % 4u, (i / 4u) % 4u, i / 16u) * 2u;
    return vec3<f32>(brick_local(l, b) * 8 + vec3<i32>(o)) + 1.0;
}

// A brick's 64 blocks' light (one per thread) gathered for its 16 texels.
var<workgroup> light_blocks: array<f32, 64>;

// Brick `b`'s light texel `i` (< 16: 4 blocks along x of light_blocks).
fn blocks_texel(b: u32, i: u32) -> vec3<u32> {
    let s = (smoke_brick_slot(b % SMOKE_LEVEL_BRICKS) >> vec3<u32>(1u)) + vec3<u32>(0u, i % 4u, i / 4u);
    return smoke_light_texel(s);
}

fn blocks_value(i: u32) -> vec4<f32> {
    let j = i * 4u;
    return vec4<f32>(light_blocks[j], light_blocks[j + 1u], light_blocks[j + 2u], light_blocks[j + 3u]);
}

@compute @workgroup_size(64)
fn smoke_light1(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) i: u32) {
    let e = lists[SMOKE_LIST_LIGHT + SMOKE_LEVEL_BRICKS + wg.x];
    let b = e & ~SMOKE_ZERO;
    var v = 1.0;
    if ((e & SMOKE_ZERO) == 0u) {
        let l = u_step.levels[1];
        v = march_light(1u, l, block_centre(l, b, i)).transmittance;
    }
    light_blocks[i] = v;
    workgroupBarrier();
    if (i < 16u) {
        textureStore(light1_out, blocks_texel(b, i), blocks_value(i));
    }
}

@compute @workgroup_size(64)
fn smoke_light0(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) i: u32) {
    let e = lists[SMOKE_LIST_LIGHT + wg.x];
    let b = e & ~SMOKE_ZERO;
    var v = 1.0;
    if ((e & SMOKE_ZERO) == 0u) {
        let l = u_step.levels[0];
        let ray = march_light(0u, l, block_centre(l, b, i));
        v = ray.transmittance;
        if (v > 1.0 / 255.0) {
            // On through level 1 where the ray leaves the window.
            v *= light1_at(l.corner + ray.exit * l.cell_m);
        }
    }
    light_blocks[i] = v;
    workgroupBarrier();
    if (i < 16u) {
        textureStore(light0_out, blocks_texel(b, i), blocks_value(i));
    }
}
