// common.wgsl: constants and structs shared with Rust, plus small helpers
// (hash/rng, octahedral normals). Included by every other shader.
//
// Every constant names its Rust twin; every struct names its Rust twin and
// has the same size. Change both sides in the same commit (AGENTS.md).

// ---- constants (lithium_core::consts) ----
const VOXELS_PER_METER: f32 = 16.0;   // consts::VOXELS_PER_METER
const BRICK_SIZE: i32 = 8;            // consts::BRICK_SIZE
const CHUNK_SIZE: i32 = 64;           // consts::CHUNK_SIZE
const MAX_LEVELS: u32 = 8u;           // consts::MAX_LEVELS

// ---- reference encodings (lithium_core::refs) ----
const REF_EMPTY: u32 = 0xFFFFFFFFu;    // BrickRef::EMPTY, ChunkRef::EMPTY
const REF_UNLOADED: u32 = 0xFFFFFFFEu; // ChunkRef::UNLOADED
const REF_UNIFORM_FLAG: u32 = 0x80000000u; // BrickRef::UNIFORM_FLAG, ChunkRef::UNIFORM_FLAG
// GPU level tables only (Rust: gpu_world::REF_EMPTY_FAR): an EMPTY chunk
// whose Chebyshev distance k >= 2 to the nearest non-empty chunk of the
// window is stored as REF_EMPTY_FAR | k. Pool references are
// below REF_UNIFORM_FLAG, uniform ones below REF_EMPTY_FAR.
const REF_EMPTY_FAR: u32 = 0xC0000000u;

// ---- traversal limits (lithium_core::raycast) ----
const MAX_LEVEL_SWITCHES: u32 = 16u;     // raycast::MAX_LEVEL_SWITCHES
const MAX_CHUNK_STEPS: u32 = 96u;        // raycast::MAX_CHUNK_STEPS
const MAX_BRICK_STEPS: u32 = 24u;        // raycast::MAX_BRICK_STEPS
const MAX_VOXEL_STEPS: u32 = 24u;        // raycast::MAX_VOXEL_STEPS
const MAX_TOTAL_ITERATIONS: u32 = 4096u; // raycast::MAX_TOTAL_ITERATIONS
const LEVEL_SWITCH_EPS_VOXELS: f32 = 1e-3; // raycast::LEVEL_SWITCH_EPS_VOXELS
const MIN_DIR_COMPONENT: f32 = 1e-20;    // raycast::MIN_DIR_COMPONENT
// Translucent cells a crossing ray passes per level span before the next
// counts as opaque, and how far past a translucent cell's exit plane it
// resumes, in cell edges along the exit axis.
const MAX_RAY_CROSSINGS: u32 = 96u;      // raycast::MAX_RAY_CROSSINGS
const CROSS_RESUME: f32 = 1e-3;          // raycast::CROSS_RESUME
const CORNER_TIE: f32 = 1e-6;            // raycast::CORNER_TIE
const RUN_STEPS: u32 = 22u;              // raycast::RUN_STEPS

// ---- material flags (lithium_core::materials) ----
const FLAG_EMISSIVE: u32 = 1u; // materials::FLAG_EMISSIVE
const FLAG_FOLIAGE: u32 = 2u;  // materials::FLAG_FOLIAGE
const FLAG_BLADE: u32 = 8u;    // materials::FLAG_BLADE
const FLAG_LIQUID: u32 = 4u;   // materials::FLAG_LIQUID
const FLAG_TRANSLUCENT: u32 = 16u; // materials::FLAG_TRANSLUCENT
const FLAG_TREE: u32 = 32u;    // materials::FLAG_TREE
const FLAG_HUE_SHIFT: u32 = 64u; // materials::FLAG_HUE_SHIFT
const FLAG_FLICKER: u32 = 512u; // materials::FLAG_FLICKER
const FLAG_FLAME: u32 = 1024u;  // materials::FLAG_FLAME
const FLAG_FIRE: u32 = 4096u;   // materials::FLAG_FIRE
const FLAG_SHIMMER: u32 = 16384u; // materials::FLAG_SHIMMER

// ---- foliage sway (lithium_core::sway) ----
const SWAY_FLAGS: u32 = 40u;          // sway::SWAY_FLAGS (FLAG_BLADE | FLAG_TREE)
const SWAY_LEVELS: u32 = 2u;          // sway::SWAY_LEVELS
const SWAY_GROUND_NONE: i32 = -4096;  // -sway::GROUND_NONE_DEPTH (level-local)
const SWAY_HOLD_Q4: i32 = 4;         // sway::HOLD_Q4 (the held amplitudes' dead band)
const SWAY_FLAG_ON: u32 = 1u;         // SwayParams::FLAG_ON
// materials::TINT_FLOOR and 1 / materials::TINT_THICKNESS_M.
const TINT_FLOOR: f32 = 1e-4;
const TINT_PER_METRE: f32 = 16.0;

// Attribute pages (world.wgsl attr_lookup; ARCHITECTURE §4.7).
const ATTR_NONE: u32 = 0xFFFFFFFFu;    // attr::ATTR_NONE
const ATTR_LAYER_WORDS: u32 = 512u;    // consts::BRICK_VOXELS (one layer of a page)
const ATTR_PAGE_WORDS: u32 = 2048u;    // attr::ATTR_PAGE_WORDS (MAX_GPU_ATTRIBUTE_LAYERS = 4 layers)

