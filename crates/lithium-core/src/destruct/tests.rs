//! The force fill against brute force (`destruction-math.md` §18).

use std::collections::BTreeSet;

use glam::{IVec3, UVec3};

use super::fill::{Outcome, decide};
use super::grain::GrainCache;
use super::tables::{DIRS, KIND_BLOCK};
use super::*;
use crate::attr::StructureByte;
use crate::config::{LevelConfig, WorldConfig};
use crate::consts::brick_index_v;
use crate::materials::*;
use crate::packed::PackedChunk;
use crate::testutil::Rng;
use crate::testutil::mat::*;

/// A one-level world of 4^3 chunks (voxels -128..128 on every axis), all
/// loaded and empty.
pub(super) fn empty_world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        w.insert_packed(0, c, &PackedChunk::empty()).unwrap();
    }
    w
}

/// Write brick `gb` (global brick coordinate) of level 0.
pub(super) fn put_brick(w: &mut World, gb: IVec3, b: &Brick) {
    w.store_brick(0, gb >> 3i32, brick_index_v((gb & 7).as_uvec3()), b)
        .unwrap();
}

/// Fill voxels `lo..hi` (exclusive) with `f(v)`, brick by brick.
pub(super) fn paint(w: &mut World, lo: IVec3, hi: IVec3, f: impl Fn(IVec3) -> u8) {
    let (blo, bhi) = (lo >> 3i32, (hi - 1) >> 3i32);
    for z in blo.z..=bhi.z {
        for y in blo.y..=bhi.y {
            for x in blo.x..=bhi.x {
                let gb = IVec3::new(x, y, z);
                let mut b =
                    w.expand_brick(w.brick_ref(0, gb >> 3i32, brick_index_v((gb & 7).as_uvec3())));
                for i in 0..512 {
                    let v = gb * 8 + crate::consts::brick_coord(i).as_ivec3();
                    if v.cmpge(lo).all() && v.cmplt(hi).all() {
                        b.set_index(i, f(v));
                    }
                }
                put_brick(w, gb, &b);
            }
        }
    }
}

const MIXED: [u8; 16] = [
    AIR,
    AIR,
    STONE,
    STONE,
    DIRT,
    DIRT,
    SAND,
    GRAVEL,
    WOOD,
    WOOD,
    BARK,
    GRASS,
    WATER,
    GLOW,
    PLANK,
    GRASS_BLADE,
];
const UNIFORM: [u8; 8] = [STONE, DIRT, SAND, WOOD, GRAVEL, GRASS, PLANK, BARK];

/// A random cube of `half` voxels around the origin: uniform bricks,
/// empty bricks, random voxels (air, water, foliage, planks), a
/// tilted log and a trunk for the grain.
pub(super) fn random_world(seed: u64, half: i32) -> World {
    let mut w = empty_world();
    let mut rng = Rng(seed);
    let bh = half / 8;
    for z in -bh..bh {
        for y in -bh..bh {
            for x in -bh..bh {
                let gb = IVec3::new(x, y, z);
                let r = rng.below(10);
                let b = if r < 4 {
                    Brick::filled(UNIFORM[rng.below(UNIFORM.len() as u32) as usize])
                } else if r < 5 {
                    Brick::EMPTY
                } else {
                    let mut b = Brick::EMPTY;
                    let solid_bias = rng.below(3);
                    for i in 0..512 {
                        let m = MIXED[rng.below(MIXED.len() as u32) as usize];
                        let m = if m == AIR && solid_bias > 0 && rng.below(2) == 0 {
                            STONE
                        } else {
                            m
                        };
                        b.set_index(i, m);
                    }
                    b
                };
                put_brick(&mut w, gb, &b);
            }
        }
    }
    // A trunk and a log so grain inference has something to find.
    let tx = rng.below(16) as i32 - 8;
    paint(
        &mut w,
        IVec3::new(tx, -half, -3),
        IVec3::new(tx + 5, half, 2),
        |_| WOOD,
    );
    paint(
        &mut w,
        IVec3::new(-half, 4, 5),
        IVec3::new(half, 8, 9),
        |v| {
            if (v.x + v.y) % 9 == 0 { BARK } else { WOOD }
        },
    );
    w
}

