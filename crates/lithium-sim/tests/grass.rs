//! Grass regrowth speed (simulation-math §8), cut blades growing back,
//! and nothing but grass growing.

mod common;

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::{Anchor, CommandKind, Edit, FixedEdit, World};
use lithium_sim::{GrowthSource, SimConfig, TerrainGrowth};

use common::*;

const GROUND: i32 = 31;

fn place_box(w: &mut World, lo: IVec3, hi: IVec3, m: u8) {
    let e = Edit::Box {
        min: lo.as_dvec3() / 16.0,
        max: hi.as_dvec3() / 16.0,
        material: m,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .unwrap();
}

/// A strip of disturbed, exposed dirt one voxel wide, with grass at its
/// start: the front advances at about `R(R+1)/2 mu = 3 mu` voxels per
/// second (simulation-math §6, §8), within 15 % after 600 s. Uses a fast
/// spread rate (`spread_one_in` 2), so the front is long enough to
/// measure the model.
#[test]
fn grass_front_speed() {
    let mut w = empty_world(UVec3::new(8, 3, 3));
    paint(&mut w, |v| if v.y <= GROUND { STONE } else { AIR });
    let settings = lithium_sim::rules::GrowthConfig {
        spread_one_in: 2,
        ..Default::default()
    };
    let mut s = sim_growth(&mut w, SimConfig::default(), settings, 2);
    s.set_anchors(&[Anchor::new(DVec3::new(0.0, 2.0, 0.0), 48.0)]);
    // Dirt from x = -180 to 180 at z = 0 (placed by a command, so it is
    // disturbed; the chunks there have all their neighbours loaded),
    // grass at the start.
    place_box(
        &mut w,
        IVec3::new(-180, GROUND, 0),
        IVec3::new(180, GROUND + 1, 1),
        DIRT,
    );
    place_box(
        &mut w,
        IVec3::new(-180, GROUND, 0),
        IVec3::new(-177, GROUND + 1, 1),
        GRASS,
    );
    let seconds = 600;
    run(&mut w, &mut s, seconds * 20);
    let front = (-177..180)
        .take_while(|&x| w.get_voxel(0, IVec3::new(x, GROUND, 0)) == GRASS)
        .count() as f64;
    let q = 1.0 - (1.0 - 1.0 / 512.0f64).powi(4);
    let p = 1.0 / settings.spread_one_in as f64;
    let mu = q * 20.0 * p;
    let want = 3.0 * mu * seconds as f64;
    eprintln!("front {front} voxels after {seconds} s, model {want:.1}");
    assert!((front - want).abs() < 0.15 * want, "{front} vs {want:.1}");
}

/// A 4 m crater floor of disturbed dirt in a meadow greens over in 5-10
/// minutes at 20 ticks per second (the default `[growth]` settings): less
/// than 85 % of it is grass after 4 minutes, more than 95 % after 10.
#[test]
fn a_crater_greens_over_in_five_to_ten_minutes() {
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, |v| match v.y {
        y if y < GROUND => DIRT,
        GROUND => GRASS,
        _ => AIR,
    });
    let mut s = sim(&mut w, SimConfig::default(), 2);
    s.set_anchors(&[Anchor::new(DVec3::new(0.0, 2.0, 0.0), 48.0)]);
    // The crater floor: a disc of 2 m radius, one voxel down, dug by
    // commands (disturbed), its walls one voxel high.
    let r = 32;
    let inside = |x: i32, z: i32| x * x + z * z < r * r;
    for z in -r..r {
        for x in -r..r {
            if inside(x, z) {
                let v = IVec3::new(x, GROUND, z);
                place_box(&mut w, v, v + 1, AIR);
                place_box(&mut w, v - IVec3::Y, v, DIRT);
            }
        }
    }
    let cover = |w: &World| {
        let (mut g, mut n) = (0, 0);
        for z in -r..r {
            for x in -r..r {
                if inside(x, z) {
                    n += 1;
                    g += (w.get_voxel(0, IVec3::new(x, GROUND - 1, z)) == GRASS) as usize;
                }
            }
        }
        g as f64 / n as f64
    };
    run(&mut w, &mut s, 4 * 60 * 20);
    let at4 = cover(&w);
    run(&mut w, &mut s, 6 * 60 * 20);
    let at10 = cover(&w);
    eprintln!("crater cover: {at4:.2} after 4 min, {at10:.2} after 10 min");
    assert!(at4 < 0.85, "regrew too fast: {at4:.2} after 4 minutes");
    assert!(at10 > 0.95, "regrew too slowly: {at10:.2} after 10 minutes");
}

/// Burnt ground stays ash while a fire burns next to it
/// (`ash_waits_for_fire`): a strip of ash between grass and an ember kept
/// burning does not grow over within the ember's reach, and does without
/// the setting.
#[test]
fn ash_waits_while_a_fire_burns_nearby() {
    let grown = |wait: bool| {
        let mut w = empty_world(UVec3::new(6, 3, 6));
        paint(&mut w, |v| match v.y {
            y if y < GROUND => DIRT,
            GROUND => GRASS,
            _ => AIR,
        });
        let settings = lithium_sim::rules::GrowthConfig {
            spread_one_in: 2,
            ash_waits_for_fire: wait,
            ..Default::default()
        };
        let mut s = sim_growth(&mut w, SimConfig::default(), settings, 2);
        s.set_anchors(&[Anchor::new(DVec3::new(0.0, 2.0, 0.0), 48.0)]);
        // Ash from x = 0 to 3 (disturbed), an ember on stone at x = 5
        // (inside the reach of x = 3 and 4 only).
        place_box(
            &mut w,
            IVec3::new(0, GROUND, 0),
            IVec3::new(4, GROUND + 1, 1),
            ASH,
        );
        place_box(
            &mut w,
            IVec3::new(5, GROUND, 0),
            IVec3::new(6, GROUND + 1, 1),
            STONE,
        );
        let ember = IVec3::new(5, GROUND + 1, 0);
        for _ in 0..40 {
            place_box(&mut w, ember, ember + 1, EMBER);
            run(&mut w, &mut s, 40);
        }
        (3..4)
            .filter(|&x| w.get_voxel(0, IVec3::new(x, GROUND, 0)) == GRASS)
            .count()
    };
    assert_eq!(grown(true), 0, "ash next to the fire grew over");
    assert_eq!(grown(false), 1, "without the setting the ash grows over");
}