// Wear (material.wgsl wear_albedo): stages, a crack each, and the value
// bit of a voxel whose material chips instead of cracking.
const WEAR_STAGES: u32 = 3u;           // destruct::WEAR_STAGES
const WEAR_SPECKLE: u32 = 0x100u;      // destruct::WEAR_SPECKLE

// ---- G-buffer conventions (lithium_render::gbuffer) ----
const SKY_LEVEL: u32 = 0xFFFFu; // gbuffer::SKY_LEVEL, normal_material.a of sky pixels
// Added to the G-buffer albedo's alpha (1 - foam) on a voxel of moving
// water (primary.wgsl writes it, translucent.wgsl reads it; no Rust
// twin: the G-buffer's alpha stays on the GPU).
const MOVING_ALBEDO_ALPHA: f32 = 2.0;
// Added to the G-buffer albedo's alpha per step of the water the world
// holds over a point of still water's surface in a wave's trough, seen
// as air (primary.wgsl writes it from water_waves.wgsl, translucent.wgsl
// starts the point's reflection over it and darkens the trough; no Rust
// twin). Above 1 + MOVING_ALBEDO_ALPHA. A trough is never moving water:
// on moving water the steps are the voxels of a fall's piece the view
// ray runs through (water_moving.wgsl WaterHit.through; 0 on a surface).
const TROUGH_ALBEDO_ALPHA: f32 = 4.0;
// A trough's steps: TROUGH_STEPS a level voxel down to TROUGH_FINE
// voxels (whole voxels showed as bands of shade), half as many under
// them, so the deepest trough (lithium_core::look::MAX_WAVE_HEIGHT, 64
// voxels: 288 steps) stays where a half float's alpha keeps the foam
// beside it (to 2048 its steps are 1 or less).
const TROUGH_STEPS: f32 = 8.0;
const TROUGH_FINE: f32 = 8.0;

// The steps of a trough `deep` level voxels deep, and back.
fn trough_steps(deep: f32) -> u32 {
    return u32(ceil(min(deep, TROUGH_FINE) * TROUGH_STEPS + max(deep - TROUGH_FINE, 0.0) * (0.5 * TROUGH_STEPS)));
}

fn trough_depth(steps: f32) -> f32 {
    let fine = TROUGH_FINE * TROUGH_STEPS;
    return min(steps, fine) / TROUGH_STEPS + max(steps - fine, 0.0) / (0.5 * TROUGH_STEPS);
}
const INF: f32 = 3.0e38;        // "no hit" depth; finite so fast-math cannot fold it

// ---- debug views (lithium_render::settings::DebugView as u32) ----
const DEBUG_NONE: u32 = 0u;
const DEBUG_NORMALS: u32 = 1u;
const DEBUG_DEPTH: u32 = 2u;
const DEBUG_ITERATIONS: u32 = 3u;
const DEBUG_LEVEL: u32 = 4u;
const DEBUG_MATERIAL: u32 = 5u;
const DEBUG_ALBEDO: u32 = 6u;
const DEBUG_DIRECT_ONLY: u32 = 7u;
const DEBUG_INDIRECT_ONLY: u32 = 8u;
const DEBUG_DIRECT_RAW: u32 = 9u;
const DEBUG_INDIRECT_RAW: u32 = 10u;
const DEBUG_HISTORY: u32 = 11u;
const DEBUG_MOTION: u32 = 12u;
const DEBUG_VARIANCE: u32 = 13u;
const DEBUG_PAGES: u32 = 14u;
const DEBUG_AO: u32 = 15u;

// Rust twin: lithium_core::Brick (576 bytes). `occupancy[z]` is the u64
// word for brick-local z, `.x` = bits 0..32 (y 0..3), `.y` = bits 32..64
// (y 4..7); bit (y*8 + x) of the word. `voxels` packs 4 material bytes per
// u32, little endian, index x + y*8 + z*64.
struct Brick {
    occupancy: array<vec2<u32>, 8>,
    voxels: array<u32, 128>,
}

// Rust twin: lithium_core::ChunkData (2112 bytes). Same mask layout as
// Brick, over bricks; `bricks` holds BrickRef values.
struct ChunkData {
    brick_occupancy: array<vec2<u32>, 8>,
    bricks: array<u32, 512>,
}

// Rust twin: lithium_core::GpuMaterial (128 bytes).
struct GpuMaterial {
    albedo: vec3<f32>,
    roughness: f32,
    emission: vec3<f32>,
    metallic: f32,
    // Translucent class (FLAG_TRANSLUCENT): linear transmittance of one
    // level 0 voxel, and the index of refraction.
    tint: vec3<f32>,
    ior: f32,
    // Absorption per metre (Beer-Lambert), and the normal reflectance
    // (Schlick F0).
    absorption: vec3<f32>,
    reflectance: f32,
    // Scattering per metre (sigma_s, part of the extinction), and flags.
    scattering: vec3<f32>,
    flags: u32,
    // Linear body colour: the colour the medium scatters (water-math §15).
    body: vec3<f32>,
    // Scale of the per-voxel colour variation (material.wgsl).
    variation: f32,
    // Linear foam colour of a flowing liquid (water-math §15a).
    foam: vec3<f32>,
    // Shallow-bed gain of a liquid (translucent.wgsl).
    shallow: f32,
    // Linear colour and share of the sun a back face lets through
    // (lighting.wgsl sun_light, TRANSMISSION).
    transmission_tint: vec3<f32>,
    transmission: f32,
}

