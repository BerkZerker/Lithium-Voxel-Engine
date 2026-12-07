//! Terrain generator tests: determinism, border consistency, LOD agreement
//! and a performance sanity check.

use std::time::Instant;

use glam::{IVec3, Vec3};
use lithium_core::ChunkKind;
use lithium_core::coords::world_to_chunk;
use lithium_core::{
    materials::AIR,
    testutil::mat::{
        BARK, DARK_LEAVES, GRASS_BLADE, GRASS_BLADE_DARK, GRASS_BLADE_LIGHT, LEAVES, LEAVES_DEEP,
        LEAVES_LIGHT, MUSHROOM, MUSHROOM_STEM, NEEDLES, STONE, WOOD,
    },
};
use std::sync::Arc;

use super::props::{PropKind, props_in_box};
use super::trees::Tree;
use crate::ChunkGenerator;
use crate::GeneratorPipeline;
use crate::builder::ChunkBuilder;

const SEED: u64 = 1234;

/// Generated voxels of a 64^3 box as a flat array (fast paths expanded).
pub(super) fn voxels(
    g: &GeneratorPipeline,
    lod: u8,
    min: IVec3,
    b: &mut ChunkBuilder,
) -> (ChunkKind, Vec<u8>) {
    let kind = g.generate_box(lod, min, b);
    let v = match kind {
        ChunkKind::Empty => vec![AIR; 64 * 64 * 64],
        ChunkKind::Uniform(m) => vec![m; 64 * 64 * 64],
        ChunkKind::Mixed => b.voxels().to_vec(),
    };
    (kind, v)
}

#[inline]
fn idx(x: i32, y: i32, z: i32) -> usize {
    (x + y * 64 + z * 4096) as usize
}

/// A tree near the origin to anchor tests on interesting terrain.
fn some_tree(g: &GeneratorPipeline) -> Arc<Tree> {
    some_tree_where(g, |_| true)
}

/// [`some_tree`] among the trees that pass `keep`.
fn some_tree_where(g: &GeneratorPipeline, keep: impl Fn(&Tree) -> bool) -> Arc<Tree> {
    // The first broadleaf of the meadows and forests common near the
    // origin (biomes moved them about).
    let mut trees = ["oak", "maple", "birch", "pompom"]
        .iter()
        .map(|n| trees_of(g, n))
        .find(|t| t.len() > 10)
        .expect("broadleaf trees somewhere near the origin");
    // One above the beaches (seas and lakes took the low ones).
    trees.retain(|t| t.base.y > 3.0 && keep(t));
    trees[trees.len() / 2].clone()
}

/// Trees of species `name` within 600 m of the origin (the small biomes
/// of hold few of any one species within 300 m).
fn trees_of(g: &GeneratorPipeline, name: &str) -> Vec<Arc<Tree>> {
    let set = g.terrain().trees.clone().expect("a trees stage");
    let mut trees = Vec::new();
    g.trees_in_box(
        Vec3::new(-600.0, -100.0, -600.0),
        Vec3::new(600.0, 200.0, 600.0),
        &mut trees,
    );
    trees.retain(|t| set.species[t.species as usize].name == name);
    trees
}

/// The middle of a tree's canopy: the mean of its leaves' centres.
fn canopy(t: &Tree) -> Vec3 {
    t.leaves.iter().map(|l| l.c).sum::<Vec3>() / t.leaves.len().max(1) as f32
}

/// Voxels of a 64^3 box at LOD 0 straddling chunks `a` and `a + axis`
/// (offset 32 along `axis`) that differ from those chunks' voxels.
fn straddle_mismatches(g: &GeneratorPipeline, a: IVec3, axis: IVec3) -> usize {
    straddle_mismatches_at(g, a, axis, 32)
}

/// [`straddle_mismatches`] with the box offset `off` (1..64) along `axis`.
pub(super) fn straddle_mismatches_at(
    g: &GeneratorPipeline,
    a: IVec3,
    axis: IVec3,
    off: i32,
) -> usize {
    let mut b = ChunkBuilder::new();
    let (_, va) = voxels(g, 0, a * 64, &mut b);
    let (_, vb) = voxels(g, 0, (a + axis) * 64, &mut b);
    let (_, vs) = voxels(g, 0, a * 64 + axis * off, &mut b);
    let mut mismatches = 0;
    for z in 0..64 {
        for y in 0..64 {
            for x in 0..64 {
                let p = IVec3::new(x, y, z) + axis * off;
                let k = p.dot(axis);
                let expect = if k < 64 {
                    va[idx(p.x, p.y, p.z)]
                } else {
                    let q = p - axis * 64;
                    vb[idx(q.x, q.y, q.z)]
                };
                mismatches += (vs[idx(x, y, z)] != expect) as usize;
            }
        }
    }
    mismatches
}

