//! Tracing through translucent voxels: hits behind water and glass
//! against a brute-force stepper, the path length and optical depth,
//! uniform translucent cells crossed whole, and the exact skips with the
//! translucent flag.

use glam::{IVec3, Vec3};

use super::tests::{one_level_world, random_world, rays_in, two_level_world};
use super::*;
use crate::coords::voxel_size_m;
use crate::edit::Edit;
use crate::testutil::Rng;
use crate::testutil::mat::{GLASS, STAINED_GLASS_RED, STONE, WATER};
use distance::ChunkDistances;

/// Brute-force step, in level 0 voxels.
const STEP_VOXELS: f32 = 0.01;

/// What the stepper finds: the first opaque hit's `t` (refined), the
/// length it walked inside translucent voxels and the boundaries it
/// crossed into or out of them.
struct Brute {
    t: Option<f32>,
    level: usize,
    voxel: IVec3,
    inside: f32,
    transitions: u32,
}

fn brute_through(w: &World, ray: &Ray, t_max: f32) -> Brute {
    let sample = |t: f32| super::tests::sample(w, ray, t);
    let step = STEP_VOXELS * voxel_size_m(0);
    let mut out = Brute {
        t: None,
        level: 0,
        voxel: IVec3::ZERO,
        inside: 0.0,
        transitions: 0,
    };
    let (mut prev, mut t, mut was) = (0.0f32, 0.0f32, false);
    while t <= t_max {
        let s = sample(t);
        let m = s.map_or(0, |s| s.2);
        let translucent = m != 0 && w.materials.is_translucent(m);
        if m != 0 && !translucent {
            let (mut lo, mut hi) = (prev, t);
            if t > 0.0 {
                for _ in 0..40 {
                    let mid = 0.5 * (lo + hi);
                    let mm = sample(mid).map_or(0, |s| s.2);
                    if mm != 0 && !w.materials.is_translucent(mm) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
            }
            let (level, voxel, _) = sample(hi).expect("a hit was sampled");
            out.t = Some(hi);
            out.level = level;
            out.voxel = voxel;
            return out;
        }
        if translucent {
            out.inside += step;
        }
        out.transitions += (translucent != was) as u32;
        was = translucent;
        prev = t;
        t += step;
    }
    out
}

/// Water and glass pools in a random world (materials 1-9 already
/// include water, 7).
fn wet_world(seed: u64) -> World {
    let mut w = random_world(seed);
    let mut rng = Rng(seed ^ 0xA11CE);
    for i in 0..24 {
        let material = [WATER, GLASS, STAINED_GLASS_RED][i % 3];
        let min = rng.vec3(Vec3::ZERO, Vec3::splat(7.0));
        w.apply_edit(&Edit::Box {
            min: min.as_dvec3(),
            max: (min + rng.vec3(Vec3::splat(0.2), Vec3::splat(2.5))).as_dvec3(),
            material,
        })
        .unwrap();
    }
    // A uniform water brick and a uniform water chunk.
    w.apply_edit(&Edit::Box {
        min: DVec3::new(4.0, 4.0, 4.0),
        max: DVec3::new(4.5, 4.5, 4.5),
        material: WATER,
    })
    .unwrap();
    w.insert_packed(0, IVec3::new(2, 0, 0), &crate::PackedChunk::uniform(WATER))
        .unwrap();
    w
}

/// The first opaque voxel behind water and glass is the stepper's, and
/// the path length inside translucent voxels matches its sum (within its
/// step per boundary crossed).
#[test]
fn tracing_through_translucent_matches_brute_force() {
    let w = wet_world(0x7E7);
    let mut rng = Rng(0xF00);
    let (mut hits, mut crossed, mut fails) = (0, 0, Vec::new());
    let t_max = 30.0;
    for _ in 0..1500 {
        let ray = super::tests::random_ray(&w, &mut rng, Vec3::splat(-3.0), Vec3::splat(11.0));
        let r = w.trace_through(ray, 0.0, t_max, 0);
        let b = brute_through(&w, &ray, t_max);
        let step = STEP_VOXELS * voxel_size_m(0);
        let ok_hit = match (r.hit, b.t) {
            (None, None) => true,
            (Some(h), Some(t)) => {
                (h.voxel == b.voxel && h.level as usize == b.level && (h.t - t).abs() < 2e-3)
                    // A corner clip shorter than a step.
                    || (h.t <= t + 1e-3 && !w.materials.is_translucent(h.material))
            }
            _ => false,
        };
        let tol = step * (2.0 * b.transitions as f32 + 2.0) + 1e-4;
        let ok_len = ok_hit && (r.transmission.translucent_t - b.inside).abs() <= tol
            || r.hit.is_some_and(|h| b.t.is_some_and(|t| h.t < t - 1e-3));
        if !(ok_hit && ok_len) {
            fails.push(format!(
                "{ray:?}: dda {:?} {:?} bf t {:?} inside {} ({} transitions)",
                r.hit, r.transmission, b.t, b.inside, b.transitions
            ));
        }
        hits += r.hit.is_some() as u32;
        crossed += (r.transmission.translucent_t > 0.0) as u32;
        // Optical depth: extinction times length, per crossing.
        let od = r.transmission.optical_depth;
        assert!(od.cmpge(Vec3::ZERO).all() && od.is_finite());
    }
    eprintln!("{hits} hits, {crossed} rays crossed translucent voxels");
    assert!(
        fails.len() <= 3,
        "{} failures:\n{}",
        fails.len(),
        fails.join("\n")
    );
    assert!(crossed > 80, "too few rays crossed water or glass");
}

/// A uniform water chunk over stone is crossed in one step: the hit is
/// the bed, the path its depth, the optical depth extinction times depth.
#[test]
fn uniform_water_is_crossed_whole() {
    let mut w = one_level_world(4, IVec3::ZERO);
    w.insert_packed(0, IVec3::new(0, 0, 0), &crate::PackedChunk::uniform(WATER))
        .unwrap();
    w.insert_packed(0, IVec3::new(0, -1, 0), &crate::PackedChunk::uniform(STONE))
        .unwrap();
    let ray = Ray::new(Vec3::new(1.3, 5.0, 2.7), -Vec3::Y);
    let plain = w.trace(ray, 0.0, 100.0);
    assert_eq!(plain.hit.unwrap().material, WATER);
    assert_eq!(plain.hit.unwrap().t, 1.0);
    assert_eq!(plain.transmission, Transmission::NONE);
    let r = w.trace_through(ray, 0.0, 100.0, 0);
    let h = r.hit.unwrap();
    assert_eq!((h.material, h.t, h.normal), (STONE, 5.0, IVec3::Y));
    assert_eq!(r.transmission.translucent_t, 4.0);
    let e = Vec3::from_array(w.materials.extinction(WATER));
    assert!((r.transmission.optical_depth - e * 4.0).abs().max_element() < 1e-5);
    // Water: red fades first (water-math §15); 4 m of it over (0.9 +
    // 0.2) per metre of red.
    let tr = r.transmission.transmittance();
    assert!(tr.x < tr.y && tr.y < tr.z && (tr.x - libm::expf(-4.4)).abs() < 1e-5);
    // Starting inside the water, the path starts at t_min.
    let inside = w.trace_through(Ray::new(Vec3::new(1.3, 2.0, 2.7), -Vec3::Y), 0.0, 100.0, 0);
    assert_eq!(inside.transmission.translucent_t, 2.0);
    // A miss through water still carries the water's light.
    let up = w.trace_through(Ray::new(Vec3::new(1.3, 0.5, 2.7), Vec3::Y), 0.0, 100.0, 0);
    assert!(up.hit.is_none());
    assert_eq!(up.transmission.translucent_t, 3.5);
}

/// The exact skips stay exact when crossing translucent voxels: hits and
/// transmission are bit-identical with and without boxes and jumps.
#[test]
fn exact_skips_keep_translucent_traces_identical() {
    let mut rng = Rng(0x9A55);
    for (w, lo, hi, levels) in [
        (wet_world(0x5EED), -3.0, 11.0, 1),
        (two_level_world(), -7.0, 23.0, 2),
    ] {
        let mut w = w;
        w.apply_edit(&Edit::Sphere {
            center: DVec3::new(3.0, 3.0, 3.0),
            radius: 2.0,
            material: WATER,
        })
        .unwrap();
        let fields = ChunkDistances::build(&w);
        let rays = rays_in(&mut rng, 4000, Vec3::splat(lo), Vec3::splat(hi), levels);
        for (ray, t_max, min_level) in rays {
            let plain = w.trace_skipping(
                ray,
                0.0,
                t_max,
                min_level,
                TraceSkips {
                    translucent: true,
                    ..TraceSkips::NONE
                },
            );
            let both = w.trace_skipping(
                ray,
                0.0,
                t_max,
                min_level,
                TraceSkips {
                    boxes: true,
                    jumps: Some(&fields),
                    translucent: true,
                    sway: None,
                },
            );
            let key = |r: &TraceResult| {
                (
                    r.hit
                        .map(|h| (h.t.to_bits(), h.voxel, h.normal, h.material, h.level)),
                    r.transmission.translucent_t.to_bits(),
                    r.transmission.optical_depth.to_array().map(f32::to_bits),
                )
            };
            assert_eq!(key(&plain), key(&both), "{ray:?}");
        }
    }
}

/// Physics: water is not solid, glass is.
#[test]
fn liquids_are_not_solid_glass_is() {
    let mut w = one_level_world(4, IVec3::ZERO);
    w.set_voxel(0, IVec3::new(1, 1, 1), WATER).unwrap();
    w.set_voxel(0, IVec3::new(2, 1, 1), GLASS).unwrap();
    w.set_voxel(0, IVec3::new(3, 1, 1), STONE).unwrap();
    assert!(!w.sample_solid(0, IVec3::new(1, 1, 1)));
    assert!(w.sample_solid(0, IVec3::new(2, 1, 1)));
    assert!(w.sample_solid(0, IVec3::new(3, 1, 1)));
    assert!(!w.sample_solid(0, IVec3::new(4, 1, 1)));
}

/// A one-voxel stained-glass pane seen through a coarse level passes the
/// light a fine ray gets (its tint once), not the tint compounded over
/// the coarse voxel's thickness; a thick block keeps most of its depth.
#[test]
fn a_thin_pane_tints_alike_at_every_level() {
    let mut cfg = crate::WorldConfig::from_levels(vec![
        crate::LevelConfig {
            dims: glam::UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        };
        3
    ]);
    cfg.chunk_pool_capacity = 4096;
    let mut w = crate::testutil::world(cfg);
    let mut d = Default::default();
    for l in 0..3 {
        w.recenter_level(l, IVec3::ONE, &mut d).unwrap();
        for c in w.levels[l].window_coords().collect::<Vec<_>>() {
            let slot = w.levels[l].slot_of(c);
            w.levels[l].table[slot] = crate::ChunkRef::EMPTY;
        }
    }
    // A pane one voxel thick at x = 4 m, and a 1 m block at x = 8 m.
    for (min, max, material) in [
        (
            Vec3::new(4.0, 0.0, 0.0),
            Vec3::new(4.0625, 4.0, 4.0),
            STAINED_GLASS_RED,
        ),
        (
            Vec3::new(8.0, 0.0, 0.0),
            Vec3::new(9.0, 4.0, 4.0),
            STAINED_GLASS_RED,
        ),
    ] {
        w.apply_edit_propagated(&Edit::Box {
            min: min.as_dvec3(),
            max: max.as_dvec3(),
            material,
        })
        .unwrap();
    }
    let tint = w.materials.get(STAINED_GLASS_RED).tint;
    let red = |x0: f32, x1: f32, level: usize| {
        let ray = Ray::new(Vec3::new(x0, 2.03, 2.01), Vec3::X);
        w.trace_through(ray, 0.0, x1 - x0, level)
            .transmission
            .transmittance()
            .x
    };
    let fine = red(3.0, 5.0, 0);
    assert!(
        (fine - tint[0]).abs() < 1e-3,
        "level 0: {fine} vs {}",
        tint[0]
    );
    for level in 1..3 {
        let t = red(3.0, 5.0, level);
        assert!(
            (t - fine).abs() < 1e-3,
            "pane at level {level}: {t} vs {fine}"
        );
    }
    // The block: 16 voxels deep; at level 2 (1/4 m voxels) its first
    // sqrt 3 coarse voxels (6.93 fine) count a quarter, the rest whole:
    // 1.73 + 9.07 = 10.8 voxels of tint.
    let block = libm::logf(red(7.0, 10.0, 2)) / libm::logf(tint[0]);
    assert!(
        (block - 10.8).abs() < 0.05,
        "1 m block at level 2: {block} voxels of tint"
    );
    // Obliquely through the pane at level 2, crossing two coarse cells
    // near their shared face: its path over the cosine, no seam.
    let dir = Vec3::new(1.0, 0.5, 0.0).normalize();
    let ray = Ray::new(Vec3::new(3.0, 2.5, 2.01), dir);
    let oblique = w
        .trace_through(ray, 0.0, 2.0, 2)
        .transmission
        .transmittance()
        .x;
    let expect = libm::powf(tint[0], 1.0 / dir.x);
    assert!(
        (oblique - expect).abs() < 2e-3,
        "oblique pane at level 2: {oblique} vs {expect}"
    );
}

/// A ray starting on the edge of two water cells far from the origin (the
/// lake camera at whole metres, `-183,0.2,-68`, on a brick edge in x and
/// a chunk edge in z) crosses them: the resume past an edge exit clears
/// both planes instead of rounding back into the old cell on the slow
/// axis and stopping at the water.
#[test]
fn a_ray_from_a_cell_edge_crosses_the_water() {
    let mut w = one_level_world(4, IVec3::new(-46, 0, -17));
    for x in [-47, -46] {
        for z in [-18, -17] {
            let c = IVec3::new(x, 0, z);
            w.insert_packed(0, c, &crate::PackedChunk::uniform(WATER))
                .unwrap();
            w.insert_packed(0, c - IVec3::Y, &crate::PackedChunk::uniform(STONE))
                .unwrap();
            // One stone voxel high up: a pool chunk of uniform water bricks.
            let m = (c * 64 + IVec3::new(0, 63, 0)).as_vec3() / 16.0;
            w.apply_edit(&Edit::Box {
                min: m.as_dvec3(),
                max: (m + Vec3::splat(0.06)).as_dvec3(),
                material: STONE,
            })
            .unwrap();
        }
    }
    let o = Vec3::new(-183.0, 0.2, -68.0);
    for d in [
        Vec3::new(-0.99906427, 0.03386527, -0.026904235),
        Vec3::new(-0.999, -0.03, -0.01),
        Vec3::new(-0.99, -0.1, -0.03),
    ] {
        let r = w.trace_through(Ray::new(o, d.normalize()), 0.0, 100.0, 0);
        if let Some(h) = r.hit {
            assert_ne!(h.material, WATER, "{d}: stopped at t {} in the water", h.t);
        }
        assert!(
            r.transmission.translucent_t > 0.1,
            "{d}: crossed {}",
            r.transmission.translucent_t
        );
    }
}

/// A grazing ray just under a surface (the band at the bottom of
/// `--camera -188.03,0.65,-70.03,90,30`) crosses a long run of water
/// voxels in non-uniform bricks: each brick's run is one crossing, so the
/// ray reaches the far wall instead of stopping at the water after
/// `MAX_RAY_CROSSINGS` voxels, and its path is the brute-force stepper's.
#[test]
fn a_grazing_ray_under_a_surface_crosses_the_runs() {
    let mut w = one_level_world(4, IVec3::ZERO);
    // A 3-voxel layer of water (pool bricks: air above it in each brick)
    // across the chunk, a stone wall at its far end.
    let vs = voxel_size_m(0);
    w.apply_edit(&Edit::Box {
        min: DVec3::ZERO,
        max: (Vec3::new(64.0, 3.0, 64.0) * vs).as_dvec3(),
        material: WATER,
    })
    .unwrap();
    w.apply_edit(&Edit::Box {
        min: (Vec3::new(62.0, 0.0, 0.0) * vs).as_dvec3(),
        max: (Vec3::new(64.0, 8.0, 64.0) * vs).as_dvec3(),
        material: STONE,
    })
    .unwrap();
    // Diagonal in x and z, slowly rising, starting 0.3 voxel under the
    // surface: about 120 voxel crossings one by one.
    let o = Vec3::new(0.4, 2.2, 0.3) * vs;
    let d = Vec3::new(1.0, 0.008, 0.93).normalize();
    let ray = Ray::new(o, d);
    let r = w.trace_through(ray, 0.0, 100.0, 0);
    let h = r.hit.expect("the wall");
    assert_eq!(h.material, STONE, "stopped at t {} in the water", h.t);
    let b = brute_through(&w, &ray, 100.0);
    assert!(
        (r.transmission.translucent_t - b.inside).abs() < 2.0 * STEP_VOXELS * vs,
        "path {} against {}",
        r.transmission.translucent_t,
        b.inside
    );
}
