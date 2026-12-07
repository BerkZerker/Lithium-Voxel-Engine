//! Raycast tests: the DDA against a brute-force stepper on random worlds.

use glam::{IVec3, UVec3, Vec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::coords::voxel_size_m;
use crate::edit::Edit;
use crate::refs::{BrickRefKind, ChunkRef};
use crate::testutil::Rng;
use distance::ChunkDistances;

/// Brute-force step, in level voxels.
const BF_STEP_VOXELS: f32 = 0.01;
/// Allowed `t` difference, in voxels of the hit level.
const T_TOL_VOXELS: f32 = 1e-3;

/// A brute-force hit.
#[derive(Debug, Clone, Copy)]
struct BfHit {
    t: f32,
    voxel: IVec3,
    level: usize,
    material: u8,
}

/// Solid test at ray parameter `t`, with the same level selection as the
/// tracer (including the fallback over unloaded chunks). Returns `(level,
/// voxel, material)`.
pub(super) fn sample(w: &World, ray: &Ray, t: f32) -> Option<(usize, IVec3, u8)> {
    let p = ray.at(t);
    let li = w.sample_level(p, t, 0)?;
    let v = crate::coords::world_to_voxel(p, w.levels[li].lod);
    Some((li, v, w.get_voxel(li, v)))
}

/// Walk the ray in tiny increments of the finest level's voxel; refine the
/// first solid sample by bisection.
fn brute_force(w: &World, ray: &Ray, t_max: f32) -> Option<BfHit> {
    let step = BF_STEP_VOXELS * voxel_size_m(0);
    let mut prev = 0.0f32;
    let mut t = 0.0f32;
    while t <= t_max {
        if let Some((_, _, m)) = sample(w, ray, t)
            && m != 0
        {
            let (mut lo, mut hi) = (prev, t);
            if t > 0.0 {
                for _ in 0..40 {
                    let mid = 0.5 * (lo + hi);
                    if sample(w, ray, mid).is_some_and(|s| s.2 != 0) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
            }
            let (level, voxel, material) = sample(w, ray, hi)?;
            return Some(BfHit {
                t: hi,
                voxel,
                level,
                material,
            });
        }
        prev = t;
        t += step;
    }
    None
}

/// Slab test of voxel `v` at `lod`: `(t_near, t_far, near axis normal, near
/// t per axis)`.
fn voxel_slab(ray: &Ray, v: IVec3, lod: u8) -> (f32, f32, IVec3, Vec3) {
    let s = voxel_size_m(lod);
    let d = safe_dir(ray.dir);
    let lo = (v.as_vec3() * s - ray.origin) / d;
    let hi = ((v.as_vec3() + 1.0) * s - ray.origin) / d;
    let near = lo.min(hi);
    let far = lo.max(hi);
    let axis = if near.x >= near.y && near.x >= near.z {
        0
    } else if near.y >= near.z {
        1
    } else {
        2
    };
    let mut n = IVec3::ZERO;
    n[axis] = -(d[axis].signum() as i32);
    (near.max_element(), far.min_element(), n, near)
}

/// Result of comparing one ray.
#[derive(Debug, PartialEq)]
enum Verdict {
    Match,
    /// The DDA found a voxel the stepper skipped because the ray only
    /// clips it over less than one brute-force step.
    CornerClip,
    /// Near-tie between levels or faces; allowed rarely.
    Tie,
}

fn compare(w: &World, ray: &Ray, t_max: f32) -> Result<Verdict, String> {
    let dda = w.raycast(*ray, t_max);
    let bf = brute_force(w, ray, t_max);
    match (dda, bf) {
        (None, None) => Ok(Verdict::Match),
        (Some(h), Some(b)) if h.voxel == b.voxel && h.level as usize == b.level => {
            let vs = voxel_size_m(h.level);
            if (h.t - b.t).abs() > T_TOL_VOXELS * vs {
                return Err(format!("t mismatch: dda {h:?} bf {b:?}"));
            }
            if h.material != b.material {
                return Err(format!("material mismatch: dda {h:?} bf {b:?}"));
            }
            let (_, _, n, near) = voxel_slab(ray, h.voxel, h.level);
            if h.normal == n {
                return Ok(Verdict::Match);
            }
            // Edge entry: two near planes within float noise of each other.
            let a = h.normal.abs().max_position();
            let bax = n.abs().max_position();
            if (near[a] - near[bax]).abs() < 1e-4 * vs {
                Ok(Verdict::Tie)
            } else {
                Err(format!("normal mismatch: dda {h:?} expected {n} bf {b:?}"))
            }
        }
        (Some(h), b) => {
            // The DDA hit something the stepper did not (or hit earlier).
            let (t_near, t_far, _, _) = voxel_slab(ray, h.voxel, h.level);
            let clip = t_far - t_near;
            let earlier = b.is_none_or(|b| h.t <= b.t + T_TOL_VOXELS * voxel_size_m(h.level));
            let solid = w.get_voxel(h.level as usize, h.voxel) != 0;
            if solid && earlier && clip < 2.0 * BF_STEP_VOXELS * voxel_size_m(0) {
                Ok(Verdict::CornerClip)
            } else if solid && earlier && b.is_some_and(|b| b.level != h.level as usize) {
                Ok(Verdict::Tie)
            } else {
                Err(format!("dda {h:?} vs bf {b:?} (chord {clip})"))
            }
        }
        (None, Some(b)) => Err(format!("dda missed, bf hit {b:?}")),
    }
}

pub(super) fn one_level_world(dims: u32, center: IVec3) -> World {
    let mut cfg = WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(dims),
        max_trace_distance: f32::INFINITY,
    }]);
    cfg.chunk_pool_capacity = 4096;
    let mut w = crate::testutil::world(cfg);
    let mut d = Default::default();
    w.recenter_level(0, center, &mut d).unwrap();
    w
}