// Extinction per metre of light crossing material `m`: absorption,
// scattering and the tint's share (Rust twin: GpuMaterial::extinction).
fn material_extinction(m: GpuMaterial) -> vec3<f32> {
    return m.absorption + m.scattering - log(max(m.tint, vec3<f32>(TINT_FLOOR))) * TINT_PER_METRE;
}

// Rust twin: lithium_render::gpu_world::LevelInfo (80 bytes). Positions are
// metres relative to the render origin (camera-relative rendering).
// The level is read in its *traced box*: the window less level 0's
// simulation margin (Rust: Level::trace_margin; the margin's chunks
// are loaded for the simulation only and the table holds them as
// REF_UNLOADED). Without a margin the box is the window.
struct LevelInfo {
    // Traced box min corner chunk, absolute level chunk coords (for the
    // toroidal slot and for absolute voxel coords in hits).
    origin_chunk: vec3<i32>,
    lod: u32,
    // Window size in chunks (the table's toroidal size; the traced box is
    // level_traced_dims).
    dims: vec3<u32>,
    // Index of this level's first ChunkRef in `level_tables`.
    table_offset: u32,
    // Traced box min corner in metres, relative to the render origin.
    base_rel_m: vec3<f32>,
    // 16 / 2^lod.
    voxels_per_m: f32,
    // Traced box size in metres.
    extent_m: vec3<f32>,
    // Metres; rays beyond this use the next level. Infinity is sent as 1e30.
    max_trace_distance: f32,
    // origin_chunk rem_euclid dims (toroidal slot of the traced box's min
    // corner: a cell relative to origin_chunk plus origin_mod, wrapped
    // once, is its slot).
    origin_mod: vec3<i32>,
    // Top face (metres, render-relative) of the highest window row with a
    // non-EMPTY chunk: upward rays above it meet only empty chunks here.
    solid_top_m: f32,
}

// The traced box of level `l` in chunks (extent_m holds whole chunks).
fn level_traced_dims(l: LevelInfo) -> vec3<i32> {
    return vec3<i32>(round(l.extent_m * (l.voxels_per_m / 64.0)));
}

// Rust twin: lithium_render::gpu_world::ObjectGridInfo (48 bytes). The
// object grid (lithium_core::object::cull): a uniform grid over the union
// of the object boxes whose cells list the objects overlapping them; dims
// 0 without objects. In world.wgsl's chunk_boxes from word `base` on
// (after the chunk slots): cells + 1 row offsets, then from word
// `base + items` the object indices, cell c listing items
// offsets[c]..offsets[c + 1] in ascending order.
struct ObjectGrid {
    // Min corner, metres relative to the render origin.
    min: vec3<f32>,
    // First word of the row offsets in chunk_boxes.
    base: u32,
    // Cells per metre on each axis.
    inv_cell: vec3<f32>,
    // First word of the items, relative to base.
    items: u32,
    // Cells per axis; cell (x, y, z) is x + y * dims.x + z * dims.x * dims.y.
    dims: vec3<u32>,
    _pad: u32,
}

// The object grid walk tests an object in a cell when the ray enters its
// box within the cell's stretch of the ray widened by this share of a
// cell (Rust: lithium_core::object::cull::CULL_SKIP_CELLS).
const OBJECT_SKIP_CELLS: f32 = 0.005;

// The mover grid lists the object boxes widened by this many metres, so
// the mover tests (object_boxes_hold, object_boxes_meet_ray) find padded
// boxes in it (Rust: gpu_world::object_grid::OBJECT_GRID_PAD).
const OBJECT_GRID_PAD: f32 = 0.25;

// Rust twin: lithium_render::gpu_world::WorldUniform (960 bytes).
struct WorldUniform {
    levels: array<LevelInfo, 8>,
    level_count: u32,
    brick_capacity: u32,
    chunk_capacity: u32,
    // Entries of `objects` (world.wgsl) to trace; 0 skips objects.
    object_count: u32,
    // Translucent materials: bit m & 31 of word m >> 5, words in vec4
    // order.
    translucent: array<vec4<u32>, 2>,
    // GPU attribute layer of liquid display levels, ATTR_NONE when there
    // is none.
    water_layer: u32,
    // ReSTIR DI's light reach in level 0 chunks (Rust:
    // WorldUniform::light_reach, lights::LIGHT_REACH_CHUNKS).
    light_reach_x: u32,
    light_reach_y: u32,
    light_reach_z: u32,
    // Materials of the sway classes (bit m & 31 of word m >> 5, words in
    // vec4 order): blade and tree.
    sway_blade: array<vec4<u32>, 2>,
    sway_tree: array<vec4<u32>, 2>,
    // Leaf materials of the two flutter classes (FLAG_FLUTTER with and
    // without FLAG_FLUTTER_B), as sway_blade.
    sway_flutter: array<vec4<u32>, 2>,
    sway_flutter_b: array<vec4<u32>, 2>,
    // Where the object grid lies.
    object_grid: ObjectGrid,
    // The object boxes widened by OBJECT_GRID_PAD (the mover tests).
    mover_grid: ObjectGrid,
    // The render origin minus the ray-query structures' origin, metres
    // (trace_rq.wgsl; Rust: WorldUniform::rq_offset, set by accel::Accel).
    rq_offset: vec3<f32>,
    // Brick pool slots ever handed out (Rust: WorldUniform::brick_high):
    // slots from it to brick_capacity hold no brick.
    brick_high: u32,
    // Attribute layer of the wear's share of toughness (Rust:
    // WorldUniform::wear_layer), ATTR_NONE until anything is worn.
    wear_layer: u32,
    _pad_w0: u32,
    _pad_w1: u32,
    _pad_w2: u32,
}

