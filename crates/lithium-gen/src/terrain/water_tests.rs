//! Generated water: lakes are contained, seas fill below the sea level,
//! every level agrees, and no plant stands in water.

use glam::{IVec3, Vec2};
use lithium_core::{materials::AIR, testutil::mat::WATER};

use super::*;
use crate::ChunkGenerator;
use crate::GeneratorPipeline;
use crate::builder::ChunkBuilder;
use crate::terrain::StageConfig;

fn generator(seed: u64) -> GeneratorPipeline {
    crate::testutil::world_pipeline(seed)
}

/// Find a few lakes of the default config around the origin.
fn some_lakes(g: &GeneratorPipeline, n: usize) -> Vec<Lake> {
    let mut out = Vec::new();
    let mut all = Vec::new();
    for r in 1..40 {
        let half = Vec2::splat(r as f32 * 400.0);
        lakes_in_box(
            g.fields(),
            g.water(),
            &g.terrain().collapse,
            g.terrain().seed,
            -half,
            half,
            &mut all,
        );
        if all.len() >= n {
            out.extend(all.iter().take(n).copied());
            return out;
        }
    }
    panic!("no lakes found");
}

/// Every wet column of a lake is surrounded by columns that are wet at
/// the same level or whose ground is at or above it, or (a lake with an
/// outlet) at or above its lip: nothing drains but through the outlet,
/// and the outlet holds the lake down to its lip.
#[test]
fn lakes_are_contained() {
    let g = generator(7);
    // About one lake in ten spills at its rim into falling land.
    let lakes = some_lakes(&g, 40);
    assert!(
        lakes.iter().any(|l| l.outlet.is_some()),
        "no outlet among {} lakes",
        lakes.len()
    );
    for l in &lakes {
        assert_contained(&g, l);
    }
}

/// Asserts lake `l` of `g` is contained: every wet column is surrounded
/// by columns wet at the same level or whose ground is at or above it, or
/// (a lake with an outlet) at or above its lip.
fn assert_contained(g: &GeneratorPipeline, l: &Lake) {
    let floor = l.outlet.map_or(l.level, |o| o.lip);
    let mut lowest = f32::INFINITY;
    let step = 1.0 / 16.0;
    let n = (l.reach / step).ceil() as i32 + 2;
    let at = |i: i32, j: i32| {
        let x = l.centre.x + i as f32 * step;
        let z = l.centre.y + j as f32 * step;
        column(
            std::slice::from_ref(l),
            &[],
            None,
            x,
            z,
            g.fields().height(x, z),
        )
    };
    let mut wet = 0;
    for j in -n..=n {
        for i in -n..=n {
            let (_, top) = at(i, j);
            let Some(t) = top else { continue };
            if l.outlet.is_some_and(|o| t <= o.lip) {
                // The outlet's dry channel.
                continue;
            }
            wet += 1;
            assert_eq!(t, l.level);
            for (di, dj) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (g2, t2) = at(i + di, j + dj);
                if t2 != Some(t) {
                    lowest = lowest.min(g2);
                }
                assert!(
                    t2 == Some(t) || g2 >= floor,
                    "lake {:?}: column ({i}, {j}) drains into ({}, {}): ground {g2} level {t}",
                    l.cell,
                    i + di,
                    j + dj
                );
            }
        }
    }
    assert!(wet > 100, "lake {:?} holds almost no water", l.cell);
    if let Some(o) = l.outlet {
        assert_eq!(
            lowest, o.lip,
            "lake {:?}: the outlet is its lowest rim",
            l.cell
        );
        assert!(o.lip < l.level);
        assert!(l.lip_voxel().is_some());
    }
    // The level sits on a level 0 voxel boundary.
    assert_eq!((l.level * 16.0).fract(), 0.0);
}

