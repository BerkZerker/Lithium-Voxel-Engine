//! The secondary-ray part of `--trace-report`: what the lighting pass's
//! rays cost, measured with the CPU tracer on every pixel of the view. For
//! each surface pixel it traces the sun shadow ray (entry `main` of
//! `lighting_direct.wgsl`) and the diffuse bounce (entry `bounce`,
//! `lighting_bounce.wgsl`); from each world bounce hit it traces the hit's
//! short sun ray (the bounce's own, 32 m) and a 32 m bounce standing in for
//! a light page sample's (entry `cache_update`). Each ray is LOD-stepped
//! like `trace_secondary` in `secondary.wgsl` and crosses
//! translucent voxels like the lighting pipelines do.
//!
//! Printed per ray type: iterations per ray, the share of steps per LOD
//! segment, the share of rays that end outside the level 0 window, and a
//! SIMT efficiency estimate from the iteration spread: for warps of 32
//! threads (8x4 pixels of an 8x8 workgroup; page samples in queue order,
//! which follows no screen order, so random), the sum of the lanes' iterations over
//! 32 times the slowest lane's. A warp runs as long as its slowest lane.
//!
//! Approximations: the sun ray aims at the disc's centre (the GPU jitters
//! it inside the 0.5 degree disc), bounce directions come from a hash
//! instead of the blue-noise sequence, and every bounce hit stands in for a
//! light page entry (the GPU samples the entries due, up to
//! `light_refresh` a frame). The GPU also ends each level's walk above the
//! level's highest non-empty chunk row for upward rays (`solid_top_m`);
//! the report applies the same clip per segment, from the CPU tables.

use glam::{UVec2, Vec3};
use lithium_core::raycast::TraceSkips;
use lithium_core::{ChunkRef, Ray, World};
use lithium_render::Camera;
use lithium_render::RenderSettings;
use rayon::prelude::*;

use super::summary;

/// `SPAWN_OFFSET_VOXELS` (secondary.wgsl): rays start this many voxels of
/// the hit level off the surface.
const SPAWN_OFFSET_VOXELS: f32 = 0.02;
/// `SUN_SEGMENT_VOXELS` (secondary.wgsl).
const SUN_SEGMENT_VOXELS: f32 = 8.0;
/// `BOUNCE_SEGMENT_VOXELS` (secondary.wgsl).
const BOUNCE_SEGMENT_VOXELS: f32 = 4.0;
/// `BOUNCE_SHADOW_SEGMENT_VOXELS` and `BOUNCE_SHADOW_DISTANCE`
/// (lighting.wgsl): the sun ray at a bounce hit.
const BOUNCE_SHADOW_SEGMENT_VOXELS: f32 = 4.0;
const BOUNCE_SHADOW_DISTANCE: f32 = 32.0;
/// `CACHE_BOUNCE_DISTANCE` (lighting.wgsl).
const CACHE_BOUNCE_DISTANCE: f32 = 32.0;
/// `LEVEL_SWITCH_EPS_VOXELS` (common.wgsl), for the solid-top clip.
const EPS_VOXELS: f32 = 1e-3;
/// Lanes of a warp (NVIDIA; Apple SIMD-groups are 32 wide too).
const WARP: usize = 32;
/// Segments reported separately (the rest are summed into the last).
const SEGMENTS: usize = 4;

/// One LOD-stepped ray's cost.
#[derive(Clone, Copy, Default)]
struct RayCost {
    iterations: u32,
    /// Iterations per segment (the last entry holds the rest).
    per_segment: [u32; SEGMENTS],
    /// Whether the ray ended outside the level 0 window.
    left_level0: bool,
    /// Whether it crossed a translucent voxel (the lighting pass defers
    /// such rays to its `TRACE_TRANSLUCENT` entries).
    crossed: bool,
    /// The world hit, if any: point and normal.
    hit: Option<(Vec3, Vec3, u8)>,
}