// Rust twin: lithium_render::gpu_world::GpuObject (272 bytes). A dynamic
// object (ARCHITECTURE §4.8): one chunk's brick table (`chunk`, a
// `chunks` index) in object voxel space, placed by a rigid transform.
// World positions are metres relative to the render origin.
struct GpuObject {
    world_to_local: mat4x4<f32>,
    local_to_world: mat4x4<f32>,
    // Last frame's transform, relative to the current render origin.
    prev_local_to_world: mat4x4<f32>,
    // Solid voxel bounds in object voxels.
    aabb_min: vec3<f32>,
    chunk: u32,
    aabb_max: vec3<f32>,
    _pad0: u32,
    // Padded world-space bounds (a cull).
    world_min: vec3<f32>,
    _pad1: u32,
    world_max: vec3<f32>,
    _pad2: u32,
    // Added to hit voxels (lithium_core::ObjectState::voxel_origin).
    voxel_origin: vec3<i32>,
    _pad3: u32,
}

// Hit.object of a world hit (lithium_core::Hit::object == None).
const OBJECT_NONE: u32 = 0xFFFFFFFFu;

// Rust twin: lithium_render::camera::CameraUniform (256 bytes). All
// matrices are camera-centred: they map a direction / offset from the
// camera (not a position) to clip space, so world positions never enter
// f32 matrices at large magnitude.
struct CameraUniform {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    prev_view_proj: mat4x4<f32>,
    // Camera position relative to the render origin (metres).
    position: vec3<f32>,
    near: f32,
    // Previous frame's camera position relative to the current render origin.
    prev_position: vec3<f32>,
    frame: u32,
    // Internal (traced) resolution and its reciprocal.
    resolution: vec2<f32>,
    inv_resolution: vec2<f32>,
    // TAA sub-pixel jitter in uv, this frame's and last frame's (the
    // matrices include them; zero without TAA).
    jitter: vec2<f32>,
    prev_jitter: vec2<f32>,
}

// Rust twin: lithium_render::wind::WindUniform (80 bytes). The wind's
// global term (wind-math §6): each noise octave's scroll offset is split
// into whole lattice cells and a fraction so positions stay exact
// integers (frame.wgsl wind_octave). shading == 0: wind off.
struct WindUniform {
    // Unit prevailing direction (x, z).
    dir: vec2<f32>,
    gust_cell: vec2<i32>,
    gust_frac: vec2<f32>,
    turb_cell: vec2<i32>,
    turb_frac: vec2<f32>,
    // Lattice cell edges, level 0 voxels.
    gust_scale: u32,
    turb_scale: u32,
    // m/s.
    speed: f32,
    gust: f32,
    turbulence: f32,
    // Foliage albedo modulation strength.
    shading: f32,
    // The slow cycle's strength multiplier now (1: off); `speed` is the
    // settings', which the ripples scroll with.
    strength: f32,
    // Seconds, wrapped every hour.
    time: f32,
    gust_seed: u32,
    turb_seed: u32,
}

// Rust twin: lithium_core::sway::SwayEmitter (32 bytes): a local wind
// emitter as the sway sees it this frame (sway_field.wgsl sway_gust).
struct SwayEmitter {
    // Centre, absolute level 0 voxel column; radius, level 0 voxels.
    cx: i32,
    cz: i32,
    radius: i32,
    // SWAY_GUST_BLAST, SWAY_GUST_VORTEX or SWAY_GUST_DIRECTIONAL.
    kind: u32,
    // Amplitudes at the full falloff, Q4 voxels.
    blade: i32,
    tree: i32,
    // A directional emitter's unit xz direction, Q12.
    dir_x: i32,
    dir_z: i32,
}

