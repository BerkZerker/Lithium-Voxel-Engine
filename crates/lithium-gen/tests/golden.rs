//! Golden chunk hashes: content hashes of a fixed set of generated chunks
//! of the engine test world (`testdata/`), checked into the repo. The
//! generator must reproduce them bit for bit on every platform and thread
//! count; a change here means generated worlds changed, which needs a
//! `GENERATOR_VERSION` bump and new values (a change of the test world's
//! own files needs new values only).
//!
//! The set (seed 1, generator version 34; 13, 16, 28 and 29 changed nothing here): the surface chunk at the
//! origin at all four default levels, a level 0 chunk with caves, both
//! chunks of a tree whose trunk crosses a chunk border, a shore chunk at
//! the water line, the rubble cone of the collapsed cavern nearest the
//! origin, the sea, the lake nearest the origin, the notch of the lake
//! outlet nearest the origin, the river nearest the origin, a banded cliff
//! and a snow cap; a deep cave floor, a grotto, a volcano's lava, a
//! floating island, a formation and the terrain forms (craters, tepuis,
//! salt, karst, a sea cliff, a crevasse, basalt, a channel, a fjord,
//! coastal columns) (`print_golden_candidates` finds them).

use glam::IVec3;
use lithium_core::PackedChunk;
use lithium_core::materials::AIR;
use lithium_core::state_hash::packed_hash;
use lithium_core::testutil::mat::{
    BARK, GRAVEL, ICE, LIMESTONE, MOSS, SAND, SANDSTONE, SNOW, STONE, WATER, WOOD,
};
use lithium_gen::{
    ChunkBuilder, GENERATOR_VERSION, GeneratorPipeline, GeneratorRegistry, StageConfig,
    TerrainConfig, generate_packed,
};

/// The test world's material table: the engine test palette (whose ids
/// `lithium_core::testutil::mat` names) plus `testdata/world_materials.toml`.
fn world_materials() -> lithium_core::MaterialRegistry {
    static TABLE: std::sync::OnceLock<lithium_core::MaterialRegistry> = std::sync::OnceLock::new();
    TABLE
        .get_or_init(|| {
            let text = format!(
                "{}\n{}",
                lithium_core::testutil::PALETTE_TOML,
                include_str!("../testdata/world_materials.toml")
            );
            lithium_core::MaterialRegistry::from_toml(&text)
                .expect("the test world's materials parse")
        })
        .clone()
}

/// The test world's `generator.toml`.
const GENERATOR: &str = include_str!("../testdata/world_generator.toml");

/// The test world's generator stages for `seed`.
fn world_config(seed: u64) -> TerrainConfig {
    TerrainConfig::from_toml(GENERATOR, seed).expect("the test world's generator parses")
}

/// The test world for `seed`.
fn world_pipeline(seed: u64) -> GeneratorPipeline {
    world_config(seed)
        .build(&world_materials())
        .expect("the test world builds")
}

/// Voxels of a packed chunk whose material passes `keep`.
fn count_in(p: &PackedChunk, keep: impl Fn(u8) -> bool) -> usize {
    p.data
        .bricks
        .iter()
        .map(|r| match r.kind() {
            lithium_core::BrickRefKind::Uniform(u) if keep(u) => 512,
            lithium_core::BrickRefKind::Empty if keep(AIR) => 512,
            lithium_core::BrickRefKind::Pool(j) => p.mixed[j as usize]
                .voxels
                .iter()
                .filter(|&&v| keep(v))
                .count(),
            _ => 0,
        })
        .sum()
}

/// The test world's materials the checks count that the engine test
/// palette lacks: lava and a grotto's decorations, by name.
struct Deep {
    lava: u8,
    obsidian: u8,
    basalt: u8,
    grotto: [bool; 256],
}

fn deep_ids() -> &'static Deep {
    static DEEP: std::sync::OnceLock<Deep> = std::sync::OnceLock::new();
    DEEP.get_or_init(|| {
        let m = world_materials();
        let id = |n: &str| {
            m.id_of(n)
                .unwrap_or_else(|| panic!("the test world has no {n}"))
        };
        let mut grotto = [false; 256];
        for n in [
            "dripstone",
            "glass",
            "stained_glass_red",
            "stained_glass_green",
            "stained_glass_blue",
            "glow_crystal",
            "glowcap",
            "glowcap_stem",
            "glow_moss",
        ] {
            grotto[id(n) as usize] = true;
        }
        Deep {
            lava: id("lava"),
            obsidian: id("obsidian"),
            basalt: id("basalt"),
            grotto,
        }
    })
}

/// A grotto's decorations: dripstone, crystals, glowcaps and glow moss.
fn is_grotto(m: u8) -> bool {
    deep_ids().grotto[m as usize]
}

/// Rock a formation is made of (the strata's and the biomes' bands).
fn is_solid(m: u8) -> bool {
    m != AIR && m != WATER
}