/// Per-pixel result: the sun and bounce rays (`None` for sky and
/// translucent pixels), and the two rays from the bounce hit.
#[derive(Clone, Copy, Default)]
struct PixelRays {
    /// A translucent surface (lit whole by the lighting pass's deferred
    /// `main`).
    translucent: bool,
    sun: Option<RayCost>,
    bounce: Option<RayCost>,
    hit_sun: Option<RayCost>,
    page_bounce: Option<RayCost>,
}

/// The tracer state shared by every ray.
struct Tracer<'a> {
    world: &'a World,
    /// Absolute height (metres) where each level's walk ends for upward
    /// rays: one past its highest non-empty chunk row, plus the switch
    /// epsilon (`LevelInfo::solid_top_m`).
    tops: Vec<f32>,
}

impl Tracer<'_> {
    /// `trace_secondary_world` (secondary.wgsl) on the CPU, with the
    /// GPU's solid-top clip per segment.
    fn trace(
        &self,
        origin: Vec3,
        dir: Vec3,
        t_max: f32,
        level: usize,
        segment_voxels: f32,
    ) -> RayCost {
        let w = self.world;
        let coarsest = w.levels.len() - 1;
        let mut seg = segment_voxels * w.levels[level].voxel_size_m();
        let mut t0 = 0.0f32;
        let mut l = level;
        let mut cost = RayCost::default();
        let ray = Ray::new(origin, dir);
        let skips = TraceSkips::THROUGH;
        let mut k = 0;
        let end = loop {
            let t1 = if l >= coarsest {
                t_max
            } else {
                (t0 + seg).min(t_max)
            };
            // Upward rays: nothing to hit above every level's solid top
            // from this segment's level on.
            let mut t_end = t1;
            if dir.y > 0.0 {
                let top = self.tops[l..].iter().copied().fold(f32::MIN, f32::max);
                t_end = t1.min((top - origin.y) / dir.y);
            }
            if t_end > t0 {
                let r = w.trace_skipping(ray, t0, t_end, l, skips);
                cost.iterations += r.iterations;
                cost.per_segment[k.min(SEGMENTS - 1)] += r.iterations;
                cost.crossed |= r.transmission.translucent_t > 0.0;
                if let Some(h) = r.hit {
                    let p = ray.at(h.t);
                    cost.hit = Some((p, w.hit_normal(&h), h.level));
                    break p;
                }
            }
            if t1 >= t_max {
                break ray.at(t_max.min(1.0e6));
            }
            t0 = t1;
            seg *= 2.0;
            l += 1;
            k += 1;
        };
        let l0 = &w.levels[0];
        cost.left_level0 = end.cmplt(l0.window_min_m()).any() || end.cmpge(l0.window_max_m()).any();
        cost
    }
}

/// Highest non-empty chunk row of each level, as an absolute height
/// (`gpu_world::solid_top_row`, plus the switch epsilon).
fn solid_tops(world: &World) -> Vec<f32> {
    world
        .levels
        .iter()
        .map(|level| {
            let d = level.dims.as_ivec3();
            let (row, plane) = (d.x as usize, (d.x * d.y) as usize);
            let top = (level.origin.y..level.origin.y + d.y)
                .rev()
                .find(|&y| {
                    let sy = y.rem_euclid(d.y) as usize;
                    (0..d.z as usize).any(|z| {
                        let start = sy * row + z * plane;
                        level.table[start..start + row]
                            .iter()
                            .any(|r| *r != ChunkRef::EMPTY)
                    })
                })
                .map_or(level.origin.y, |y| y + 1);
            top as f32 * level.chunk_size_m() + EPS_VOXELS * level.voxel_size_m()
        })
        .collect()
}

/// A hash to [0, 1)^2 (stands in for the GPU's blue noise).
fn unit2(a: u32, b: u32) -> (f32, f32) {
    let h = |mut x: u32| {
        x = x.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        let w = ((x >> ((x >> 28) + 4)) ^ x).wrapping_mul(277_803_737);
        (w >> 22) ^ w
    };
    let x = h(a ^ h(b));
    let y = h(x);
    (
        (x >> 8) as f32 / 16_777_216.0,
        (y >> 8) as f32 / 16_777_216.0,
    )
}

