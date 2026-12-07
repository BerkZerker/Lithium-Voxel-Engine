//! Steps against brute force on random worlds (`destruction-math.md`
//! §18): the granular settle against the slope rule it promises, and the
//! brittle chunks against their contract.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

use super::debris::{Broken, chunks};
use super::granular::SettleScratch;
use super::props::{PostTables, SETTLE_REACH};
use super::region::Region;
use super::tests::{empty_world, paint};
use super::work::Work;
use crate::materials::*;
use crate::object::OBJECT_GRID;
use crate::testutil::Rng;
use crate::testutil::mat::*;

/// Column heights and top materials of a work copy (one above the top
/// supporting voxel; 0 for none).
fn heights(region: &Region, work: &Work, t: &PostTables) -> BTreeMap<(i32, i32), (i32, u8)> {
    let size = region.size_vox();
    let mut out = BTreeMap::new();
    for z in 0..size.z {
        for x in 0..size.x {
            let h = (0..size.y)
                .rev()
                .find(|&y| t.supports[work.material(region, IVec3::new(x, y, z)) as usize])
                .map_or(0, |y| y + 1);
            let m = if h > 0 {
                work.material(region, IVec3::new(x, h - 1, z))
            } else {
                0
            };
            out.insert((x, z), (h, m));
        }
    }
    out
}

/// Random granular terrain (sand, gravel, dirt columns of random heights
/// on stone) with random deposits over a footprint: afterwards every
/// column of the footprint satisfies the slope rule of §12 towards every
/// column within `J` (the settle visited all of them), material is
/// conserved and nothing granular stands on air.
#[test]
fn the_settle_meets_the_slope_rule_on_random_terrain() {
    let mut moves = 0;
    for seed in 0..5u64 {
        let mut rng = Rng(100 + seed);
        let mut w = empty_world();
        paint(
            &mut w,
            IVec3::new(-64, -64, -64),
            IVec3::new(64, 0, 64),
            |_| STONE,
        );
        let mats = [SAND, GRAVEL, DIRT];
        let mut cols = BTreeMap::new();
        for z in -32..32 {
            for x in -32..32 {
                let h = crate::hash::hash3(seed as u32, x >> 2, 0, z >> 2) % 7;
                let m = mats[(crate::hash::hash3(seed as u32, x >> 3, 1, z >> 3) % 3) as usize];
                cols.insert((x, z), (h as i32, m));
            }
        }
        paint(
            &mut w,
            IVec3::new(-32, 0, -32),
            IVec3::new(32, 8, 32),
            |v| {
                let (h, m) = cols[&(v.x, v.z)];
                if v.y < h { m } else { AIR }
            },
        );
        let t = PostTables::new(&w.materials);
        let region = Region::capture(&w, IVec3::splat(-4), IVec3::splat(3)).unwrap();
        let mut work = Work::default();
        work.reset(&region);
        // Deposits over a 20 x 20 footprint in the middle (local 22..42).
        let mut deposits = Vec::new();
        for z in 22..42 {
            for x in 22..42 {
                let (h, _) = cols[&(x - 32, z - 32)];
                for k in 0..rng.below(6) as i32 {
                    let m = mats[rng.below(3) as usize];
                    deposits.push((IVec3::new(x, 32 + h + 12 + k, z), m));
                }
            }
        }
        let count = |work: &Work| {
            let mut n = [0usize; 3];
            let size = region.size_vox();
            for z in 0..size.z {
                for y in 0..size.y {
                    for x in 0..size.x {
                        let m = work.material(&region, IVec3::new(x, y, z));
                        if let Some(i) = mats.iter().position(|&g| g == m) {
                            n[i] += 1;
                        }
                    }
                }
            }
            n
        };
        let mut before = count(&work);
        for (_, m) in &deposits {
            before[mats.iter().position(|g| g == m).unwrap()] += 1;
        }
        let mut settle = SettleScratch::default();
        settle.run(&region, &mut work, &t, &[], &deposits);
        assert!(!settle.capped);
        moves += settle.moves;
        assert_eq!(count(&work), before, "seed {seed}: conserved");
        let size = region.size_vox();
        for z in 0..size.z {
            for y in 1..size.y {
                for x in 0..size.x {
                    let v = IVec3::new(x, y, z);
                    if t.granular(work.material(&region, v)) {
                        assert_ne!(work.material(&region, v - IVec3::Y), AIR, "{v} hangs");
                    }
                }
            }
        }
        let h = heights(&region, &work, &t);
        let r = SETTLE_REACH as i32;
        for z in 22..42 {
            for x in 22..42 {
                let (hx, m) = h[&(x, z)];
                if !t.granular(m) {
                    continue;
                }
                for (dx, dz, diag) in [
                    (1, 0, 0),
                    (-1, 0, 0),
                    (0, 1, 0),
                    (0, -1, 0),
                    (1, 1, 1),
                    (1, -1, 1),
                    (-1, 1, 1),
                    (-1, -1, 1),
                ] {
                    for j in 1..=r {
                        let (h2, _) = h[&(x + dx * j, z + dz * j)];
                        let allowed = t.rise[m as usize][diag][j as usize - 1] as i32;
                        assert!(
                            hx - h2 <= allowed,
                            "seed {seed}: ({x}, {z}) {hx} vs {h2} at {j} along ({dx}, {dz})"
                        );
                    }
                }
            }
        }
    }
    assert!(moves > 1000, "the piles slumped: {moves} moves");
}