/// The L0 chunk containing the trunk base of a meadow tree: surface,
/// grass and wood (a forest tree may stand on a bare floor).
fn surface_chunk(g: &GeneratorPipeline) -> IVec3 {
    let t = g.terrain();
    let table = t.biomes.as_deref().expect("biomes");
    let tree = some_tree_where(g, |tr| {
        let (x, z) = (tr.base.x, tr.base.z);
        let m = table.at(&t.fields, x, z, t.fields.height(x, z));
        table.biomes[m.a as usize].name == "meadow" && m.w < 0.1
    });
    world_to_chunk(tree.base + Vec3::Y, 0)
}

#[test]
fn determinism() {
    let g1 = crate::testutil::world_pipeline(SEED);
    let g2 = crate::testutil::world_pipeline(SEED);
    let c = surface_chunk(&g1);
    let mut a = ChunkBuilder::new();
    let mut b = ChunkBuilder::new();
    b.fill(STONE); // stale contents must not leak into the result
    let (ka, va) = voxels(&g1, 0, c * 64, &mut a);
    let (kb, vb) = voxels(&g2, 0, c * 64, &mut b);
    assert_eq!(ka, ChunkKind::Mixed);
    assert_eq!(ka, kb);
    assert!(va == vb, "same seed, same chunk must be identical");
    // Re-generate with the same builder (scratch reuse).
    let (_, va2) = voxels(&g1, 0, c * 64, &mut a);
    assert!(va == va2);
    // A different seed differs.
    let (_, vc) = voxels(
        &crate::testutil::world_pipeline(SEED + 1),
        0,
        c * 64,
        &mut b,
    );
    assert!(va != vc);
    // Micro detail is present on a surface chunk.
    let blades = va
        .iter()
        .filter(|&&m| [GRASS_BLADE, GRASS_BLADE_LIGHT, GRASS_BLADE_DARK].contains(&m))
        .count();
    let wood = va.iter().filter(|&&m| m == WOOD).count();
    assert!(blades > 500, "grass blades: {blades}");
    assert!(wood > 50, "trunk voxels: {wood}");
}

#[test]
fn fast_paths_are_exact() {
    let g = crate::testutil::world_pipeline(SEED);
    let mut b = ChunkBuilder::new();
    assert_eq!(
        g.generate(0, IVec3::new(0, 40, 0), &mut b),
        ChunkKind::Empty
    );
    assert_eq!(
        g.generate(2, IVec3::new(0, -40, 0), &mut b),
        ChunkKind::Uniform(STONE)
    );
}