/// 2x2x2 chunks (0..8 m) of random spheres, boxes and single voxels inside a
/// 4^3 chunk window (-4..12 m), so rays cross empty and unloaded chunks too.
pub(super) fn random_world(seed: u64) -> World {
    let mut w = one_level_world(4, IVec3::ONE);
    assert_eq!(w.levels[0].origin, IVec3::splat(-1));
    let mut rng = Rng(seed);
    for i in 0..160 {
        let material = if i % 5 == 4 {
            0
        } else {
            1 + rng.below(6) as u8
        };
        let e = if i % 7 == 3 {
            let min = rng.vec3(Vec3::ZERO, Vec3::splat(7.0));
            Edit::Box {
                min: min.as_dvec3(),
                max: (min + rng.vec3(Vec3::splat(0.1), Vec3::splat(2.0))).as_dvec3(),
                material,
            }
        } else {
            Edit::Sphere {
                center: (rng.vec3(Vec3::ZERO, Vec3::splat(8.0))).as_dvec3(),
                radius: rng.range(0.05, 1.4),
                material,
            }
        };
        w.apply_edit(&e).unwrap();
    }
    // Brick-aligned boxes produce uniform bricks; scatter single voxels.
    w.apply_edit(&Edit::Box {
        min: DVec3::new(1.0, 1.0, 1.0),
        max: DVec3::new(2.0, 1.5, 3.0),
        material: 7,
    })
    .unwrap();
    for _ in 0..400 {
        let v = rng.vec3(Vec3::ZERO, Vec3::splat(128.0)).as_ivec3();
        w.set_voxel(0, v, 1 + rng.below(9) as u8).unwrap();
    }
    // A uniform chunk sentinel (the deep-underground case) at x -4..0 m.
    w.insert_packed(0, IVec3::new(-1, 0, 1), &crate::PackedChunk::uniform(9))
        .unwrap();
    assert_eq!(w.chunk_ref(0, IVec3::new(-1, 0, 1)), ChunkRef::uniform(9));
    w
}

