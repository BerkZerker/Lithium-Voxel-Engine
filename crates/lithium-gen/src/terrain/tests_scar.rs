//! Tests of the props and the Scar: craters, their biome, surface rules
//! and fallen trunks.

use super::props::{Prop, PropKind, PropsConfig, PropsParams};

#[test]
fn props_occur_and_respect_reach() {
    let g = crate::testutil::world_pipeline(5);
    let pp = PropsParams::resolve(&PropsConfig::DEFAULT).unwrap();
    let (mut boulders, mut logs) = (0, 0);
    for cz in -60..60 {
        for cx in -60..60 {
            let Some(p) = Prop::for_cell(g.terrain(), &pp, cx, cz) else {
                continue;
            };
            match p.kind {
                PropKind::Boulder { r, .. } => {
                    boulders += 1;
                    assert!(r.max_element() <= 2.2 && r.min_element() >= 0.25, "{p:?}");
                }
                PropKind::Log { .. } | PropKind::Trunk { .. } | PropKind::Stump { .. } => logs += 1,
            }
            let (lo, hi) = p.aabb();
            assert!(lo.x >= p.at.x - pp.reach && hi.x <= p.at.x + pp.reach);
            assert!(lo.z >= p.at.z - pp.reach && hi.z <= p.at.z + pp.reach);
        }
    }
    assert!(
        boulders > 20 && logs > 20,
        "boulders {boulders}, logs {logs}"
    );
}

/// T12: the test world's forests hold stumps (`stump_permille` 60), each
/// in its height and radius range and within the props' reach; with
/// none configured, the props are the same but for them (a crater's
/// snapped stumps stay).
#[test]
fn stumps_stand_in_forests() {
    let mut config = crate::testutil::world_config(1);
    let Some(super::config::StageConfig::Props(c)) = config.stage_mut("props").cloned() else {
        panic!("the test world has props");
    };
    let g = crate::testutil::world_pipeline(1);
    let pp = PropsParams::resolve(&c).expect("props");
    let none = PropsParams::resolve(&PropsConfig {
        stump_permille: 0,
        ..c.clone()
    })
    .expect("props");
    let mut stumps = 0;
    for cz in -60..60 {
        for cx in -60..60 {
            let p = Prop::for_cell(g.terrain(), &pp, cx, cz);
            let q = Prop::for_cell(g.terrain(), &none, cx, cz);
            if let Some(PropKind::Stump { height, radius }) = p.map(|p| p.kind) {
                stumps += 1;
                assert!((0.3..=0.8).contains(&height) && (0.2..=0.4).contains(&radius));
                // (A crater's snapped stumps stay without the forests'.)
                assert!(q.is_none() || q == p);
                let p = p.expect("a stump");
                let (lo, hi) = p.aabb();
                assert!(lo.x >= p.at.x - pp.reach && hi.x <= p.at.x + pp.reach);
            } else {
                assert_eq!(p, q);
            }
        }
    }
    assert!(stumps > 10, "{stumps} stumps");
}

/// The nearest crater of seed 1's test world to the origin.
fn nearest_scar(g: &crate::GeneratorPipeline) -> super::scars::ScarSample {
    g.terrain()
        .fields
        .scars_near(0.0, 0.0, 4000.0)
        .first()
        .copied()
        .expect("a crater within 4 km of the origin")
}

