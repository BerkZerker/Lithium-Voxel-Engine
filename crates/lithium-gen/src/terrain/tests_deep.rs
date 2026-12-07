//! Deep cave floors: they carve, agree across unaligned boxes, and lava
//! fills their bottoms under low ground.

use glam::{IVec3, Vec3};
use lithium_core::materials::AIR;

use super::tests::{straddle_mismatches_at, voxels};
use crate::GeneratorPipeline;
use crate::builder::ChunkBuilder;

/// Material `name` of the test world.
fn id(name: &str) -> u8 {
    crate::testutil::world_materials()
        .id_of(name)
        .unwrap_or_else(|| panic!("the test world has no {name}"))
}

/// The ids of those of `names` the tuning aids' world has (the test
/// world, or the pack in `$LITHIUM_TEST_PACK`).
fn tuning_ids<'a>(names: &[&'a str]) -> Vec<(u8, &'a str)> {
    let m = crate::testutil::tuning_materials();
    names
        .iter()
        .filter_map(|&n| m.id_of(n).map(|i| (i, n)))
        .collect()
}

/// Material names the tuning aids look for: the test world's and a
/// richer pack's grotto decorations, ores and lava.
const DECORATIONS: [&str; 20] = [
    "dripstone",
    "glow_moss",
    "glowcap",
    "glowcap_stem",
    "glass",
    "stained_glass_red",
    "stained_glass_green",
    "stained_glass_blue",
    "glow_crystal",
    "glow_crystal_rose",
    "amethyst",
    "sapphire",
    "emerald",
    "ruby",
    "quartz",
    "ore_coal",
    "ore_iron",
    "ore_copper",
    "ore_gold",
    "lava",
];

/// A level 0 chunk at depth `depth` metres under column `(x, z)`.
fn chunk_under(g: &GeneratorPipeline, x: f32, z: f32, depth: f32) -> IVec3 {
    let h = g.height_at(x, z);
    lithium_core::coords::world_to_chunk(Vec3::new(x, h - depth, z), 0)
}

/// Columns of the deep floors near the origin: `(x, z, depth, air
/// share)` of the first chunks found with deep caves.
fn deep_chunks(g: &GeneratorPipeline, want: usize) -> Vec<(IVec3, usize, usize)> {
    let lava_id = tuning_ids(&["lava"]).first().map_or(u8::MAX, |l| l.0);
    let mut b = ChunkBuilder::new();
    let mut out = Vec::new();
    'search: for r in 0..40 {
        for i in 0..(8 * r).max(1) {
            let a = i as f32 / (8 * r).max(1) as f32 * std::f32::consts::TAU;
            let (x, z) = (
                r as f32 * 24.0 * crate::math::cos(a),
                r as f32 * 24.0 * crate::math::sin(a),
            );
            for depth in [34.0, 58.0, 86.0] {
                let c = chunk_under(g, x, z, depth);
                let (_, v) = voxels(g, 0, c * 64, &mut b);
                let air = v.iter().filter(|&&m| m == AIR).count();
                let lava = v.iter().filter(|&&m| m == lava_id).count();
                if air > 3000 {
                    out.push((c, air, lava));
                    if out.len() >= want {
                        break 'search;
                    }
                }
            }
        }
    }
    out
}

#[test]
fn deep_floors_carve_and_agree_across_unaligned_boxes() {
    let g = crate::testutil::world_pipeline(1);
    let found = deep_chunks(&g, 1);
    let (c, _, _) = *found.first().expect("a deep cave chunk within 1 km");
    for axis in [IVec3::X, IVec3::Y, IVec3::Z] {
        for off in [1, 33] {
            assert_eq!(
                straddle_mismatches_at(&g, c, axis, off),
                0,
                "chunk {c} axis {axis} offset {off}"
            );
        }
    }
}

