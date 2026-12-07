// light_sway.wgsl: light page lookups of swaying voxels. The pages
// describe the world at rest (light_expose.wgsl builds them from it), so a voxel the sway shows somewhere else reads the entry of its
// rest place: the source sway_rewrite.wgsl's `rewrite` took it from, its
// own brick column first, then the eight around it whose shift brings
// one of their voxels here (sway::SOURCE_ORDER's columns; the first
// with an exposed face of that side at rest wins). Needs common.wgsl,
// world.wgsl, foliage.wgsl and cache.wgsl; included by lighting.wgsl and
// emissive.wgsl.

// lpage_find for the face `face` of the voxel of material `material`
// shown at absolute voxel `v` of `level`.
fn lpage_find_shown(level: u32, v: vec3<i32>, face: u32, material: u32, request: bool) -> u32 {
    let c = sway_source_class(material);
    if (c == 0u || !sway_moves(level, v)) {
        return lpage_find(level, v, face, request);
    }
    let col = v.xz >> vec2<u32>(3u);
    for (var j = 0u; j < 9u; j++) {
        // Column k = (dx + 1) + (dz + 1) * 3, the own one (4) first.
        let k = select(j - 1u, 4u, j == 0u) + select(0u, 1u, j > 4u);
        let d = vec2<i32>(i32(k % 3u) - 1, i32(k / 3u) - 1);
        let u = sway_shifts(level, v + vec3<i32>(d.x * 8, 0, d.y * 8))[c - 1u];
        let q = v - vec3<i32>(u.x, 0, u.y);
        if (any((q.xz >> vec2<u32>(3u)) != col + d)) {
            continue;
        }
        let id = lpage_find(level, q, face, request);
        if (id != LPAGE_NONE) {
            return id;
        }
    }
    return LPAGE_NONE;
}
