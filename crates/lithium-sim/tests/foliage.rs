//! Foliage never floats. A cut trunk drops its crown as falling leaves over
//! the next ticks (and as leaf particles); leaves other wood still reaches
//! stay; a burning trunk drops its crown; the same on 1 and 4 threads;
//! undo; a save in the middle of a fall goes on the same.

mod common;

use glam::{DVec3, IVec3};
use lithium_core::history::EditHistory;
use lithium_core::materials::AIR;
use lithium_core::testutil::mat::*;
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_sim::SimConfig;
use lithium_sim::particles::{ParticleSettings, Particles};

use common::ground::*;
use common::save::{identity, meta};
use common::*;

/// The crown's box around a trunk at `x`.
fn crown(x: i32) -> (IVec3, IVec3) {
    (
        IVec3::new(x - 8, GROUND + 31, -8),
        IVec3::new(x + 10, GROUND + 39, 10),
    )
}

/// A 2 x 2 wood trunk 30 voxels tall at `x` (z 0..2) under a crown of
/// `leaf`, which a stone post at its corner also touches: with no wood left
/// the crown dies as leaves (one touching nothing falls as an object).
fn tree(w: &mut World, x: i32, leaf: u8) {
    for y in GROUND + 1..GROUND + 31 {
        w.set_voxel(0, IVec3::new(x + 9, y, 9), STONE).unwrap();
    }
    let (lo, hi) = crown(x);
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for xx in lo.x..hi.x {
                w.set_voxel(0, IVec3::new(xx, y, z), leaf).unwrap();
            }
        }
    }
    for z in 0..2 {
        for y in GROUND + 1..GROUND + 33 {
            for xx in x..x + 2 {
                w.set_voxel(0, IVec3::new(xx, y, z), WOOD).unwrap();
            }
        }
    }
}

fn leaves(w: &World, x: i32) -> usize {
    let (lo, hi) = crown(x);
    count(w, lo, hi, LEAVES) + count(w, lo, hi, id("leaves_light"))
}

/// The brush that cuts the trunk at `x` just above the ground.
fn cut(x: i32) -> Edit {
    Edit::Box {
        min: IVec3::new(x, GROUND + 4, 0).as_dvec3() / 16.0,
        max: IVec3::new(x + 2, GROUND + 6, 2).as_dvec3() / 16.0,
        material: AIR,
    }
}

/// Two trees with crowns of `leaf`, far enough apart that neither holds
/// the other's leaves.
fn scene(threads: usize, leaf: u8) -> (World, lithium_sim::Simulation) {
    let mut w = ground();
    w.wind = lithium_core::wind::WindField::new(lithium_core::wind::WindSettings::default().calm());
    tree(&mut w, 0, leaf);
    tree(&mut w, 60, leaf);
    let s = sim(&mut w, SimConfig::default(), threads);
    (w, s)
}

#[test]
fn a_cut_trunk_drops_its_crown_as_falling_leaves() {
    let (mut w, mut s) = scene(2, LEAVES);
    let mut p = Particles::new(ParticleSettings::default(), &w.materials).unwrap();
    p.attach(&mut w);
    run(&mut w, &mut s, 3);
    let full = leaves(&w, 0);
    assert_eq!(leaves(&w, 60), full);
    // A brush through the trunk: the wood above stays (a brush does not
    // fell), so the crown is still held.
    let mut h = EditHistory::default();
    h.apply(&mut w, &cut(0)).unwrap();
    assert!(w.foliage.is_empty(), "the stem above still holds it");
    // The stem itself goes: now nothing holds the crown.
    h.apply(
        &mut w,
        &Edit::Box {
            min: IVec3::new(0, GROUND + 1, 0).as_dvec3() / 16.0,
            max: IVec3::new(2, GROUND + 33, 2).as_dvec3() / 16.0,
            material: AIR,
        },
    )
    .unwrap();
    assert_eq!(w.foliage.falling(), full, "the whole crown detached");
    // It goes over FALL_TICKS ticks, not at once, every voxel a leaf
    // here (the default particles show them all).
    let fall_ticks = lithium_core::foliage::FALL_TICKS as usize;
    let rate = full.div_ceil(fall_ticks);
    let mut fell = Vec::new();
    let mut points = Vec::new();
    let mut grounded = 0;
    for t in 0..400 {
        run(&mut w, &mut s, 1);
        fell.push(s.foliage_stats().fell);
        p.take_sources(&mut w);
        p.step(&w, DVec3::new(0.0, -4.0, 0.0), 0.0, 1.0 / 20.0);
        // No leaf goes before it lies 4 s on the ground (calm: none shed).
        // (Until the first could have lain its 4 s.)
        if t < fall_ticks {
            let shown = fell.iter().sum::<u32>();
            assert_eq!(p.stats().leaves, shown, "every leaf shown at tick {t}");
        }
        // Leaves fall through the crown still hanging: the first ten
        // ticks' leaves lie on the ground 4 s later.
        if t == 100 {
            p.points(&mut points);
            let ground = (GROUND + 3 - p.anchor().y) as f32;
            grounded = points.iter().filter(|q| q.pos.y < ground).count();
        }
    }
    let ticks = fell.iter().filter(|&&n| n > 0).count();
    assert!(ticks <= fall_ticks && ticks + 3 >= fall_ticks, "{fell:?}");
    assert!(grounded >= 10 * rate, "{grounded} on the ground");
    assert_eq!(fell.iter().sum::<u32>() as usize, full);
    assert_eq!(leaves(&w, 0), 0, "no leaf floats");
    assert_eq!(leaves(&w, 60), full, "the other tree keeps its crown");
}

