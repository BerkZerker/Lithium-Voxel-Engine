//! Lava (docs/systems/fluids.md): a pour spreads, conserves its volume
//! and comes to rest; it runs downhill; it cools to basalt; it sets fuel
//! alight; the result does not depend on the thread count.

mod common;

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::{Anchor, CommandKind, Edit, FixedEdit, World};
use lithium_sim::rules::{BUILTIN_RULES, LavaConfig, RulesFile, builtins_with};
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

use common::*;

const GROUND: i32 = 31;

fn mat(w: &World, name: &str) -> u8 {
    w.materials.id_of(name).unwrap()
}

/// The built-in rules with the lava at `lava`.
fn lava_sim(w: &mut World, lava: LavaConfig, threads: usize) -> Simulation {
    let config = SimConfig::default();
    let growth = Arc::new(TerrainGrowth::new(Arc::new(meadow_generator(config.seed))));
    let file = RulesFile {
        lava,
        ..example_rules()
    };
    let names: Vec<&str> = BUILTIN_RULES.iter().map(|(_, n)| *n).collect();
    let rules = builtins_with(&names, &w.materials, growth.clone(), &file).unwrap();
    assert_eq!(
        rules.len(),
        names.len(),
        "the test world has lava and basalt"
    );
    let mut s = Simulation::with_rules(config, w, rules, growth, threads).unwrap();
    s.set_anchors(&[Anchor::new(DVec3::ZERO, 48.0)]);
    s
}

/// Fill the voxel box `lo..hi` with `m` through a command.
fn place(w: &mut World, lo: IVec3, hi: IVec3, m: u8) {
    let e = Edit::Box {
        min: lo.as_dvec3() / 16.0,
        max: hi.as_dvec3() / 16.0,
        material: m,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .unwrap();
}

/// Stone below y = 31, air above.
fn flat_world() -> World {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| if v.y < GROUND { STONE } else { AIR });
    w
}

/// The lava voxels within 60 voxels of the origin column.
fn lava_voxels(w: &World, lava: u8) -> Vec<IVec3> {
    let mut out = Vec::new();
    for z in -60..60 {
        for y in GROUND - 40..GROUND + 40 {
            for x in -60..60 {
                let v = IVec3::new(x, y, z);
                if w.get_voxel(0, v) == lava {
                    out.push(v);
                }
            }
        }
    }
    out
}

const NO_COOLING: LavaConfig = LavaConfig {
    flow_every_ticks: 1,
    rest_depth: 2,
    level_reach: 4,
    cool_ticks: 0,
    ignite_per_mille: 1000,
    budget: 128,
};

#[test]
fn a_pour_spreads_keeps_its_volume_and_stops() {
    let mut w = flat_world();
    let lava = mat(&w, "lava");
    let mut s = lava_sim(&mut w, NO_COOLING, 2);
    // A 1 m cube standing on the floor.
    place(
        &mut w,
        IVec3::new(-8, GROUND, -8),
        IVec3::new(8, GROUND + 16, 8),
        lava,
    );
    run(&mut w, &mut s, 1);
    assert_eq!(lava_voxels(&w, lava).len(), 4096);
    let mut last = Vec::new();
    let mut settled_at = None;
    for second in 1..=60 {
        run(&mut w, &mut s, 20);
        let now = lava_voxels(&w, lava);
        assert_eq!(now.len(), 4096, "volume after {second} s");
        let prev: std::collections::HashSet<IVec3> = last.iter().copied().collect();
        let moved = now.iter().filter(|v| !prev.contains(v)).count();
        let top = now.iter().map(|v| v.y).max().unwrap() - GROUND + 1;
        let reach = now.iter().map(|v| v.x.abs().max(v.z.abs())).max().unwrap();
        eprintln!("{second} s: {moved} moved, top {top}, reach {reach}");
        if now == last {
            settled_at = Some(second);
            break;
        }
        last = now;
    }
    let settled_at = settled_at.expect("the pour comes to rest within a minute");
    let top = last.iter().map(|v| v.y).max().unwrap();
    let reach = last.iter().map(|v| v.x.abs().max(v.z.abs())).max().unwrap();
    eprintln!(
        "settled after {settled_at} s: top {} voxels up, reach {reach} voxels",
        top - GROUND + 1
    );
    assert!(top < GROUND + 10, "it slumped: top {top}");
    assert!(reach > 12 && reach < 48, "it spread a little: {reach}");
    // Every column at the edge stands at most rest_depth thick.
    let height = |x: i32, z: i32| {
        (GROUND..GROUND + 16)
            .filter(|&y| w.get_voxel(0, IVec3::new(x, y, z)) == lava)
            .count()
    };
    let edge = (0..60).take_while(|&x| height(x, 0) > 0).count() as i32 - 1;
    assert!(height(edge, 0) <= 2, "front {} thick", height(edge, 0));
    // Nothing is left to do: the bricks go to sleep.
    run(&mut w, &mut s, 400);
    assert_eq!(lava_voxels(&w, lava), last);
    assert_eq!(s.state().awake_bricks(), 0, "a still pool costs nothing");
}