/// A painted lawn: dirt below, grass at the ground, air above.
fn lawn(v: IVec3) -> u8 {
    match v.y {
        y if y < GROUND => DIRT,
        GROUND => GRASS,
        _ => AIR,
    }
}

/// The generator's blade on lawn column `(x, z)`: its voxels.
fn blade_of(growth: &TerrainGrowth, x: i32, z: i32) -> Vec<(IVec3, u8)> {
    let mut out = Vec::new();
    growth.blade(x, z, &mut |off, m| {
        out.push((IVec3::new(x, GROUND + 1, z) + off, m))
    });
    out
}

/// Grass blades and carpet grow back after a cut (`blade_regrow`): a mown
/// 16 x 16 patch of the generator's blades stays bare for
/// `regrow_min_ticks`, then every blade grows back as the generator grows
/// it, spread over `regrow_span_ticks`; under a stone slab the grass dies
/// to dirt and grows no blade.
#[test]
fn cut_blades_grow_back_slowly() {
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, lawn);
    let config = SimConfig::default();
    let growth = TerrainGrowth::new(Arc::new(meadow_generator(config.seed)));
    let settings = lithium_sim::rules::GrowthConfig {
        regrow_min_ticks: 200,
        regrow_span_ticks: 200,
        ..Default::default()
    };
    let mut s = sim_growth(&mut w, config, settings, 2);
    s.set_anchors(&[Anchor::new(DVec3::new(0.0, 2.0, 0.0), 48.0)]);
    let blades: Vec<(IVec3, u8)> = (0..16)
        .flat_map(|z| (0..16).map(move |x| (x, z)))
        .flat_map(|(x, z)| blade_of(&growth, x, z))
        .collect();
    assert!(
        blades.len() > 50,
        "the meadow grows blades: {}",
        blades.len()
    );
    for &(p, m) in &blades {
        place_box(&mut w, p, p + 1, m);
    }
    run(&mut w, &mut s, 10);
    // Mow the patch (a blade may lean over its neighbour's column), and
    // lay a slab over one column beside it.
    for &(p, _) in &blades {
        place_box(&mut w, p, p + 1, AIR);
    }
    let slab = IVec3::new(20, GROUND + 1, 4);
    place_box(&mut w, slab, slab + 1, STONE);
    // Where two columns' blades lean into one voxel, whichever grows
    // first takes it.
    let mut spots: std::collections::BTreeMap<(i32, i32, i32), Vec<u8>> = Default::default();
    for &(p, m) in &blades {
        spots.entry((p.z, p.y, p.x)).or_default().push(m);
    }
    let grown = |w: &World| {
        spots
            .iter()
            .filter(|((z, y, x), ms)| ms.contains(&w.get_voxel(0, IVec3::new(*x, *y, *z))))
            .count()
    };
    run(&mut w, &mut s, 150);
    assert_eq!(grown(&w), 0, "nothing grows back before regrow_min_ticks");
    run(&mut w, &mut s, 290);
    assert_eq!(grown(&w), spots.len(), "every cut blade grew back");
    assert_eq!(
        w.get_voxel(0, slab - IVec3::Y),
        DIRT,
        "grass under cover dies"
    );
    assert_eq!(w.get_voxel(0, slab), STONE);
}

/// Grass is the only plant material with a built-in growth rule: the
/// built-in rules are fire, grass, healing and lava, and a sapling on
/// the lawn stays a sapling for ten minutes while the cut grass beside
/// it grows back.
#[test]
fn nothing_but_grass_grows() {
    let names: Vec<&str> = lithium_sim::rules::BUILTIN_RULES
        .iter()
        .map(|(_, n)| *n)
        .collect();
    assert_eq!(
        names,
        [
            "fire_ignite",
            "fire_burn",
            "ember_place",
            "grass_spread",
            "grass_death",
            "blade_sprout",
            "blade_regrow",
            "lava_flow",
            "lava_cool",
        ]
    );
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, lawn);
    let mut s = sim(&mut w, SimConfig::default(), 2);
    s.set_anchors(&[Anchor::new(DVec3::new(0.0, 2.0, 0.0), 48.0)]);
    let sapling = IVec3::new(3, GROUND + 1, 3);
    place_box(&mut w, sapling, sapling + 1, SAPLING);
    // Dirt dug bare beside the sapling, which the carpet takes back.
    let bare = IVec3::new(5, GROUND, 3);
    place_box(&mut w, bare, bare + 1, DIRT);
    run(&mut w, &mut s, 10 * 60 * 20);
    assert_eq!(w.get_voxel(0, sapling), SAPLING);
    assert_eq!(w.get_voxel(0, bare), GRASS, "the carpet spread back");
    let above = |x: i32, z: i32| w.get_voxel(0, IVec3::new(x, GROUND + 2, z));
    assert_eq!(above(3, 3), AIR, "the sapling grew nothing");
}