pub(super) fn random_ray(w: &World, rng: &mut Rng, lo: Vec3, hi: Vec3) -> Ray {
    loop {
        let o = rng.vec3(lo, hi);
        if sample(w, &Ray::new(o, Vec3::X), 0.0).is_some_and(|s| s.2 != 0) {
            continue;
        }
        let mut d = rng.unit();
        // Exercise exactly-zero direction components on some rays.
        match rng.below(10) {
            0 => d.x = 0.0,
            1 => {
                d.y = 0.0;
                d.z = 0.0;
            }
            _ => {}
        }
        if d.length_squared() < 1e-6 {
            continue;
        }
        return Ray::new(o, d);
    }
}

/// Returns hit counts per level.
fn run_comparison(w: &World, rays: usize, seed: u64, lo: Vec3, hi: Vec3, t_max: f32) -> [usize; 2] {
    let mut rng = Rng(seed);
    let (mut hits, mut clips, mut ties) = (0, 0, 0);
    let mut per_level = [0usize; 2];
    let mut failures = Vec::new();
    for _ in 0..rays {
        let ray = random_ray(w, &mut rng, lo, hi);
        if let Some(h) = w.raycast(ray, t_max) {
            hits += 1;
            per_level[(h.level as usize).min(1)] += 1;
        }
        match compare(w, &ray, t_max) {
            Ok(Verdict::Match) => {}
            Ok(Verdict::CornerClip) => clips += 1,
            Ok(Verdict::Tie) => ties += 1,
            Err(e) => failures.push(format!("{ray:?}: {e}")),
        }
    }
    eprintln!("{rays} rays: {hits} hits {per_level:?}, {clips} corner clips, {ties} ties");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(hits > rays / 4, "world too sparse to be a meaningful test");
    assert!(clips + ties <= rays / 100, "too many tolerated mismatches");
    per_level
}

#[test]
fn raycast_matches_brute_force_single_level() {
    let w = random_world(0x5EED);
    assert!(w.bricks.used() > 50, "need mixed bricks");
    let uniform = (0..w.chunks.len())
        .filter(|&i| w.chunks.is_live(i))
        .flat_map(|i| w.chunks.get(i).bricks)
        .filter(|b| matches!(b.kind(), BrickRefKind::Uniform(_)))
        .count();
    assert!(uniform > 10, "need uniform bricks, got {uniform}");
    run_comparison(&w, 2000, 1, Vec3::splat(-1.0), Vec3::splat(9.0), 30.0);
}

/// Level 0: 4^3 chunks (-4..12 m) tracing to 5 m; level 1: 4^3 chunks of
/// 8 m (-8..24 m). Level 1 holds the downsampled level 0 data plus extra
/// structures outside level 0's footprint.
pub(super) fn two_level_world() -> World {
    let l0 = LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: 5.0,
    };
    let l1 = LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    };
    let mut cfg = WorldConfig::from_levels(vec![l0, l1]);
    cfg.chunk_pool_capacity = 4096;
    let mut w = crate::testutil::world(cfg);
    let mut d = Default::default();
    w.recenter_level(0, IVec3::ONE, &mut d).unwrap();
    w.recenter_level(1, IVec3::ONE, &mut d).unwrap();
    let src = random_world(0xABCD);
    // Copy the random level-0 data and mark the fine window loaded.
    for c in w.levels[0].window_coords().collect::<Vec<_>>() {
        let slot = w.levels[0].slot_of(c);
        w.levels[0].table[slot] = ChunkRef::EMPTY;
    }
    for z in 0..128 {
        for y in 0..128 {
            for x in 0..128 {
                let v = IVec3::new(x, y, z);
                let m = src.get_voxel(0, v);
                if m != 0 {
                    w.set_voxel(0, v, m).unwrap();
                }
            }
        }
    }
    w.downsample_region(0, IVec3::splat(-1), IVec3::splat(2))
        .unwrap();
    // Coarse-only structures (outside level 0's window).
    let mut rng = Rng(77);
    for _ in 0..80 {
        let c = rng.vec3(Vec3::splat(-8.0), Vec3::splat(24.0));
        let r = rng.range(0.3, 2.0);
        let (vlo, vhi) = (
            ((c - r) * 8.0).floor().as_ivec3(),
            ((c + r) * 8.0).floor().as_ivec3(),
        );
        for z in vlo.z..=vhi.z {
            for y in vlo.y..=vhi.y {
                for x in vlo.x..=vhi.x {
                    let v = IVec3::new(x, y, z);
                    let p = (v.as_vec3() + 0.5) / 8.0;
                    let fine_window =
                        p.cmpge(Vec3::splat(-4.0)).all() && p.cmplt(Vec3::splat(12.0)).all();
                    if !fine_window && p.distance(c) < r && w.levels[1].contains(v >> 6) {
                        w.set_voxel(1, v, 8).unwrap();
                    }
                }
            }
        }
    }
    w
}

