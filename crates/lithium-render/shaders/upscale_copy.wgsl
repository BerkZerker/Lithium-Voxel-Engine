// upscale_copy.wgsl: an output-size texture copied into the engine's TAA
// history (an upscaler that writes a texture of its own: MetalFX). Rust
// twin: lithium_render::upscale::metalfx (the copy layout).

@group(0) @binding(0) var copy_src: texture_2d<f32>;
@group(0) @binding(1) var copy_dst: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8)
fn upscale_copy(@builtin(global_invocation_id) gid: vec3<u32>) {
    let size = textureDimensions(copy_dst);
    if (gid.x >= size.x || gid.y >= size.y) {
        return;
    }
    textureStore(copy_dst, gid.xy, vec4<f32>(textureLoad(copy_src, gid.xy, 0).rgb, 1.0));
}