/// A command at a random non-air voxel near the centre.
pub(super) fn random_command(w: &World, rng: &mut Rng, max_force: f32) -> DestroyCommand {
    let origin = loop {
        let v = IVec3::new(
            rng.below(16) as i32 - 8,
            rng.below(16) as i32 - 8,
            rng.below(16) as i32 - 8,
        );
        if w.get_voxel(0, v) != 0 {
            break v;
        }
    };
    let presets = crate::testutil::tools::registry();
    let p = presets
        .at(rng.below(presets.len() as u32) as usize)
        .unwrap();
    p.command(
        origin,
        rng.unit(),
        rng.range(0.2, max_force),
        rng.next_u64() as u32,
    )
}

/// Labels by brute force: sweep every reachable voxel until nothing
/// changes (`destruction-math.md` §6: the same greatest solution).
fn brute_labels(job: &DestroyJob) -> Vec<(IVec3, u32)> {
    let region = &job.region;
    let t = &job.tables;
    let size = region.size_vox();
    let reach = (t.reach_q8 >> 8) as i32 + 3;
    let lo = (t.origin - reach).max(IVec3::ZERO);
    let hi = (t.origin + reach + 1).min(size);
    let mut grain = GrainCache::default();
    grain.reset(region.slot_count());
    // Every non-blocking voxel near the origin, with its multiplier and
    // grain axis computed independently of the fill's pages.
    let mut cells: Vec<(IVec3, u8, u64, u8)> = Vec::new();
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                let m = region.material(v);
                if t.kind[m as usize] == KIND_BLOCK {
                    continue;
                }
                let n = DIRS
                    .iter()
                    .filter(|&&d| t.confines[region.material(v + d) as usize])
                    .count() as u8;
                // The voxel's stored axis, else the fill's page axis:
                // inferred when any unstored voxel of the brick is
                // grained (a seam may enter a plain voxel with a grained
                // neighbour's cost).
                let slot = region.slot_of(v >> 3i32);
                let vi = brick_index_v((v & 7).as_uvec3());
                let stored = region.structure_page(slot);
                let grained = (0..512).any(|i| {
                    let mat = region.material_at(slot, i);
                    t.grained[mat as usize]
                        && stored.is_none_or(|p| super::grain::stored_axis(p[i]).is_none())
                });
                let inferred = if grained {
                    grain.axis(region, slot, &t.grained)
                } else {
                    super::grain::VERTICAL
                };
                let axis =
                    super::grain::stored_axis(region.structure_at(slot, vi).0).unwrap_or(inferred);
                let mult = t.mult(v, m, n) as u32 as u64;
                let mult = (mult * t.fracture_factor(v, m, region.colour(v))) >> 16;
                cells.push((v, m, mult, axis));
            }
        }
    }
    let index = |v: IVec3| -> Option<usize> {
        if v.cmpge(lo).all() && v.cmplt(hi).all() {
            let d = hi - lo;
            let r = v - lo;
            Some((r.x + d.x * (r.y + d.y * r.z)) as usize)
        } else {
            None
        }
    };
    let d = hi - lo;
    let mut slot_of = vec![usize::MAX; (d.x * d.y * d.z) as usize];
    for (i, c) in cells.iter().enumerate() {
        slot_of[index(c.0).unwrap()] = i;
    }
    let mut label = vec![0u32; cells.len()];
    if let Some(i) = index(t.origin)
        .map(|j| slot_of[j])
        .filter(|&i| i != usize::MAX)
    {
        label[i] = t.force;
    } else {
        return Vec::new();
    }
    loop {
        let mut changed = false;
        for i in 0..cells.len() {
            let (v, m, mult, axis) = cells[i];
            let mut best = label[i];
            for (k, off) in DIRS.iter().enumerate() {
                let u = v - *off;
                let Some(j) = index(u).map(|j| slot_of[j]).filter(|&j| j != usize::MAX) else {
                    continue;
                };
                let fu = label[j];
                if fu == 0 {
                    continue;
                }
                let (_, propagate) = decide(t, u, cells[j].1, fu, 0);
                if !propagate || !t.passes(cells[j].1, m, u) {
                    continue;
                }
                let (cu, cv) = (region.colour(u), region.colour(v));
                let c = t.edge_cost(cells[j].1, cu, m, cv, k, axis, mult);
                best = best.max(t.transfer(fu, c, cells[j].1, k));
            }
            if best > label[i] {
                label[i] = best;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    cells
        .iter()
        .zip(label)
        .filter(|(_, l)| *l > 0)
        .map(|(c, l)| (c.0, l))
        .collect()
}

/// Broken voxels as `(x, y, z)`.
pub(super) type VoxelSet = BTreeSet<(i32, i32, i32)>;
/// Worn voxels as `(x, y, z, wear)`.
pub(super) type DamageSet = BTreeSet<(i32, i32, i32, u8)>;

/// The (broken, worn) voxels of a plan, as global coordinates.
pub(super) fn outcome_sets(plan: &DestroyPlan) -> (VoxelSet, DamageSet) {
    let mut broken = BTreeSet::new();
    for (gb, mask) in &plan.removed {
        for i in 0..512 {
            if mask[i >> 6] >> (i & 63) & 1 != 0 {
                let v = *gb * 8 + crate::consts::brick_coord(i).as_ivec3();
                broken.insert((v.x, v.y, v.z));
            }
        }
    }
    let damaged = plan
        .wear
        .iter()
        .map(|&(v, _, w)| (v.x, v.y, v.z, w))
        .collect();
    (broken, damaged)
}

#[test]
fn fine_fill_matches_brute_force_relaxation() {
    let cases = [
        (1u64, 16, 2.5),
        (2, 16, 1.5),
        (3, 24, 1.2),
        (4, 16, 3.0),
        (5, 24, 0.8),
        (6, 16, 2.0),
    ];
    let nonzero = fill_against_brute_force(&cases, random_world);
    assert!(nonzero > 10_000, "the cases reach something: {nonzero}");
}

/// Phase: the same with pieces (seams between colours, mortar-like colour
/// 0 gaps) and fracture cells in the stone.
#[test]
fn fine_fill_with_seams_and_fracture_matches_brute_force() {
    let cases = [
        (11u64, 16, 2.5),
        (12, 16, 1.5),
        (13, 24, 1.2),
        (14, 16, 3.0),
    ];
    let nonzero = fill_against_brute_force(&cases, |seed, half| {
        let mut w = random_world(seed, half);
        super::tests_seams::with_fracture(&mut w);
        super::tests_seams::colour_blocks(&mut w, half, seed as u32);
        w
    });
    assert!(nonzero > 5_000, "the cases reach something: {nonzero}");
}

/// Phase: the same with stored grain on some wood voxels (random axes,
/// half of the wood keeps the inferred axis, so bricks mix both), with
/// and without seams.
#[test]
fn fine_fill_with_stored_grain_matches_brute_force() {
    let cases = [(21u64, 16, 2.5), (22, 16, 1.5), (23, 24, 1.2)];
    let grain = |w: &mut World, half: i32, seed: u32| {
        for z in -half..half {
            for y in -half..half {
                for x in -half..half {
                    let v = IVec3::new(x, y, z);
                    let h = crate::hash::hash3(seed ^ 0x5eed, x, y, z);
                    if !matches!(w.get_voxel(0, v), WOOD | BARK) || h & 1 == 0 {
                        continue;
                    }
                    let b = w.structure(v);
                    let byte =
                        StructureByte(b.0 & !StructureByte::GRAIN_MASK | (1 + (h >> 1) % 13) as u8);
                    w.set_structure(v, byte).unwrap();
                }
            }
        }
    };
    let nonzero = fill_against_brute_force(&cases, |seed, half| {
        let mut w = random_world(seed, half);
        grain(&mut w, half, seed as u32);
        w
    });
    assert!(nonzero > 5_000, "the cases reach something: {nonzero}");
    let nonzero = fill_against_brute_force(&cases, |seed, half| {
        let mut w = random_world(seed, half);
        super::tests_seams::colour_blocks(&mut w, half, seed as u32);
        grain(&mut w, half, seed as u32);
        w
    });
    assert!(nonzero > 5_000, "the cases reach something: {nonzero}");
}

/// Run three random commands per case on `world(seed, half)` and check
/// the fine fill's labels and outcomes against brute force; returns the
/// voxels labelled.
fn fill_against_brute_force(cases: &[(u64, i32, f32)], world: impl Fn(u64, i32) -> World) -> usize {
    let mut scratch = DestroyScratch::default();
    let mut nonzero = 0;
    for &(seed, half, max_force) in cases {
        let w = world(seed, half);
        let mut rng = Rng(seed * 77 + 1);
        for _ in 0..3 {
            let cmd = random_command(&w, &mut rng, max_force);
            let job = w.destroy_job(&cmd).unwrap();
            scratch.fill.run_fine(&job.region, &job.tables, u32::MAX);
            assert!(!scratch.fill.capped);
            let brute = brute_labels(&job);
            nonzero += brute.len();
            for &(v, l) in &brute {
                assert_eq!(
                    scratch.fill.label(&job.region, v),
                    l,
                    "seed {seed} {cmd:?} voxel {v}"
                );
            }
            // And nothing else got a label.
            let labelled = (0..scratch.fill.used)
                .map(|p| {
                    scratch.fill.pages[p]
                        .best
                        .iter()
                        .filter(|&&b| b > 0)
                        .count()
                })
                .sum::<usize>();
            assert_eq!(labelled, brute.len(), "seed {seed}");
            // The outcomes follow from the labels.
            let mut broken = 0;
            let mut damaged = 0;
            for &(v, l) in &brute {
                match decide(&job.tables, v, job.region.material(v), l, 0).0 {
                    Outcome::Break => broken += 1,
                    Outcome::Wear(_) => damaged += 1,
                    Outcome::Nothing => {}
                }
            }
            assert_eq!(
                (scratch.fill.broken.len(), scratch.fill.worn.len()),
                (broken, damaged)
            );
        }
    }
    nonzero
}

#[test]
fn step_maps_never_add_force_and_are_monotone() {
    let reg = crate::testutil::palette();
    let mut rng = Rng(9);
    for _ in 0..20 {
        let cmd = crate::testutil::tools::registry()
            .at(rng.below(4) as usize)
            .unwrap()
            .command(
                IVec3::ZERO,
                rng.unit(),
                rng.range(0.1, 16.0),
                rng.next_u64() as u32,
            );
        let t = FillTables::new(&reg, &cmd, IVec3::splat(-64));
        for m in 0..=TORCH_FLAME_CORE {
            if t.kind[m as usize] == KIND_BLOCK {
                continue;
            }
            for d in 0..26 {
                for n in [0u8, 13, 26] {
                    let mult = t.mult(IVec3::new(d as i32, n as i32, 3), m, n);
                    let c = t.cost(m, d, (d % 13) as u8, mult);
                    assert!(c >= 1);
                    let mut prev = 0;
                    for f in (0..=MAX_FORCE_Q10).step_by(97) {
                        let g = t.transfer(f, c, m, d);
                        assert!(g <= f.saturating_sub(1) || f == 0, "{m} {d} {f}");
                        assert!(g >= prev, "monotone");
                        prev = g;
                    }
                }
            }
        }
    }
}

/// Mostly uniform stone, dirt and sand with a few holes.
fn uniform_world(seed: u64) -> World {
    let mut w = empty_world();
    let mut rng = Rng(seed);
    let mats = [DIRT, DIRT, SAND, STONE, GRAVEL];
    for z in -6..6 {
        for y in -6..4 {
            for x in -6..6 {
                let gb = IVec3::new(x, y, z);
                let layer = mats[((y + 6) / 3) as usize % mats.len()];
                let b = if rng.below(25) == 0 {
                    let mut b = Brick::filled(layer);
                    for i in 0..512 {
                        if rng.below(4) == 0 {
                            b.set_index(i, 0);
                        }
                    }
                    b
                } else {
                    Brick::filled(layer)
                };
                put_brick(&mut w, gb, &b);
            }
        }
    }
    w
}

#[test]
fn coarse_pass_is_a_large_subset_of_the_exact_fill() {
    let mut exact = DestroyScratch::default();
    let mut coarse = DestroyScratch::default();
    let (mut total_exact, mut total_coarse, mut interior) = (0usize, 0usize, 0u32);
    for seed in 0..6u64 {
        let w = uniform_world(seed);
        let mut rng = Rng(seed + 100);
        for _ in 0..2 {
            let presets = crate::testutil::tools::registry();
            let tool = presets.at((seed % 4) as usize).unwrap();
            let origin = IVec3::new(
                rng.below(24) as i32 - 12,
                rng.below(24) as i32 - 24,
                rng.below(24) as i32 - 12,
            );
            let cmd = tool.command(origin, rng.unit(), rng.range(1.2, 3.0), seed as u32);
            let job = w.destroy_job(&cmd).unwrap();
            let a = job_plan(&job, &mut exact, false);
            let b = job_plan(&job, &mut coarse, true);
            let (ea, _) = outcome_sets(&a);
            let (eb, _) = outcome_sets(&b);
            assert!(
                eb.is_subset(&ea),
                "seed {seed}: coarse broke a voxel the exact fill keeps"
            );
            assert!(
                eb.len() * 100 >= ea.len() * 95,
                "seed {seed} {cmd:?}: coarse {} of exact {}",
                eb.len(),
                ea.len()
            );
            total_exact += ea.len();
            total_coarse += eb.len();
            interior += b.report.interior_bricks;
        }
    }
    assert!(
        interior > 50,
        "the coarse pass clears whole bricks: {interior}"
    );
    eprintln!(
        "coarse kept {total_coarse} of {total_exact} broken voxels, {interior} interior bricks"
    );
}

/// The plan of `job` with the coarse pass forced on or off.
pub(super) fn job_plan(
    job: &DestroyJob,
    scratch: &mut DestroyScratch,
    coarse: bool,
) -> DestroyPlan {
    if coarse {
        scratch
            .coarse
            .run(&mut scratch.fill, &job.region, &job.tables);
    } else {
        scratch.coarse.interior.clear();
        scratch
            .fill
            .run_fine(&job.region, &job.tables, MAX_FINE_POPS);
    }
    post::build_plan(job, scratch)
}

#[test]
fn plans_are_pure_functions_of_the_job() {
    let w = random_world(11, 16);
    let mut rng = Rng(5);
    let mut warm = DestroyScratch::default();
    for _ in 0..6 {
        let cmd = random_command(&w, &mut rng, 4.0);
        let job = w.destroy_job(&cmd).unwrap();
        let a = job.run(&mut warm);
        let b = job.clone().run(&mut DestroyScratch::default());
        assert_eq!(a.writes, b.writes);
        assert_eq!(a.wear, b.wear);
        assert_eq!(a.removed, b.removed);
    }
}

#[test]
fn zero_force_changes_nothing_and_reach_is_bounded() {
    let w = random_world(3, 24);
    let tool = crate::testutil::tools::blast();
    let zero = tool.command(IVec3::ZERO, glam::Vec3::Y, 0.0, 1);
    let plan = w.plan_destroy(&zero).unwrap();
    assert!(plan.writes.is_empty() && plan.wear.is_empty());
    let cmd = tool.command(IVec3::new(2, 1, -3), glam::Vec3::Y, 1.0, 7);
    let plan = w.plan_destroy(&cmd).unwrap();
    let r = cmd.reach_m() * 16.0;
    let (broken, damaged) = outcome_sets(&plan);
    assert!(!broken.is_empty());
    for (x, y, z) in broken {
        assert!(
            (IVec3::new(x, y, z) - cmd.origin).as_vec3().length() < r,
            "past the reach"
        );
    }
    for (x, y, z, _) in damaged {
        assert!((IVec3::new(x, y, z) - cmd.origin).as_vec3().length() < r);
    }
}

#[test]
fn force_crosses_water_and_breaks_the_bed() {
    // A lake 1.5 m deep over a dirt bed; the charge sits in the water.
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -48, -64),
        IVec3::new(64, -24, 64),
        |_| DIRT,
    );
    paint(
        &mut w,
        IVec3::new(-64, -24, -64),
        IVec3::new(64, 0, 64),
        |_| WATER,
    );
    let tool = crate::testutil::tools::blast();
    let cmd = tool.command(IVec3::new(0, -4, 0), glam::Vec3::NEG_Y, 4.0, 3);
    let plan = w.plan_destroy(&cmd).unwrap();
    let (broken, _) = outcome_sets(&plan);
    assert!(!broken.is_empty(), "the bed breaks");
    for &(x, y, z) in &broken {
        assert_eq!(
            w.get_voxel(0, IVec3::new(x, y, z)),
            DIRT,
            "only the bed breaks"
        );
        assert!(y < -24);
    }
    // Water voxels are never written.
    for (gb, b) in &plan.writes.bricks {
        for i in 0..512 {
            let v = *gb * 8 + crate::consts::brick_coord(i).as_ivec3();
            if w.get_voxel(0, v) == WATER {
                assert_eq!(b.get_index(i), WATER);
            }
        }
    }
    // Air stops force: the same charge in air above dry ground breaks
    // nothing (the origin is air).
    let mut dry = empty_world();
    paint(
        &mut dry,
        IVec3::new(-64, -48, -64),
        IVec3::new(64, -24, 64),
        |_| DIRT,
    );
    assert!(dry.plan_destroy(&cmd).unwrap().writes.is_empty());
}

