// spray_flames.wgsl: the spray pass's kernels for fire's flames
// (included by spray.wgsl; the units are listed by flame_list.wgsl).
// A small unit is drawn by one thread over its few pixels, a big one
// (listed again) by a workgroup over its rectangle. Each
// pixel's ray meets the box, writes the depth (`flame_splat*`), then the
// winner writes the index word of its ramp code's colour slot with the
// whole emission and no sky (`flame_resolve*`): flames light themselves.

// Depth of pixel `px` for flame box `b`.
fn flame_splat_px(b: FlameBox, px: vec2<i32>) {
    let h = flame_hit(b, px);
    if (h.x < 0.0) {
        return;
    }
    let depth = textureLoad(gbuffer_depth, px, 0).x;
    if (h.x < depth) {
        let w = i32(u_frame.internal_size.x);
        atomicMax(&spray_depth[u32(px.x + px.y * w)], ~bitcast<u32>(h.x));
    }
}

// Index word of pixel `px` for flame box `b` where it won the depth.
fn flame_resolve_px(b: FlameBox, px: vec2<i32>) {
    let h = flame_hit(b, px);
    if (h.x < 0.0) {
        return;
    }
    let at = u32(px.x + px.y * i32(u_frame.internal_size.x));
    // As `resolve`: a tolerance, the two pipelines may round the hit
    // differently.
    let best = bitcast<f32>(~atomicLoad(&spray_depth[at]));
    if (abs(best - h.x) <= h.x * 1e-5) {
        atomicMax(&spray_index[at], spray_word(FLAME_SLOT_BASE + b.code, 1.0, 0.0));
    }
}

// The unit of thread `gid` when it draws itself: listed, not empty and
// not big.
fn flame_own(gid: vec3<u32>) -> FlameBox {
    let i = gid.x;
    if (i >= min(flame_list[FLAME_TAKEN], u_spray.flame_slots)) {
        return FlameBox(vec3<f32>(0.0), 0.0, vec4<f32>(0.0, 0.0, 0.0, 1.0), 0u, false);
    }
    let u = flame_units[i];
    var b = flame_unit_box(u);
    b.ok = b.ok && (u.w & FLAME_UNIT_BIG) == 0u;
    return b;
}

// Big unit `k`'s box.
fn flame_big(k: u32) -> FlameBox {
    return flame_unit_box(flame_units[flame_list[FLAME_HEAD + k]]);
}

@compute @workgroup_size(WG)
fn flame_splat(@builtin(global_invocation_id) gid: vec3<u32>) {
    let b = flame_own(gid);
    if (!b.ok) {
        return;
    }
    let s = flame_rect(b.pos, b.half);
    let n = rect_pixels(s);
    for (var k = 0u; k < n; k++) {
        flame_splat_px(b, rect_pixel(s, k));
    }
}

@compute @workgroup_size(WG)
fn flame_resolve(@builtin(global_invocation_id) gid: vec3<u32>) {
    let b = flame_own(gid);
    if (!b.ok) {
        return;
    }
    let s = flame_rect(b.pos, b.half);
    let n = rect_pixels(s);
    for (var k = 0u; k < n; k++) {
        flame_resolve_px(b, rect_pixel(s, k));
    }
}

// One workgroup per big unit (dispatched indirectly with the count).
@compute @workgroup_size(WG)
fn flame_splat_big(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let b = flame_big(wid.x);
    let s = flame_rect(b.pos, b.half);
    let n = rect_pixels(s);
    for (var k = lid; k < n; k += WG) {
        flame_splat_px(b, rect_pixel(s, k));
    }
}

@compute @workgroup_size(WG)
fn flame_resolve_big(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let b = flame_big(wid.x);
    let s = flame_rect(b.pos, b.half);
    let n = rect_pixels(s);
    for (var k = lid; k < n; k += WG) {
        flame_resolve_px(b, rect_pixel(s, k));
    }
}