#[test]
fn raycast_matches_brute_force_two_levels() {
    let w = two_level_world();
    let per_level = run_comparison(&w, 2000, 2, Vec3::splat(-3.0), Vec3::splat(11.0), 60.0);
    assert!(per_level[1] > 100, "need level 1 hits, got {per_level:?}");
}

/// A ray from outside level 0's window reads level 0 from where it enters
/// the window (the finest level containing each point, as
/// [`World::sample_level`] reads), not the coarser level it started on.
#[test]
fn rays_from_outside_the_fine_window_enter_it() {
    let mut w = two_level_world();
    // Level 0 traced as far as it reaches, so a ray from outside its
    // window can meet its content (0..8 m).
    w.levels[0].max_trace_distance = f32::INFINITY;
    let fine = (
        w.levels[0].trace_min_from(IVec3::ZERO),
        w.levels[0].trace_max_from(IVec3::ZERO),
    );
    let mut rng = Rng(3);
    let (mut fine_hits, mut failures, mut tolerated) = (0, Vec::new(), Vec::new());
    let mut n = 0;
    while n < 1000 {
        let o = rng.vec3(fine.0 - 4.0, fine.1 + 4.0);
        if o.cmpge(fine.0).all() && o.cmplt(fine.1).all() {
            continue;
        }
        if sample(&w, &Ray::new(o, Vec3::X), 0.0).is_some_and(|s| s.2 != 0) {
            continue;
        }
        // Aimed at level 0's content.
        let d = rng.vec3(Vec3::ZERO, Vec3::splat(8.0)) - o;
        n += 1;
        let ray = Ray::new(o, d.normalize());
        if w.raycast(ray, 60.0).is_some_and(|h| h.level == 0) {
            fine_hits += 1;
        }
        match compare(&w, &ray, 60.0) {
            Ok(Verdict::Match) => {}
            Ok(v) => tolerated.push(format!("{ray:?}: {v:?}")),
            Err(e) => failures.push(format!("{ray:?}: {e}")),
        }
    }
    assert!(
        tolerated.len() <= n / 100,
        "{} tolerated mismatches",
        tolerated.len()
    );
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(fine_hits > 50, "need level 0 hits, got {fine_hits}");
}

#[test]
fn unloaded_chunks_fall_back_to_the_coarser_level() {
    // Streaming in progress: some level 0 chunks are unloaded again after
    // level 1 was built from them. Rays crossing them must see level 1
    // there, and level 0 again beyond them.
    let mut w = two_level_world();
    for c in [
        IVec3::new(0, 0, 0),
        IVec3::new(1, 0, 0),
        IVec3::new(1, 1, 1),
        IVec3::new(0, 1, 0),
        IVec3::new(-1, 0, 1),
    ] {
        w.evict_chunk(0, c);
    }
    let per_level = run_comparison(&w, 2000, 3, Vec3::splat(-3.0), Vec3::splat(11.0), 60.0);
    assert!(per_level[1] > 300, "need level 1 hits, got {per_level:?}");

    // A ray along x through unloaded chunk (0,0,0) (0..4 m) hits a fine
    // voxel beyond the run, in loaded chunk (1,0,0), at level 0.
    let mut w = two_level_world();
    for x in 64..70 {
        w.set_voxel(0, IVec3::new(x, 5, 5), 0).unwrap();
    }
    w.set_voxel(0, IVec3::new(70, 5, 5), 3).unwrap();
    w.evict_chunk(0, IVec3::new(0, 0, 0));
    // Clear level 1 along the ray so it cannot hit there first.
    for x in -32..64 {
        for y in 0..6 {
            for z in 0..6 {
                w.set_voxel(1, IVec3::new(x, y, z), 0).unwrap();
            }
        }
    }
    let ray = Ray::new(Vec3::new(0.1, 5.5, 5.5) / 16.0, Vec3::X);
    let h = w.raycast(ray, 60.0).expect("hit beyond the unloaded run");
    assert_eq!((h.level, h.voxel, h.material), (0, IVec3::new(70, 5, 5), 3));
    // Put something in level 1 inside the unloaded span: it is hit first.
    w.set_voxel(1, IVec3::new(20, 2, 2), 4).unwrap();
    let h = w.raycast(ray, 60.0).unwrap();
    assert_eq!((h.level, h.voxel, h.material), (1, IVec3::new(20, 2, 2), 4));
}