/// Brittle chunks of random broken sets: disjoint subsets of the broken
/// voxels, within the budget, the orphan floor and an object grid;
/// stretched along the grain for wood, compact for stone.
#[test]
fn brittle_chunks_keep_their_contract() {
    let t = PostTables::new(&crate::testutil::palette());
    let mut elongation = BTreeMap::new();
    for seed in 0..8u32 {
        // A rough ball of broken voxels around the origin, radius 18-26.
        let r = 18 + (seed % 3) as i32 * 4;
        let mut ball = Vec::new();
        for z in -r..=r {
            for y in -r..=r {
                for x in -r..=r {
                    let n = crate::hash::hash3(seed, x, y, z) % 8;
                    if x * x + y * y + z * z <= r * r && n != 0 {
                        ball.push(IVec3::new(x, y, z));
                    }
                }
            }
        }
        ball.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        for (material, axis) in [(STONE, None), (WOOD, Some(0u8)), (GLOW, None)] {
            let voxels: Vec<(IVec3, u8)> = ball.iter().map(|&v| (v, material)).collect();
            let axis_of = |_: IVec3| axis;
            let b = Broken {
                material,
                voxels: &voxels,
                axis: &axis_of,
            };
            let budget = 1 + (seed % 8) as usize;
            let out = chunks(&b, IVec3::ZERO, seed * 77, &t, budget);
            assert!(out.len() <= budget, "{material}: {} > {budget}", out.len());
            let all: BTreeSet<(i32, i32, i32)> = ball.iter().map(|v| (v.x, v.y, v.z)).collect();
            let mut used = BTreeSet::new();
            let floor = if material == GLOW { 8 } else { 64 };
            for p in &out {
                assert!(p.voxels.len() >= floor);
                let lo = p.voxels.iter().fold(IVec3::MAX, |a, v| a.min(v.0));
                let hi = p.voxels.iter().fold(IVec3::MIN, |a, v| a.max(v.0));
                assert!((hi - lo).cmplt(IVec3::splat(OBJECT_GRID)).all());
                for (v, m) in &p.voxels {
                    assert_eq!(*m, material);
                    assert!(all.contains(&(v.x, v.y, v.z)), "{v} was not broken");
                    assert!(used.insert((v.x, v.y, v.z)), "{v} in two chunks");
                }
                // Extent along x against the mean of y and z.
                let e = (hi - lo + 1).as_vec3();
                if p.voxels.len() >= 200 {
                    elongation
                        .entry(material)
                        .or_insert_with(Vec::new)
                        .push(e.x / (0.5 * (e.y + e.z)));
                }
            }
        }
    }
    let mean = |m: u8| {
        let v = &elongation[&m];
        v.iter().sum::<f32>() / v.len() as f32
    };
    assert!(mean(WOOD) > 1.6, "wood splinters along x: {}", mean(WOOD));
    assert!(
        (0.6..1.6).contains(&mean(STONE)),
        "stone is compact: {}",
        mean(STONE)
    );
}
