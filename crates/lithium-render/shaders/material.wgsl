// material.wgsl: surface albedo with per-voxel colour variation (ARCHITECTURE
// §4.6). Shared by the primary pass (G-buffer albedo) and the lighting
// pass (albedo at bounce hits) so both see the same colour. No world
// structure knowledge: a material id, a voxel coordinate and its level.

#include "world.wgsl"
#include "frame.wgsl"

// Albedo of `material` at absolute level voxel `voxel` of clipmap level
// `level`. The variation hashes the level 0 voxel at the voxel's min
// corner, so a coarse voxel takes the colour of one of the fine voxels it
// covers and the pattern does not reshuffle at LOD transitions.
fn surface_albedo(material: u32, voxel: vec3<i32>, level: u32) -> vec3<f32> {
    let m = materials[material];
    let h = hash3i(voxel << vec3<u32>(level));
    let r1 = f32(h & 0xFFFFu) / 65535.0 * 2.0 - 1.0;
    let r2 = f32(h >> 16u) / 65535.0 * 2.0 - 1.0;
    // look.toml [variation], per unit of the material's.
    var a = m.albedo * (1.0 + u_frame.look.variation_value * m.variation * r1);
    // Foliage and plant-coloured ground (FLAG_HUE_SHIFT) shift hue.
    if ((m.flags & (FLAG_FOLIAGE | FLAG_HUE_SHIFT)) != 0u) {
        var s = u_frame.look.variation_hue * m.variation * r2;
        if (u_frame.look.variation_cluster_hue > 0.0) {
            // One shift per cluster of voxels: clumps and leaf clusters
            // read as objects of their own hue.
            let c = (voxel << vec3<u32>(level)) >> vec3<u32>(u_frame.look.variation_cluster_shift);
            let hc = hash3i(c ^ vec3<i32>(0x2C9F, 0x51D3, 0x1B87));
            s += u_frame.look.variation_cluster_hue * (f32(hc & 0xFFFFu) / 65535.0 * 2.0 - 1.0);
        }
        a *= vec3<f32>(1.0 + s, 1.0, 1.0 - s);
    }
    return clamp(a, vec3<f32>(0.0), vec3<f32>(1.0));
}

// ---- wear cracks (destruction.md "Hits to break") ----

// Darkest a crack line gets, and how much a fully worn voxel darkens
// between its cracks.
const WEAR_CRACK_DARK: f32 = 0.3;
const WEAR_DIM: f32 = 0.15;
// Crack line half-width, in voxels.
const WEAR_CRACK_HALF_WIDTH: f32 = 0.045;
// Chip cells a face side, and the share of them a voxel worn to its
// toughness has chipped.
const WEAR_CHIP_CELLS: f32 = 4.0;
const WEAR_CHIP_SHARE: f32 = 0.6;

// `albedo` of a voxel of wear value `value` (Rust: destruct::wear_value:
// its share of its toughness 0..255, and the style bit) seen at `p`, its
// face point in the voxel (each axis 0..1), on the face of normal `n`,
// over a slight darkening. Solid materials crack: up to three hashed
// lines across the face, each appearing at a third of the share and
// growing with it. Loose ones (WEAR_SPECKLE) chip: hashed face cells
// darken as the share grows.
fn wear_albedo(albedo: vec3<f32>, value: u32, voxel: vec3<i32>, p: vec3<f32>, n: vec3<i32>) -> vec3<f32> {
    let s = f32(value & 0xFFu) / 255.0;
    var uv = p.xy;
    if (n.x != 0) {
        uv = p.zy;
    } else if (n.y != 0) {
        uv = p.xz;
    }
    var crack = 0.0;
    let base = hash3i(voxel ^ vec3<i32>(0x4F1B, 0x2D63, 0x7A95));
    if ((value & WEAR_SPECKLE) != 0u) {
        let cell = vec2<u32>(min(floor(uv * WEAR_CHIP_CELLS), vec2<f32>(WEAR_CHIP_CELLS - 1.0)));
        let face = u32(n.x + 1) + 3u * u32(n.y + 1) + 9u * u32(n.z + 1);
        let h = pcg_hash(base ^ (cell.x + cell.y * 16u + face * 256u));
        if (f32(h & 0xFFFFu) / 65535.0 < s * WEAR_CHIP_SHARE) {
            crack = 1.0;
        }
        return albedo * (1.0 - WEAR_DIM * s) * mix(1.0, WEAR_CRACK_DARK, crack);
    }
    for (var k = 0u; k < WEAR_STAGES; k++) {
        let show = s * f32(WEAR_STAGES) - f32(k);
        if (show <= 0.0) {
            break;
        }
        let h = pcg_hash(base + k * 0x9E3779B9u);
        let c = vec2<f32>(f32(h & 0xFFu), f32((h >> 8u) & 0xFFu)) / 255.0;
        let a = f32((h >> 16u) & 0xFFu) / 255.0 * 3.14159265;
        let d = vec2<f32>(cos(a), sin(a));
        let rel = uv - c;
        let along = abs(dot(rel, d));
        let across = abs(dot(rel, vec2<f32>(-d.y, d.x)));
        // The line reaches further from its point as the share grows.
        let reach = 0.25 + 0.75 * min(show, 1.0);
        if (along < reach && across < WEAR_CRACK_HALF_WIDTH) {
            crack = max(crack, 1.0 - across / WEAR_CRACK_HALF_WIDTH);
        }
    }
    return albedo * (1.0 - WEAR_DIM * s) * mix(1.0, WEAR_CRACK_DARK, crack);
}

// ---- shading wind (wind-math §7) ----

// Albedo change at full wind weight and full gust (+-), per unit of
// WindUniform.shading.
const WIND_ALBEDO: f32 = 0.25;
// Wind weight 1 at this height above the ground, level 0 voxels (0.5 m).
const WIND_FULL_HEIGHT: f32 = 8.0;
// Weight of foliage that is not a blade (leaves: a canopy moves as one).
const WIND_CANOPY_WEIGHT: f32 = 0.5;
// Level 0 voxels of ground search below a foliage hit (MAX_BLADE + 3).
const WIND_SEARCH_VOXELS: u32 = 16u;

// Whether shading wind affects material `m` (foliage: blades, flowers, leaves).
fn wind_shades(m: u32) -> bool {
    return u_frame.wind.shading > 0.0 && (materials[m].flags & FLAG_FOLIAGE) != 0u;
}

// Ground search length at clipmap level `level`, in level voxels.
fn wind_search_steps(level: u32) -> u32 {
    return max(WIND_SEARCH_VOXELS >> min(level, 4u), 2u);
}

// Wind weight in [0, 1] of a blade voxel (materials flagged
// FLAG_BLADE) `clearance` level voxels above the ground at `level`: 0 at
// the foot, 1 from 0.5 m up (and where no ground is in reach). Other
// foliage (leaves) takes WIND_CANOPY_WEIGHT.
fn wind_weight(clearance: u32, level: u32) -> f32 {
    return clamp(f32(clearance << level) / WIND_FULL_HEIGHT, 0.0, 1.0);
}

// Foliage albedo in the wind: brighter where a gust bends the blades
// (their paler sides show), darker in a lull; tips move, feet do not.
// Composite multiplies albedo after denoising, so this never lags.
fn wind_albedo(a: vec3<f32>, voxel0: vec3<i32>, weight: f32) -> vec3<f32> {
    let g = wind_gust(voxel0.xz);
    return clamp(a * (1.0 + WIND_ALBEDO * u_frame.wind.shading * weight * g), vec3<f32>(0.0), vec3<f32>(1.0));
}