#[test]
fn ray_starting_inside_solid_hits_at_t_min() {
    let mut w = one_level_world(2, IVec3::ZERO);
    // A pooled brick voxel and a uniform brick.
    w.set_voxel(0, IVec3::new(3, 3, 3), 5).unwrap();
    w.apply_edit(&Edit::Box {
        min: DVec3::new(1.0, 0.0, 0.0),
        max: DVec3::new(1.5, 0.5, 0.5),
        material: 6,
    })
    .unwrap();
    // Inside the pooled voxel, slightly past its centre in x.
    let o = (Vec3::new(3.7, 3.4, 3.5)) / 16.0;
    let d = Vec3::new(1.0, 0.2, -0.1).normalize();
    let h = w.raycast(Ray::new(o, d), 10.0).unwrap();
    assert_eq!(h.t, 0.0);
    assert_eq!(h.voxel, IVec3::new(3, 3, 3));
    assert_eq!(h.material, 5);
    // Backwards extension: the ray entered through the -x face (x crossing
    // at t = -0.7/|dx| is the latest of the three previous crossings).
    assert_eq!(h.normal, IVec3::new(-1, 0, 0));
    // Inside a uniform brick, at voxel granularity too.
    let o = Vec3::new(17.5, 3.1, 4.5) / 16.0;
    let d = Vec3::new(0.1, 1.0, 0.1).normalize();
    let h = w.raycast(Ray::new(o, d), 10.0).unwrap();
    assert_eq!((h.t, h.material), (0.0, 6));
    assert_eq!(h.voxel, IVec3::new(17, 3, 4));
    assert_eq!(h.normal, IVec3::new(0, -1, 0));
    // Inside a uniform chunk.
    w.insert_packed(0, IVec3::new(-1, 0, 0), &crate::PackedChunk::uniform(2))
        .unwrap();
    let o = Vec3::new(-20.5, 30.2, 10.5) / 16.0;
    let d = Vec3::new(0.0, 0.0, 1.0);
    let h = w.raycast(Ray::new(o, d), 10.0).unwrap();
    assert_eq!((h.t, h.material), (0.0, 2));
    assert_eq!(h.voxel, IVec3::new(-21, 30, 10));
    assert_eq!(h.normal, IVec3::new(0, 0, -1));
    // Entering a uniform chunk from outside hits its face.
    let o = Vec3::new(4.5, 30.5, 10.5) / 16.0;
    let h = w.raycast(Ray::new(o, -Vec3::X), 10.0).unwrap();
    assert!((h.t - 4.5 / 16.0).abs() < 1e-6, "{h:?}");
    assert_eq!((h.voxel, h.normal), (IVec3::new(-1, 30, 10), IVec3::X));
    // A t_max shorter than the distance to the first solid misses.
    let o = Vec3::new(0.5, 3.5, 3.5) / 16.0;
    let ray = Ray::new(o, Vec3::X);
    let h = w.raycast(ray, 10.0).unwrap();
    assert_eq!(h.voxel, IVec3::new(3, 3, 3));
    assert!((h.t - 2.5 / 16.0).abs() < 1e-6);
    assert_eq!(h.normal, IVec3::new(-1, 0, 0));
    assert!(w.raycast(ray, 2.4 / 16.0).is_none());
}

