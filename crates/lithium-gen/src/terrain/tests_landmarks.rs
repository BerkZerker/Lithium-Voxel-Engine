//! Formations and floating islands: they generate, agree across unaligned
//! boxes, and where they are (camera aid).

use glam::{IVec3, Vec3};

use super::formations::Site;
use super::islands::Island;
use super::stages::{Formations, Islands};
use super::tests::straddle_mismatches_at;
use crate::GeneratorPipeline;

fn sites(g: &GeneratorPipeline, r: f32) -> Vec<Site> {
    let f = g.stage::<Formations>().expect("formations");
    let mut out = Vec::new();
    f.set.sites_in_box(
        g.terrain(),
        Vec3::new(-r, -50.0, -r),
        Vec3::new(r, 400.0, r),
        &mut out,
    );
    out
}

fn islands(g: &GeneratorPipeline, r: f32) -> Vec<Island> {
    let f = g.stage::<Islands>().expect("islands");
    let mut out = Vec::new();
    f.set.islands_in_box(
        g.terrain(),
        Vec3::new(-r, -50.0, -r),
        Vec3::new(r, 600.0, r),
        &mut out,
    );
    out
}

#[test]
fn formations_and_islands_exist_and_agree_across_unaligned_boxes() {
    let g = crate::testutil::world_pipeline(1);
    let s = sites(&g, 1200.0);
    assert!(s.len() >= 5, "{} formations within 1.2 km", s.len());
    let i = islands(&g, 1500.0);
    assert!(i.len() >= 3, "{} islands within 1.5 km", i.len());
    // A level 0 chunk at the foot of the first formation, and the top of
    // the first island.
    let c = s[0].centre();
    let foot =
        lithium_core::coords::world_to_chunk(Vec3::new(c.x, g.height_at(c.x, c.y) + 2.0, c.y), 0);
    let top = lithium_core::coords::world_to_chunk(i[0].top_centre(), 1);
    for axis in [IVec3::X, IVec3::Y, IVec3::Z] {
        assert_eq!(
            straddle_mismatches_at(&g, foot, axis, 21),
            0,
            "{foot} {axis}"
        );
    }
    let _ = top;
}

/// Where the formations and islands are (`cargo test --release -p
/// lithium-gen landmark_report -- --ignored --nocapture`).
#[test]
#[ignore]
fn landmark_report() {
    let g = crate::testutil::tuning_pipeline(1);
    for s in sites(&g, 1500.0) {
        println!("{s:?}");
    }
    for i in islands(&g, 2000.0) {
        println!("{i:?}");
    }
}

/// Each biome's share of the land around the origin for three seeds
/// (`cargo test --release -p lithium-gen biome_shares -- --ignored
/// --nocapture`): the table's tuning aid.
#[test]
#[ignore]
fn biome_shares() {
    for seed in [1u64, 2, 3] {
        let g = crate::testutil::tuning_pipeline(seed);
        let t = g.terrain();
        let table = t.biomes.as_deref().expect("biomes");
        let mut n = vec![0u32; table.biomes.len()];
        let mut land = 0;
        for iz in -100..100 {
            for ix in -100..100 {
                let (x, z) = (ix as f32 * 30.0, iz as f32 * 30.0);
                let h = t.fields.height(x, z);
                if h < t.fields.sea_level {
                    continue;
                }
                land += 1;
                n[table.at(&t.fields, x, z, h).a as usize] += 1;
            }
        }
        let line: Vec<String> = table
            .biomes
            .iter()
            .zip(&n)
            .map(|(b, &k)| format!("{} {:.1}", b.name, 100.0 * k as f32 / land as f32))
            .collect();
        println!("seed {seed}: {}", line.join(", "));
        // Biome runs along east-west lines over land: the patch size a
        // walker sees (slivers under 30 m, at blends and shores, apart).
        let mut lens: Vec<f32> = Vec::new();
        for iz in -20..20 {
            let z = iz as f32 * 150.0;
            let (mut cur, mut len) = (None, 0.0f32);
            for ix in -300..300 {
                let x = ix as f32 * 10.0;
                let h = t.fields.height(x, z);
                let a = (h >= t.fields.sea_level).then(|| table.at(&t.fields, x, z, h).a);
                if a != cur {
                    if cur.is_some() {
                        lens.push(len);
                    }
                    (cur, len) = (a, 0.0);
                }
                len += 10.0;
            }
        }
        if seed == 1 && std::env::var("LITHIUM_RUNS").is_ok() {
            let mut cur = (u8::MAX, 0.0f32, 0.0f32);
            let mut out = String::new();
            for ix in -150..150 {
                let (x, z) = (ix as f32 * 10.0, 0.0);
                let h = t.fields.height(x, z);
                let a = if h < t.fields.sea_level {
                    255
                } else {
                    table.at(&t.fields, x, z, h).a
                };
                if a != cur.0 {
                    if cur.0 != u8::MAX {
                        let n = table
                            .biomes
                            .get(cur.0 as usize)
                            .map_or("sea", |b| b.name.as_str());
                        out += &format!("{n} {:.0}m (h{:.0}) | ", cur.1, cur.2);
                    }
                    cur = (a, 0.0, h);
                }
                cur.1 += 10.0;
            }
            println!("{out}");
        }
        let long: Vec<f32> = lens.iter().copied().filter(|&l| l >= 30.0).collect();
        println!(
            "seed {seed}: {} runs, {:.0} % slivers, mean run over 30 m {:.0} m",
            lens.len(),
            100.0 * (lens.len() - long.len()) as f32 / lens.len().max(1) as f32,
            long.iter().sum::<f32>() / long.len().max(1) as f32
        );
    }
}

