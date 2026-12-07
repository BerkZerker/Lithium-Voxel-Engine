// face_light.wgsl: uniform per-face lighting for dynamic objects (every
// pixel on a dynamic voxel face shares a single lighting value).
// Rust twin: lithium_render::passes::face_light, which runs it only while
// objects exist on the denoised indirect light (internal size, after the
// upsample) and on ReSTIR DI's emitter light (lighting size, before the
// temporal pass). `face_sum` adds every object pixel's light into its
// face's slot of a hash table; `face_mean` writes each object pixel its
// face's mean. A face takes the light of all its pixels: one value
// across, as smooth as the denoiser made it, or an estimate from all of
// its pixels' samples.
// Sums are fixed point, so the mean does not depend on the order the
// pixels add in.

#include "common.wgsl"
#include "world.wgsl"
#include "frame.wgsl"
#include "object_face.wgsl"

// The internal G-buffer.
@group(2) @binding(0) var g_depth: texture_2d<f32>;
@group(2) @binding(1) var g_normal_material: texture_2d<u32>;
@group(2) @binding(2) var g_motion: texture_2d<f32>;
// The light averaged (face_sum).
@group(2) @binding(3) var g_indirect: texture_2d<f32>;
// FACE_SLOTS slots of FACE_WORDS words: the face's key (0: free), its
// pixel count, and r, g, b as 64-bit fixed point sums (low word, high
// word). Cleared every frame.
@group(2) @binding(4) var<storage, read_write> faces: array<atomic<u32>>;
// The same indirect light, written (face_mean).
@group(2) @binding(5) var out_indirect: texture_storage_2d<rgba16float, write>;
// One bit per 8x8 tile, row-major: whether an object's screen bounds
// touch it (face_light::FaceLightPass::prepare). A workgroup is a tile.
@group(2) @binding(6) var<storage, read> tile_mask: array<u32>;

// Rust twin: face_light::SLOTS.
const FACE_SLOTS: u32 = 131072u;
const FACE_WORDS: u32 = 8u;
// Slots a face looks at past its own before it gives up (its pixels keep
// their own light).
const FACE_PROBES: u32 = 32u;
// The alpha face_mean writes (Rust: FaceTerm::alpha).
override FACE_ALPHA: f32 = 0.0;
// Fixed point scale of the sums: 1/65536 of a unit of light.
const FACE_FIXED: f32 = 65536.0;
// Largest light a pixel adds, so one add stays below 2^32.
const FACE_MAX_LIGHT: f32 = 65000.0;

// Whether tile `t` (a workgroup) may show an object.
fn tile_has_objects(t: vec2<u32>) -> bool {
    let i = t.y * ((u_frame.internal_size.x + 7u) / 8u) + t.x;
    return (tile_mask[i >> 5u] & (1u << (i & 31u))) != 0u;
}

// The key of the object face pixel `p` shows (never 0), or 0 for a pixel
// that shows no object.
fn pixel_face(p: vec2<u32>) -> u32 {
    let object = motion_object(textureLoad(g_motion, p, 0).w);
    if (object == OBJECT_NONE) {
        return 0u;
    }
    let nm = textureLoad(g_normal_material, p, 0);
    let x = u_camera.position + camera_ray_dir(p) * textureLoad(g_depth, p, 0).x;
    let f = object_face(x, gbuffer_normal_decode(nm.xy), object);
    return max(object_face_seed(f, object), 1u);
}

// The first word of face `key`'s slot, taken for it if `claim` and it
// has none; FACE_SLOTS * FACE_WORDS when there is none.
fn face_slot(key: u32, claim: bool) -> u32 {
    var s = pcg_hash(key) & (FACE_SLOTS - 1u);
    for (var i = 0u; i < FACE_PROBES; i++) {
        let w = s * FACE_WORDS;
        var k = atomicLoad(&faces[w]);
        // A weak exchange may fail with the slot still free: try again.
        for (var t = 0u; t < 4u && k == 0u && claim; t++) {
            let r = atomicCompareExchangeWeak(&faces[w], 0u, key);
            if (r.exchanged) {
                return w;
            }
            k = r.old_value;
        }
        if (k == key) {
            return w;
        }
        if (k == 0u) {
            break;
        }
        s = (s + 1u) & (FACE_SLOTS - 1u);
    }
    return FACE_SLOTS * FACE_WORDS;
}

// Add `v` to the 64-bit sum at words `w` (low) and `w + 1` (high).
fn add_wide(w: u32, v: u32) {
    let old = atomicAdd(&faces[w], v);
    if (old + v < old) {
        atomicAdd(&faces[w + 1u], 1u);
    }
}

fn read_wide(w: u32) -> f32 {
    return f32(atomicLoad(&faces[w + 1u])) * 4294967296.0 + f32(atomicLoad(&faces[w]));
}

@compute @workgroup_size(8, 8)
fn face_sum(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(workgroup_id) wid: vec3<u32>) {
    if (!tile_has_objects(wid.xy) || any(gid.xy >= u_frame.internal_size)) {
        return;
    }
    let key = pixel_face(gid.xy);
    if (key == 0u) {
        return;
    }
    let w = face_slot(key, true);
    if (w == FACE_SLOTS * FACE_WORDS) {
        return;
    }
    let c = clamp(textureLoad(g_indirect, gid.xy, 0).rgb, vec3<f32>(0.0), vec3<f32>(FACE_MAX_LIGHT));
    let f = vec3<u32>(c * FACE_FIXED);
    atomicAdd(&faces[w + 1u], 1u);
    add_wide(w + 2u, f.r);
    add_wide(w + 4u, f.g);
    add_wide(w + 6u, f.b);
}

@compute @workgroup_size(8, 8)
fn face_mean(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(workgroup_id) wid: vec3<u32>) {
    if (!tile_has_objects(wid.xy) || any(gid.xy >= u_frame.internal_size)) {
        return;
    }
    let key = pixel_face(gid.xy);
    if (key == 0u) {
        return;
    }
    let w = face_slot(key, false);
    if (w == FACE_SLOTS * FACE_WORDS) {
        return;
    }
    let n = f32(atomicLoad(&faces[w + 1u])) * FACE_FIXED;
    let c = vec3<f32>(read_wide(w + 2u), read_wide(w + 4u), read_wide(w + 6u)) / n;
    textureStore(out_indirect, gid.xy, vec4<f32>(c, FACE_ALPHA));
}