/// Known limitation: a coarse voxel the ray clips for less than the level
/// switch step, just past the switch, is missed.
#[test]
#[ignore = "known limitation: the level switch steps past a sliver under its step"]
fn a_coarse_sliver_just_past_the_level_switch_is_hit() {
    let l0 = LevelConfig {
        dims: UVec3::splat(16),
        max_trace_distance: 20.0,
    };
    let l1 = LevelConfig {
        dims: UVec3::splat(16),
        max_trace_distance: f32::INFINITY,
    };
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![l0, l1]));
    for level in &mut w.levels[..2] {
        for c in level.window_coords().collect::<Vec<_>>() {
            let slot = level.slot_of(c);
            level.table[slot] = ChunkRef::EMPTY;
        }
    }
    // Level 1 voxel (161, 0, 0): x 20.125..20.25 m, y and z 0..0.125 m.
    let v = IVec3::new(161, 0, 0);
    w.set_voxel(1, v, 7).unwrap();
    // A ray down at 45 degrees entering its top face 2e-5 m before its +x
    // face, 1e-5 m after level 0's trace distance: a chord of 3e-5 m,
    // under the switch step (6.25e-5 m).
    let d = Vec3::new(1.0, -1.0, 0.0).normalize();
    let entry = Vec3::new(20.25 - 2e-5, 0.125, 0.0625);
    let ray = Ray::new(entry - d * 20.00001, d);
    let hit = w.raycast(ray, 60.0).expect("the sliver is hit");
    assert_eq!((hit.level, hit.voxel), (1, v), "{hit:?}");
}

#[test]
fn min_level_skips_finer_levels() {
    let l = LevelConfig {
        dims: UVec3::splat(2),
        max_trace_distance: f32::INFINITY,
    };
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![l, l]));
    w.set_voxel(0, IVec3::new(16, 0, 0), 3).unwrap();
    w.set_voxel(1, IVec3::new(12, 0, 0), 4).unwrap();
    let ray = Ray::new(Vec3::new(0.0, 0.01, 0.01), Vec3::X);
    assert_eq!(
        w.raycast(ray, 10.0).map(|h| (h.level, h.material)),
        Some((0, 3))
    );
    let h = w.trace_from_level(ray, 0.0, 10.0, 1).hit.unwrap();
    assert_eq!((h.level, h.material, h.voxel), (1, 4, IVec3::new(12, 0, 0)));
    assert!((h.t - 1.5).abs() < 1e-6);
    assert!(w.trace_from_level(ray, 0.0, 10.0, 2).hit.is_none());
}

#[test]
fn iterations_are_reported_and_misses_are_cheap() {
    let w = one_level_world(4, IVec3::ZERO);
    // All unloaded: a miss that only walks chunks.
    let r = w.trace(
        Ray::new(Vec3::splat(0.1), Vec3::new(1.0, 0.3, 0.2)),
        0.0,
        100.0,
    );
    assert!(r.hit.is_none());
    assert!(r.iterations > 0 && r.iterations <= 12, "{}", r.iterations);
    // Outside every window: immediate miss.
    let r = w.trace(Ray::new(Vec3::splat(1000.0), Vec3::X), 0.0, 100.0);
    assert_eq!(
        r,
        TraceResult {
            hit: None,
            iterations: 0,
            transmission: Default::default(),
        }
    );
}