#[test]
fn neighbouring_chunks_agree_on_trees() {
    let g = crate::testutil::world_pipeline(SEED);
    let tree = some_tree(&g);
    let canopy = canopy(&tree);
    let ca = world_to_chunk(canopy, 0);
    // Put the border between A and B close to the canopy centre.
    let frac = canopy.x / 4.0 - ca.x as f32;
    let (a, bc) = if frac > 0.5 {
        (ca, ca + IVec3::X)
    } else {
        (ca - IVec3::X, ca)
    };
    let mut b1 = ChunkBuilder::new();
    let mut b2 = ChunkBuilder::new();
    let mut b3 = ChunkBuilder::new();
    let (_, va) = voxels(&g, 0, a * 64, &mut b1);
    let (_, vb) = voxels(&g, 0, bc * 64, &mut b2);
    // A box straddling the border: its halves must equal A's and B's.
    let (_, vs) = voxels(&g, 0, a * 64 + IVec3::new(32, 0, 0), &mut b3);
    let leaves = |v: &[u8]| {
        v.iter()
            .filter(|&&m| matches!(m, LEAVES | LEAVES_LIGHT | LEAVES_DEEP))
            .count()
    };
    assert!(
        leaves(&va) > 50 && leaves(&vb) > 50,
        "tree must span both chunks: {} {}",
        leaves(&va),
        leaves(&vb)
    );
    let mut mismatches = 0;
    for z in 0..64 {
        for y in 0..64 {
            for x in 0..64 {
                let expect = if x < 32 {
                    va[idx(x + 32, y, z)]
                } else {
                    vb[idx(x - 32, y, z)]
                };
                if vs[idx(x, y, z)] != expect {
                    mismatches += 1;
                }
            }
        }
    }
    assert_eq!(
        mismatches, 0,
        "voxels must be a pure function of their coordinate"
    );
    // Also straddle in z and y.
    let (_, vz) = voxels(&g, 0, a * 64 + IVec3::new(0, 17, 40), &mut b3);
    let (_, va_y) = voxels(&g, 0, a * 64 + IVec3::new(0, 64, 0), &mut b1);
    let (_, va_z) = voxels(&g, 0, a * 64 + IVec3::new(0, 0, 64), &mut b2);
    let (_, va_yz) = voxels(
        &g,
        0,
        a * 64 + IVec3::new(0, 64, 64),
        &mut ChunkBuilder::new(),
    );
    for z in 0..64 {
        for y in 0..64 {
            for x in 0..64 {
                let (gy, gz) = (y + 17, z + 40);
                let src = match (gy >= 64, gz >= 64) {
                    (false, false) => &va,
                    (true, false) => &va_y,
                    (false, true) => &va_z,
                    (true, true) => &va_yz,
                };
                assert_eq!(vz[idx(x, y, z)], src[idx(x, gy % 64, gz % 64)]);
            }
        }
    }
}

#[test]
fn branches_crossing_chunk_borders_agree() {
    let g = crate::testutil::world_pipeline(SEED);
    // A thick first branch segment whose ends lie in different chunks
    // along x (same chunk in y and z).
    let (limb, a, b) = trees_of(&g, "oak")
        .iter()
        .flat_map(|t| t.limbs.iter().step_by(2).copied().collect::<Vec<_>>())
        .find_map(|l| {
            let (a, b) = (world_to_chunk(l.a, 0), world_to_chunk(l.b, 0));
            let d = b - a;
            (d.x.abs() == 1 && d.y == 0 && d.z == 0).then_some((l, a, b))
        })
        .expect("some branch crosses an x chunk border");
    // Both chunks hold wood along the branch.
    let near_limb = |c: IVec3| {
        let (_, v) = voxels(&g, 0, c * 64, &mut ChunkBuilder::new());
        let seg = limb.b - limb.a;
        let mut n = 0;
        for (i, &m) in v.iter().enumerate() {
            if m != WOOD {
                continue;
            }
            let p = c * 64 + IVec3::new((i % 64) as i32, ((i / 64) % 64) as i32, (i / 4096) as i32);
            let q = (p.as_vec3() + 0.5) / 16.0;
            let t = ((q - limb.a).dot(seg) / seg.length_squared()).clamp(0.0, 1.0);
            n += (q.distance(limb.a + seg * t) < limb.ra + 0.05) as usize;
        }
        n
    };
    let (wa, wb) = (near_limb(a), near_limb(b));
    assert!(wa > 0 && wb > 0, "branch wood in both chunks: {wa} {wb}");
    let lo = if a.x < b.x { a } else { b };
    assert_eq!(straddle_mismatches(&g, lo, IVec3::X), 0);
}

#[test]
fn conifer_canopies_agree_across_borders() {
    let g = crate::testutil::world_pipeline(SEED);
    let pine = trees_of(&g, "pine")
        .into_iter()
        .find(|t| {
            // The trunk near a z border, so the crown spans two chunks.
            let f = (t.base.z / 4.0).fract().abs();
            !(0.3..0.7).contains(&f)
        })
        .expect("a pine near a chunk border");
    let mid = Vec3::new(
        pine.base.x,
        pine.base.y + pine.trunk_height * 0.45,
        pine.base.z,
    );
    let c = world_to_chunk(mid, 0);
    let (_, v) = voxels(&g, 0, c * 64, &mut ChunkBuilder::new());
    let needles = v
        .iter()
        .filter(|&&m| m == DARK_LEAVES || m == NEEDLES)
        .count();
    let bark = v.iter().filter(|&&m| m == BARK).count();
    assert!(
        needles > 300 && bark > 50,
        "pine needles {needles}, bark {bark}"
    );
    for axis in [IVec3::X, IVec3::Z, -IVec3::Z, IVec3::Y] {
        let lo = c.min(c + axis);
        let ax = axis.abs();
        assert_eq!(straddle_mismatches(&g, lo, ax), 0, "axis {axis}");
    }
}