// Rust twin: lithium_core::sway::SwayParams (352 bytes). The foliage
// sway's per-frame inputs (world.wgsl u_sway), all integers so the CPU
// raycast computes the same displacements (sway_field.wgsl, trace.wgsl
// sway_disp).
struct SwayUniform {
    dir_x: i32,
    dir_z: i32,
    gust_scale: u32,
    gust_seed: u32,
    gust_cell_x: i32,
    gust_cell_z: i32,
    gust_frac_x: i32,
    gust_frac_z: i32,
    turb_scale: u32,
    turb_seed: u32,
    turb_seed2: u32,
    phase_seed: u32,
    turb_cell_x: i32,
    turb_cell_z: i32,
    turb_frac_x: i32,
    turb_frac_z: i32,
    tree_phase_scale: u32,
    tree_phase: u32,
    blade_gust: i32,
    blade_turb: i32,
    blade_height_r: i32,
    blade_max: i32,
    tree_gust: i32,
    tree_turb: i32,
    tree_swing: i32,
    tree_height_r: i32,
    tree_max: i32,
    flags: u32,
    blade_height_q6: i32,
    tree_height_q6: i32,
    // 0 linear, 1 quadratic (lithium_core::sway::SwayCurve).
    blade_curve: u32,
    tree_curve: u32,
    // Leaf flutter: amplitude Q4 voxels, phase Q16 turns, the seed of
    // each brick column's phase.
    flutter_amp: i32,
    flutter_phase: u32,
    flutter_seed: u32,
    // The blades' swing: amplitude Q4 voxels, phase Q16 turns, phase
    // noise edge; per brick column phase jitter (Q12 turns, blades low 16
    // bits, trees high 16) and its seed.
    blade_swing: i32,
    blade_phase: u32,
    blade_phase_scale: u32,
    jitter: u32,
    jitter_seed: u32,
    // Grass shimmer: albedo swing (Q12), ramped in between the two
    // distances (centimetres).
    shimmer: i32,
    shimmer_from_cm: u32,
    shimmer_full_cm: u32,
    // Level 1 sway: each class's amplitude gain (Q4, blades low 16 bits,
    // trees high 16) and phase jitter (Q12 turns).
    level1_gain: u32,
    jitter1: u32,
    // The shimmer's phase (Q16 turns) and patch edge (level 0 voxels).
    shimmer_phase: u32,
    shimmer_cell: u32,
    // Level 1's profile heights (Q6 level 0 voxels) and their
    // floor(2^28 / height) (lithium_core::sway::SwayParams).
    blade_height1_q6: i32,
    blade_height1_r: i32,
    tree_height1_q6: i32,
    tree_height1_r: i32,
    // The axis leaves flutter along (lithium_core::sway::SwayParams::
    // flutter_axis): the settings' direction rounded per axis, without
    // the slow cycle's veer.
    flutter_axis_x: i32,
    flutter_axis_z: i32,
    // The live entries of `emitters`.
    emitter_count: u32,
    // Last frame's flutter_phase and flutter_amp (for motion vectors,
    // foliage.wgsl sway_motion).
    flutter_phase_prev: u32,
    flutter_amp_prev: i32,
    emitters: array<SwayEmitter, 4>,
}

// The hash of wind lattice point (x, z) under `seed`: one lowbias32 round
// (Rust twin: lithium_core::wind::lattice_hash). Every wind noise reads
// this lattice: frame.wgsl wind_lattice (top 24 bits), foliage.wgsl
// sway_lattice and sway_flutter below (top 12).
fn wind_hash(seed: u32, x: i32, z: i32) -> u32 {
    var h = seed ^ (bitcast<u32>(x) * 0x9E3779B1u) ^ (bitcast<u32>(z) * 0x85EBCA77u);
    h ^= h >> 16u;
    h *= 0x7FEB352Du;
    h ^= h >> 15u;
    h *= 0x846CA68Bu;
    h ^= h >> 16u;
    return h;
}

// The leaf flutter of level 0 brick column (bx, bz) (absolute level
// bricks): -1, 0 or 1 voxel along sway_flutter_axis (Rust:
// SwayParams::flutter, bit for bit).
fn sway_flutter(p: SwayUniform, bx: i32, bz: i32) -> i32 {
    return sway_flutter_at(p.flutter_amp, p.flutter_phase, p.flutter_seed, bx, bz);
}

// sway_flutter at amplitude `amp` and phase `phase0` (last frame's for
// motion vectors).
fn sway_flutter_at(amp: i32, phase0: u32, seed: u32, bx: i32, bz: i32) -> i32 {
    if (amp == 0) {
        return 0;
    }
    let psi = (wind_hash(seed, bx, bz) >> 20u) << 4u;
    let phase = (phase0 + psi) & 0xFFFFu;
    let tri = abs(i32(phase) - 32768);
    let f = min(tri >> 3u, 4095);
    let f2 = (f * f) >> 12u;
    let osc = 2 * ((f2 * (3 * 4096 - 2 * f)) >> 12u) - 4096;
    return clamp((amp * osc + (1 << 15u)) >> 16u, -1, 1);
}

// The axis leaves flutter along: the prevailing wind rounded per axis
// (Rust: SwayParams::flutter_axis).
fn sway_flutter_axis(p: SwayUniform) -> vec2<i32> {
    return vec2<i32>(p.flutter_axis_x, p.flutter_axis_z);
}

// Rust twin: lithium_render::settings::FrameUniform (320 bytes).
struct FrameUniform {
    sun_dir: vec3<f32>,
    sun_intensity: f32,
    // After the atmosphere, faded as the disc sets (lithium_render::sun).
    sun_color: vec3<f32>,
    // Manual exposure (tonemap.wgsl's ExposureUniform holds the rest).
    exposure: f32,
    output_size: vec2<u32>,
    internal_size: vec2<u32>,
    frame: u32,
    // FRAME_FLAG_* bits.
    flags: u32,
    heatmap_max: f32,
    gi_rays: u32,
    // tan(sun angular radius): shadow ray jitter.
    sun_tan_radius: f32,
    // cos(radius of the drawn sun disc).
    sun_disc_cos: f32,
    temporal_alpha_min: f32,
    atrous_iterations: u32,
    // Sharpening of the upscaling TAA (RenderSettings::taau_sharpen).
    taau_sharpen: f32,
    // Longest bounce ray (metres).
    gi_distance: f32,
    // Pixels per bounce sample per frame: 1, 2 (2x1 blocks) or 4 (2x2).
    gi_interleave: u32,
    debug_view: u32,
    // The wind's global term, offset 96.
    wind: WindUniform,
    // The look's terms, offset 176.
    look: LookUniform,
    // The caustic network's anchor, offset 288.
    caustic: CausticOrigin,
}