/// Trace `rays` with the plain walk and with each combination of exact
/// skips and require the same hit, bit for bit; returns the iterations of
/// (plain, boxes, jumps, both).
fn assert_skips_exact(w: &World, rays: &[(Ray, f32, usize)]) -> [u64; 4] {
    let fields = ChunkDistances::build(w);
    let configs = [
        TraceSkips::NONE,
        TraceSkips {
            boxes: true,
            ..TraceSkips::NONE
        },
        TraceSkips {
            jumps: Some(&fields),
            ..TraceSkips::NONE
        },
        TraceSkips {
            boxes: true,
            jumps: Some(&fields),
            ..TraceSkips::NONE
        },
    ];
    let mut iterations = [0u64; 4];
    for (i, &(ray, t_max, min_level)) in rays.iter().enumerate() {
        let plain = w.trace_skipping(ray, 0.0, t_max, min_level, TraceSkips::NONE);
        for (c, skips) in configs.iter().enumerate() {
            let a = w.trace_skipping(ray, 0.0, t_max, min_level, *skips);
            iterations[c] += a.iterations as u64;
            let same = match (a.hit, plain.hit) {
                (None, None) => true,
                (Some(x), Some(y)) => {
                    x.t.to_bits() == y.t.to_bits()
                        && (x.normal, x.material, x.level, x.voxel, x.object)
                            == (y.normal, y.material, y.level, y.voxel, y.object)
                }
                _ => false,
            };
            assert!(same, "ray {i} {ray:?} skips {c}: {a:?} plain {plain:?}");
            assert!(a.iterations <= plain.iterations, "ray {i}: more iterations");
        }
    }
    iterations
}

pub(super) fn rays_in(
    rng: &mut Rng,
    n: usize,
    lo: Vec3,
    hi: Vec3,
    levels: usize,
) -> Vec<(Ray, f32, usize)> {
    (0..n)
        .map(|_| {
            let mut d = rng.unit();
            match rng.below(10) {
                0 => d.x = 0.0,
                1 => {
                    d.y = 0.0;
                    d.z = 0.0;
                }
                2 => d = Vec3::new(0.0, -1.0, 0.0),
                _ => {}
            }
            let t_max = [2.0, 30.0, 100.0, 400.0][rng.below(4) as usize];
            let min_level = rng.below(4 * levels as u32) as usize / 4;
            (Ray::new(rng.vec3(lo, hi), d), t_max, min_level)
        })
        .collect()
}

#[test]
fn exact_skips_keep_hits_bit_identical() {
    let mut rng = Rng(0x7B0C);
    let w = random_world(0x5EED);
    let rays = rays_in(&mut rng, 20_000, Vec3::splat(-3.0), Vec3::splat(11.0), 1);
    let it = assert_skips_exact(&w, &rays);
    eprintln!("one level: iterations plain, boxes, jumps, both {it:?}");
    assert!(
        it[1] < it[0] && it[3] <= it[1],
        "skips should save iterations"
    );
    let mut w = two_level_world();
    for c in [IVec3::new(0, 0, 0), IVec3::new(1, 1, 1)] {
        w.evict_chunk(0, c);
    }
    let rays = rays_in(&mut rng, 20_000, Vec3::splat(-7.0), Vec3::splat(23.0), 2);
    let it = assert_skips_exact(&w, &rays);
    eprintln!("two levels: iterations plain, boxes, jumps, both {it:?}");
    assert!(it[1] < it[0]);
}

/// Two levels of 16x6x16 chunk windows with a hilly floor, islands of
/// solid in the air and a few unloaded chunks: wide empty regions, so the
/// chunk walk jumps over cubes of up to 6 chunks.
fn sparse_world() -> World {
    let l = |d| LevelConfig {
        dims: UVec3::new(16, 6, 16),
        max_trace_distance: d,
    };
    let mut cfg = WorldConfig::from_levels(vec![l(20.0), l(f32::INFINITY)]);
    cfg.chunk_pool_capacity = 8192;
    let mut w = crate::testutil::world(cfg);
    let mut d = Default::default();
    w.recenter_level(0, IVec3::new(0, 1, 0), &mut d).unwrap();
    w.recenter_level(1, IVec3::new(0, 1, 0), &mut d).unwrap();
    let mut rng = Rng(0x5A25);
    for li in 0..2 {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            let slot = w.levels[li].slot_of(c);
            w.levels[li].table[slot] = ChunkRef::EMPTY;
        }
        let vs = voxel_size_m(li as u8);
        let (o, e) = (w.levels[li].window_min_m(), w.levels[li].window_max_m());
        // A floor along y = -6..-3 m with bumps, and floating blobs.
        for _ in 0..60 {
            let c = Vec3::new(
                rng.range(o.x, e.x),
                rng.range(-6.0, -3.0),
                rng.range(o.z, e.z),
            );
            let r = rng.range(1.0, 4.0);
            w.apply_edit_at_level(li, c, r, vs, 2);
        }
        for _ in 0..12 {
            let c = rng.vec3(o, e);
            w.apply_edit_at_level(li, c, rng.range(0.5, 2.0), vs, 5);
        }
    }
    for c in [IVec3::new(-3, 0, 2), IVec3::new(4, 2, -5)] {
        if w.levels[0].contains(c) {
            w.evict_chunk(0, c);
        }
    }
    w
}

