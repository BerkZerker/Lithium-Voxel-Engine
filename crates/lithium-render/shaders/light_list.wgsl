// light_list.wgsl: the emissive light list's structures and the light
// samples drawn from it (ReSTIR DI in emissive.wgsl; emitters in the fog
// in fog_emissive.wgsl). The includer declares `u_lights: LightParams`,
// `lights` and `materials`; no bindings here.

// Rust twin: lithium_render::lights::GpuLight (16 bytes).
struct GpuLight {
    voxel: vec3<i32>,
    // Material (bits 0..8), open faces (bits 8..14: +X, -X, +Y, -Y, +Z, -Z).
    packed: u32,
}

// A cluster of lights near the camera or a dynamic object (Rust twin:
// lithium_render::lights::GpuCluster, 32 bytes): a torch's head or the
// emitters of an 8-voxel cube, for the baked light's per-torch flicker and
// the dynamic objects' shadows (emissive.wgsl baked_emitters).
struct LightCluster {
    // Power-weighted centre, render-relative metres.
    centre: vec3<f32>,
    // Luminance times open face area over 4: its light on a facing
    // surface 1 m away, in the units of contribution() (a face's baked
    // light is its sum over pi).
    power: f32,
    // This frame's flicker (1: steady).
    gain: f32,
    // Metres from its centre to its farthest voxel corner.
    extent: f32,
    // CLUSTER_FLICKER, CLUSTER_FLAME.
    flags: u32,
    _pad: u32,
}

// LightCluster.flags: its flicker blends into the baked light near it;
// it is a flame (its light comes from flame_glow past its voxels).
const CLUSTER_FLICKER: u32 = 1u;
const CLUSTER_FLAME: u32 = 2u;
// Most clusters and (cluster, object) pairs a frame (Rust twins:
// lights::MAX_CLUSTERS, lights::MAX_PAIRS).
const MAX_CLUSTERS: u32 = 32u;
const MAX_PAIRS: u32 = 64u;
// Slots probed for a cell of the flicker seed table (Rust twin:
// lights::clusters::FLICKER_PROBES).
const FLICKER_PROBES: u32 = 8u;

// Rust twin: lithium_render::passes::emissive::LightParams (1376 bytes).
struct LightParams {
    count: u32,
    subsets: u32,
    subset_size: u32,
    candidates: u32,
    // Sum of emissive luminance times open faces (the held light's
    // included, in the same face units).
    total_power: f32,
    // Area of a level 0 voxel face (m^2).
    face_area: f32,
    // The flicker's clock: presentation seconds times the flicker speed
    // (wrapped at an hour).
    time_s: f32,
    // The held torch light's material (0: none): a cube of held_size
    // metres at held_pos (render-relative), drawn as light index `count`
    // with all six faces open.
    held_material: u32,
    held_pos: vec3<f32>,
    held_size: f32,
    // Share of presampled lights that are the held light.
    held_share: f32,
    // Amplitude of FLAG_FLICKER lights' flicker.
    flicker: f32,
    // Metres beyond which the held light lights nothing.
    held_range: f32,
    // How far past its voxels a FLAG_FLAME light comes from, level 0
    // voxels (the flame's tongues).
    flame_glow: f32,
    // Metres at which a list light's light on surfaces has faded to
    // nothing (0: no limit; look.toml [emitters] range).
    range: f32,
    // The live list's first index in the lights and draw buffers (they
    // hold two lists, the other being built).
    light_base: u32,
    // The live list's sum of draw weights.
    draw_total: f32,
    // The flicker seed table's first entry in `lights` (after both
    // lists) and its slots minus one (0: no table yet).
    flicker_base: u32,
    flicker_mask: u32,
    // Clusters and (cluster, object) pairs this frame.
    cluster_count: u32,
    pair_count: u32,
    _pad0: u32,
    clusters: array<LightCluster, MAX_CLUSTERS>,
    // Four pairs a vector: cluster index (bits 0..16), object index
    // (bits 16..32).
    pairs: array<vec4<u32>, 16>,
}

// The voxel of a held-light sample (no world voxel has it).
const HELD_VOXEL: i32 = -2147483647 - 1;

fn rand(state: ptr<function, u32>) -> f32 {
    *state = pcg_hash(*state);
    return f32(*state >> 8u) / 16777216.0;
}

fn face_normal_of(face: u32) -> vec3<f32> {
    let axis = face >> 1u;
    let s = select(1.0, -1.0, (face & 1u) != 0u);
    return vec3<f32>(f32(axis == 0u), f32(axis == 1u), f32(axis == 2u)) * s;
}

// A sample on a light: its absolute level 0 voxel, material, face and
// (u, v) on the face (a flame: depth slot and (u, v) inside the voxel).
struct LightSample {
    voxel: vec3<i32>,
    material: u32,
    face: u32,
    uv: vec2<f32>,
}

// The render-relative point of sample `s`, and whether its voxel is in
// the level 0 window.
struct LightPoint {
    p: vec3<f32>,
    n: vec3<f32>,
    ok: bool,
}

// The inverse source pdf (area measure) of a point drawn on list light
// `light` picked with probability `p`: a face of its open ones, then a
// point on it. The list's draw weighs power and nearness to the camera
// (lights::near); `p` is the light's draw probability (a subset entry's,
// or emissive.wgsl's light_prob) times the list's share of the draw.
fn light_inv_pdf(light: GpuLight, p: f32) -> f32 {
    let faces = f32(countOneBits((light.packed >> 8u) & 63u));
    return faces * u_lights.face_area / max(p, 1e-30);
}