/// `(what, lod, chunk coord, content hash)`.
const GOLDEN: &[(&str, u8, [i32; 3], u64)] = &[
    ("surface", 0, [0, 4, 0], 0x8baf633260fda144),
    ("surface", 1, [0, 2, 0], 0xd7b5ec2895e400a7),
    ("surface", 2, [0, 1, 0], 0x1a325bf6c02ea342),
    ("surface", 3, [0, 0, 0], 0x2f9ae7541995dcae),
    ("cave", 0, [16, 4, 21], 0x39df59a4291de761),
    ("tree", 0, [-14, 2, 10], 0x31b3ccb7cb6ba5d8),
    ("tree", 0, [-13, 2, 10], 0x980095a3039b3e56),
    ("shore", 0, [-76, 0, -41], 0xfba41a2e8cbae57e),
    ("shore", 2, [-19, 0, -11], 0x235c3ebe29ecdc1d),
    ("collapse", 0, [-8, -6, 24], 0xb811ecc09a256762),
    ("collapse", 2, [-2, -2, 6], 0xd4fa52ee44246b62),
    ("sea", 0, [-8, -1, 24], 0x933c898996284f22),
    ("sea", 3, [-1, -1, 3], 0x7bf602759105c7ca),
    ("lake", 0, [-53, 1, 21], 0x574425bdd9e7a102),
    ("lake", 2, [-14, 0, 5], 0x978666e6db9a67ee),
    ("tarn", 0, [-14, 1, 371], 0xbd4c14a0875bebb5),
    ("cenote", 0, [208, 1, 234], 0x75997b42bb81420a),
    ("outlet", 0, [-54, 1, 23], 0x765e1d77f1591073),
    ("river", 0, [328, 1, -33], 0x80eb9de6b97319f1),
    ("river", 2, [82, 0, -9], 0xa7b1d433ab229534),
    ("cliff", 0, [36, 8, 11], 0x2b4fa3835f1384c1),
    ("snow", 1, [30, 15, -26], 0xe03b468930bce683),
    ("deep", 0, [-13, -7, 12], 0x1dc598ed30a8ee3a),
    ("grotto", 0, [0, -8, -18], 0x8adb5b59ab1b26ea),
    ("volcano", 0, [-60, 0, 59], 0xa332c0cfba8f24c1),
    ("island", 2, [-10, 10, 15], 0x56ce9f030eb5186c),
    ("formation", 2, [-10, 1, -21], 0x3d4ab29dd24ef5a7),
    ("scar", 0, [199, 1, -210], 0x3c5e64ba7099cd15),
    ("scar", 2, [49, 0, -53], 0x0f0a029a5a6fef7c),
    ("scar", 0, [229, 12, -210], 0xc18f07352aad1c61),
    ("tepui", 0, [-43, 14, 142], 0xffebde8efaa29638),
    ("tepui", 1, [-29, 11, 71], 0x56a7aa7160e5ccbf),
    ("salt", 0, [330, 1, -12], 0xb36c18b8fb0737fe),
    ("karst", 0, [-30, 5, 28], 0xfe80cd159245f449),
    ("seacliff", 0, [-578, -1, -12], 0x2751c76d0c62ae75),
    ("crevasse", 0, [76, 58, -80], 0xf951ed0b57a8dfa1),
    ("basalt", 0, [220, 4, 68], 0x654fbdd79900c81a),
    ("channel", 0, [-20, -2, -8], 0x692df41cce760465),
    ("fjord", 0, [-44, -2, 68], 0x9462f197818536be),
    ("coastcolumns", 0, [-108, 2, 72], 0x71c50cc8d0ee6083),
];