// Rust twin: lithium_render::settings::CausticOrigin (32 bytes). The
// render origin in caustic cells, per layer of the network: the whole
// cells (wrapping) and the fraction, so the pattern is fixed to the
// world instead of the render origin, at any distance.
struct CausticOrigin {
    cell_a: vec2<i32>,
    cell_b: vec2<i32>,
    frac_a: vec2<f32>,
    frac_b: vec2<f32>,
}

// Rust twin: lithium_render::settings::LookUniform (128 bytes), the
// look.toml terms the shaders read every frame.
struct LookUniform {
    // Per-voxel value variation (+- fraction) per unit of a material's
    // `variation` (times RenderSettings::color_variation).
    variation_value: f32,
    // Per-voxel hue shift on grass and foliage, likewise.
    variation_hue: f32,
    // How far the horizon's colour reaches down over the planet's ground
    // (sky.wgsl sky_clear).
    horizon_blend: f32,
    // Short-range AO (lighting.wgsl `ao`, ao.wgsl): ray reach in voxels
    // of the surface's level, strength (0: off), rays per pixel, frames
    // the resolve averages at most.
    ao_radius: f32,
    ao_strength: f32,
    ao_rays: u32,
    ao_history: u32,
    // How much of the indirect light keeps its own colour (1: as traced;
    // the rest takes the key light's hue; shade.wgsl).
    shadow_tint: f32,
    // Bloom (bloom.wgsl): exposed threshold and knee width, intensity
    // (0: off), weight of each wider level.
    bloom_threshold: f32,
    bloom_knee: f32,
    bloom_intensity: f32,
    bloom_spread: f32,
    // How much of the haze's colour turns to the sun's hue (sky.wgsl
    // haze_tint).
    haze_tint: f32,
    // Per-cluster hue shift on grass and foliage (material.wgsl), and
    // log2 of the cluster edge in level 0 voxels.
    variation_cluster_hue: f32,
    variation_cluster_shift: u32,
    // Gain on the clear sky as seen, not as light (sky.wgsl sky_radiance;
    // look.toml [haze] sky_view).
    sky_view: f32,
    // Caustics on surfaces under water (caustics.wgsl; look.toml [water]):
    // strength (0: off), cell size in metres, speed; and the camera's
    // depth below a still water surface in metres (0 above water).
    caustics: f32,
    caustic_size: f32,
    caustic_speed: f32,
    water_depth: f32,
    // Glossy surfaces (look.toml [specular]; ggx.wgsl is_glossy,
    // specular.wgsl): the roughness below which an opaque material is
    // glossy (a material at roughness 0 is a mirror).
    specular_max_roughness: f32,
    // Torch flicker amplitude (0: steady) and its clock (the light
    // list's time_s: seconds times the flicker speed): shade.wgsl pulses
    // a flickering emitter's own glow with its light.
    flicker: f32,
    // Stepped light (shade.wgsl stepped_light): 0 off.
    light_levels: u32,
    flicker_time: f32,
    // Longest path a view ray into still water crosses, metres (0: no
    // limit; translucent.wgsl; look.toml [water] depth_cutoff_voxels).
    water_cutoff: f32,
    // Still water's waves (translucent.wgsl; look.toml [water.waves]): a
    // trough's darkening per metre under the flat surface.
    wave_trough: f32,
    // A wave's white water's light over a lit face's (look.toml
    // [water.waves] foam_light).
    wave_foam_light: f32,
    _pad0: f32,
}

// settings::FRAME_FLAG_*
const FRAME_FLAG_ENCODE_SRGB: u32 = 1u;
const FRAME_FLAG_CROSSHAIR: u32 = 2u;
const FRAME_FLAG_GI: u32 = 4u;
const FRAME_FLAG_DENOISE: u32 = 8u;
const FRAME_FLAG_HISTORY_RESET: u32 = 16u;
const FRAME_FLAG_BEAM: u32 = 32u;
const FRAME_FLAG_EMISSIVE_DI: u32 = 128u;
const FRAME_FLAG_FOG: u32 = 256u;
const FRAME_FLAG_SPECULAR: u32 = 512u;
const FRAME_FLAG_TAA: u32 = 1024u;
// Internal frame: the primary pass also writes the lighting checker's
// G-buffer (settings::FRAME_FLAG_LIGHT_CHECKER).
const FRAME_FLAG_LIGHT_CHECKER: u32 = 2048u;
// Lighting frame: the pass image is the lighting checker's (frame.wgsl
// view_pixel; settings::FRAME_FLAG_CHECKER_SPACE).
const FRAME_FLAG_CHECKER_SPACE: u32 = 4096u;
const FRAME_FLAG_TAAU: u32 = 16384u;
const FRAME_FLAG_LIGHT_HALF: u32 = 32768u;
const FRAME_FLAG_DIRECT_FULL: u32 = 131072u;
// The LOD hand-over blend (settings::FRAME_FLAG_LOD_BLEND, trace.wgsl
// trace_lod_cut).
const FRAME_FLAG_LOD_BLEND: u32 = 33554432u;
// The baked emitter light without its bounces (settings::FRAME_FLAG_NO_EMIT_BOUNCE).
const FRAME_FLAG_NO_EMIT_BOUNCE: u32 = 134217728u;
// Added to a pixel's raw AO when it came from its voxel face's light page
// entry (lighting_ao.wgsl): ao.wgsl keeps it as it is, unfiltered, so it
// stays one value a face.
const AO_BAKED: f32 = 2.0;