#[test]
fn boulders_and_logs_agree_across_borders() {
    let g = crate::testutil::world_pipeline(SEED);
    let mut props = Vec::new();
    let pp = super::props::PropsParams::resolve(&super::PropsConfig::DEFAULT).unwrap();
    props_in_box(
        g.terrain(),
        &pp,
        Vec3::new(-600.0, -100.0, -600.0),
        Vec3::new(600.0, 200.0, 600.0),
        &mut props,
    );
    // A prop of each kind whose centre is within 0.6 m of an x border.
    for want_log in [false, true] {
        let p = props
            .iter()
            .find(|p| {
                let near = (p.at.x / 4.0 - (p.at.x / 4.0).round()).abs() < 0.15;
                near && matches!(p.kind, PropKind::Log { .. }) == want_log
            })
            .unwrap_or_else(|| panic!("a prop (log: {want_log}) near an x border"));
        let c = world_to_chunk(p.at + Vec3::new(0.5, 0.0, 0.0), 0);
        let (_, v) = voxels(&g, 0, c * 64, &mut ChunkBuilder::new());
        let m = if want_log { WOOD } else { STONE };
        let found = v.iter().filter(|&&x| x == m).count();
        assert!(found > 20, "{:?}: {found} voxels of {m}", p.kind);
        for (lo, axis) in [
            (c - IVec3::X, IVec3::X),
            (c, IVec3::Z),
            (c - IVec3::Y, IVec3::Y),
        ] {
            assert_eq!(
                straddle_mismatches(&g, lo, axis),
                0,
                "{:?} axis {axis}",
                p.kind
            );
        }
    }
}

#[test]
fn forest_floor_has_mushrooms() {
    let g = crate::testutil::world_pipeline(SEED);
    let mut b = ChunkBuilder::new();
    let (mut caps, mut stems) = (0, 0);
    for t in trees_of(&g, "oak").iter().take(60) {
        let c = world_to_chunk(t.base + Vec3::Y * 0.5, 0);
        let (_, v) = voxels(&g, 0, c * 64, &mut b);
        caps += v.iter().filter(|&&m| m == MUSHROOM).count();
        stems += v.iter().filter(|&&m| m == MUSHROOM_STEM).count();
    }
    assert!(
        caps > 20 && stems > 5,
        "mushroom caps {caps}, stems {stems}"
    );
}