// Whether light sample `s` is a flame (a glowing volume).
fn is_flame(s: LightSample) -> bool {
    return (materials[s.material].flags & FLAG_FLAME) != 0u;
}

// A flame sample's point relative to its voxel's min corner, in voxels:
// (u, v) and the centre of its depth slot across the voxel grown by
// flame_glow on every side; slot LIGHT_CENTRE_SLOT is the middle
// (light_centred).
fn flame_local(s: LightSample) -> vec3<f32> {
    let unit = vec3<f32>(s.uv, select((f32(s.face) + 0.5) / 8.0, 0.5, s.face >= LIGHT_CENTRE_SLOT));
    return vec3<f32>(0.5) + (unit - 0.5) * (1.0 + 2.0 * u_lights.flame_glow);
}

// A flame's depth slot past the eight a sample draws: its middle.
const LIGHT_CENTRE_SLOT: u32 = 8u;

// Sample `s` moved to its light's centre: a flame's middle, or the centre
// of a face light's face. The light pages' emitter samples aim there, so
// a face's baked torch light is lit or shadowed whole: hard, voxel-snapped
// shadows matching the sun's.
fn light_centred(s: LightSample) -> LightSample {
    var c = s;
    c.uv = vec2<f32>(0.5);
    if (is_flame(s)) {
        c.face = LIGHT_CENTRE_SLOT;
    }
    return c;
}

fn light_point(s: LightSample) -> LightPoint {
    var out: LightPoint;
    if (s.voxel.x == HELD_VOXEL && is_flame(s)) {
        out.ok = u_lights.held_material != 0u;
        out.n = vec3<f32>(0.0);
        out.p = u_lights.held_pos + (vec3<f32>(s.uv, (f32(s.face) + 0.5) / 8.0) - 0.5) * u_lights.held_size;
        return out;
    }
    if (s.voxel.x == HELD_VOXEL) {
        // The held light: a cube around held_pos, wherever the camera
        // carried it this frame (temporal reuse never ghosts it).
        out.ok = u_lights.held_material != 0u;
        out.n = face_normal_of(s.face);
        let hb = basis(out.n);
        let hl = 0.5 * out.n + hb[0] * (s.uv.x - 0.5) + hb[1] * (s.uv.y - 0.5);
        out.p = u_lights.held_pos + hl * u_lights.held_size;
        return out;
    }
    let lv = u_world.levels[0];
    let rel = s.voxel - lv.origin_chunk * CHUNK_SIZE;
    let size = vec3<i32>(lv.dims) * CHUNK_SIZE;
    out.ok = all(rel >= vec3<i32>(0)) && all(rel < size);
    if (is_flame(s)) {
        out.n = vec3<f32>(0.0);
        out.p = lv.base_rel_m + (vec3<f32>(rel) + flame_local(s)) / lv.voxels_per_m;
        return out;
    }
    out.n = face_normal_of(s.face);
    let b = basis(out.n);
    let local = vec3<f32>(0.5) + 0.5 * out.n + b[0] * (s.uv.x - 0.5) + b[1] * (s.uv.y - 0.5);
    out.p = lv.base_rel_m + (vec3<f32>(rel) + local) / lv.voxels_per_m;
    return out;
}

// The flicker seed of the torch whose head holds 4-voxel level 0 cell
// `cell`: the CPU's table (lights::clusters, its anchor's seed), probed
// from the cell's hash; a cell it misses takes its own.
fn flicker_seed_of_cell(cell: vec3<i32>) -> u32 {
    let h = hash3i(cell);
    if (u_lights.flicker_mask != 0u) {
        for (var p = 0u; p < FLICKER_PROBES; p++) {
            let e = lights[u_lights.flicker_base + ((h + p) & u_lights.flicker_mask)];
            let c = e.voxel;
            if (all(c == cell)) {
                return e.packed;
            }
            if (c.x == HELD_VOXEL) {
                break;
            }
        }
    }
    return h;
}

// The flicker of a FLAG_FLICKER light (torches; presentation;
// common.wgsl flicker_wave): its torch's seed, a fixed one for the held
// light.
fn flicker(s: LightSample) -> f32 {
    if (s.voxel.x == HELD_VOXEL) {
        return flicker_wave(FLICKER_HELD_SEED, u_lights.time_s, u_lights.flicker);
    }
    return flicker_wave(flicker_seed_of_cell(s.voxel >> vec3<u32>(2u)), u_lights.time_s, u_lights.flicker);
}

// The flicker of the lights in 4-voxel level 0 cell `cell` (a face whose
// baked light comes from torches it cannot all see applies its dominant
// emitter's, emissive.wgsl).
fn flicker_cell(cell: vec3<i32>) -> f32 {
    return flicker_wave(flicker_seed_of_cell(cell), u_lights.time_s, u_lights.flicker);
}

// Whether shadow ray hit `h` towards sample `s` is blocked: any hit,
// except a flame's ray reaching flame voxels (the flame's own volume).
fn light_blocked(s: LightSample, h: Hit) -> bool {
    return h.hit && !(is_flame(s) && (materials[h.material].flags & FLAG_FLAME) != 0u);
}