// settings::BRIGHT_EMISSION: an emitter whose brightest emitted channel is
// at least this many times its brightest albedo channel (a flame: albedo
// 0) is lit by its own light alone.
const BRIGHT_EMISSION: f32 = 16.0;

// Whether material `m` is such a bright emitter (Rust twin:
// lithium_render::settings::bright_emitter).
fn bright_emitter(m: GpuMaterial) -> bool {
    let e = max(m.emission.r, max(m.emission.g, m.emission.b));
    let a = max(m.albedo.r, max(m.albedo.g, m.albedo.b));
    return e > 0.0 && e >= BRIGHT_EMISSION * a;
}

// ---- the spray pass's index word (lithium_render::passes::spray) ----
// Per internal pixel: the winning point's colour slot + 1 in the low
// SPRAY_INDEX_BITS (0 none), then the face's sun share and its sky share
// in SPRAY_SHARE_BITS each (the composite draws sunlit * sun + sky-lit *
// sky). The shares sit above the slot so `atomicMax` on the whole word
// picks a tie the same way every frame.
const SPRAY_INDEX_BITS: u32 = 16u; // spray::INDEX_BITS
const SPRAY_SHARE_BITS: u32 = 8u;  // spray::SHARE_BITS
const SPRAY_INDEX_MASK: u32 = (1u << SPRAY_INDEX_BITS) - 1u;
const SPRAY_SHARE_MAX: f32 = 255.0; // (1 << SPRAY_SHARE_BITS) - 1

// The index word of colour slot `slot` lit by shares `sun` and `sky`
// (0..1).
fn spray_word(slot: u32, sun: f32, sky: f32) -> u32 {
    let s = u32(round(clamp(sun, 0.0, 1.0) * SPRAY_SHARE_MAX));
    let k = u32(round(clamp(sky, 0.0, 1.0) * SPRAY_SHARE_MAX));
    return (slot + 1u) | (s << SPRAY_INDEX_BITS) | (k << (SPRAY_INDEX_BITS + SPRAY_SHARE_BITS));
}

// The sun and sky shares (0..1) of index word `w`.
fn spray_word_shares(w: u32) -> vec2<f32> {
    let m = (1u << SPRAY_SHARE_BITS) - 1u;
    return vec2<f32>(
        f32((w >> SPRAY_INDEX_BITS) & m),
        f32((w >> (SPRAY_INDEX_BITS + SPRAY_SHARE_BITS)) & m),
    ) / SPRAY_SHARE_MAX;
}

// ---- froxel fog (lithium_render::passes::fog) ----
const FOG_SIZE_X: u32 = 160u; // fog::FOG_SIZE.x
const FOG_SIZE_Y: u32 = 90u;  // fog::FOG_SIZE.y
const FOG_SIZE_Z: u32 = 64u;  // fog::FOG_SIZE.z
const FOG_NEAR: f32 = 0.25;   // fog::FOG_NEAR
const FOG_FAR: f32 = 96.0;    // fog::FOG_FAR

// Ray distance of froxel slice coordinate `s` (0 at FOG_NEAR, FOG_SIZE_Z
// at FOG_FAR; exponential).
fn fog_slice_distance(s: f32) -> f32 {
    return FOG_NEAR * pow(FOG_FAR / FOG_NEAR, s / f32(FOG_SIZE_Z));
}

// The slice coordinate of ray distance `t` (inverse of fog_slice_distance).
fn fog_distance_slice(t: f32) -> f32 {
    return f32(FOG_SIZE_Z) * log(max(t, 1e-4) / FOG_NEAR) / log(FOG_FAR / FOG_NEAR);
}

const PI: f32 = 3.14159265;

// Rec. 709 luminance of linear RGB.
fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Edge of a voxel at clipmap level (== lod) `level`, in metres.
fn lod_voxel_size(level: u32) -> f32 {
    return f32(1u << level) / VOXELS_PER_METER;
}

// ---- hashing and random numbers ----

// PCG hash (Jarzynski & Olano 2020).
fn pcg_hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// Face index of an axis-aligned unit normal: axis * 2 + (negative).
fn cache_face(n: vec3<f32>) -> u32 {
    let a = abs(n);
    var axis = 2u;
    var neg = n.z < 0.0;
    if (a.x >= a.y && a.x >= a.z) {
        axis = 0u;
        neg = n.x < 0.0;
    } else if (a.y >= a.z) {
        axis = 1u;
        neg = n.y < 0.0;
    }
    return axis * 2u + select(0u, 1u, neg);
}