/// T10: the test world's channel floor runs 13-22 m under the ground
/// within 640 m of the origin; its tallest cross-section is 2.5-4.5 m tall
/// (3.5 m set) and 4-11 m across along x or z (7 m set, crossed at an
/// angle), and its chunks agree across borders.
#[test]
fn channels_are_wide_low_tunnels() {
    use super::deep_caves::MAX_LAYERS;
    let g = crate::testutil::world_pipeline(1);
    let t = g.terrain();
    let (deep, cp) = (&t.deep, &t.fields.cave);
    let cave = |x: f32, y: f32, z: f32| {
        let mut r = [0.0; MAX_LAYERS];
        deep.regions(x, z, &mut r);
        deep.value(cp, &r[..deep.layers.len()], x, y, z, g.height_at(x, z)) < 1.0
    };
    // The run of cave through `p` along `d`, metres (0.1 m steps).
    let run = |p: Vec3, d: Vec3| {
        let side = |s: f32| {
            (1..200)
                .take_while(|&i| {
                    let q = p + d * (s * i as f32 * 0.1);
                    cave(q.x, q.y, q.z)
                })
                .count()
        };
        (side(1.0) + side(-1.0)) as f32 * 0.1
    };
    let mut best: Option<(Vec3, f32)> = None;
    let mut found = 0;
    for k in -40..=40 {
        for i in -40..=40 {
            let (x, z) = (i as f32 * 16.0, k as f32 * 16.0);
            let h = g.height_at(x, z);
            let Some(y) = (52..=88)
                .map(|j| h - j as f32 * 0.25)
                .find(|&y| cave(x, y, z))
            else {
                continue;
            };
            found += 1;
            let p = Vec3::new(x, y - 0.3, z);
            let tall = run(p, Vec3::Y);
            if best.is_none_or(|b| tall > b.1) {
                best = Some((Vec3::new(x, y - 0.5 * tall, z), tall));
            }
        }
    }
    let (p, tall) = best.expect("a channel within 640 m");
    assert!(found > 20, "{found} channel columns");
    assert!((2.5..=4.5).contains(&tall), "{p}: {tall} m tall");
    let across = run(p, Vec3::X).min(run(p, Vec3::Z));
    assert!((4.0..=11.0).contains(&across), "{p}: {across} m across");
    let c = lithium_core::coords::world_to_chunk(p, 0);
    for axis in [IVec3::X, IVec3::Y, IVec3::Z] {
        assert_eq!(
            straddle_mismatches_at(&g, c - axis, axis, 32),
            0,
            "{c} axis {axis}"
        );
    }
}

/// Where the deep floors are near the origin (tuning and camera aid:
/// `cargo test -p lithium-gen deep_cave_report -- --ignored --nocapture`).
#[test]
#[ignore]
fn deep_cave_report() {
    let g = crate::testutil::tuning_pipeline(1);
    for (c, air, lava) in deep_chunks(&g, 24) {
        let p = (c.as_vec3() + 0.5) * 4.0;
        println!(
            "chunk {c}: centre {:.0},{:.0},{:.0} (ground {:.1}) air {air} lava {lava}",
            p.x,
            p.y,
            p.z,
            g.height_at(p.x, p.z)
        );
    }
}

/// Count of each underground material over `chunks`.
fn census(g: &GeneratorPipeline, chunks: &[IVec3]) -> std::collections::BTreeMap<u8, usize> {
    let mut b = ChunkBuilder::new();
    let mut n = std::collections::BTreeMap::new();
    for &c in chunks {
        let (_, v) = voxels(g, 0, c * 64, &mut b);
        for m in v {
            *n.entry(m).or_insert(0) += 1;
        }
    }
    n
}

#[test]
fn caves_show_ores_dripstone_and_moss() {
    let g = crate::testutil::world_pipeline(1);
    let chunks: Vec<IVec3> = deep_chunks(&g, 12).into_iter().map(|c| c.0).collect();
    let n = census(&g, &chunks);
    let count = |ms: &[u8]| {
        ms.iter()
            .map(|m| n.get(m).copied().unwrap_or(0))
            .sum::<usize>()
    };
    let ores = count(&["ore_coal", "ore_iron"].map(id));
    let drip = count(&[id("dripstone")]);
    let moss = count(&[id("glow_moss")]);
    assert!(ores > 100, "ores {ores}");
    assert!(drip > 100, "dripstone {drip}");
    assert!(moss > 100, "moss {moss}");
}

/// Where the decorations are (camera aid: `cargo test --release -p
/// lithium-gen grotto_report -- --ignored --nocapture`).
#[test]
#[ignore]
fn grotto_report() {
    let g = crate::testutil::tuning_pipeline(1);
    let mut b = ChunkBuilder::new();
    let named = tuning_ids(&DECORATIONS);
    for (c, air, _) in deep_chunks(&g, 40) {
        let (_, v) = voxels(&g, 0, c * 64, &mut b);
        let mut line = format!("chunk {c} air {air}:");
        for &(m, name) in &named {
            let k = v.iter().filter(|&&x| x == m).count();
            if k > 0 {
                line += &format!(" {name} {k}");
            }
        }
        println!("{line}");
    }
}