impl World {
    /// Fill a sphere of radius `r` metres around `c` with `material` at
    /// level `li` only (test helper for coarse-level content).
    fn apply_edit_at_level(&mut self, li: usize, c: Vec3, r: f32, vs: f32, material: u8) {
        let lo = ((c - r) / vs).floor().as_ivec3();
        let hi = ((c + r) / vs).floor().as_ivec3();
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let v = IVec3::new(x, y, z);
                    if ((v.as_vec3() + 0.5) * vs).distance(c) < r
                        && self.levels[li].contains(v >> 6)
                    {
                        self.set_voxel(li, v, material).unwrap();
                    }
                }
            }
        }
    }
}

#[test]
fn chebyshev_jumps_keep_hits_bit_identical() {
    let w = sparse_world();
    let fields = ChunkDistances::build(&w);
    let far = fields.levels[1].dist.iter().filter(|&&k| k >= 3).count();
    assert!(
        far > 200,
        "need wide empty regions, got {far} cells at k >= 3"
    );
    let mut rng = Rng(0x1A4B);
    // Origins inside the level 0 window (-32..32, -8..16, -32..32 m), as
    // a camera's always are.
    let rays = rays_in(
        &mut rng,
        20_000,
        Vec3::new(-30.0, -7.0, -30.0),
        Vec3::new(30.0, 15.0, 30.0),
        2,
    );
    let it = assert_skips_exact(&w, &rays);
    eprintln!("sparse: iterations plain, boxes, jumps, both {it:?}");
    assert!(
        it[2] < it[0] && it[3] < it[1],
        "jumps should save iterations"
    );
}

#[test]
fn surface_chunks_skip_the_air_above_their_box() {
    // A flat floor one brick thick at the bottom of a chunk: a ray that
    // crosses the chunk above it reads no brick mask, and one that comes
    // down onto it starts reading at the floor's brick row.
    let mut w = one_level_world(2, IVec3::ZERO);
    w.apply_edit(&Edit::Box {
        min: DVec3::new(0.0, 0.0, 0.0),
        max: DVec3::new(4.0, 0.25, 4.0),
        material: 3,
    })
    .unwrap();
    w.set_voxel(0, IVec3::new(5, 2, 5), 0).unwrap(); // keep it mixed
    let boxes = TraceSkips::DEFAULT;
    let above = Ray::new(Vec3::new(-1.0, 3.0, 2.0), Vec3::X);
    let r = w.trace_skipping(above, 0.0, 10.0, 0, boxes);
    let p = w.trace_skipping(above, 0.0, 10.0, 0, TraceSkips::NONE);
    assert!(r.hit.is_none() && p.hit.is_none());
    assert!(
        r.iterations < p.iterations,
        "{} vs {}",
        r.iterations,
        p.iterations
    );
    let down = Ray::new(Vec3::new(1.03, 3.9, 1.07), Vec3::new(0.3, -1.0, 0.2));
    let r = w.trace_skipping(down, 0.0, 10.0, 0, boxes);
    let p = w.trace_skipping(down, 0.0, 10.0, 0, TraceSkips::NONE);
    assert_eq!(r.hit.map(|h| h.t.to_bits()), p.hit.map(|h| h.t.to_bits()));
    assert_eq!(r.hit.unwrap().material, 3);
    assert!(r.iterations < p.iterations);
}
