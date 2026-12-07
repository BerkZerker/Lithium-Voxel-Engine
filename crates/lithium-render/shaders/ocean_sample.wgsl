// ocean_sample.wgsl: reading the ocean's fields (ocean.wgsl) at a point
// of the world. Included by wave_map.wgsl and water_waves.wgsl after
// water_common.wgsl (the water uniform) and their bindings `ocean_field`
// (the cascades' fields, a layer each, with mips) and `ocean_sampler`.

// The ocean's cascades at level 0 position p + f (p whole columns, f in
// [0, 1)), each weighted by `w`, at `mip_add` mips over level 0's:
// height, displacement x and z (level 0 voxels) and the Jacobian's
// departure from 1. Texel i of a field is the sea at i texels from the
// tile's corner (where lithium_core::sea has its own), and a sampler
// reads it at i + 0.5, so the point is half a mip 0 texel further in
// (the same at every mip: a box mip's texel lies half a mip 0 texel
// before its own centre too; tests/gpu_ocean.rs).
// The fields' side in texels (ocean.wgsl OCEAN_SIZE, Rust OCEAN_SIZE).
const OCEAN_FIELD_SIZE: f32 = 256.0;

fn ocean_sample(p: vec2<i32>, f: vec2<f32>, mip_add: f32, w: vec3<f32>) -> vec4<f32> {
    var s = vec4<f32>(0.0);
    for (var c = 0u; c < 3u; c++) {
        if (w[c] <= 0.0) {
            continue;
        }
        let m = u_water.ocean_cols[c];
        // p wrapped into the tile, by a division: the `%` of signed
        // vectors here crashed NVIDIA's shader compiler when the primary
        // pipeline was built (driver 595.99).
        let r = p - (p / m) * m;
        let q = vec2<f32>(r + select(vec2<i32>(0), vec2<i32>(m), r < vec2<i32>(0))) + f;
        let uv = q / f32(m) + 0.5 / OCEAN_FIELD_SIZE;
        s += w[c] * textureSampleLevel(ocean_field, ocean_sampler, uv, i32(c), u_water.ocean_mip[c] + mip_add);
    }
    return s;
}
