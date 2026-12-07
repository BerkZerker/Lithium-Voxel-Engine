// sky_frame.wgsl: the sky readers' per-frame uniform (no bindings;
// sky.wgsl binds it at group 3 binding 7, clouds.wgsl at group 0).

#include "cloud_field.wgsl"
#include "smoke_frame.wgsl"

// Rust twin: lithium_render::passes::sky::SkyFrameUniform (688 bytes):
// what the readers need besides the lookup tables.
struct SkyFrame {
    // Rows of the world-to-star-sphere rotation (w unused).
    star_x: vec4<f32>,
    star_y: vec4<f32>,
    star_z: vec4<f32>,
    // Star brightness (0 by day) and the share of cells with a star.
    star_intensity: f32,
    star_density: f32,
    // Angle one internal pixel spans (radians): the stars' point spread.
    pixel_angle: f32,
    // SKY_FLAG_* bits.
    flags: u32,
    // The voxel cloud layer (with SKY_FLAG_CLOUDS).
    clouds: CloudFrame,
    // Every cloud level's window.
    cloud_levels: CloudLevels,
    // Fire's smoke volume (with SKY_FLAG_SMOKE).
    smoke: SmokeFrame,
}