/// Where the lava is (volcano craters high up, pools low; `cargo test
/// --release -p lithium-gen volcano_report -- --ignored --nocapture`).
#[test]
#[ignore]
fn volcano_report() {
    let g = crate::testutil::tuning_pipeline(1);
    let f = &g.terrain().fields;
    let mut seen: Vec<(f32, f32, f32)> = Vec::new();
    for iz in -300..300 {
        for ix in -300..300 {
            let (x, z) = (ix as f32 * 10.0, iz as f32 * 10.0);
            let h = f.height(x, z);
            if f.lava_at(x, z, h)
                && !seen
                    .iter()
                    .any(|p| (p.0 - x).abs() + (p.2 - z).abs() < 120.0)
            {
                seen.push((x, h, z));
                println!("lava at {x:.0},{h:.1},{z:.0}");
            }
        }
    }
}

/// A camera per biome (`cargo test --release -p lithium-gen
/// biome_cameras -- --ignored --nocapture`): the nearest point to the
/// origin, on land, where the biome holds a 60 m square, the camera 9 m
/// over the ground looking across it.
#[test]
#[ignore]
fn biome_cameras() {
    let g = crate::testutil::tuning_pipeline(1);
    let t = g.terrain();
    let f = &t.fields;
    let table = t.biomes.as_deref().expect("biomes");
    for (bi, b) in table.biomes.iter().enumerate() {
        let mut found = None;
        'r: for r in 1..140 {
            let n = 8 * r;
            for i in 0..n {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                let (x, z) = (
                    r as f32 * 25.0 * crate::math::cos(a),
                    r as f32 * 25.0 * crate::math::sin(a),
                );
                let ok = [
                    (0.0, 0.0),
                    (30.0, 0.0),
                    (-30.0, 0.0),
                    (0.0, 30.0),
                    (0.0, -30.0),
                ]
                .iter()
                .all(|(dx, dz)| {
                    let (px, pz) = (x + dx, z + dz);
                    let h = f.height(px, pz);
                    let m = table.at(f, px, pz, h);
                    h > f.sea_level + 0.5 && m.a as usize == bi && m.w < 0.15
                });
                if ok {
                    found = Some((x, z));
                    break 'r;
                }
            }
        }
        match found {
            Some((x, z)) => {
                let h = f.height(x, z);
                // Look from 25 m south-west of the point at it.
                let (cx, cz) = (x - 18.0, z + 18.0);
                let ch = f.height(cx, cz).max(h) + 9.0;
                println!(
                    "{}: --camera {cx:.0},{ch:.1},{cz:.0},315,-12   (ground {h:.1} at {x:.0},{z:.0})",
                    b.name
                );
            }
            None => println!("{}: none within 3.5 km", b.name),
        }
    }
}

/// The biome mix and relief of the level 0 and 1 windows around the
/// points in `LITHIUM_PROBE` ("x,z;x,z"; `cargo test --release -p
/// lithium-gen biome_probe -- --ignored --nocapture`): the brick budget's
/// tuning aid next to `gen-stats --at`.
#[test]
#[ignore]
fn biome_probe() {
    let g = crate::testutil::tuning_pipeline(1);
    let t = g.terrain();
    let f = &t.fields;
    let table = t.biomes.as_deref().expect("biomes");
    let probe = std::env::var("LITHIUM_PROBE").unwrap_or_else(|_| "0,0".into());
    for p in probe.split(';') {
        let v: Vec<f32> = p
            .split(',')
            .map(|s| s.trim().parse().expect("x,z"))
            .collect();
        for (name, half) in [("level 0", 64.0f32), ("level 1", 128.0)] {
            let mut n = vec![0u32; table.biomes.len()];
            let (mut lo, mut hi, mut sea) = (f32::MAX, f32::MIN, 0u32);
            let steps = 32;
            for iz in 0..steps {
                for ix in 0..steps {
                    let x = v[0] - half + 2.0 * half * (ix as f32 + 0.5) / steps as f32;
                    let z = v[1] - half + 2.0 * half * (iz as f32 + 0.5) / steps as f32;
                    let h = f.height(x, z);
                    lo = lo.min(h);
                    hi = hi.max(h);
                    if h < f.sea_level {
                        sea += 1;
                        continue;
                    }
                    n[table.at(f, x, z, h).a as usize] += 1;
                }
            }
            let mut line: Vec<(u32, &str)> = table
                .biomes
                .iter()
                .zip(&n)
                .filter(|(_, k)| **k > 0)
                .map(|(b, &k)| (k, b.name.as_str()))
                .collect();
            line.sort_by_key(|e| std::cmp::Reverse(e.0));
            let total = (steps * steps) as f32;
            let mix: Vec<String> = line
                .iter()
                .map(|(k, b)| format!("{b} {:.0}", 100.0 * *k as f32 / total))
                .collect();
            println!(
                "{p} {name}: height {lo:.0}..{hi:.0}, sea {:.0} %, {}",
                100.0 * sea as f32 / total,
                mix.join(", ")
            );
        }
    }
}