#[test]
fn lod1_is_a_plausible_downsample_of_lod0() {
    let g = crate::testutil::world_pipeline(SEED);
    // A tree standing 2-6 m above the bottom of its level 1 chunk (8 m
    // tall), so the chunk holds ground as well as the tree, outside the
    // cave regions (caves are carved at level 0 only).
    let f = &g.terrain().fields;
    let tree = some_tree_where(&g, |t| {
        (2.0..6.0).contains(&t.base.y.rem_euclid(8.0))
            && [-12.0, 12.0]
                .iter()
                .all(|d| f.cave_region(t.base.x + d, t.base.z + d) == 0.0)
    });
    let coarse = world_to_chunk(tree.base + Vec3::Y * 2.0, 1);
    let mut b = ChunkBuilder::new();
    let (_, vc) = voxels(&g, 1, coarse * 64, &mut b);
    // The 2x2x2 fine chunks under the coarse one, as one 128^3 array.
    let mut fine = vec![0u8; 128 * 128 * 128];
    for o in 0..8 {
        let off = IVec3::new(o & 1, (o >> 1) & 1, o >> 2);
        let (_, v) = voxels(&g, 0, (coarse * 2 + off) * 64, &mut b);
        for z in 0..64 {
            for y in 0..64 {
                for x in 0..64 {
                    let p = off * 64 + IVec3::new(x, y, z);
                    fine[(p.x + p.y * 128 + p.z * 16384) as usize] = v[idx(x, y, z)];
                }
            }
        }
    }
    // Water is not solid (its coarse surface rounds to the nearest coarse
    // voxel boundary, water-math §12).
    let solid = |m: u8| m != 0 && m != lithium_core::testutil::mat::WATER;
    let fine_solid = |p: IVec3| {
        p.cmpge(IVec3::ZERO).all()
            && p.cmplt(IVec3::splat(128)).all()
            && solid(fine[(p.x + p.y * 128 + p.z * 16384) as usize])
    };
    let (mut coarse_solid, mut exact, mut dilated, mut fine_only) = (0, 0, 0, 0);
    for z in 0..64 {
        for y in 0..64 {
            for x in 0..64 {
                let c = IVec3::new(x, y, z);
                let any_exact =
                    (0..8).any(|o| fine_solid(c * 2 + IVec3::new(o & 1, (o >> 1) & 1, o >> 2)));
                if solid(vc[idx(x, y, z)]) {
                    coarse_solid += 1;
                    exact += any_exact as u32;
                    let any_dilated = (0..64)
                        .any(|o| fine_solid(c * 2 - 1 + IVec3::new(o & 3, (o >> 2) & 3, o >> 4)));
                    dilated += any_dilated as u32;
                } else if any_exact {
                    fine_only += 1;
                }
            }
        }
    }
    let exact_f = exact as f32 / coarse_solid as f32;
    let dilated_f = dilated as f32 / coarse_solid as f32;
    let fine_only_f = fine_only as f32 / coarse_solid as f32;
    eprintln!(
        "coarse solid {coarse_solid}: exact footprint {exact_f:.4}, dilated {dilated_f:.4}, fine-only {fine_only_f:.4}"
    );
    assert!(coarse_solid > 10_000, "chunk should contain terrain");
    assert!(
        dilated_f > 0.995,
        "coarse solid must have fine solid nearby: {dilated_f}"
    );
    assert!(
        exact_f > 0.97,
        "coarse solid should mostly have fine solid children: {exact_f}"
    );
    assert!(
        fine_only_f < 0.05,
        "coarse should not lose much fine detail: {fine_only_f}"
    );
}

#[test]
fn lod0_mixed_chunk_is_fast_enough_in_debug() {
    let g = crate::testutil::world_pipeline(SEED);
    let c = surface_chunk(&g);
    let mut b = ChunkBuilder::new();
    g.generate(0, c, &mut b); // warm the scratch allocations
    let t = Instant::now();
    let kind = g.generate(0, c, &mut b);
    let packed = b.pack();
    let ms = t.elapsed().as_secs_f64() * 1e3;
    eprintln!(
        "LOD0 mixed chunk: {ms:.2} ms ({} mixed bricks)",
        packed.mixed.len()
    );
    assert_eq!(kind, ChunkKind::Mixed);
    assert!(ms < 50.0, "generation took {ms:.1} ms");
}

/// Release timing: `cargo test --release -p lithium-gen -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_surface_chunks() {
    // A fixed spot (the default camera's surroundings for seed 1: grass,
    // trees, a slope) so numbers stay comparable when the flora changes.
    let g = crate::testutil::tuning_pipeline(1);
    let center = world_to_chunk(Vec3::new(0.0, g.height_at(0.0, 0.0), 0.0), 0);
    let mut b = ChunkBuilder::new();
    let (mut n, mut mixed) = (0, 0);
    let t = Instant::now();
    for z in -4..4 {
        for x in -4..4 {
            for y in -1..2 {
                let c = center + IVec3::new(x, y, z);
                if g.generate(0, c, &mut b) == ChunkKind::Mixed {
                    mixed += 1;
                    std::hint::black_box(b.pack());
                }
                n += 1;
            }
        }
    }
    let ms = t.elapsed().as_secs_f64() * 1e3;
    eprintln!(
        "{n} LOD0 chunks around the surface ({mixed} mixed): {:.2} ms per chunk, {:.2} ms per mixed chunk",
        ms / n as f64,
        ms / mixed.max(1) as f64
    );
}

