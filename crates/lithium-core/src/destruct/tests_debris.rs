//! Against brute force (`destruction-math.md` §18): connectivity, the
//! granular settle and chunk sizes.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

use super::connect::{ConnectScratch, MAX_COMPONENT_VOXELS};
use super::debris::{draw_sizes, rosin_rammler};
use super::fixed::ln;
use super::granular::SettleScratch;
use super::mask::{self, Mask};
use super::props::{PostTables, SETTLE_REACH};
use super::region::Region;
use super::tests::{empty_world, paint};
use super::work::Work;
use crate::consts::{brick_coord, brick_index_v};
use crate::materials::*;
use crate::object::OBJECT_GRID;
use crate::testutil::Rng;
use crate::testutil::mat::*;

const FACES6: [IVec3; 6] = mask::FACES;

/// A random porous world in `lo..hi`: supporting voxels (stone, dirt,
/// sand, wood) with density `p` percent, sprinkled foliage and water,
/// some whole uniform bricks.
fn porous_world(seed: u64, lo: IVec3, hi: IVec3, p: u32) -> crate::World {
    let mut w = empty_world();
    let mut rng = Rng(seed);
    let solids = [STONE, DIRT, SAND, WOOD, STONE_CRACKED];
    paint(&mut w, lo, hi, |v| {
        let h = crate::hash::hash3(seed as u32, v.x, v.y, v.z);
        let brick = crate::hash::hash3(seed as u32 ^ 77, v.x >> 3, v.y >> 3, v.z >> 3);
        if brick.is_multiple_of(9) {
            return STONE;
        }
        match h % 100 {
            x if x < p => solids[(h >> 8) as usize % solids.len()],
            x if x < p + 4 => GRASS_BLADE,
            x if x < p + 6 => WATER,
            _ => AIR,
        }
    });
    let _ = rng.next_u64();
    w
}

/// The working copy of `region` with the voxels of a ball removed, and
/// the removed set per slot.
fn carve(region: &Region, t: &PostTables, center: IVec3, r: i32) -> (Work, Vec<(usize, Mask)>) {
    let mut work = Work::default();
    work.reset(region);
    let mut air: BTreeMap<usize, Mask> = BTreeMap::new();
    for z in -r..=r {
        for y in -r..=r {
            for x in -r..=r {
                let v = center + IVec3::new(x, y, z);
                if x * x + y * y + z * z > r * r || !region.contains(v) {
                    continue;
                }
                let slot = region.slot_of(v >> 3);
                let vi = brick_index_v((v & 7).as_uvec3());
                if work.material_at(region, slot, vi) != 0
                    && t.supports[work.material_at(region, slot, vi) as usize]
                {
                    work.set_at(region, slot, vi, 0);
                    mask::set(air.entry(slot).or_insert(mask::NONE), vi);
                }
            }
        }
    }
    (work, air.into_iter().collect())
}