fn cache_face_normal(face: u32) -> vec3<f32> {
    var n = vec3<f32>(0.0);
    n[face >> 1u] = select(1.0, -1.0, (face & 1u) != 0u);
    return n;
}

// Hash of three integers (voxel coordinates).
fn hash3i(p: vec3<i32>) -> u32 {
    let u = bitcast<vec3<u32>>(p);
    return pcg_hash(u.x ^ pcg_hash(u.y ^ pcg_hash(u.z)));
}

// ---- torch flicker (presentation) ----

// The flicker's two noise octaves: knots per unit of the flicker clock
// (seconds times RenderSettings::torch_flicker_speed), weights, and the
// gain that gives value noise the swing of the sine pair it replaced
// (Rust twins: lights::clusters::FLICKER_KNOTS, FLICKER_WEIGHTS,
// FLICKER_GAIN). One clock unit holds about one swing.
const FLICKER_KNOTS: vec2<f32> = vec2<f32>(2.0, 5.2);
const FLICKER_WEIGHTS: vec2<f32> = vec2<f32>(0.65, 0.35);
const FLICKER_GAIN: f32 = 1.4;
// The held light's seed (no world voxel has it).
const FLICKER_HELD_SEED: u32 = 0x48454C44u;

// The flicker seed of a torch head whose anchor (world.wgsl
// flicker_anchor) is `a`, or of a 4-voxel cell the seed table misses
// (Rust twin: lights::clusters::flicker_seed).
fn flicker_seed(a: vec3<i32>) -> u32 {
    return hash3i(a);
}

// Knot `i` of the seed's noise, in [-1, 1).
fn flicker_knot(seed: u32, i: u32) -> f32 {
    return f32(pcg_hash(seed ^ pcg_hash(i)) >> 8u) / 8388608.0 - 1.0;
}

// Smooth value noise of the seed at `x` knots.
fn flicker_octave(seed: u32, x: f32) -> f32 {
    let c = floor(x);
    let f = x - c;
    let i = u32(max(c, 0.0));
    return mix(flicker_knot(seed, i), flicker_knot(seed, i + 1u), f * f * (3.0 - 2.0 * f));
}

// The flicker gain of seed `seed` at flicker clock `t` and amplitude
// `amp`: two octaves of value noise around 1, so a torch wavers slowly
// without a regular beat and nearby torches stay out of step. Rust twin:
// lights::clusters::flicker_wave.
fn flicker_wave(seed: u32, t: f32, amp: f32) -> f32 {
    if (amp <= 0.0) {
        return 1.0;
    }
    let n = FLICKER_WEIGHTS.x * flicker_octave(seed, t * FLICKER_KNOTS.x)
        + FLICKER_WEIGHTS.y * flicker_octave(seed ^ 0x9E3779B9u, t * FLICKER_KNOTS.y);
    return 1.0 + amp * FLICKER_GAIN * n;
}

// ---- octahedral normal encoding ----

fn oct_wrap(v: vec2<f32>) -> vec2<f32> {
    let s = select(vec2<f32>(-1.0), vec2<f32>(1.0), v >= vec2<f32>(0.0));
    return (1.0 - abs(v.yx)) * s;
}

// Unit vector -> [0, 1]^2.
fn oct_encode(n: vec3<f32>) -> vec2<f32> {
    var p = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
    if (n.z < 0.0) {
        p = oct_wrap(p);
    }
    return p * 0.5 + 0.5;
}

// [0, 1]^2 -> unit vector.
fn oct_decode(e: vec2<f32>) -> vec3<f32> {
    let f = e * 2.0 - 1.0;
    var n = vec3<f32>(f.x, f.y, 1.0 - abs(f.x) - abs(f.y));
    let t = clamp(-n.z, 0.0, 1.0);
    n.x += select(t, -t, n.x >= 0.0);
    n.y += select(t, -t, n.y >= 0.0);
    return normalize(n);
}

// The unit normal of a G-buffer texel (normal_material.xy). World voxel
// normals are axis aligned: rounding removes the encoding error exactly.
// Object normals are turned with their object and are kept as decoded
// (one within 2.5 degrees of an axis snaps to it).
fn gbuffer_normal_decode(e: vec2<u32>) -> vec3<f32> {
    let n = oct_decode(vec2<f32>(e) / 65535.0);
    let a = abs(n);
    return select(n, round(n), max(a.x, max(a.y, a.z)) > 0.999);
}

// Orthonormal basis around unit `n` (Duff et al. 2017).
fn basis(n: vec3<f32>) -> mat3x3<f32> {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3<f32>(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let bt = vec3<f32>(b, s + n.y * n.y * a, -n.y);
    return mat3x3<f32>(t, bt, n);
}

// ---- the held view (view_model.wgsl) ----

// Posed models drawn per frame at most
// (lithium_render::view_model::MAX_VIEW_MODEL_DRAWS).
const VIEW_MODEL_MAX_DRAWS: u32 = 2u;
// Largest edge of a model's grid, voxels; the grid walk takes at most
// three times this many steps (lithium_render::view_model::MAX_VIEW_MODEL_EDGE).
const VIEW_MODEL_MAX_EDGE: u32 = 64u;
