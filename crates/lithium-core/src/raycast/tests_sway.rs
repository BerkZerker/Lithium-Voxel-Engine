//! The tracer with swaying foliage against a brute-force stepper over
//! [`World::swayed_voxel`], on a sloped meadow with blades and a tree
//! that crosses chunk and level borders.

use std::cell::RefCell;
use std::collections::HashMap;

use glam::{IVec3, UVec3, Vec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::coords::voxel_size_m;
use crate::destruct::material::MaterialPhysics;
use crate::refs::ChunkRef;
use crate::sway::{SwayParams, SwaySettings};
use crate::testutil::Rng;
use crate::wind::{WindField, WindSettings};
use crate::{
    materials::{FLAG_FOLIAGE, FLAG_TREE, GpuMaterial},
    testutil::mat::{GRASS, GRASS_BLADE, STONE},
};

const BF_STEP_VOXELS: f32 = 0.01;
const T_TOL_VOXELS: f32 = 1e-3;

/// What a tracer reads at `ray(t)`, memoised per voxel.
struct Shown<'a> {
    w: &'a World,
    p: &'a SwayParams,
    memo: RefCell<HashMap<(usize, IVec3), u8>>,
}

impl Shown<'_> {
    fn at(&self, ray: &Ray, t: f32) -> Option<(usize, IVec3, u8)> {
        let x = ray.at(t);
        let li = self.w.sample_level(x, t, 0)?;
        let v = crate::coords::world_to_voxel(x, self.w.levels[li].lod);
        let m = *self
            .memo
            .borrow_mut()
            .entry((li, v))
            .or_insert_with(|| self.w.swayed_voxel(li, v, self.p));
        Some((li, v, m))
    }

    fn brute_force(&self, ray: &Ray, t_max: f32) -> Option<(f32, usize, IVec3, u8)> {
        let step = BF_STEP_VOXELS * voxel_size_m(0);
        let (mut prev, mut t) = (0.0f32, 0.0f32);
        while t <= t_max {
            if self.at(ray, t).is_some_and(|s| s.2 != 0) {
                let (mut lo, mut hi) = (prev, t);
                if t > 0.0 {
                    for _ in 0..40 {
                        let mid = 0.5 * (lo + hi);
                        if self.at(ray, mid).is_some_and(|s| s.2 != 0) {
                            hi = mid;
                        } else {
                            lo = mid;
                        }
                    }
                }
                let (li, v, m) = self.at(ray, hi)?;
                return Some((hi, li, v, m));
            }
            prev = t;
            t += step;
        }
        None
    }
}

fn voxel_slab(ray: &Ray, v: IVec3, lod: u8) -> (f32, f32, IVec3, Vec3) {
    let s = voxel_size_m(lod);
    let d = safe_dir(ray.dir);
    let lo = (v.as_vec3() * s - ray.origin) / d;
    let hi = ((v.as_vec3() + 1.0) * s - ray.origin) / d;
    let near = lo.min(hi);
    let far = lo.max(hi);
    let axis = argmin(-near);
    let mut n = IVec3::ZERO;
    n[axis] = -(d[axis].signum() as i32);
    (near.max_element(), far.min_element(), n, near)
}

/// A two-level world: a meadow sloping across a chunk row border, blades
/// on most columns, rocks, and a tree of two test materials flagged
/// `tree`; level 1 is its downsampling.
fn meadow() -> World {
    let l0 = LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: 1.5,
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
    for level in &mut w.levels[..2] {
        for c in level.window_coords().collect::<Vec<_>>() {
            let slot = level.slot_of(c);
            level.table[slot] = ChunkRef::EMPTY;
        }
    }
    let phys = MaterialPhysics::default();
    let trunk = w
        .materials
        .register(
            "test_trunk",
            GpuMaterial::diffuse_srgb([0.3, 0.2, 0.1]).with_flags(FLAG_TREE),
            phys,
        )
        .unwrap();
    let leaf = w
        .materials
        .register(
            "test_leaf",
            GpuMaterial::diffuse_srgb([0.2, 0.5, 0.2]).with_flags(FLAG_TREE | FLAG_FOLIAGE),
            phys,
        )
        .unwrap();
    let mut rng = Rng(0x5A11);
    let ground = |x: i32, z: i32| 56 + (x - 40) / 5 + (z - 40) / 9;
    for z in 40..100 {
        for x in 40..100 {
            let g = ground(x, z);
            for y in g - 6..g {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
            w.set_voxel(0, IVec3::new(x, g, z), GRASS).unwrap();
            if rng.below(10) < 7 {
                let h = 3 + rng.below(11) as i32;
                let lean = IVec3::new(rng.below(5) as i32 - 2, 0, rng.below(5) as i32 - 2);
                for k in 0..h {
                    let f = (k * k) as f32 / ((h - 1) * (h - 1)).max(1) as f32;
                    let off = (lean.as_vec3() * f).round().as_ivec3();
                    let v = IVec3::new(x, g + 1 + k, z) + off;
                    if w.get_voxel(0, v) == 0 {
                        w.set_voxel(0, v, GRASS_BLADE).unwrap();
                    }
                }
            }
            if rng.below(200) == 0 {
                w.set_voxel(0, IVec3::new(x, g + 1, z), STONE).unwrap();
            }
        }
    }
    // A tree: a trunk 2 voxels wide, 30 tall, and a ragged ball of leaves.
    let (tx, tz) = (70, 66);
    let g = ground(tx, tz);
    for k in 1..30 {
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            w.set_voxel(0, IVec3::new(tx + dx, g + k, tz + dz), trunk)
                .unwrap();
        }
    }
    let c = IVec3::new(tx, g + 32, tz);
    for z in -10..=10 {
        for y in -8..=8 {
            for x in -10..=10 {
                let o = IVec3::new(x, y, z);
                if o.length_squared() <= 90 && rng.below(3) != 0 {
                    w.set_voxel(0, c + o, leaf).unwrap();
                }
            }
        }
    }
    w.downsample_region(0, IVec3::splat(-1), IVec3::splat(2))
        .unwrap();
    w
}