/// An unaligned box through a cave samples the cave field on the same
/// global grid as the real chunks, so it agrees with them voxel for voxel
/// (offsets that are not multiples of the cave grid included).
#[test]
fn caves_agree_across_unaligned_boxes() {
    let g = crate::testutil::world_pipeline(SEED);
    let mut b = ChunkBuilder::new();
    // An underground chunk with caves: air well below the surface.
    let mut found = None;
    'search: for z in -40..40 {
        for x in -40..40 {
            let h = g.height_at(x as f32 * 4.0 + 2.0, z as f32 * 4.0 + 2.0);
            let y = ((h - 8.0) / 4.0).floor() as i32;
            let c = IVec3::new(x, y, z);
            let (_, v) = voxels(&g, 0, c * 64, &mut b);
            let air = v.iter().filter(|&&m| m == AIR).count();
            if air > 2000 {
                found = Some(c);
                break 'search;
            }
        }
    }
    let c = found.expect("a cave chunk near the origin");
    for axis in [IVec3::X, IVec3::Y, IVec3::Z] {
        for off in [1, 30, 33] {
            assert_eq!(
                straddle_mismatches_at(&g, c, axis, off),
                0,
                "chunk {c} axis {axis} offset {off}"
            );
        }
    }
}

/// Seeds that differ only above bit 32 give different worlds (the old
/// 32-bit fold made these two identical).
#[test]
fn every_seed_bit_matters() {
    let (a, b) = (0x1_0000_0005u64, 0x2_0000_0006u64);
    let fold = |s: u64| (s ^ (s >> 32)) as u32;
    assert_eq!(fold(a), fold(b), "they collide under the old fold");
    let (ga, gb) = (
        crate::testutil::world_pipeline(a),
        crate::testutil::world_pipeline(b),
    );
    let c = surface_chunk(&ga);
    let mut bld = ChunkBuilder::new();
    let (_, va) = voxels(&ga, 0, c * 64, &mut bld);
    let (_, vb) = voxels(&gb, 0, c * 64, &mut bld);
    assert!(va != vb);
    assert_ne!(ga.height_at(10.0, -20.0), gb.height_at(10.0, -20.0));
    // Seeds below 2^32 use the low word unchanged.
    assert_eq!(super::field::feature_seed(SEED, 7), SEED as u32);
}

/// Level 2 has no blades but keeps their colour: on a meadow the top
/// voxel of most columns is a blade or flower material, not the darker
/// turf under the blades. Checked at the full grass density
/// (`grass_scale_permille` 1000): a sparser pack shows more turf by
/// design, which `gen-stats --albedo-scan` measures as the LOD step.
#[test]
fn coarse_meadow_keeps_the_blade_colour() {
    use super::config::StageConfig;
    use lithium_core::{
        materials::{FLAG_BLADE, FLAG_TREE},
        testutil::mat::GRASS,
    };
    let mut config = crate::testutil::world_config(SEED);
    let Some(StageConfig::Biomes(biomes)) = config.stage_mut("biomes") else {
        panic!("the test world has a biomes stage");
    };
    biomes.grass_scale_permille = 1000;
    let g = config
        .build(&crate::testutil::world_materials())
        .expect("the test world builds");
    let materials = crate::testutil::world_materials();
    let mut b = ChunkBuilder::new();
    let t = g.terrain();
    let table = t.biomes.as_deref().expect("biomes");
    let tree = some_tree_where(&g, |tr| {
        let (x, z) = (tr.base.x, tr.base.z);
        let m = table.at(&t.fields, x, z, t.fields.height(x, z));
        table.biomes[m.a as usize].name == "meadow" && m.w < 0.1
    });
    let c = world_to_chunk(tree.base, 2);
    let (_, v) = voxels(&g, 2, c * 64, &mut b);
    let (mut blades, mut turf, mut columns) = (0, 0, 0);
    for z in 0..64 {
        for x in 0..64 {
            let top = (0..64)
                .rev()
                .map(|y| v[idx(x, y, z)])
                .find(|&m| m != AIR && materials.get(m).flags & FLAG_TREE == 0);
            let Some(m) = top else {
                continue;
            };
            columns += 1;
            blades += (materials.get(m).flags & FLAG_BLADE != 0) as u32;
            turf += (m == GRASS) as u32;
        }
    }
    assert!(columns > 2000, "the chunk holds the ground: {columns}");
    // Taller blades are sparser, so even at scale 1000 about a fifth of
    // the tops are turf (coarse colour counts clover and turf between
    // blades).
    // Generator 27's clearings took the first meadow tree, and the next
    // one's chunk has 2473 blade and 627 turf tops of 4096 (a quarter of
    // the blades, where the old chunk had under a quarter).
    assert!(
        blades * 2 > columns && turf * 3 < blades,
        "blade tops {blades}, turf tops {turf} of {columns} columns"
    );
}
