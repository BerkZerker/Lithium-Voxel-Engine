// object_face.wgsl: the voxel face of a dynamic object a G-buffer pixel
// shows (voxel_face.wgsl's object half, also read by face_light.wgsl).
// Needs common.wgsl and world.wgsl (objects).

// A pixel's voxel face.
struct VoxelFace {
    // Render-relative centre of the face, offset off it as a shading
    // point is (SPAWN_OFFSET_VOXELS).
    centre: vec3<f32>,
    // Hash of the face (the object's or the world's voxel, the face, the
    // level or object): seeds the face's shared random numbers.
    seed: u32,
}

// The object a G-buffer pixel shows, from its motion texel's w (the
// object index plus one, primary.wgsl; 0 for the world), or OBJECT_NONE.
fn motion_object(motion_w: f32) -> u32 {
    if (motion_w < 0.5) {
        return OBJECT_NONE;
    }
    return u32(motion_w) - 1u;
}

// An object voxel's face: the voxel in the object's own voxels (level 0),
// which turn with it, and the face (cache_face order).
struct ObjectFace {
    voxel: vec3<i32>,
    face: u32,
}

// The face of object `object`'s voxel under shading point `x` (normal
// `n`).
fn object_face(x: vec3<f32>, n: vec3<f32>, object: u32) -> ObjectFace {
    let m = objects[object].world_to_local;
    let face = cache_face((m * vec4<f32>(n, 0.0)).xyz);
    let ln = cache_face_normal(face);
    return ObjectFace(vec3<i32>(floor((m * vec4<f32>(x, 1.0)).xyz - ln * 0.5)), face);
}

// The hash of object `object`'s face `f` (VoxelFace.seed).
fn object_face_seed(f: ObjectFace, object: u32) -> u32 {
    return hash3i(f.voxel) ^ pcg_hash(object * 8u + f.face + 0x9E3779u);
}