#[test]
fn golden_chunk_hashes() {
    // Changing the generator's output changes the hashes in GOLDEN: bump
    // GENERATOR_VERSION, regenerate them and review which chunks moved.
    assert_eq!(
        GENERATOR_VERSION, 35,
        "new generator version: refresh GOLDEN"
    );
    let g = world_pipeline(1);
    let mut b = ChunkBuilder::new();
    let mut wrong = Vec::new();
    for &(what, lod, c, want) in GOLDEN {
        let p = generate_packed(&g, lod, IVec3::from_array(c), &mut b);
        let got = packed_hash(&p);
        if got != want {
            wrong.push(format!(
                "{what} L{lod} {c:?}: {got:#018x} (want {want:#018x})"
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "generated chunks changed:\n{}",
        wrong.join("\n")
    );
    assert!(GOLDEN.len() >= 8);
}

#[test]
fn the_golden_set_covers_what_it_claims() {
    let g = world_pipeline(1);
    let mut b = ChunkBuilder::new();
    let mut count = |lod: u8, c: [i32; 3], m: u8| {
        let p = generate_packed(&g, lod, IVec3::from_array(c), &mut b);
        let mut n = 0;
        for (i, r) in p.data.bricks.iter().enumerate() {
            let _ = i;
            match r.kind() {
                lithium_core::BrickRefKind::Uniform(u) if u == m => n += 512,
                lithium_core::BrickRefKind::Empty if m == AIR => n += 512,
                lithium_core::BrickRefKind::Pool(j) => {
                    n += p.mixed[j as usize]
                        .voxels
                        .iter()
                        .filter(|&&v| v == m)
                        .count()
                }
                _ => {}
            }
        }
        n
    };
    for &(what, lod, c, _) in GOLDEN {
        match what {
            "cave" => assert!(count(lod, c, AIR) > 2000, "{what}"),
            "tree" => {
                let n = count(lod, c, WOOD) + count(lod, c, BARK);
                assert!(n > 20, "{what} {c:?}: {n} trunk voxels");
            }
            "shore" => {
                let n = count(lod, c, SAND);
                assert!(n > 500, "{what} L{lod}: {n} sand");
            }
            "collapse" => assert!(count(lod, c, GRAVEL) > 500, "{what}"),
            "sea" | "lake" | "tarn" | "cenote" => {
                assert!(count(lod, c, WATER) > 1000, "{what} L{lod}")
            }
            // A 2 m channel is 8 voxels wide at level 2.
            "river" | "outlet" => {
                let n = count(lod, c, WATER);
                assert!(n > if lod == 0 { 100 } else { 10 }, "{what} L{lod}: {n}");
            }
            "cliff" => {
                let n = count(lod, c, STONE) + count(lod, c, LIMESTONE) + count(lod, c, SANDSTONE);
                assert!(
                    count(lod, c, SANDSTONE) > 0 && n > 2000,
                    "{what}: {n} rock voxels"
                );
            }
            "snow" => assert!(count(lod, c, SNOW) > 200, "{what}"),
            "scar" => {
                // The test world's bowl is obsidian with basalt patches;
                // its ejecta ring gravel over stone.
                let p = generate_packed(&g, lod, IVec3::from_array(c), &mut ChunkBuilder::new());
                let glassed = count_in(&p, |m| m == deep_ids().obsidian || m == deep_ids().basalt);
                let n = glassed + count(lod, c, GRAVEL);
                assert!(n > 300, "{what} L{lod} {c:?}: {n}");
            }
            "coastcolumns" => {
                // Columns' stone and gravel bands under air.
                let n = count(lod, c, STONE) + count(lod, c, GRAVEL);
                assert!(
                    n > 1000 && count(lod, c, AIR) > 1000,
                    "{what} L{lod} {c:?}: {n}"
                );
            }
            "basalt" => {
                // Columns' stone and gravel bands under air.
                let n = count(lod, c, STONE) + count(lod, c, GRAVEL);
                assert!(
                    n > 1000 && count(lod, c, AIR) > 1000,
                    "{what} L{lod} {c:?}: {n}"
                );
            }
            "crevasse" => {
                // Ice walls (the glacier's bands) and snow.
                let n = count(lod, c, ICE) + count(lod, c, SNOW);
                assert!(n > 1000, "{what} L{lod} {c:?}: {n}");
            }
            "seacliff" => {
                // A banded face over the water.
                let rock =
                    count(lod, c, STONE) + count(lod, c, LIMESTONE) + count(lod, c, SANDSTONE);
                assert!(
                    rock > 1000 && count(lod, c, WATER) > 1000,
                    "{what} L{lod} {c:?}: {rock}"
                );
            }
            "fjord" => {
                // The trough's floor under the sea.
                let n = count(lod, c, WATER);
                assert!(n > 20_000, "{what} L{lod} {c:?}: {n}");
            }
            "karst" => {
                // A tower's banded limestone flank with moss streaks.
                let n = count(lod, c, LIMESTONE) + count(lod, c, STONE) + count(lod, c, MOSS);
                assert!(n > 2000, "{what} L{lod} {c:?}: {n}");
            }
            "salt" => {
                // The crust (limestone) cracked by gravel lines.
                let (crust, cracks) = (count(lod, c, LIMESTONE), count(lod, c, GRAVEL));
                assert!(
                    cracks > 50 && crust > 4 * cracks,
                    "{what} L{lod} {c:?}: {crust}, {cracks}"
                );
            }
            "tepui" => {
                // The wall's banded sandstone, stone and limestone, moss
                // streaks; the top's moss ground.
                let n = count(lod, c, STONE)
                    + count(lod, c, LIMESTONE)
                    + count(lod, c, SANDSTONE)
                    + count(lod, c, MOSS);
                assert!(n > 2000, "{what} L{lod} {c:?}: {n}");
            }
            "deep" | "channel" => assert!(count(lod, c, AIR) > 3000, "{what}"),
            "grotto" | "volcano" | "island" | "formation" => {
                let p = generate_packed(&g, lod, IVec3::from_array(c), &mut ChunkBuilder::new());
                let n = match what {
                    "grotto" => count_in(&p, is_grotto),
                    "volcano" => count_in(&p, |m| m == deep_ids().lava),
                    _ => count_in(&p, is_solid),
                };
                assert!(n > 300, "{what} L{lod}: {n}");
            }
            _ => {}
        }
    }
}

#[test]
fn config_hash_is_stable() {
    // Pinned: the hash is part of saves (v3) and the handshake.
    let c = world_config(1);
    assert_eq!(c.stable_hash(), world_config(1).stable_hash());
    assert_ne!(c.stable_hash(), world_config(2).stable_hash());
    let mut caves = c.clone();
    caves.set(StageConfig::Caves(lithium_gen::terrain::CaveConfig {
        max_lod: 1,
        ..Default::default()
    }));
    assert_ne!(c.stable_hash(), caves.stable_hash());
    // Every integer field of every stage (the cave field, the props, the
    // lake and river shapes are data) changes the hash.
    for (i, stage) in c.stages.iter().enumerate() {
        let table = toml::Value::try_from(stage).expect("a stage serialises");
        let mut changed = 0;
        for path in integer_paths(&table, Vec::new()) {
            let mut t = table.clone();
            bump(&mut t, &path);
            let Ok(s2) = t.try_into::<StageConfig>() else {
                continue;
            };
            let mut c2 = c.clone();
            c2.stages[i] = s2;
            assert_ne!(
                c.stable_hash(),
                c2.stable_hash(),
                "{} {path:?} is not hashed",
                stage.name()
            );
            changed += 1;
        }
        assert!(changed > 0, "{}", stage.name());
    }
    // The config's hash is the pipeline's, and the registry's reading of
    // the file builds the same pipeline.
    let g = c.build(&world_materials()).expect("pipeline");
    assert_eq!(g.stable_hash(), c.stable_hash());
    let from_file =
        GeneratorPipeline::from_toml(GENERATOR, 1, &GeneratorRegistry::new(), &world_materials())
            .expect("the test world's generator.toml parses");
    assert_eq!(from_file.stable_hash(), c.stable_hash());
}

/// The paths (keys and array indices) of every integer in `v`.
fn integer_paths(v: &toml::Value, at: Vec<String>) -> Vec<Vec<String>> {
    match v {
        toml::Value::Integer(_) => vec![at],
        toml::Value::Table(t) => t
            .iter()
            .flat_map(|(k, v)| {
                let mut p = at.clone();
                p.push(k.clone());
                integer_paths(v, p)
            })
            .collect(),
        toml::Value::Array(a) => a
            .iter()
            .enumerate()
            .flat_map(|(i, v)| {
                let mut p = at.clone();
                p.push(i.to_string());
                integer_paths(v, p)
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Add one to the integer at `path` in `v`.
fn bump(v: &mut toml::Value, path: &[String]) {
    let mut v = v;
    for k in path {
        v = match v {
            toml::Value::Table(t) => t.get_mut(k).expect("path"),
            toml::Value::Array(a) => &mut a[k.parse::<usize>().expect("index")],
            _ => unreachable!("paths lead through tables and arrays"),
        };
    }
    if let toml::Value::Integer(i) = v {
        *i += 1;
    }
}

/// Prints candidate chunks and their hashes; used once to fill GOLDEN.
#[test]
#[ignore]
fn print_golden_candidates() {
    use glam::{Vec3, Vec3Swizzles};
    use lithium_core::coords::world_to_chunk;
    let g = world_pipeline(1);
    let mut b = ChunkBuilder::new();
    let mut out = Vec::new();
    let h0 = g.height_at(0.0, 0.0);
    for lod in 0..4u8 {
        out.push(("surface", lod, world_to_chunk(Vec3::new(0.5, h0, 0.5), lod)));
    }
    // Cave regions are sparse: search 240 m around the origin, skipping
    // columns outside every cave region.
    'cave: for z in -60..60 {
        for x in -60..60 {
            let (wx, wz) = (x as f32 * 4.0 + 2.0, z as f32 * 4.0 + 2.0);
            if g.fields().cave_region(wx, wz) < 0.5 {
                continue;
            }
            let h = g.height_at(wx, wz);
            let c = IVec3::new(x, ((h - 8.0) / 4.0).floor() as i32, z);
            let p = generate_packed(&g, 0, c, &mut b);
            let air: usize = p
                .data
                .bricks
                .iter()
                .map(|r| match r.kind() {
                    lithium_core::BrickRefKind::Empty => 512,
                    lithium_core::BrickRefKind::Pool(j) => p.mixed[j as usize]
                        .voxels
                        .iter()
                        .filter(|&&v| v == AIR)
                        .count(),
                    _ => 0,
                })
                .sum();
            if air > 2000 {
                out.push(("cave", 0, c));
                break 'cave;
            }
        }
    }
    let mut trees = Vec::new();
    g.trees_in_box(
        Vec3::new(-60.0, -1e4, -60.0),
        Vec3::new(60.0, 1e4, 60.0),
        &mut trees,
    );
    for t in &trees {
        if t.trunk_height < 3.0 {
            continue;
        }
        let fx = t.base.x.rem_euclid(4.0);
        if !(0.25..=3.75).contains(&fx) {
            let c = world_to_chunk(t.base + Vec3::Y, 0);
            let other = if fx < 0.25 {
                c - IVec3::X
            } else {
                c + IVec3::X
            };
            out.push(("tree", 0, c));
            out.push(("tree", 0, other));
            break;
        }
    }
    'shore: for r in 1..200 {
        for i in 0..64 {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            let (x, z) = (
                r as f32 * 4.0 * lithium_gen::math::cos(a),
                r as f32 * 4.0 * lithium_gen::math::sin(a),
            );
            let (h, slope, _) =
                lithium_gen::terrain::strata::ground(g.fields(), &g.terrain().strata, x, z);
            if h.abs() < 0.4 && slope < 0.3 {
                out.push(("shore", 0, world_to_chunk(Vec3::new(x, h, z), 0)));
                out.push(("shore", 2, world_to_chunk(Vec3::new(x, h, z), 2)));
                break 'shore;
            }
        }
    }
    let mut sites = Vec::new();
    g.sites_in_box(
        glam::Vec2::splat(-700.0),
        glam::Vec2::splat(700.0),
        &mut sites,
    );
    let s = sites
        .iter()
        .min_by(|a, b| a.centre.length().total_cmp(&b.centre.length()))
        .expect("a collapsed cavern within 700 m");
    let p = Vec3::new(s.apex.x, s.floor + 1.0, s.apex.y);
    out.push(("collapse", 0, world_to_chunk(p, 0)));
    out.push(("collapse", 2, world_to_chunk(p, 2)));
    // The sea under the shore chunk, and the lake nearest the origin at
    // levels 0 and 2.
    'sea: for r in 1..400 {
        for i in 0..64 {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            let (x, z) = (
                r as f32 * 4.0 * lithium_gen::math::cos(a),
                r as f32 * 4.0 * lithium_gen::math::sin(a),
            );
            if g.height_at(x, z) < -6.0 {
                out.push(("sea", 0, world_to_chunk(Vec3::new(x, -2.0, z), 0)));
                out.push(("sea", 3, world_to_chunk(Vec3::new(x, -2.0, z), 3)));
                break 'sea;
            }
        }
    }
    let mut lakes = Vec::new();
    lithium_gen::terrain::water::lakes_in_box(
        g.fields(),
        g.water(),
        &g.terrain().collapse,
        lithium_gen::terrain::field::feature_seed(1, 0),
        glam::Vec2::splat(-2000.0),
        glam::Vec2::splat(2000.0),
        &mut lakes,
    );
    let l = lakes
        .iter()
        .min_by(|a, b| a.centre.length().total_cmp(&b.centre.length()))
        .expect("a lake within 2 km");
    let p = Vec3::new(l.centre.x, l.level - 0.5, l.centre.y);
    out.push(("lake", 0, world_to_chunk(p, 0)));
    out.push(("lake", 2, world_to_chunk(p, 2)));
    // The moor's tarn nearest the origin (a lake of a cell whose middle
    // lies in the moor).
    let (f, t) = (g.fields(), g.terrain());
    let table = t.biomes.as_deref().expect("biomes");
    let moor = table.index_of("moor").expect("moor") as u8;
    let cell = g.water().lake_cell();
    let tarn = lakes
        .iter()
        .filter(|l| {
            let (x, z) = (
                (l.cell.0 as f32 + 0.5) * cell,
                (l.cell.1 as f32 + 0.5) * cell,
            );
            table.at(f, x, z, f.height(x, z)).a == moor
        })
        .min_by(|a, b| a.centre.length().total_cmp(&b.centre.length()))
        .expect("a tarn within 2 km");
    let p = Vec3::new(tarn.centre.x, tarn.level - 0.5, tarn.centre.y);
    out.push(("tarn", 0, world_to_chunk(p, 0)));
    // The cenote nearest the origin: its water.
    let cenote = lakes
        .iter()
        .filter(|l| l.cenote)
        .min_by(|a, b| a.centre.length().total_cmp(&b.centre.length()))
        .expect("a cenote within 2 km");
    let p = Vec3::new(cenote.centre.x, cenote.level - 0.5, cenote.centre.y);
    out.push(("cenote", 0, world_to_chunk(p, 0)));
    // The lake outlet nearest the origin whose notch chunk holds water
    // (a notch can sit on a chunk face with its water next door).
    let mut outlets: Vec<_> = lakes.iter().filter(|l| l.outlet.is_some()).collect();
    outlets.sort_by(|a, b| a.centre.length().total_cmp(&b.centre.length()));
    let c = outlets
        .iter()
        .filter_map(|o| o.lip_voxel())
        .map(|v| v.div_euclid(IVec3::splat(64)))
        .find(|&c| {
            let p = generate_packed(&g, 0, c, &mut b);
            let water: usize = p
                .data
                .bricks
                .iter()
                .map(|r| match r.kind() {
                    lithium_core::BrickRefKind::Uniform(u) if u == WATER => 512,
                    lithium_core::BrickRefKind::Pool(j) => p.mixed[j as usize]
                        .voxels
                        .iter()
                        .filter(|&&v| v == WATER)
                        .count(),
                    _ => 0,
                })
                .sum();
            water > 100
        })
        .expect("a lake outlet with water within 2 km");
    out.push(("outlet", 0, c));
    // The river nearest the origin: a channel column with water.
    'river: for r in 1..1000 {
        for i in 0..64 {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            let (x, z) = (
                r as f32 * 2.0 * lithium_gen::math::cos(a),
                r as f32 * 2.0 * lithium_gen::math::sin(a),
            );
            let at = g.surface_at(x, z);
            if let Some(w) = at.water
                && w > at.ground + 0.2
                && w > g.water().sea_level_m() + 1.0
                && lakes.iter().all(|l| !l.blocks(x, z, 1.0))
            {
                out.push(("river", 0, world_to_chunk(Vec3::new(x, w - 0.1, z), 0)));
                out.push(("river", 2, world_to_chunk(Vec3::new(x, w - 0.1, z), 2)));
                break 'river;
            }
        }
    }
    // A banded cliff and a snow cap nearest the origin.
    let mut cliff = false;
    let mut snow = false;
    'relief: for r in 1..300 {
        for i in 0..64 {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            let (x, z) = (
                r as f32 * 4.0 * lithium_gen::math::cos(a),
                r as f32 * 4.0 * lithium_gen::math::sin(a),
            );
            let (h, slope, _) =
                lithium_gen::terrain::strata::ground(g.fields(), &g.terrain().strata, x, z);
            if !cliff && slope > 1.6 {
                // A face tall enough to show the bands: rock in the chunk.
                let c = world_to_chunk(Vec3::new(x, h - 0.5, z), 0);
                let p = generate_packed(&g, 0, c, &mut b);
                let (mut rock, mut sandstone) = (0, 0);
                for r in &p.data.bricks {
                    let mut add = |v: u8, n: usize| {
                        if v == SANDSTONE {
                            sandstone += n;
                        }
                        if v == STONE || v == LIMESTONE || v == SANDSTONE {
                            rock += n;
                        }
                    };
                    match r.kind() {
                        lithium_core::BrickRefKind::Uniform(u) => add(u, 512),
                        lithium_core::BrickRefKind::Pool(j) => {
                            for &v in p.mixed[j as usize].voxels.iter() {
                                add(v, 1);
                            }
                        }
                        _ => {}
                    }
                }
                if sandstone > 0 && rock > 2000 {
                    out.push(("cliff", 0, c));
                    cliff = true;
                }
            }
            if !snow && h > 120.0 && slope < 0.8 {
                out.push(("snow", 1, world_to_chunk(Vec3::new(x, h - 0.2, z), 1)));
                snow = true;
            }
            if cliff && snow {
                break 'relief;
            }
        }
    }
    // A deep cave floor and a grotto (rings of 24 m around the origin, at
    // the three floors' depths), the volcano crater nearest the origin,
    // the floating island nearest it and the formation nearest it (both
    // at level 2, whose chunks hold most of one).
    let (mut deep, mut grotto) = (None, None);
    'deep: for r in 0..80 {
        for i in 0..(8 * r).max(1) {
            let a = i as f32 / (8 * r).max(1) as f32 * std::f32::consts::TAU;
            let (x, z) = (
                r as f32 * 24.0 * lithium_gen::math::cos(a),
                r as f32 * 24.0 * lithium_gen::math::sin(a),
            );
            let h = g.height_at(x, z);
            for depth in [34.0, 58.0, 86.0] {
                let c = world_to_chunk(Vec3::new(x, h - depth, z), 0);
                let p = generate_packed(&g, 0, c, &mut b);
                if deep.is_none() && count_in(&p, |m| m == AIR) > 3000 {
                    deep = Some(c);
                }
                if grotto.is_none() && deep != Some(c) && count_in(&p, is_grotto) > 300 {
                    grotto = Some(c);
                }
                if deep.is_some() && grotto.is_some() {
                    break 'deep;
                }
            }
        }
    }
    out.push(("deep", 0, deep.expect("a deep cave floor within 1.9 km")));
    out.push(("grotto", 0, grotto.expect("a grotto within 1.9 km")));
    'volcano: for r in 1..400 {
        for i in 0..64 {
            let a = i as f32 / 64.0 * std::f32::consts::TAU;
            let (x, z) = (
                r as f32 * 8.0 * lithium_gen::math::cos(a),
                r as f32 * 8.0 * lithium_gen::math::sin(a),
            );
            let h = g.height_at(x, z);
            if g.fields().lava_at(x, z, h) {
                let c = world_to_chunk(Vec3::new(x, h - 0.5, z), 0);
                if count_in(&generate_packed(&g, 0, c, &mut b), |m| m == deep_ids().lava) > 300 {
                    out.push(("volcano", 0, c));
                    break 'volcano;
                }
            }
        }
    }
    let nearest = |v: &[(Vec3, f32)]| {
        v.iter()
            .copied()
            .min_by(|a, b| a.0.xz().length().total_cmp(&b.0.xz().length()))
    };
    let mut tops = Vec::new();
    g.island_tops_in_box(
        glam::Vec2::splat(-2000.0),
        glam::Vec2::splat(2000.0),
        &mut tops,
    );
    let tops: Vec<(Vec3, f32)> = tops.iter().map(|&t| (t, 0.0)).collect();
    let (top, _) = nearest(&tops).expect("an island within 2 km");
    out.push(("island", 2, world_to_chunk(top - Vec3::Y * 2.0, 2)));
    let mut forms = Vec::new();
    g.formations_in_box(
        glam::Vec2::splat(-2000.0),
        glam::Vec2::splat(2000.0),
        &mut forms,
    );
    let (foot, height) = nearest(&forms).expect("a formation within 2 km");
    out.push((
        "formation",
        2,
        world_to_chunk(foot + Vec3::Y * (0.5 * height).min(12.0), 2),
    ));
    // The nearest crater: its glassed bowl at levels 0 and 2, its
    // ejecta ring (the rough crest) at level 0.
    let scar = *g
        .fields()
        .scars_near(0.0, 0.0, 4000.0)
        .first()
        .expect("a crater within 4 km");
    let (sx, sz) = scar.centre;
    for (lod, q) in [(0u8, 0.1f32), (2, 0.1), (0, 0.335)] {
        let (x, z) = (sx + q * scar.radius, sz);
        let p = Vec3::new(x, g.height_at(x, z) - 0.5, z);
        out.push(("scar", lod, world_to_chunk(p, lod)));
    }
    // The nearest tepui: its wall half-way up at level 0, its top at
    // level 1.
    let t = *g
        .fields()
        .tepuis_near(0.0, 0.0, 4000.0)
        .first()
        .expect("a tepui within 4 km");
    let (tx, tz) = t.centre;
    let mid = t.level + 0.5 * t.height;
    let x = (0..(3.0 * t.radius) as i32)
        .map(|i| tx + i as f32)
        .find(|&x| g.height_at(x, tz) < mid)
        .expect("a wall");
    out.push(("tepui", 0, world_to_chunk(Vec3::new(x - 0.5, mid, tz), 0)));
    let top = Vec3::new(tx, g.height_at(tx, tz) - 1.0, tz);
    out.push(("tepui", 1, world_to_chunk(top, 1)));
    // The salt flat nearest the origin: a level point well inside one,
    // its crust at level 0.
    let t = g.terrain();
    let table = t.biomes.as_deref().expect("biomes");
    let salt = table.index_of("salt_flat").expect("salt_flat") as u8;
    let l = t.fields.landforms.as_ref().expect("landforms");
    let is = |x: f32, z: f32| {
        let h = g.height_at(x, z);
        h > t.fields.sea_level + 1.0 && table.at(&t.fields, x, z, h).a == salt
    };
    let mut flat: Option<glam::Vec2> = None;
    for k in -100..=100 {
        for i in -100..=100 {
            let p = glam::Vec2::new(i as f32, k as f32) * 24.0;
            if flat.is_some_and(|q| q.length() <= p.length())
                || l.level(&t.fields.relief, p.x, p.y).1 >= 0.03
                || !(-1..=1)
                    .all(|dz| (-1..=1).all(|dx| is(p.x + 24.0 * dx as f32, p.y + 24.0 * dz as f32)))
            {
                continue;
            }
            flat = Some(p);
        }
    }
    let p = flat.expect("a salt flat within 2.4 km");
    let crust = Vec3::new(p.x, g.height_at(p.x, p.y) - 0.2, p.y);
    out.push(("salt", 0, world_to_chunk(crust, 0)));
    // The karst tower nearest the origin: its flank half-way up.
    let f = g.fields();
    let lf = f.landforms.as_ref().expect("landforms");
    let offset = |x: f32, z: f32| lf.at(x, z, lf.relief_height(&f.relief, x, z)).offset;
    let mut tower = None;
    'rings: for ring in 0i32..300 {
        for k in -ring..=ring {
            for i in -ring..=ring {
                let p = glam::Vec2::new(i as f32, k as f32) * 8.0;
                if (i.abs() == ring || k.abs() == ring) && offset(p.x, p.y) > 20.0 {
                    tower = Some(p);
                    break 'rings;
                }
            }
        }
    }
    let p = tower.expect("a karst tower within 2.4 km");
    let top = g.height_at(p.x, p.y);
    let x = (1..=40)
        .map(|i| p.x + i as f32)
        .find(|&x| g.height_at(x, p.y) < top - 10.0)
        .expect("a flank");
    out.push((
        "karst",
        0,
        world_to_chunk(Vec3::new(x - 0.5, top - 10.0, p.y), 0),
    ));
    // The sea cliff nearest the origin along rows 16 m apart: a rise of
    // over 8 m within 3 m out of the sea, at its foot in the water.
    let sea = g.water().sea_level_m();
    let cliff = (0..300)
        .flat_map(|r: i32| [r, -r])
        .find_map(|row| {
            let z = row as f32 * 16.0;
            (-2400..2400).find_map(|i| {
                let x = i as f32;
                let (a, b) = (g.height_at(x, z), g.height_at(x + 3.0, z));
                let wet = a.min(b) < sea - 0.5;
                (wet && (a - b).abs() > 8.0 && a.max(b) > sea + 8.0)
                    .then(|| Vec3::new(x + 1.5, sea - 0.5, z))
            })
        })
        .expect("a sea cliff within 4.8 km");
    out.push(("seacliff", 0, world_to_chunk(cliff, 0)));
    // The fjord nearest the origin on rings 16 m apart: a drowned
    // trough's floor well inland, the chunk over it at level 0.
    let fjord = (0..250)
        .find_map(|ring: i32| {
            (-ring..=ring)
                .flat_map(|k| (-ring..=ring).map(move |i| (i, k)))
                .filter(|(i, k)| i.abs() == ring || k.abs() == ring)
                .map(|(i, k)| glam::Vec2::new(i as f32, k as f32) * 16.0)
                .find(|p| {
                    let r = f.relief.sample(p.x, p.y);
                    r.fjord > 0.9 && r.land > 0.95 && g.height_at(p.x, p.y) < sea - 6.0
                })
        })
        .expect("a fjord within 4 km");
    let floor = Vec3::new(fjord.x, g.height_at(fjord.x, fjord.y) + 2.0, fjord.y);
    out.push(("fjord", 0, world_to_chunk(floor, 0)));
    // The glacier crevasse nearest the origin: its floor at level 0.
    let glacier = table.index_of("glacier").expect("glacier") as u8;
    let crack = (0..150)
        .find_map(|ring: i32| {
            (-ring..=ring)
                .flat_map(|k| (-ring..=ring).map(move |i| (i, k)))
                .filter(|(i, k)| i.abs() == ring || k.abs() == ring)
                .map(|(i, k)| glam::Vec2::new(i as f32, k as f32) * 16.0)
                .find(|p| {
                    let h = lf.relief_height(&f.relief, p.x, p.y);
                    let c = table.climate(p.x, p.y, h, f.sea_level);
                    table.mix(&c).a == glacier && lf.at(p.x, p.y, h).offset < -8.0
                })
        })
        .expect("a crevasse within 2.4 km");
    let floor = Vec3::new(crack.x, g.height_at(crack.x, crack.y) + 1.0, crack.y);
    out.push(("crevasse", 0, world_to_chunk(floor, 0)));
    // The basalt column over 2 m tall on land nearest the origin: its
    // top.
    let basalt = table.index_of("basalt").expect("basalt") as u8;
    let column = (0..150)
        .find_map(|ring: i32| {
            (-ring..=ring)
                .flat_map(|k| (-ring..=ring).map(move |i| (i, k)))
                .filter(|(i, k)| i.abs() == ring || k.abs() == ring)
                .map(|(i, k)| glam::Vec2::new(i as f32, k as f32) * 16.0)
                .find(|p| {
                    let h = lf.relief_height(&f.relief, p.x, p.y);
                    let c = table.climate(p.x, p.y, h, f.sea_level);
                    table.mix(&c).a == basalt
                        && lf.at(p.x, p.y, h).offset > 2.0
                        && g.height_at(p.x, p.y) > sea + 1.0
                })
        })
        .expect("a basalt column within 2.4 km");
    let top = Vec3::new(column.x, g.height_at(column.x, column.y), column.y);
    out.push(("basalt", 0, world_to_chunk(top, 0)));
    // The coastal column over 2 m tall nearest the origin: its top.
    let coast = table.index_of("basalt_coast").expect("basalt_coast") as u8;
    let column = (0..150)
        .find_map(|ring: i32| {
            (-ring..=ring)
                .flat_map(|k| (-ring..=ring).map(move |i| (i, k)))
                .filter(|(i, k)| i.abs() == ring || k.abs() == ring)
                .map(|(i, k)| glam::Vec2::new(i as f32, k as f32) * 16.0)
                .find(|p| {
                    let h = g.height_at(p.x, p.y);
                    let r = f.relief_sample(p.x, p.y);
                    table.at(f, p.x, p.y, h).a == coast && lf.at(p.x, p.y, r.height).offset > 2.0
                })
        })
        .expect("a coastal column within 2.4 km");
    let top = Vec3::new(column.x, g.height_at(column.x, column.y), column.y);
    out.push(("coastcolumns", 0, world_to_chunk(top, 0)));
    // The channel nearest the origin on a 16 m grid: cave 13-22 m under
    // the ground.
    let deep = &g.terrain().deep;
    let cp = &f.cave;
    let channel = (0..60)
        .find_map(|ring: i32| {
            (-ring..=ring)
                .flat_map(|k| (-ring..=ring).map(move |i| (i, k)))
                .filter(|(i, k)| i.abs() == ring || k.abs() == ring)
                .map(|(i, k)| glam::Vec2::new(i as f32, k as f32) * 16.0)
                .find_map(|p| {
                    let h = g.height_at(p.x, p.y);
                    let mut r = [0.0; lithium_gen::terrain::deep_caves::MAX_LAYERS];
                    deep.regions(p.x, p.y, &mut r);
                    (52..=88).map(|j| h - j as f32 * 0.25).find_map(|y| {
                        (deep.value(cp, &r[..deep.layers.len()], p.x, y, p.y, h) < 1.0)
                            .then(|| Vec3::new(p.x, y - 1.0, p.y))
                    })
                })
        })
        .expect("a channel within 960 m");
    out.push(("channel", 0, world_to_chunk(channel, 0)));
    for (what, lod, c) in out {
        let p = generate_packed(&g, lod, c, &mut b);
        println!(
            "    (\"{what}\", {lod}, [{}, {}, {}], {:#018x}),",
            c.x,
            c.y,
            c.z,
            packed_hash(&p)
        );
    }
}

