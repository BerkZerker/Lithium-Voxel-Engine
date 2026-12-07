// water_common.wgsl: the water uniform (group 2 binding 7 of the passes
// that include it) and what the still water's waves read (the ocean in
// ocean.wgsl, through the wave maps in wave_map.wgsl and water_waves.wgsl): their flags, the ripple rings' shape, a river's
// flow and the world's liquid. Included by water_surface.wgsl and
// wave_map.wgsl, after trace.wgsl.

// Rust twin: lithium_render::water::WaterUniform (1744 bytes).
struct WaterUniform {
    // Global level 0 chunk of the grid's first cell.
    origin: vec3<i32>,
    // Index in water_grid of the first brick table (the grid's cells).
    table_base: u32,
    // Grid size in chunks.
    dims: vec3<u32>,
    // WATER_FLAG_* bits.
    flags: u32,
    // Still-water waves (water_waves.wgsl, water.md "Waves"): the levels
    // with a wave map (0: no waves drawn), the most a column stands over
    // or under its surface (level 0 voxels) and the time in seconds
    // (wrapped hourly); per level three bits, the ocean cascades tall
    // enough to show in its voxels.
    wave_levels: u32,
    wave_bands: u32,
    wave_reach: f32,
    wave_time: f32,
    // Live ripple rings and the river flow scroll speed (voxels/s).
    ripple_count: u32,
    flow_speed: f32,
    // The flowing liquid (the material of moving water voxels).
    liquid: u32,
    // How long a streak of a fall takes to pass a point, seconds.
    fall_streak_s: f32,
    // The level 0 column (x, z) wave and ring positions are measured from.
    wave_origin: vec2<i32>,
    // The share of a tick gone since the moving water's last snapshot
    // (water_moving.wgsl blends its two heights by it).
    tick_blend: f32,
    // Surf where the sea runs onto beaches and rocks (wave_map.wgsl; 0
    // none).
    surf: f32,
    // Ripple rings: x, z (level 0 voxels from wave_origin), start time
    // (s, on the wrapped wave clock), strength.
    ripples: array<vec4<f32>, 64>,
    // White rings' look: speed (voxels/s), width (voxels), life (s),
    // whiteness.
    white_look: vec4<f32>,
    // Live white rings.
    white_count: u32,
    // The gravity falling water flies under (voxels/s², down), padding
    // and a fall's clearest streak's foam.
    fall_gravity: f32,
    // Metres of water the world holds over the camera in the air of a
    // wave's trough, 0 elsewhere (Rust: WaterWaves::over_m).
    over_m: f32,
    fall_clear: f32,
    // White rings: x, z (level 0 voxels from wave_origin), start time (s,
    // on the wrapped wave clock), strength.
    white: array<vec4<f32>, 32>,
    // The part of the grid the walk visits, level 0 voxels from its
    // corner, [box_lo, box_hi): the pages' water and owned voxels' box.
    box_lo: vec3<i32>,
    _pad5: u32,
    box_hi: vec3<i32>,
    _pad6: u32,
    // The camera, metres relative to the render origin (w unused): which
    // ring of the levels a column is drawn in.
    wave_cam: vec4<f32>,
    // How the waves meet the bed (water.md "Waves", shoaling): the
    // height cap per voxel of depth, the depth from which they have
    // their full height (level 0 voxels), the Jacobian under which a
    // crest is white, and how white (0 none).
    wave_look: vec4<f32>,
    // Per ocean cascade (ocean.wgsl): its tile side in level 0 columns
    // (w unused).
    ocean_cols: vec4<i32>,
    // Per ocean cascade: the mip a level 0 column samples it at (each
    // level up adds one), w unused.
    ocean_mip: vec4<f32>,
}

@group(2) @binding(7) var<uniform> u_water: WaterUniform;

// Wind waves on still water (Rust: WATER_FLAG_WAVES).
const WATER_FLAG_WAVES: u32 = 2u;
// Ripple rings (Rust: WATER_FLAG_RINGS).
const WATER_FLAG_RINGS: u32 = 4u;
// The camera is in moving water (Rust: WATER_FLAG_UNDER).
const WATER_FLAG_UNDER: u32 = 8u;
// Ring speed (voxels per second), width (voxels), wavenumber (1/voxel),
// e-folding age (s), lifetime (s) and height at strength 1 (voxels).
const RING_SPEED: f32 = 8.0;
const RING_WIDTH: f32 = 2.5;
const RING_K: f32 = 1.6;
const RING_DECAY: f32 = 1.2;
const RING_LIFE: f32 = 5.0;
const RING_VOXELS: f32 = 1.5;

// The river flow of a surface voxel whose water attribute
// (liquid_attribute) is `attr` (m/s along x and z; zero off
// rivers): its bits 8-23, an angle and a speed.
fn water_flow(attr: u32) -> vec2<f32> {
    let a = attr >> 8u;
    let speed = f32((a >> 8u) & 0xFFu) / 50.0;
    if (speed == 0.0) {
        return vec2<f32>(0.0);
    }
    let angle = f32(a & 0xFFu) / 256.0 * 6.2831853;
    return vec2<f32>(cos(angle), sin(angle)) * speed;
}

// Whether absolute level 0 voxel `u` holds a liquid.
fn water_voxel_liquid(u: vec3<i32>) -> bool {
    let bref = brick_ref_at(0u, u);
    if (bref == REF_EMPTY) {
        return false;
    }
    var m = bref & 0xFFu;
    if ((bref & REF_UNIFORM_FLAG) == 0u) {
        let q = u & vec3<i32>(7);
        let k = u32(q.x + q.y * 8 + q.z * 64);
        m = brick_material(bref, k);
    }
    return (materials[m].flags & FLAG_LIQUID) != 0u;
}