#[test]
fn craters_are_common_and_shaped_like_craters() {
    let g = crate::testutil::world_pipeline(1);
    let f = &g.terrain().fields;
    // Several craters should occur within a normal play area.
    let near = f.scars_near(0.0, 0.0, 3500.0);
    assert!(near.len() >= 3, "{} craters within 3.5 km", near.len());
    let s = nearest_scar(&g);
    let (cx, cz) = s.centre;
    let r = s.radius;
    assert!(g.scar_influence(cx, cz) > 0.95);
    assert_eq!(g.scar_influence(cx + 1.2 * r, cz), 0.0);
    // The influence falls outwards.
    let mut last = 2.0;
    for i in 0..10 {
        let v = g.scar_influence(cx + i as f32 * 0.1 * r, cz);
        assert!(v <= last + 1e-6, "{i}: {v} after {last}");
        last = v;
    }
    // A bowl under an ejecta ring, dry.
    let ring = (0..16)
        .map(|k| {
            let a = k as f32 / 16.0 * std::f32::consts::TAU;
            f.height(
                cx + 0.335 * r * crate::math::cos(a),
                cz + 0.335 * r * crate::math::sin(a),
            )
        })
        .fold(f32::INFINITY, f32::min);
    let bowl = f.height(cx + 0.15 * r, cz);
    assert!(ring > bowl + 8.0, "ring {ring} over bowl {bowl}");
    assert!(bowl >= f.sea_level + 1.9, "bowl {bowl} over the sea");
    assert_eq!(g.water_at(cx + 0.15 * r, cz), None);
    assert_eq!(g.water_at(cx, cz + 0.5 * r), None);
}

#[test]
fn the_scar_biome_and_its_surface_rules_hold_in_a_crater() {
    let g = crate::testutil::world_pipeline(1);
    let s = nearest_scar(&g);
    let t = g.terrain();
    let table = t.biomes.as_deref().expect("biomes");
    let scar = table.index_of("scar").expect("the scar biome") as u8;
    let mats = crate::testutil::world_materials();
    let id = |n: &str| mats.id_of(n).expect(n);
    let (obsidian, basalt, gravel) = (id("obsidian"), id("basalt"), id("gravel"));
    let mut scratch = crate::pipeline::ColumnScratch::default();
    // The chunk column at the centre: scar biome, glassed ground.
    let (cx, cz) = (
        (s.centre.0 / 4.0).floor() as i32,
        (s.centre.1 / 4.0).floor() as i32,
    );
    g.columns_at(cx, cz, &mut scratch);
    let cols = &scratch.s.cols;
    let (mut n, mut glassed) = (0, 0);
    for z in 0..64 {
        for x in 0..64 {
            let c = cols.at(x, z);
            n += 1;
            assert_eq!(c.biome, scar, "column {x},{z}");
            glassed += (c.strata.surface == obsidian || c.strata.surface == basalt) as u32;
            assert_eq!(c.grass, 0.0);
        }
    }
    assert_eq!(glassed, n, "the bowl is glassed");
    // The ejecta ring is gravel.
    let (ex, ez) = (s.centre.0 + 0.43 * s.radius, s.centre.1);
    g.columns_at(
        (ex / 4.0).floor() as i32,
        (ez / 4.0).floor() as i32,
        &mut scratch,
    );
    let base = glam::Vec2::new((ex / 4.0).floor() * 4.0, (ez / 4.0).floor() * 4.0);
    let (lx, lz) = (((ex - base.x) * 16.0) as i32, ((ez - base.y) * 16.0) as i32);
    assert_eq!(scratch.s.cols.at(lx, lz).strata.surface, gravel);
}

#[test]
fn fallen_trunks_lie_away_from_the_centre() {
    let g = crate::testutil::world_pipeline(1);
    let s = nearest_scar(&g);
    let t = g.terrain();
    let props = t
        .kinds
        .contains(super::stages::BuiltinKind::Props)
        .then(|| {
            super::props::PropsParams::resolve(&match crate::testutil::world_config(1)
                .stage_mut("props")
            {
                Some(super::StageConfig::Props(p)) => p.clone(),
                _ => panic!("the test world has props"),
            })
            .expect("props resolve")
        })
        .expect("props");
    let r = s.radius;
    let lo = glam::Vec3::new(s.centre.0 - r, -100.0, s.centre.1 - r);
    let hi = glam::Vec3::new(s.centre.0 + r, 400.0, s.centre.1 + r);
    let mut out = Vec::new();
    super::props::props_in_box(t, &props, lo, hi, &mut out);
    let mut trunks = 0;
    for p in &out {
        if let PropKind::Trunk { dir, .. } = p.kind {
            let here = g
                .scar_at(p.at.x, p.at.z)
                .expect("a trunk lies in its crater");
            let (ox, oz) = here.outward(p.at.x, p.at.z);
            assert!(dir.x * ox + dir.y * oz > 0.97, "{p:?}");
            trunks += 1;
        }
    }
    assert!(trunks > 100, "{trunks} fallen trunks");
}