/// Cosine-weighted direction around `n` (lighting.wgsl `cosine_sample`).
fn cosine_sample(n: Vec3, (u, v): (f32, f32)) -> Vec3 {
    let (b0, b1) = n.any_orthonormal_pair();
    let r = u.sqrt();
    let phi = std::f32::consts::TAU * v;
    (b0 * (r * phi.cos()) + b1 * (r * phi.sin()) + n * (1.0 - u).max(0.0).sqrt()).normalize()
}

/// Trace the lighting rays of every pixel of `camera` at `size` and print
/// their cost.
pub(super) fn print(world: &World, camera: &Camera, size: UVec2, settings: &RenderSettings) {
    let tracer = Tracer {
        world,
        tops: solid_tops(world),
    };
    let origin = camera.position.as_vec3();
    // The key light the frame traces towards (the sun, or the moon).
    let lights = lithium_render::sun::SkyLights::new(settings, world.clock.hour());
    let sun_dir = lights.key_dir.normalize();
    let sun_on = settings.sun_intensity > 0.0 && sun_dir.y > -1.0;
    let gi_distance = settings.gi_distance;
    let start = std::time::Instant::now();
    let rows: Vec<u32> = (0..size.y).collect();
    let pixels: Vec<Vec<PixelRays>> = rows
        .par_iter()
        .map(|&py| {
            (0..size.x)
                .map(|px| {
                    let pixel = UVec2::new(px, py);
                    let ray = Ray::new(origin, camera.pixel_dir(pixel, size));
                    let r = world.trace_skipping(ray, 0.0, f32::INFINITY, 0, TraceSkips::DEFAULT);
                    let Some(h) = r.hit else {
                        return PixelRays::default();
                    };
                    if h.object.is_none() && world.materials.is_translucent(h.material) {
                        return PixelRays {
                            translucent: true,
                            ..PixelRays::default()
                        };
                    }
                    let n = world.hit_normal(&h);
                    let level = h.level as usize;
                    let spawn = SPAWN_OFFSET_VOXELS * world.levels[level].voxel_size_m();
                    let o = ray.at(h.t) + n * spawn;
                    let sun = (sun_on && n.dot(sun_dir) > 0.0).then(|| {
                        tracer.trace(o, sun_dir, f32::INFINITY, level, SUN_SEGMENT_VOXELS)
                    });
                    let d = cosine_sample(n, unit2(px, py));
                    let bounce = tracer.trace(o, d, gi_distance, level, BOUNCE_SEGMENT_VOXELS);
                    let (mut hit_sun, mut page_bounce) = (None, None);
                    if let Some((p, hn, hl)) = bounce.hit {
                        let hl = hl as usize;
                        let o2 = p + hn * (SPAWN_OFFSET_VOXELS * world.levels[hl].voxel_size_m());
                        if sun_on && hn.dot(sun_dir) > 0.0 {
                            hit_sun = Some(tracer.trace(
                                o2,
                                sun_dir,
                                BOUNCE_SHADOW_DISTANCE,
                                hl,
                                BOUNCE_SHADOW_SEGMENT_VOXELS,
                            ));
                        }
                        let d2 = cosine_sample(hn, unit2(px ^ 0x9E37, py ^ 0x79B9));
                        page_bounce = Some(tracer.trace(
                            o2,
                            d2,
                            CACHE_BOUNCE_DISTANCE,
                            hl,
                            BOUNCE_SEGMENT_VOXELS,
                        ));
                    }
                    PixelRays {
                        translucent: false,
                        sun,
                        bounce: Some(bounce),
                        hit_sun,
                        page_bounce,
                    }
                })
                .collect()
        })
        .collect();
    println!(
        "lighting rays ({}x{}, every pixel, CPU tracer, {:.1} s):",
        size.x,
        size.y,
        start.elapsed().as_secs_f32()
    );
    let translucent = pixels.iter().flatten().filter(|p| p.translucent).count();
    println!(
        "  translucent pixels {:.1} % of the view",
        100.0 * translucent as f64 / (size.x as f64 * size.y as f64)
    );
    type Pick = fn(&PixelRays) -> Option<RayCost>;
    let kinds: [(&str, Pick, bool); 4] = [
        ("sun (main)", |p| p.sun, true),
        ("bounce", |p| p.bounce, true),
        ("bounce hit sun", |p| p.hit_sun, true),
        ("page bounce", |p| p.page_bounce, false),
    ];
    for (name, pick, per_pixel) in kinds {
        let rays: Vec<RayCost> = pixels.iter().flatten().filter_map(pick).collect();
        let its: Vec<u32> = rays.iter().map(|r| r.iterations).collect();
        println!("  {name:14}{}", summary(&its));
        if rays.is_empty() {
            continue;
        }
        let total: u64 = its.iter().map(|&i| i as u64).sum::<u64>().max(1);
        let mut seg = [0u64; SEGMENTS];
        for r in &rays {
            for (s, &v) in seg.iter_mut().zip(&r.per_segment) {
                *s += v as u64;
            }
        }
        let left = rays.iter().filter(|r| r.left_level0).count();
        let hits = rays.iter().filter(|r| r.hit.is_some()).count();
        let crossed = rays.iter().filter(|r| r.crossed).count();
        let pct = |v: u64| 100.0 * v as f64 / total as f64;
        let share = |n: usize| 100.0 * n as f64 / rays.len() as f64;
        println!(
            "      steps per segment {:.0} / {:.0} / {:.0} / {:.0} %, hit {:.0} %, end outside level 0 {:.0} %, cross translucent {:.1} %",
            pct(seg[0]),
            pct(seg[1]),
            pct(seg[2]),
            pct(seg[3]),
            share(hits),
            share(left),
            share(crossed)
        );
        let eff = if per_pixel {
            warp_efficiency_screen(&pixels, size, pick)
        } else {
            warp_efficiency_random(&its)
        };
        println!("      SIMT efficiency {:.0} %", 100.0 * eff);
    }
}