/// Fire (a rule) burns the last wood holding a crown: the crown falls as
/// leaves, the same on 1 and 4 threads.
#[test]
fn a_burning_trunk_drops_its_crown_the_same_on_every_thread_count() {
    let burn = |threads: usize| {
        // A crown held only by the trunk's top: below it the trunk is
        // stone, so nothing else holds the crown and the tree does not
        // fall whole when its foot burns out.
        let (mut w, mut s) = scene(threads, LEAVES);
        for z in 0..2 {
            for y in GROUND + 1..GROUND + 31 {
                for x in 0..2 {
                    w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
                }
            }
        }
        // Light the top (a command's embers) but one voxel: the fire
        // takes that one by its rules.
        let e = Edit::Box {
            min: IVec3::new(0, GROUND + 31, 0).as_dvec3() / 16.0,
            max: IVec3::new(2, GROUND + 33, 2).as_dvec3() / 16.0,
            material: EMBER,
        };
        w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
            .unwrap();
        w.set_voxel(0, IVec3::new(1, GROUND + 32, 1), WOOD).unwrap();
        w.observe.enable_particles();
        let mut sources = lithium_core::observe::ParticleSources::default();
        let (mut fell, mut leaf_remnants) = (0, 0);
        let mut hashes = Vec::new();
        for _ in 0..200 {
            hashes.extend(run(&mut w, &mut s, 1));
            fell += s.foliage_stats().fell;
            w.observe.take_particle_sources(&mut sources);
            leaf_remnants += sources
                .remnants
                .iter()
                .flat_map(|b| &b.voxels)
                .filter(|&&(_, m)| m == LEAVES)
                .count();
        }
        assert_eq!(leaf_remnants, 0, "no leaf drops as a remnant");
        (w, hashes, fell)
    };
    let full = leaves(&scene(1, LEAVES).0, 60);
    let (w1, h1, fell1) = burn(1);
    let (w4, h4, fell4) = burn(4);
    assert_eq!(h1, h4, "the same ticks");
    assert_eq!(w1.state_hash(), w4.state_hash());
    assert_eq!(fell1, fell4);
    let (lo, hi) = (IVec3::new(0, GROUND + 31, 0), IVec3::new(2, GROUND + 33, 2));
    assert_eq!(count(&w1, lo, hi, WOOD), 0, "the trunk burnt");
    assert_eq!(leaves(&w1, 0), 0, "no leaf floats");
    // The fire burns through the crown as it falls (a large crown falls
    // slower than fire spreads); what it did not take fell as leaves, none
    // as remnants: the burn-out settle leaves the crown to the foliage
    // checks.
    assert!(fell1 > 0 && (fell1 as usize) < full, "{fell1} of {full}");
    assert_eq!(leaves(&w1, 60), full, "the far tree");
}

#[test]
fn undo_puts_the_crown_back_mid_fall() {
    let (mut w, mut s) = scene(2, LEAVES);
    run(&mut w, &mut s, 2);
    let full = leaves(&w, 0);
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &Edit::Box {
            min: IVec3::new(0, GROUND + 1, 0).as_dvec3() / 16.0,
            max: IVec3::new(2, GROUND + 33, 2).as_dvec3() / 16.0,
            material: AIR,
        },
    )
    .unwrap();
    run(&mut w, &mut s, 10);
    let mid = leaves(&w, 0);
    assert!(mid > 0 && mid < full, "{mid} of {full}");
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(leaves(&w, 0), full);
    run(&mut w, &mut s, 40);
    assert_eq!(leaves(&w, 0), full, "the fall stopped");
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(leaves(&w, 0), mid);
    run(&mut w, &mut s, 200);
    assert_eq!(leaves(&w, 0), 0);
}

#[test]
fn a_save_in_the_middle_of_a_fall_goes_on_the_same() {
    let dir = std::env::temp_dir().join(format!("lithium-foliage-sim-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.lsave");
    let mut w = ground();
    tree(&mut w, 0, LEAVES);
    let mut s = ground_sim(&mut w, 2);
    run(&mut w, &mut s, 2);
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &Edit::Box {
            min: IVec3::new(0, GROUND + 1, 0).as_dvec3() / 16.0,
            max: IVec3::new(2, GROUND + 33, 2).as_dvec3() / 16.0,
            material: AIR,
        },
    )
    .unwrap();
    run(&mut w, &mut s, 8);
    assert!(!w.foliage.is_empty());
    let data = s.save_data(&mut w);
    w.save_with(&path, &meta(), &identity(), Some(&data))
        .expect("save");
    let (mut w2, mut s2) = load(&path);
    assert_eq!(w2.foliage, w.foliage);
    let a = run(&mut w, &mut s, 200);
    let b = run(&mut w2, &mut s2, 200);
    assert_eq!(a, b, "the same ticks");
    assert_eq!(w2.state_hash(), w.state_hash());
    assert_eq!(leaves(&w2, 0), 0);
    std::fs::remove_dir_all(&dir).ok();
}

fn id(name: &str) -> u8 {
    lithium_core::testutil::id(name)
}