/// Generated chunks hold water exactly where the columns say, at every
/// level: no water over solid ground, none above the surface, none in
/// the air beside a lake; generation is the same in any chunk order.
#[test]
fn chunks_hold_the_columns_water() {
    let g = generator(7);
    let lake = some_lakes(&g, 1)[0];
    let mut b = ChunkBuilder::new();
    for lod in 0..4u8 {
        let vs = lithium_core::coords::voxel_size_m(lod);
        let c = ((lake.centre / vs) / 64.0).floor().as_ivec2();
        let cy = ((lake.level / vs) / 64.0).floor() as i32;
        let coord = IVec3::new(c.x, cy, c.y);
        let mut wet = 0;
        // The chunk at the lake's level and the one under it (a level on a
        // chunk's floor puts the water in the chunk below).
        for coord in [coord, coord - IVec3::Y] {
            g.generate(lod, coord, &mut b);
            let base = coord * 64;
            for z in 0..64 {
                for x in 0..64 {
                    let v = IVec3::new(base.x + x, 0, base.z + z);
                    let (px, pz) = ((v.x as f32 + 0.5) * vs, (v.z as f32 + 0.5) * vs);
                    let top = g.water_at(px, pz);
                    for y in 0..64 {
                        let m = b.get(x as u32, y as u32, z as u32);
                        let wy = ((base.y + y) as f32 + 0.5) * vs;
                        if m == WATER {
                            wet += 1;
                            let t = top.expect("water only in wet columns");
                            assert!(wy < t, "water above the surface at lod {lod}");
                        } else if m == AIR
                            && let Some(t) = top
                            && wy > g.height_at(px, pz) - vs
                        {
                            assert!(
                                wy >= t,
                                "air under a lake surface at lod {lod} ({x}, {y}, {z})"
                            );
                        }
                    }
                }
            }
        }
        assert!(wet > 0, "lod {lod}: no water in the lake's chunks");
    }
}

/// With the sea on, a column below the sea level holds water up to it;
/// with water off, the same terrain has none.
#[test]
fn seas_fill_lowlands_and_water_can_be_turned_off() {
    let on = generator(3);
    let mut cfg = crate::testutil::world_config(3);
    cfg.set(StageConfig::Water(WaterConfig::OFF));
    let off = cfg
        .build(&crate::testutil::world_materials())
        .expect("pipeline");
    let mut found = 0;
    for i in -200..200 {
        let (x, z) = (i as f32 * 37.0, i as f32 * -23.0);
        let h = on.height_at(x, z);
        if h < -0.5 && on.water_at(x, z).is_some() {
            assert_eq!(on.water_at(x, z), Some(0.0));
            assert_eq!(off.water_at(x, z), None);
            found += 1;
        }
    }
    assert!(found > 5, "no sea found along the line");
}

/// Prints the lakes near the origin of seed 1 (for picking cameras).
#[test]
#[ignore = "prints lakes"]
fn print_lakes_near_origin() {
    let g = generator(1);
    let mut all = Vec::new();
    lakes_in_box(
        g.fields(),
        g.water(),
        &g.terrain().collapse,
        g.terrain().seed,
        Vec2::splat(-800.0),
        Vec2::splat(800.0),
        &mut all,
    );
    all.sort_by(|a, b| a.centre.length().total_cmp(&b.centre.length()));
    for l in all.iter().take(8) {
        println!(
            "lake {:?}: centre {:.1} radius {:.1} level {:.3} depth {:.2} ground at centre {:.2}",
            l.cell,
            l.centre,
            l.radius,
            l.level,
            l.depth,
            g.height_at(l.centre.x, l.centre.y)
        );
    }
}

/// Prints the rivers near the origin of seed 1 (for picking cameras):
/// the head, the middle and the mouth, the level and what it flows into.
#[test]
#[ignore = "prints rivers"]
fn print_rivers_near_origin() {
    let g = generator(1);
    let mut all = some_rivers(&g);
    all.sort_by(|a, b| {
        let (pa, pb) = (
            a.samples[a.samples.len() / 2].p,
            b.samples[b.samples.len() / 2].p,
        );
        pa.length().total_cmp(&pb.length())
    });
    for r in all.iter().take(12) {
        let (s0, sm, s1) = (
            &r.samples[0],
            &r.samples[r.samples.len() / 2],
            &r.samples[r.mouth],
        );
        println!(
            "river {:?}: {} m to the {} at level {:.2}, head {:.1} (ground {:.2}), middle {:.1} (ground {:.2}, {:.1} m wide), mouth {:.1} ({:.1} m wide)",
            r.cell,
            r.mouth,
            if r.to_sea { "sea" } else { "lake" },
            r.level,
            s0.p,
            g.fields().height(s0.p.x, s0.p.y),
            sm.p,
            g.fields().height(sm.p.x, sm.p.y),
            2.0 * sm.half_width,
            s1.p,
            2.0 * s1.half_width,
        );
    }
}