/// Floating components by brute force: every 6-connected component of
/// supporting voxels in the region, kept when it touches a removed voxel,
/// not the box edge or a missing slot, spans fewer than 64 voxels and
/// holds at most `MAX_COMPONENT_VOXELS`.
fn brute_floating(
    region: &Region,
    work: &Work,
    t: &PostTables,
    air: &[(usize, Mask)],
) -> BTreeSet<Vec<(i32, i32, i32)>> {
    let size = region.size_vox();
    let removed: BTreeSet<(i32, i32, i32)> = air
        .iter()
        .flat_map(|(slot, m)| {
            let base = region.slot_coord(*slot) * 8;
            mask::indices(m)
                .map(move |vi| base + brick_coord(vi).as_ivec3())
                .map(|v| (v.x, v.y, v.z))
                .collect::<Vec<_>>()
        })
        .collect();
    let supports = |v: IVec3| {
        region.contains(v)
            && !region.is_missing(region.slot_of(v >> 3))
            && t.supports[work.material(region, v) as usize]
    };
    let mut seen = BTreeSet::new();
    let mut out = BTreeSet::new();
    for z in 0..size.z {
        for y in 0..size.y {
            for x in 0..size.x {
                let s = IVec3::new(x, y, z);
                if !supports(s) || !seen.insert((x, y, z)) {
                    continue;
                }
                let mut comp = vec![s];
                let mut i = 0;
                let (mut seed, mut edge) = (false, false);
                while i < comp.len() {
                    let v = comp[i];
                    i += 1;
                    for d in FACES6 {
                        let n = v + d;
                        if !region.contains(n) || region.is_missing(region.slot_of(n >> 3)) {
                            edge = true;
                            continue;
                        }
                        if removed.contains(&(n.x, n.y, n.z)) {
                            seed = true;
                        }
                        if supports(n) && seen.insert((n.x, n.y, n.z)) {
                            comp.push(n);
                        }
                    }
                }
                let lo = comp.iter().fold(IVec3::splat(i32::MAX), |a, &b| a.min(b));
                let hi = comp.iter().fold(IVec3::splat(i32::MIN), |a, &b| a.max(b));
                if seed
                    && !edge
                    && (hi - lo).cmplt(IVec3::splat(OBJECT_GRID)).all()
                    && comp.len() as u32 <= MAX_COMPONENT_VOXELS
                {
                    let mut c: Vec<(i32, i32, i32)> =
                        comp.iter().map(|v| (v.x, v.y, v.z)).collect();
                    c.sort_unstable();
                    out.insert(c);
                }
            }
        }
    }
    out
}

#[test]
fn connectivity_matches_brute_force_labelling() {
    let t = PostTables::new(&crate::testutil::palette());
    let mut scratch = ConnectScratch::default();
    let mut total = 0;
    for case in 0..12u64 {
        // Cases 8 and up sit at the window's edge (+x beyond 128 is
        // unloaded): missing slots anchor.
        let off = if case >= 8 {
            IVec3::new(104, 0, 0)
        } else {
            IVec3::ZERO
        };
        let p = [38, 45, 52, 60][case as usize % 4];
        // Odd cases fill past the box: its edge and the span cap anchor.
        let half = if case % 2 == 0 { 20 } else { 48 };
        let w = porous_world(case + 1, off - half, (off + half).min(IVec3::splat(128)), p);
        let region = Region::capture_around(
            &w,
            (off >> 3i32) - 4,
            (off >> 3i32) + 3 + IVec3::new(2, 0, 0),
            (off >> 3i32) - 1,
            (off >> 3i32) + 1,
        )
        .unwrap();
        let mut rng = Rng(case * 13 + 5);
        let c = IVec3::new(
            32 + rng.below(8) as i32 - 4,
            32 + rng.below(8) as i32 - 4,
            32 + rng.below(8) as i32 - 4,
        );
        let (work, air) = carve(&region, &t, c, 2 + rng.below(4) as i32);
        scratch.run(&region, &work, &t, &air);
        let mut got = BTreeSet::new();
        for comp in &scratch.floating {
            let mut v: Vec<(i32, i32, i32)> = Vec::new();
            for (slot, m) in &comp.bricks {
                let base = region.slot_coord(*slot) * 8;
                for vi in mask::indices(m) {
                    let p = base + brick_coord(vi).as_ivec3();
                    v.push((p.x, p.y, p.z));
                }
            }
            v.sort_unstable();
            assert_eq!(v.len() as u32, comp.count);
            got.insert(v);
        }
        let expect = brute_floating(&region, &work, &t, &air);
        assert_eq!(got.len(), expect.len(), "case {case}: component count");
        assert_eq!(got, expect, "case {case}");
        total += got.len();
    }
    eprintln!("{total} floating components");
    assert!(total > 20, "the cases cut pieces loose: {total}");
}

