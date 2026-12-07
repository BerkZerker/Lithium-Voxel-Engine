// lighting_ao.wgsl: entry `ao` (part of lighting.wgsl), this frame's
// raw short-range ambient occlusion.

// Entry `ao`, one thread per pixel: short-range ambient occlusion, the
// contact darkness under leaves, between blades and in crevices that the
// GI's à-trous filter blurs away (filtered separately from GI so contact
// shadows stay sharp). LookUniform.ao_rays cosine-weighted rays of
// LookUniform.ao_radius voxels of the surface's level; a ray that hits
// at distance t counts t / radius open (so contact is darkest), a miss
// or a translucent voxel counts open. ao.wgsl filters and accumulates
// the result; shade.wgsl multiplies it into the indirect light.
@compute @workgroup_size(WG_X, WG_Y)
fn ao(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = u_frame.internal_size;
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    let pixel = gid.xy;
    let s = load_surface(pixel);
    if (!s.valid || (materials[s.material].flags & FLAG_TRANSLUCENT) != 0u || skip_lighting(s.material)) {
        textureStore(out_ao, pixel, vec4<f32>(1.0));
        return;
    }
    let radius = u_frame.look.ao_radius * lod_voxel_size(s.level);
    if (lpage_on() && !ao_mover_near(s.origin, radius)) {
        // The face's baked AO, once its entry has settled.
        let id = lpage_find_shown(s.level, surface_voxel(s), cache_face(s.n), s.material, false);
        if (id != LPAGE_NONE) {
            let e = lpage_entry(id);
            if (lpage_ready(e)) {
                textureStore(out_ao, pixel, vec4<f32>(AO_BAKED + lpage_ao(e)));
                return;
            }
        }
    }
    let rays = max(u_frame.look.ao_rays, 1u);
    var open = 0.0;
    for (var i = 0u; i < rays; i++) {
        let d = cosine_sample(s.n, sample2(pixel, 9u + i));
        let h = trace_secondary(s.origin, d, radius, s.level, AO_SEGMENT_VOXELS);
        if (h.hit && (materials[h.material].flags & FLAG_TRANSLUCENT) == 0u) {
            open += clamp(h.t / radius, 0.0, 1.0);
        } else {
            open += 1.0;
        }
    }
    textureStore(out_ao, pixel, vec4<f32>(open / f32(rays)));
}

// AO rays stay at the surface's level over their whole reach (at most
// 16 voxels, LookUniform.ao_radius).
const AO_SEGMENT_VOXELS: f32 = 16.0;

// Whether a dynamic object's box, padded by `radius` and LPAGE_MOVER_PAD,
// holds `p`: its AO may differ from the static world's baked one.
fn ao_mover_near(p: vec3<f32>, radius: f32) -> bool {
    let n = select(0u, u_world.object_count, TRACE_OBJECTS);
    let pad = vec3<f32>(radius + LPAGE_MOVER_PAD);
    for (var i = 0u; i < n; i++) {
        if (all(p >= objects[i].world_min - pad) && all(p <= objects[i].world_max + pad)) {
            return true;
        }
    }
    return false;
}