/// The coarse cover lever (`coarse_hide_permille`): at 3000 with the full
/// grass density the test world's coarse surface, lake and river chunks
/// are these pinned hashes (the river chunk again for generator 14, all
/// four for generator 17, the river chunk, moved with the golden river
/// pair, for generator 20 and again for 22, 23 and 24, all four for
/// generator 30, the surface and river chunks for 31; the lever stays one
/// setting away from the default).
#[test]
fn the_b395_coarse_cover_is_one_setting_away() {
    let mut c = world_config(1);
    let Some(StageConfig::Biomes(biomes)) = c.stage_mut("biomes") else {
        panic!("the test world has a biomes stage");
    };
    biomes.grass_scale_permille = 1000;
    c.set(StageConfig::Flora(lithium_gen::terrain::FloraConfig {
        coarse_hide_permille: 3000,
        ..Default::default()
    }));
    let g = c.build(&world_materials()).expect("pipeline");
    let mut b = ChunkBuilder::new();
    let mut wrong = Vec::new();
    for (lod, at, want) in [
        (2, [0, 1, 0], 0x1b32381c598fb910u64),
        (3, [0, 0, 0], 0x7ff5c3c8b7e6b1c0),
        (2, [-14, 0, 5], 0x7b81ec825a48477f),
        (2, [82, 0, -9], 0xba0ee0ab5f99b36f),
    ] {
        let got = packed_hash(&generate_packed(&g, lod, IVec3::from_array(at), &mut b));
        if got != want {
            wrong.push(format!("L{lod} {at:?}: {got:#018x} (want {want:#018x})"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