/// Lane-time efficiency over 8x4-pixel warps of 8x8 workgroups: sum of
/// iterations over 32 times each warp's maximum (lanes without the ray
/// count as idle).
fn warp_efficiency_screen(
    pixels: &[Vec<PixelRays>],
    size: UVec2,
    pick: fn(&PixelRays) -> Option<RayCost>,
) -> f64 {
    let (mut busy, mut span) = (0u64, 0u64);
    for wy in (0..size.y).step_by(4) {
        for wx in (0..size.x).step_by(8) {
            let mut max = 0u32;
            let mut sum = 0u64;
            for y in wy..(wy + 4).min(size.y) {
                for x in wx..(wx + 8).min(size.x) {
                    let i = pick(&pixels[y as usize][x as usize]).map_or(0, |r| r.iterations);
                    max = max.max(i);
                    sum += i as u64;
                }
            }
            busy += sum;
            span += WARP as u64 * max as u64;
        }
    }
    busy as f64 / span.max(1) as f64
}

/// The same over warps of 32 rays in a hashed order (the page sample
/// queue).
fn warp_efficiency_random(its: &[u32]) -> f64 {
    let mut order: Vec<(u32, u32)> = its
        .iter()
        .enumerate()
        .map(|(i, &v)| (unit2(i as u32, 7).0.to_bits(), v))
        .collect();
    order.sort_unstable();
    let (mut busy, mut span) = (0u64, 0u64);
    for w in order.chunks(WARP) {
        busy += w.iter().map(|&(_, v)| v as u64).sum::<u64>();
        span += WARP as u64 * w.iter().map(|&(_, v)| v).max().unwrap_or(0) as u64;
    }
    busy as f64 / span.max(1) as f64
}