#[test]
fn a_biome_with_an_erosion_range_wins_only_inside_it() {
    use super::biomes::{BiomeConfig, BiomeTable, BiomesConfig, Climate};
    let config = BiomesConfig {
        biomes: vec![
            BiomeConfig {
                name: "moor".into(),
                erosion_permille: [300, 1000],
                ..Default::default()
            },
            BiomeConfig {
                name: "meadow".into(),
                temperature_permille: 300,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let t = BiomeTable::resolve(&config, 1, &crate::testutil::world_materials()).expect("resolves");
    let at = |e: f32| {
        t.mix(&Climate {
            e,
            ..Default::default()
        })
        .a
    };
    // At the moor's own climate it wins inside its range, and loses to
    // the meadow (0.3 away) once the erosion lies 0.3 or more outside.
    assert_eq!(at(0.6), 0);
    assert_eq!(at(0.3), 0);
    assert_eq!(at(0.1), 0);
    assert_eq!(at(-0.2), 1);
    // The scar biome takes over by influence alone.
    let scarred = BiomesConfig {
        scar_biome: "meadow".into(),
        ..config
    };
    let t =
        BiomeTable::resolve(&scarred, 1, &crate::testutil::world_materials()).expect("resolves");
    let mix = |s: f32| {
        t.mix(&Climate {
            e: 0.6,
            s,
            ..Default::default()
        })
    };
    assert_eq!(mix(0.0).a, 0);
    assert_eq!(mix(0.0).w, 0.0);
    assert_eq!((mix(0.3).a, mix(0.3).w), (1, 0.0));
    let m = mix(0.2);
    assert!(m.w > 0.0 && m.w <= 0.5 && (m.a == 1 || m.b == 1), "{m:?}");
    let (shares, n) = t.shares(&Climate {
        e: 0.6,
        s: 0.3,
        ..Default::default()
    });
    assert_eq!(&shares[..n], &[(0, 0.0), (1, 1.0)][..n.min(2)]);
}

#[test]
fn a_root_plate_and_the_ejecta_ring_agree_across_chunk_borders() {
    use glam::{IVec3, Vec3};
    use lithium_core::coords::world_to_chunk;
    let g = crate::testutil::world_pipeline(1);
    let s = nearest_scar(&g);
    let t = g.terrain();
    let pp = PropsParams::resolve(&match crate::testutil::world_config(1).stage_mut("props") {
        Some(super::StageConfig::Props(p)) => p.clone(),
        _ => panic!("the test world has props"),
    })
    .expect("props resolve");
    let r = s.radius;
    let mut out = Vec::new();
    super::props::props_in_box(
        t,
        &pp,
        Vec3::new(s.centre.0 - r, -100.0, s.centre.1 - r),
        Vec3::new(s.centre.0 + r, 400.0, s.centre.1 + r),
        &mut out,
    );
    // A root plate within 0.3 m of an x border.
    let foot = out
        .iter()
        .find_map(|p| match p.kind {
            PropKind::Trunk { dir, half, .. } => {
                let f = glam::Vec2::new(p.at.x, p.at.z) - dir * half;
                ((f.x / 4.0 - (f.x / 4.0).round()).abs() < 0.075).then_some(f)
            }
            _ => None,
        })
        .expect("a root plate on a chunk border");
    let ground = g.height_at(foot.x, foot.y);
    let c = world_to_chunk(Vec3::new(foot.x + 0.5, ground + 0.5, foot.y), 0);
    // The ejecta ring's crest on an x border.
    let crest = s.centre.0 + 0.335 * r;
    let x = (crest / 4.0).round() * 4.0;
    let e = world_to_chunk(
        Vec3::new(x + 0.5, g.height_at(x, s.centre.1), s.centre.1),
        0,
    );
    for c in [c, e] {
        for (lo, axis) in [(c - IVec3::X, IVec3::X), (c - IVec3::Y, IVec3::Y)] {
            assert_eq!(
                super::tests::straddle_mismatches_at(&g, lo, axis, 32),
                0,
                "{c} axis {axis}"
            );
        }
    }
}
