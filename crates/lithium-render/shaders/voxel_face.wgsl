// voxel_face.wgsl: the voxel face a G-buffer pixel shows, so the light
// traced live on dynamic objects is uniform per voxel face. Every pixel
// of a face shades the face's centre with random numbers seeded by the
// face, so all of them compute the same light. Needs world.wgsl (objects),
// trace.wgsl (TRACE_OBJECTS) and cache.wgsl.

#include "object_face.wgsl"

// The face of the voxel under shading point `x` (normal `n`, `level`) of
// object `object` (OBJECT_NONE: the world).
fn voxel_face(x: vec3<f32>, n: vec3<f32>, level: u32, object: u32) -> VoxelFace {
    var f: VoxelFace;
    if (TRACE_OBJECTS && object != OBJECT_NONE) {
        let o = object_face(x, n, object);
        let c = vec3<f32>(o.voxel) + 0.5 + cache_face_normal(o.face) * (0.5 + SPAWN_OFFSET_VOXELS);
        f.centre = (objects[object].local_to_world * vec4<f32>(c, 1.0)).xyz;
        f.seed = object_face_seed(o, object);
        return f;
    }
    let lf = cache_face(n);
    let ln = cache_face_normal(lf);
    let v = cache_voxel_at(x - ln * (0.5 + SPAWN_OFFSET_VOXELS) * lod_voxel_size(level), level);
    f.centre = cache_point(v, level, vec3<f32>(0.5) + ln * (0.5 + SPAWN_OFFSET_VOXELS)).p;
    f.seed = hash3i(v) ^ pcg_hash(level * 8u + lf + 0x51F15Eu);
    return f;
}