fn params() -> SwayParams {
    let wind = WindField::new(WindSettings {
        seed: 5,
        direction_deg: 20.0,
        gust: 6.0,
        turbulence: 2.0,
        ..Default::default()
    });
    SwayParams::new(&wind, &SwaySettings::default(), 17.5)
}

#[test]
fn swayed_trace_matches_brute_force() {
    let w = meadow();
    let p = params();
    let shown = Shown {
        w: &w,
        p: &p,
        memo: Default::default(),
    };
    let skips = TraceSkips {
        sway: Some(&p),
        ..TraceSkips::DEFAULT
    };
    let mut rng = Rng(42);
    let (mut hits, mut swayed, mut ties, mut clips) = (0, 0, 0, 0);
    let mut levels = [0usize; 2];
    let mut failures = Vec::new();
    let rays = 1200;
    for _ in 0..rays {
        let o = rng.vec3(Vec3::new(2.0, 3.8, 2.0), Vec3::new(6.5, 6.0, 6.5));
        if shown
            .at(&Ray::new(o, Vec3::X), 0.0)
            .is_some_and(|s| s.2 != 0)
        {
            continue;
        }
        let mut dir = rng.unit();
        dir.y = -dir.y.abs() * 0.8;
        let ray = Ray::new(o, dir);
        let t_max = 4.0;
        let dda = w.trace_skipping(ray, 0.0, t_max, 0, skips).hit;
        let bf = shown.brute_force(&ray, t_max);
        match (dda, bf) {
            (None, None) => {}
            (Some(h), Some((t, li, v, m))) if h.voxel == v && h.level as usize == li => {
                hits += 1;
                levels[li.min(1)] += 1;
                let vs = voxel_size_m(h.level);
                if (h.t - t).abs() > T_TOL_VOXELS * vs || h.material != m {
                    failures.push(format!("{ray:?}: dda {h:?} bf t {t} m {m}"));
                    continue;
                }
                swayed += (w.get_voxel(li, v) != m) as u32;
                let (_, _, n, near) = voxel_slab(&ray, h.voxel, h.level);
                if h.normal != n {
                    let a = h.normal.abs().max_position();
                    let b = n.abs().max_position();
                    if (near[a] - near[b]).abs() < 1e-4 * vs {
                        ties += 1;
                    } else {
                        failures.push(format!("{ray:?}: normal {h:?} vs {n}"));
                    }
                }
            }
            (Some(h), b) => {
                let (tn, tf, _, _) = voxel_slab(&ray, h.voxel, h.level);
                let earlier = b.is_none_or(|b| h.t <= b.0 + T_TOL_VOXELS * voxel_size_m(h.level));
                let solid = w.swayed_voxel(h.level as usize, h.voxel, &p) != 0;
                if solid && earlier && tf - tn < 2.0 * BF_STEP_VOXELS * voxel_size_m(0) {
                    clips += 1;
                } else if solid && earlier && b.is_some_and(|b| b.1 != h.level as usize) {
                    ties += 1;
                } else {
                    failures.push(format!("{ray:?}: dda {h:?} bf {b:?}"));
                }
            }
            (None, Some(b)) => failures.push(format!("{ray:?}: dda missed, bf {b:?}")),
        }
    }
    eprintln!("{hits} hits {levels:?}, {swayed} on swayed voxels, {clips} clips, {ties} ties");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(hits > rays / 3 && swayed > 40 && levels[1] > 20, "too few");
    assert!(clips + ties <= rays / 100);
}

#[test]
fn swayed_trace_is_the_same_with_and_without_boxes_and_off_is_plain() {
    let w = meadow();
    let p = params();
    let mut rng = Rng(9);
    let mut moved = 0;
    for _ in 0..3000 {
        let o = rng.vec3(Vec3::new(1.0, 3.6, 1.0), Vec3::new(7.0, 7.0, 7.0));
        let ray = Ray::new(o, rng.unit());
        let with = |boxes, sway| {
            w.trace_skipping(
                ray,
                0.0,
                12.0,
                0,
                TraceSkips {
                    boxes,
                    sway,
                    ..TraceSkips::NONE
                },
            )
            .hit
        };
        let a = with(true, Some(&p));
        let b = with(false, Some(&p));
        assert_eq!(
            a.map(|h| (h.t, h.voxel, h.normal, h.material, h.level)),
            b.map(|h| (h.t, h.voxel, h.normal, h.material, h.level))
        );
        // Off: the plain walk, bit for bit.
        let off = with(true, Some(&SwayParams::OFF));
        assert_eq!(
            off.map(|h| (h.t, h.voxel)),
            with(true, None).map(|h| (h.t, h.voxel))
        );
        moved += (a.map(|h| (h.t, h.voxel)) != off.map(|h| (h.t, h.voxel))) as u32;
    }
    assert!(moved > 50, "sway changed only {moved} hits");
}