#[test]
fn wood_splits_further_along_its_grain() {
    // A long horizontal log along x: the crater reaches further along it
    // than across it.
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-100, -8, -8),
        IVec3::new(100, 8, 8),
        |_| WOOD,
    );
    let tool = crate::testutil::tools::blast();
    let cmd = tool.command(IVec3::new(0, 0, 0), glam::Vec3::Y, 2.5, 1);
    let plan = w.plan_destroy(&cmd).unwrap();
    let (broken, _) = outcome_sets(&plan);
    let ext = |axis: usize| {
        broken
            .iter()
            .map(|b| [b.0, b.1, b.2][axis].abs())
            .max()
            .unwrap_or(0)
    };
    assert!(ext(0) > ext(1) + 3, "along {} across {}", ext(0), ext(1));
}

#[test]
fn stone_cracks_before_it_breaks() {
    // destruction-math §17: a pickaxe hit on stone cracks, the second
    // breaks.
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |_| STONE,
    );
    let pick = crate::testutil::tools::registry()
        .get("pickaxe")
        .unwrap()
        .clone();
    let cmd = pick.command(IVec3::new(0, -1, 0), glam::Vec3::NEG_Y, pick.force, 4);
    let mut h = crate::EditHistory::default();
    let first = w.plan_destroy(&cmd).unwrap();
    assert_eq!(first.report.broken, 0);
    assert!(first.report.damaged > 0);
    h.destroy(&mut w, first).unwrap();
    assert!(w.wear_of(cmd.origin) > 0);
    let second = w.plan_destroy(&cmd).unwrap();
    assert!(second.report.broken > 0, "{:?}", second.report);
    h.destroy(&mut w, second).unwrap();
    assert_eq!(w.get_voxel(0, cmd.origin), AIR);
}