/// Rivers within 1.6 km of the origin.
fn some_rivers(g: &GeneratorPipeline) -> Vec<std::sync::Arc<crate::terrain::rivers::River>> {
    let mut all = Vec::new();
    let half = Vec2::splat(1600.0);
    crate::terrain::rivers::rivers_in_box(
        g.fields(),
        g.water(),
        &g.terrain().collapse,
        g.terrain().seed,
        &g.terrain().rivers,
        -half,
        half,
        &mut all,
    );
    all
}

/// The lakes and rivers near `p` (within `r` metres), as the water
/// stage collects them for a chunk.
fn water_near(g: &GeneratorPipeline, p: Vec2, r: f32) -> (Vec<Lake>, Vec<NearRiver>) {
    let t = g.terrain();
    let (lo, hi) = (p - r, p + r);
    let mut lakes = Vec::new();
    lakes_in_box(
        g.fields(),
        g.water(),
        &t.collapse,
        t.seed,
        lo,
        hi,
        &mut lakes,
    );
    let mut found = Vec::new();
    crate::terrain::rivers::rivers_in_box(
        g.fields(),
        g.water(),
        &t.collapse,
        t.seed,
        &t.rivers,
        lo,
        hi,
        &mut found,
    );
    let rivers = found
        .into_iter()
        .filter_map(|river| {
            let mut segs = Vec::new();
            river.segments_in_box(lo, hi, &mut segs);
            (!segs.is_empty()).then_some(NearRiver { river, segs })
        })
        .collect();
    (lakes, rivers)
}