/// Cameras inside deep caves that see decorations (screenshot aid:
/// `cargo test --release -p lithium-gen grotto_cameras -- --ignored
/// --nocapture`): around each of the first chunks with glowing features,
/// in the 3x3x3 chunks about it, the eye and view (16 yaws, two pitches)
/// whose 7x7 rays over a 60 degree cone hit the most decoration voxels
/// 2.5-10 m away (glowing ones count three times).
#[test]
#[ignore]
fn grotto_cameras() {
    let g = crate::testutil::tuning_pipeline(1);
    let mut b = ChunkBuilder::new();
    let glowing: Vec<u8> = tuning_ids(&[
        "glowcap",
        "glow_crystal",
        "glow_crystal_rose",
        "amethyst",
        "sapphire",
        "emerald",
        "ruby",
        "quartz",
        "glass",
        "stained_glass_red",
        "stained_glass_green",
        "stained_glass_blue",
        "lava",
    ])
    .into_iter()
    .map(|(i, _)| i)
    .collect();
    let dim: Vec<u8> = tuning_ids(&["dripstone", "glow_moss", "glowcap_stem"])
        .into_iter()
        .map(|(i, _)| i)
        .collect();
    let mut shown = 0;
    for (c, _, _) in deep_chunks(&g, 80) {
        let (_, v) = voxels(&g, 0, c * 64, &mut b);
        if v.iter().filter(|m| glowing.contains(m)).count() < 300 {
            continue;
        }
        const N: i32 = 192;
        let mut block = vec![0u8; (N * N * N) as usize];
        for dz in 0..3 {
            for dy in 0..3 {
                for dx in 0..3 {
                    let cc = c + IVec3::new(dx - 1, dy - 1, dz - 1);
                    let (_, w) = voxels(&g, 0, cc * 64, &mut b);
                    for (i, &m) in w.iter().enumerate() {
                        let i = i as i32;
                        let (x, y, z) = (
                            i % 64 + dx * 64,
                            (i / 64) % 64 + dy * 64,
                            i / 4096 + dz * 64,
                        );
                        block[(x + y * N + z * N * N) as usize] = m;
                    }
                }
            }
        }
        let at = |p: IVec3| -> Option<u8> {
            (p.cmpge(IVec3::ZERO).all() && p.cmplt(IVec3::splat(N)).all())
                .then(|| block[(p.x + p.y * N + p.z * N * N) as usize])
        };
        let score_ray = |eye: Vec3, d: Vec3| -> u32 {
            let mut p = eye;
            for i in 0..320 {
                p += d * 0.5;
                let far = i >= 80;
                match at(p.floor().as_ivec3()) {
                    None => return 0,
                    Some(AIR) => {}
                    Some(m) if glowing.contains(&m) => return 3 * far as u32,
                    Some(m) if dim.contains(&m) => return far as u32,
                    Some(_) => return 0,
                }
            }
            0
        };
        let dir = |yaw: f32, pitch: f32| {
            let (y, p) = (yaw.to_radians(), pitch.to_radians());
            Vec3::new(
                -crate::math::sin(y) * crate::math::cos(p),
                crate::math::sin(p),
                -crate::math::cos(y) * crate::math::cos(p),
            )
        };
        let mut best = (0u32, Vec3::ZERO, 0.0f32, 0.0f32);
        for z in (40..152).step_by(12) {
            for y in (40..152).step_by(12) {
                for x in (40..152).step_by(12) {
                    let e = IVec3::new(x, y, z);
                    let clear = (-6..=6).all(|k| {
                        at(e + IVec3::new(k, 0, 0)) == Some(AIR)
                            && at(e + IVec3::new(0, k, 0)) == Some(AIR)
                            && at(e + IVec3::new(0, 0, k)) == Some(AIR)
                    });
                    if !clear {
                        continue;
                    }
                    let eye = e.as_vec3() + 0.5;
                    for yi in 0..16 {
                        let yaw = yi as f32 * 22.5;
                        for pitch in [-18.0f32, 0.0] {
                            let mut sc = 0;
                            for a in -3..=3 {
                                for bb in -3..=3 {
                                    sc += score_ray(
                                        eye,
                                        dir(yaw + 9.0 * a as f32, pitch + 6.0 * bb as f32),
                                    );
                                }
                            }
                            if sc > best.0 {
                                best = (sc, eye, yaw, pitch);
                            }
                        }
                    }
                }
            }
        }
        if best.0 < 20 {
            continue;
        }
        let p = ((c - IVec3::ONE) * 64).as_vec3() / 16.0 + best.1 / 16.0;
        println!(
            "--camera {:.2},{:.2},{:.2},{:.0},{:.0}   (score {}, chunk {c})",
            p.x, p.y, p.z, best.2, best.3, best.0
        );
        shown += 1;
        if shown >= 8 {
            break;
        }
    }
}