/// Column heights over `lo..hi` (x, z) of a work copy: one above the
/// top supporting voxel below `top`.
fn heights(
    region: &Region,
    work: &Work,
    t: &PostTables,
    lo: IVec3,
    hi: IVec3,
    top: i32,
) -> BTreeMap<(i32, i32), (i32, u8)> {
    let mut out = BTreeMap::new();
    for z in lo.z..hi.z {
        for x in lo.x..hi.x {
            let h = (0..top)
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

#[test]
fn granular_settle_reaches_the_angle_of_repose() {
    let t = PostTables::new(&crate::testutil::palette());
    for (material, footprint, tall) in [(SAND, 10, 8), (GRAVEL, 8, 12), (DIRT, 6, 20)] {
        let mut w = empty_world();
        // A stone floor; the region's local floor is at y = 32.
        paint(
            &mut w,
            IVec3::new(-64, -64, -64),
            IVec3::new(64, 0, 64),
            |_| STONE,
        );
        let region = Region::capture(&w, IVec3::splat(-4), IVec3::splat(3)).unwrap();
        let mut work = Work::default();
        work.reset(&region);
        let base = IVec3::new(32 - footprint / 2, 40, 32 - footprint / 2);
        let mut deposits = Vec::new();
        for y in 0..tall {
            for z in 0..footprint {
                for x in 0..footprint {
                    deposits.push((base + IVec3::new(x, y, z), material));
                }
            }
        }
        let n = deposits.len();
        let mut settle = SettleScratch::default();
        settle.run(&region, &mut work, &t, &[], &deposits);
        assert!(!settle.capped);
        // Conserved: every deposit is somewhere above the floor.
        let size = region.size_vox();
        let mut count = 0;
        for z in 0..size.z {
            for y in 32..size.y {
                for x in 0..size.x {
                    count += (work.material(&region, IVec3::new(x, y, z)) == material) as usize;
                }
            }
        }
        assert_eq!(count, n, "material {material}: voxels conserved");
        // Every slope inside the settle box satisfies the rule.
        let r = SETTLE_REACH as i32;
        let blo = IVec3::new(base.x - r, 0, base.z - r);
        let bhi = IVec3::new(base.x + footprint + r, 0, base.z + footprint + r);
        let h = heights(&region, &work, &t, blo, bhi, base.y + tall + r);
        let mut peak = 0;
        for (&(x, z), &(hx, m)) in &h {
            peak = peak.max(hx - 32);
            if m != material {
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
                    if let Some(&(h2, _)) = h.get(&(x + dx * j, z + dz * j)) {
                        let allowed = t.rise[m as usize][diag][j as usize - 1] as i32;
                        assert!(
                            hx - h2 <= allowed,
                            "material {material}: column ({x}, {z}) {hx} vs {h2} at j {j}"
                        );
                    }
                }
            }
        }
        // And it is a pile, not a smear: about the cone of its volume at
        // the angle of repose (V = π r³ tanθ / 3, h = r tanθ, plus
        // cohesion).
        let phys = w.materials.physics(material);
        let tan = super::fixed::tan_deg(phys.repose_deg as f64);
        let r_cone = (3.0 * n as f64 / (std::f64::consts::PI * tan)).cbrt();
        let h_cone = r_cone * tan + 16.0 * phys.cohesion_m as f64;
        assert!(
            (peak as f64) > 0.6 * h_cone && (peak as f64) < 1.6 * h_cone + 2.0,
            "material {material}: peak {peak} vs cone {h_cone:.1}"
        );
    }
}

/// A sand tower taller than the settle box's default ceiling (the
/// event's top plus `J`), its base carved away: the whole tower comes
/// down; no sand is left hanging over the hollow (it once was, above the
/// box's ceiling).
#[test]
fn a_tower_of_sand_falls_whole_when_its_base_goes() {
    let t = PostTables::new(&crate::testutil::palette());
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |_| STONE,
    );
    paint(&mut w, IVec3::new(-6, 0, -6), IVec3::new(6, 28, 6), |_| {
        SAND
    });
    let region = Region::capture(&w, IVec3::splat(-4), IVec3::splat(3)).unwrap();
    let before = (0..64 * 64 * 64)
        .filter(|&i| region.material(IVec3::new(i % 64, i / 64 % 64, i / 4096)) == SAND)
        .count();
    let (mut work, air) = carve(&region, &t, IVec3::new(32, 35, 32), 4);
    let mut settle = SettleScratch::default();
    settle.run(&region, &mut work, &t, &air, &[]);
    let mut after = 0;
    for z in 0..64 {
        for x in 0..64 {
            for y in 1..64 {
                let v = IVec3::new(x, y, z);
                if work.material(&region, v) != SAND {
                    continue;
                }
                after += 1;
                assert_ne!(
                    work.material(&region, v - IVec3::Y),
                    AIR,
                    "sand hangs at {v}"
                );
            }
        }
    }
    let carved: usize = air
        .iter()
        .map(|(slot, m)| {
            mask::indices(m)
                .filter(|&vi| region.material_at(*slot, vi) == SAND)
                .count()
        })
        .sum();
    assert_eq!(after + carved, before, "sand is conserved");
    // And it slumped into a pile lower than the tower.
    let top = (33..64)
        .rev()
        .find(|&y| work.material(&region, IVec3::new(32, y, 32)) == SAND)
        .unwrap();
    assert!(top < 32 + 28 - 4, "top {top}");
}

/// "Only displaced voxels": a steep sand wall inside the settle box but
/// out of reach of anything the event moved stays as it is, while the
/// event's own sand slumps.
#[test]
fn the_settle_leaves_slopes_it_does_not_reach() {
    let t = PostTables::new(&crate::testutil::palette());
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |_| STONE,
    );
    // A wall 16 voxels tall and 2 thick: far steeper than sand's repose.
    paint(&mut w, IVec3::new(12, 0, -4), IVec3::new(14, 16, 4), |_| {
        SAND
    });
    let region = Region::capture(&w, IVec3::splat(-4), IVec3::splat(3)).unwrap();
    let mut work = Work::default();
    work.reset(&region);
    let mut deposits = Vec::new();
    // 16 tall: the box reaches 36 columns past it, the pile about 14.
    for y in 0..16 {
        for z in 27..37 {
            for x in 6..16 {
                deposits.push((IVec3::new(x, 40 + y, z), SAND));
            }
        }
    }
    let mut settle = SettleScratch::default();
    settle.run(&region, &mut work, &t, &[], &deposits);
    assert!(settle.moves > 0, "the deposit slumps");
    for z in 28..36 {
        for y in 32..48 {
            for x in 44..46 {
                let v = IVec3::new(x, y, z);
                assert_eq!(work.material(&region, v), SAND, "wall voxel {v} moved");
            }
        }
    }
}