/// Rivers are flat and born at rest: every channel column holds water at
/// its river's level (or the sea's or lake's, the same), and every column
/// with water is surrounded by columns that hold water at least as high
/// or whose ground is at or above its surface, with the lakes, the other
/// rivers and the sea around them.
#[test]
fn rivers_are_flat_and_contained() {
    let g = generator(1);
    let rivers = some_rivers(&g);
    assert!(rivers.len() >= 4, "{} rivers", rivers.len());
    let sea = g.water().sea.then(|| g.water().sea_level_m());
    let step = 1.0 / 16.0;
    let mut wet = 0;
    let mut leaks = Vec::new();
    for r in &rivers {
        // Around every seventh sample and the mouth, a 3 m square.
        for (k, s) in r.samples.iter().enumerate() {
            if k % 7 != 0 && k != r.mouth {
                continue;
            }
            let (lakes, near) = water_near(&g, s.p, 8.0 + s.half_width);
            let at = |x: f32, z: f32| column(&lakes, &near, sea, x, z, g.fields().height(x, z));
            let o = (s.p / step).floor();
            for j in (-24..=24).step_by(3) {
                for i in (-24..=24).step_by(3) {
                    let (x, z) = ((o.x + i as f32 + 0.5) * step, (o.y + j as f32 + 0.5) * step);
                    let (g0, top) = at(x, z);
                    let Some(t) = top else { continue };
                    if g0 >= t {
                        continue;
                    }
                    if (Vec2::new(x, z) - s.p).length() < 0.5 * s.half_width
                        && k <= r.mouth
                        && t != r.level
                        && lakes.is_empty()
                    {
                        leaks.push(format!(
                            "river {:?}: channel at ({x}, {z}) holds {t}, not {}",
                            r.cell, r.level
                        ));
                    }
                    wet += 1;
                    for (dx, dz) in [(step, 0.0), (-step, 0.0), (0.0, step), (0.0, -step)] {
                        let (g2, t2) = at(x + dx, z + dz);
                        if !(t2.is_some_and(|u| u >= t) || g2 >= t) {
                            leaks.push(format!(
                                "river {:?}: ({x}, {z}) level {t} drains to ground {g2} water {t2:?}",
                                r.cell
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(wet > 1000, "rivers hold almost no water");
    assert!(
        leaks.is_empty(),
        "{} leaks, first: {:?}",
        leaks.len(),
        &leaks[..leaks.len().min(5)]
    );
}

/// Lake cells on land around the origin (100 x 100 of them): those
/// whose middle lies in `biome` and those elsewhere, and how many of
/// each hold a lake; asserts a lake of a cell in `biome` is no larger
/// than `scale` of the water stage's largest.
fn lakes_by_biome(g: &GeneratorPipeline, biome: &str, scale: f32) -> [u32; 4] {
    let (f, t, cfg) = (g.fields(), g.terrain(), g.water());
    let table = t.biomes.as_deref().expect("biomes");
    let b = table.index_of(biome).expect("the biome") as u8;
    let inside = |p: Vec2| table.at(f, p.x, p.y, f.height(p.x, p.y)).a == b;
    let cell = cfg.lake_cell();
    let small = scale * cfg.lake_radius_max_cm as f32 / 100.0 + 1e-3;
    let mut n = [0u32; 4];
    for cz in -50..50 {
        for cx in -50..50 {
            let p = Vec2::new(cx as f32 + 0.5, cz as f32 + 0.5) * cell;
            if f.height(p.x, p.y) < f.sea_level + 1.0 {
                continue;
            }
            let lake = Lake::for_cell(f, cfg, &t.collapse, t.seed, cx, cz);
            let k = if inside(p) { 0 } else { 2 };
            n[k] += 1;
            n[k + 1] += lake.is_some() as u32;
            if let Some(l) = lake.filter(|_| k == 0) {
                assert!(l.radius <= small, "{l:?}");
            }
        }
    }
    n
}

/// T8: the test world's moor (`lakes_permille` 2500,
/// `lake_radius_permille` 550) holds over 1.5 times the lakes it holds
/// at the water stage's chance and size, and its lakes are small.
#[test]
fn moors_hold_many_small_tarns() {
    let [moor_cells, tarns, ..] = lakes_by_biome(&generator(1), "moor", 0.55);
    let mut c = crate::testutil::world_config(1);
    let Some(StageConfig::Biomes(biomes)) = c.stage_mut("biomes") else {
        panic!("the test world has a biomes stage");
    };
    for b in biomes.biomes.iter_mut().filter(|b| b.name == "moor") {
        (b.lakes_permille, b.lake_radius_permille) = (1000, 1000);
    }
    let plain = c
        .build(&crate::testutil::world_materials())
        .expect("pipeline");
    let [_, lakes, ..] = lakes_by_biome(&plain, "moor", 1.0);
    assert!(moor_cells > 20, "{moor_cells} moor cells");
    assert!(2 * tarns > 3 * lakes, "{tarns} tarns, {lakes} lakes");
}

/// The moor's lakes in the tuning world (`$LITHIUM_TEST_PACK`).
#[test]
#[ignore]
fn print_moor_tarns() {
    let g = crate::testutil::tuning_pipeline(1);
    println!("{:?}", lakes_by_biome(&g, "moor", 1.0));
}

/// The lakes and rivers within 2 km of the origin (tuning aid: the
/// terrain detail must not cost water, its bodies laid out on the ground
/// without it; `LITHIUM_TEST_PACK=<pack> cargo test --release -p
/// lithium-gen print_water_bodies -- --ignored --nocapture`).
#[test]
#[ignore]
fn print_water_bodies() {
    let g = crate::testutil::tuning_pipeline(1);
    let (f, t) = (g.fields(), g.terrain());
    let (lo, hi) = (Vec2::splat(-2048.0), Vec2::splat(2048.0));
    let mut lakes = Vec::new();
    lakes_in_box(f, g.water(), &t.collapse, t.seed, lo, hi, &mut lakes);
    let mut rivers = Vec::new();
    let cache = super::super::rivers::RiverCache::default();
    rivers_in_box(
        f,
        g.water(),
        &t.collapse,
        t.seed,
        &cache,
        lo,
        hi,
        &mut rivers,
    );
    let metres: usize = rivers.iter().map(|r| r.samples.len()).sum();
    println!(
        "lakes {}, rivers {} ({metres} m)",
        lakes.len(),
        rivers.len()
    );
}

/// T9: the test world's karst holds cenotes within 2.4 km of the origin:
/// contained, their water at least 4 m (the least drop) under the first
/// dry column out from the centre in every direction (a sheer wall), its
/// level on a voxel boundary, no outlet.
#[test]
fn cenotes_are_sheer_contained_shafts() {
    let g = generator(1);
    let mut lakes = Vec::new();
    lakes_in_box(
        g.fields(),
        g.water(),
        &g.terrain().collapse,
        g.terrain().seed,
        Vec2::splat(-2400.0),
        Vec2::splat(2400.0),
        &mut lakes,
    );
    let cenotes: Vec<&Lake> = lakes.iter().filter(|l| l.cenote).collect();
    assert!(cenotes.len() >= 2, "{} cenotes", cenotes.len());
    let drop = g.water().cenotes.drop_min_cm as f32 / 100.0;
    for l in cenotes.iter().take(4) {
        assert!(l.outlet.is_none());
        assert_contained(&g, l);
        for k in 0..16 {
            let a = k as f32 * std::f32::consts::TAU / 16.0;
            let dir = Vec2::new(crate::math::cos(a), crate::math::sin(a));
            let wall = (0..)
                .map(|i| l.centre + dir * (i as f32 / 16.0))
                .find_map(|p| {
                    let (ground, top) = l.column(p.x, p.y, g.fields().height(p.x, p.y))?;
                    top.is_none().then_some(ground)
                })
                .expect("a wall");
            assert!(
                wall >= l.level + drop,
                "{:?}: wall {wall} over {}",
                l.cell,
                l.level
            );
        }
    }
}

/// T6: with every biome of the test world freezing its lakes under
/// 50 cm of ice, the lake nearest the origin wears ice at its surface at
/// every level (at least a voxel thick), its water under the ice.
#[test]
fn frozen_lakes_wear_ice_at_every_level() {
    use lithium_core::testutil::mat::ICE;
    let mut c = crate::testutil::world_config(7);
    let Some(StageConfig::Biomes(biomes)) = c.stage_mut("biomes") else {
        panic!("the test world has a biomes stage");
    };
    for b in biomes.biomes.iter_mut() {
        (b.lake_ice, b.lake_ice_cm) = ("ice".into(), 50);
    }
    let g = c
        .build(&crate::testutil::world_materials())
        .expect("pipeline");
    let lake = some_lakes(&g, 1)[0];
    assert_eq!(lake.ice, (ICE, 0.5));
    let mut b = ChunkBuilder::new();
    for lod in 0..4u8 {
        let vs = lithium_core::coords::voxel_size_m(lod);
        let under = lake.level - 0.5f32.max(vs);
        let c = ((lake.centre / vs) / 64.0).floor().as_ivec2();
        let cy = ((lake.level / vs) / 64.0).floor() as i32;
        let (mut ice, mut water) = (0, 0);
        for coord in [IVec3::new(c.x, cy, c.y), IVec3::new(c.x, cy - 1, c.y)] {
            g.generate(lod, coord, &mut b);
            let base = coord * 64;
            for z in 0..64 {
                for x in 0..64 {
                    let (px, pz) = (
                        ((base.x + x) as f32 + 0.5) * vs,
                        ((base.z + z) as f32 + 0.5) * vs,
                    );
                    if (Vec2::new(px, pz) - lake.centre).length() > 0.5 * lake.radius {
                        continue;
                    }
                    let ground = g.height_at(px, pz);
                    for y in 0..64 {
                        let wy = ((base.y + y) as f32 + 0.5) * vs;
                        match b.get(x as u32, y as u32, z as u32) {
                            m if m == ICE && wy > ground => {
                                ice += 1;
                                assert!(wy < lake.level && wy >= under - 1e-3, "ice at {wy}");
                            }
                            m if m == WATER => {
                                water += 1;
                                assert!(wy < under + 1e-3, "water over the ice at {wy}");
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        assert!(ice > 0, "lod {lod}: no ice");
        assert!(lod > 0 || water > 0, "no water under the ice");
    }
}