#[test]
fn lava_runs_downhill() {
    // Stone stepping down one voxel every two towards +x from x = 0.
    let mut w = empty_world(UVec3::new(4, 3, 4));
    let ground = |x: i32| GROUND - (x.max(0) / 2);
    paint(&mut w, |v| if v.y < ground(v.x) { STONE } else { AIR });
    let lava = mat(&w, "lava");
    let mut s = lava_sim(&mut w, NO_COOLING, 2);
    place(
        &mut w,
        IVec3::new(-4, GROUND, -4),
        IVec3::new(4, GROUND + 8, 4),
        lava,
    );
    run(&mut w, &mut s, 1200);
    let now = lava_voxels(&w, lava);
    assert_eq!(now.len(), 512);
    let far = now.iter().map(|v| v.x).max().unwrap();
    let back = now.iter().map(|v| v.x).min().unwrap();
    eprintln!("downhill: lava from x {back} to {far}");
    let mean = now.iter().map(|v| v.x).sum::<i32>() / now.len() as i32;
    assert!(far > 30, "it ran down the slope: {far}");
    assert!(
        back > -12 && mean > 4,
        "far more down than back: {back}, mean {mean}"
    );
}

#[test]
fn lava_cools_to_basalt() {
    let mut w = flat_world();
    let lava = mat(&w, "lava");
    let basalt = mat(&w, "basalt");
    let config = LavaConfig {
        cool_ticks: 200,
        ..Default::default()
    };
    let mut s = lava_sim(&mut w, config, 2);
    // A flat slab, three thick: already at rest.
    place(
        &mut w,
        IVec3::new(-4, GROUND, -4),
        IVec3::new(4, GROUND + 2, 4),
        lava,
    );
    run(&mut w, &mut s, 150);
    assert_eq!(lava_voxels(&w, lava).len(), 128);
    run(&mut w, &mut s, 70);
    let lo = IVec3::new(-10, GROUND, -10);
    let hi = IVec3::new(10, GROUND + 5, 10);
    let (l, b) = (count(&w, lo, hi, lava), count(&w, lo, hi, basalt));
    eprintln!("after 220 ticks: {l} lava, {b} basalt");
    assert_eq!(l + b, 128);
    assert!(b > 0 && l == 0, "a two-thick slab has no inside");
    // A pit 4 x 3 x 4 voxels in the floor, filled: the voxels with a
    // face on air or stone cool first, the four inside ones a wait later.
    let mut w = flat_world();
    let mut s = lava_sim(&mut w, config, 2);
    place(
        &mut w,
        IVec3::new(0, GROUND - 3, 0),
        IVec3::new(4, GROUND, 4),
        lava,
    );
    let lo = IVec3::new(-10, GROUND - 5, -10);
    run(&mut w, &mut s, 220);
    let (l, b) = (count(&w, lo, hi, lava), count(&w, lo, hi, basalt));
    eprintln!("cube after 220 ticks: {l} lava, {b} basalt");
    assert_eq!((l, b), (4, 44));
    run(&mut w, &mut s, 220);
    assert_eq!(count(&w, lo, hi, lava), 0);
    assert_eq!(count(&w, lo, hi, basalt), 48);
}

#[test]
fn lava_sets_fuel_alight() {
    let mut w = flat_world();
    let lava = mat(&w, "lava");
    let mut s = lava_sim(&mut w, NO_COOLING, 2);
    // A wooden wall, and a slab of lava against it.
    place(
        &mut w,
        IVec3::new(4, GROUND, -4),
        IVec3::new(5, GROUND + 4, 4),
        WOOD,
    );
    run(&mut w, &mut s, 1);
    place(
        &mut w,
        IVec3::new(0, GROUND, -4),
        IVec3::new(4, GROUND + 2, 4),
        lava,
    );
    let lo = IVec3::new(4, GROUND, -4);
    let hi = IVec3::new(5, GROUND + 4, 4);
    run(&mut w, &mut s, 200);
    let burning = count(&w, lo, hi, EMBER) + count(&w, lo, hi, EMBER_DYING);
    let burnt = count(&w, lo, hi, CHARCOAL);
    eprintln!("the wall after 10 s: {burning} burning, {burnt} charcoal");
    assert!(burning + burnt > 0, "the lava set the wall alight");
}

#[test]
fn generated_lava_lies_still() {
    // A lava sea painted (generated) below y = 20: a wake that runs every
    // rule moves none of it.
    let mut w = empty_world(UVec3::new(4, 3, 4));
    let lava = mat(&w, "lava");
    paint(&mut w, |v| match v.y {
        y if y < 20 => lava,
        _ => AIR,
    });
    let mut s = lava_sim(&mut w, LavaConfig::default(), 2);
    s.wake_bricks(&mut w, IVec3::new(-8, 0, -8), IVec3::new(8, 8, 8));
    let before = count(&w, IVec3::new(-64, 0, -64), IVec3::new(64, 64, 64), lava);
    run(&mut w, &mut s, 300);
    assert_eq!(
        count(&w, IVec3::new(-64, 0, -64), IVec3::new(64, 64, 64), lava),
        before
    );
    assert_eq!(s.state().pending(), 0);
}

#[test]
fn lava_is_thread_count_independent() {
    let hashes = |threads| {
        let mut w = flat_world();
        let lava = mat(&w, "lava");
        place(
            &mut w,
            IVec3::new(-3, GROUND, -3),
            IVec3::new(3, GROUND + 3, 3),
            WOOD,
        );
        let mut s = lava_sim(&mut w, LavaConfig::default(), threads);
        run(&mut w, &mut s, 1);
        place(
            &mut w,
            IVec3::new(-8, GROUND + 3, -8),
            IVec3::new(8, GROUND + 15, 8),
            lava,
        );
        run(&mut w, &mut s, 600)
    };
    let a = hashes(1);
    assert_eq!(a, hashes(4));
    assert_eq!(a, hashes(1));
}