#[test]
fn rosin_rammler_sizes_follow_the_cdf() {
    // Kolmogorov-Smirnov against F(x) = 1 - exp(ln 0.2 (x / P80)^n).
    let ln02 = ln(0.2);
    for (p80, n) in [(0.35, 1.2), (0.3, 0.8), (0.12, 2.0)] {
        let mut xs: Vec<f64> = (0..10_000)
            .map(|i| {
                let u = (crate::hash::hash3(7, i, 0, 0) as f64 + 0.5) / 4_294_967_296.0;
                rosin_rammler(p80, n, ln02, u)
            })
            .collect();
        xs.sort_by(f64::total_cmp);
        let cdf = |x: f64| 1.0 - (ln02 * super::fixed::pow(x / p80, n)).exp();
        let mut d: f64 = 0.0;
        for (i, &x) in xs.iter().enumerate() {
            let f = cdf(x);
            d = d
                .max((f - i as f64 / 1e4).abs())
                .max(((i + 1) as f64 / 1e4 - f).abs());
        }
        // The 1 % critical value for 10^4 draws is 1.63 / 100.
        assert!(d < 0.0163, "P80 {p80}, n {n}: KS {d}");
        // P80 is the 80th percentile.
        let at80 = xs[8000];
        assert!((at80 / p80 - 1.0).abs() < 0.05, "{at80} vs {p80}");
    }
    // Draws cover the volume, keep only sizes above the limit, largest
    // first, within the budget.
    let s = draw_sizes(0.35, 1.2, 3000.0, 9, 64, 8);
    assert!(!s.is_empty() && s.len() <= 8);
    assert!(s.windows(2).all(|w| w[0] >= w[1]) && s.iter().all(|&x| x >= 64));
}
