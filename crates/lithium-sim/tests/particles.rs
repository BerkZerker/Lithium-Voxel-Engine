//! The particle system: remnants fly, land, lie or stamp; leaves fall in
//! wind; the cap recycles what lies first, then the oldest; detached leaves
//! fall through foliage.

mod common;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::materials::*;
use lithium_core::observe::RemnantBatch;
use lithium_core::testutil::mat::*;
use lithium_core::wind::WindSettings;
use lithium_core::{CommandKind, World};
use lithium_sim::particles::{ParticleSettings, Particles};

use common::*;

const DT: f32 = 1.0 / 60.0;

/// Stone below y = 0, air above.
fn ground() -> World {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| if v.y < 0 { STONE } else { AIR });
    w
}

/// Run `seconds` of frames; issue every deposit; return the highest
/// remnant point seen (voxels).
fn frames(w: &mut World, p: &mut Particles, seconds: f32) -> f32 {
    let mut top = f32::MIN;
    let mut points = Vec::new();
    for _ in 0..(seconds / DT) as u32 {
        p.take_sources(w);
        p.step(w, DVec3::new(0.0, 2.0, 0.0), 0.0, DT);
        if let Some(d) = p.take_deposit() {
            w.issue(CommandKind::Deposit(d)).unwrap();
        }
        p.points(&mut points);
        for q in &points {
            top = top.max(q.pos.y);
        }
    }
    top
}

fn batch(voxels: Vec<(IVec3, u8)>, force: u32, throw: u16) -> RemnantBatch {
    RemnantBatch {
        origin: IVec3::ZERO,
        force,
        throw,
        step: 0,
        voxels,
    }
}

fn cube(lo: IVec3, n: i32, m: u8) -> Vec<(IVec3, u8)> {
    let mut v = Vec::new();
    for z in 0..n {
        for y in 0..n {
            for x in 0..n {
                v.push((lo + IVec3::new(x, y, z), m));
            }
        }
    }
    v
}

#[test]
fn blast_remnants_fly_up_land_and_stamp_gravel() {
    let mut w = ground();
    let mut p = Particles::new(ParticleSettings::default(), &w.materials).unwrap();
    p.attach(&mut w);
    // An explosive (throw 1) of force 2 left 64 stone voxels loose.
    w.observe
        .record_remnants(batch(cube(IVec3::new(-2, 0, -2), 4, STONE), 2 * 1024, 256));
    let top = frames(&mut w, &mut p, 10.0);
    assert!(top > 24.0, "thrown up: {top}");
    let s = p.stats();
    assert_eq!(s.remnants, 0, "every stone remnant landed");
    assert_eq!(s.deposited, 64);
    let (lo, hi) = (IVec3::new(-200, 0, -200), IVec3::new(200, 8, 200));
    let gravel = count(&w, lo, hi, GRAVEL);
    assert!(gravel > 48 && gravel <= 64, "stamped: {gravel}");
    // Every stamped voxel rests on something.
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                if w.get_voxel(0, IVec3::new(x, y, z)) == GRAVEL {
                    assert_ne!(w.get_voxel(0, IVec3::new(x, y - 1, z)), AIR);
                }
            }
        }
    }
}

#[test]
fn dig_chips_fly_back_out_and_never_land_as_voxels() {
    // A pick dug a 4^3 hole straight down into stone: the voxels are gone
    // and a sample of them is knocked back up out of the hole as chips.
    let mut w = ground();
    let hole = cube(IVec3::new(-2, -4, -2), 4, STONE);
    for &(v, _) in &hole {
        w.set_voxel(0, v, AIR).unwrap();
    }
    let mut p = Particles::new(ParticleSettings::default(), &w.materials).unwrap();
    p.attach(&mut w);
    w.observe.record_chips(lithium_core::observe::ChipBatch {
        origin: IVec3::new(0, -1, 0),
        dir: IVec3::new(0, -4096, 0),
        force: 614,
        step: 0,
        voxels: hole,
        struck: STONE,
    });
    p.take_sources(&mut w);
    p.step(&w, DVec3::new(0.0, 2.0, 0.0), 0.0, DT);
    let chips = ParticleSettings::default().chips;
    assert_eq!(p.stats().chips, chips.per_event.min(64));
    assert!(p.stats().dust > 0, "a puff of dust");
    let top = frames(&mut w, &mut p, 0.5);
    assert!(top > 2.0, "out of the hole: {top}");
    frames(&mut w, &mut p, chips.life_s + chips.rest_s + 1.0);
    let s = p.stats();
    assert_eq!((s.chips, s.deposited), (0, 0), "gone, nothing stamped");
    // No gravel anywhere, no stone above the ground or back in the hole.
    let (lo, hi) = (IVec3::new(-64, -8, -64), IVec3::new(64, 16, 64));
    assert_eq!(count(&w, lo, hi, GRAVEL), 0);
    assert_eq!(count(&w, IVec3::new(-64, 0, -64), hi, STONE), 0);
    assert_eq!(
        count(&w, IVec3::new(-2, -4, -2), IVec3::new(2, 0, 2), STONE),
        0
    );
}

#[test]
fn wood_remnants_lie_then_vanish() {
    let mut w = ground();
    let mut p = Particles::new(ParticleSettings::default(), &w.materials).unwrap();
    p.attach(&mut w);
    w.observe
        .record_remnants(batch(cube(IVec3::new(0, 20, 0), 2, WOOD), 0, 0));
    frames(&mut w, &mut p, 2.0);
    assert_eq!(p.stats().remnants, 8, "lying on the ground");
    let mut points = Vec::new();
    p.points(&mut points);
    assert!(
        points.iter().all(|q| (q.pos.y - 0.5).abs() < 1e-4),
        "{points:?}"
    );
    frames(&mut w, &mut p, 4.0);
    assert_eq!(p.stats().remnants, 0, "gone after the rest");
    assert_eq!(p.stats().deposited, 0);
    assert_eq!(count(&w, IVec3::splat(-8), IVec3::splat(8), WOOD), 0);
}

fn canopy() -> World {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| match v.y {
        y if y < 0 => STONE,
        y if (60..68).contains(&y) && v.x.abs() < 200 && v.z.abs() < 200 => LEAVES,
        _ => AIR,
    });
    w
}

#[test]
fn leaves_fall_in_wind_and_not_in_calm() {
    for (calm, expect) in [(false, true), (true, false)] {
        let mut w = canopy();
        let wind = WindSettings {
            speed: 6.0,
            ..WindSettings::default()
        };
        w.wind.settings = if calm { wind.calm() } else { wind };
        let mut p = Particles::new(ParticleSettings::default(), &w.materials).unwrap();
        p.attach(&mut w);
        let mut points = Vec::new();
        let mut below = false;
        for _ in 0..120 {
            p.take_sources(&mut w);
            p.step(&w, DVec3::new(0.0, 2.0, 0.0), 0.0, DT);
            p.points(&mut points);
            below |= points.iter().any(|q| q.pos.y < 50.0);
        }
        let leaves = p.stats().leaves;
        assert_eq!(leaves > 0, expect, "calm {calm}: {leaves} leaves");
        assert_eq!(below, expect, "they fall");
        assert!(leaves <= ParticleSettings::default().leaves.max);
    }
}

#[test]
fn the_cap_recycles_the_oldest() {
    let mut w = ground();
    let settings = ParticleSettings {
        cap: 100,
        ..ParticleSettings::default()
    };
    let mut p = Particles::new(settings, &w.materials).unwrap();
    p.attach(&mut w);
    w.observe
        .record_remnants(batch(cube(IVec3::new(0, 40, 0), 8, WOOD), 0, 0));
    frames(&mut w, &mut p, DT);
    assert_eq!(p.stats().remnants, 100);
}

#[test]
fn an_unknown_deposit_material_is_refused() {
    let w = ground();
    let mut s = ParticleSettings::default();
    s.remnants
        .deposit
        .insert("stone".into(), "no_such_material".into());
    assert!(Particles::new(s, &w.materials).is_err());
}

/// Remnants blasted 100 km and 10,000 km out (whole anchor lattices, camera
/// over them) fly, land and stamp exactly as at the origin.
#[test]
fn far_remnants_fly_as_at_the_origin() {
    let lattice = lithium_core::coords::ANCHOR_LATTICE_VOXELS;
    let run = |off: IVec3| {
        let mut w = empty_world(UVec3::new(4, 3, 4));
        w.recenter_all(off.as_dvec3() / 16.0, &mut Vec::new());
        paint(&mut w, |v| if v.y < off.y { STONE } else { AIR });
        let mut p = Particles::new(ParticleSettings::default(), &w.materials).unwrap();
        p.attach(&mut w);
        let mut b = batch(cube(off + IVec3::new(-2, 0, -2), 4, STONE), 2 * 1024, 256);
        b.origin = off;
        w.observe.record_remnants(b);
        let camera = off.as_dvec3() / 16.0 + DVec3::new(0.0, 2.0, 0.0);
        let mut points = Vec::new();
        let mut trace = Vec::new();
        let mut stamped = Vec::new();
        for _ in 0..(6.0 / DT) as u32 {
            p.take_sources(&mut w);
            p.step(&w, camera, 0.0, DT);
            if let Some(d) = p.take_deposit() {
                stamped.extend(d.voxels.iter().map(|(v, m)| (*v - off, *m)));
                w.issue(CommandKind::Deposit(d)).unwrap();
            }
            p.points(&mut points);
            // Positions are relative to the store's anchor.
            let shift = (p.anchor()
                - lithium_core::particle::presentation_anchor(off.as_dvec3() / 16.0))
            .as_vec3();
            trace.extend(points.iter().map(|q| (q.pos + shift).to_array()));
        }
        (trace, stamped)
    };
    let home = run(IVec3::ZERO);
    assert!(!home.0.is_empty() && !home.1.is_empty());
    for off in [
        IVec3::new(100 * lattice, 0, -100 * lattice),
        IVec3::new(-9766 * lattice, lattice, 9766 * lattice),
    ] {
        let far = run(off);
        assert!(far == home, "{off}: the far run differs");
    }
}

/// Calm air over [`ground`], with particles attached.
fn calm(cap: u32) -> (World, Particles) {
    let mut w = ground();
    w.wind.settings = WindSettings::default().calm();
    let settings = ParticleSettings {
        cap,
        ..ParticleSettings::default()
    };
    let p = Particles::new(settings, &w.materials).unwrap();
    p.attach(&mut w);
    (w, p)
}

fn square(y: i32, n: i32, m: u8) -> Vec<(IVec3, u8)> {
    let mut v = Vec::new();
    for z in 0..n {
        for x in 0..n {
            v.push((IVec3::new(x, y, z), m));
        }
    }
    v
}

/// Over the cap, what lies on the ground goes before what is still in the
/// air, even when it is newer.
#[test]
fn the_cap_drops_what_lies_before_what_flies() {
    let (mut w, mut p) = calm(100);
    // 20 leaves high up (about 9 s of flight), then 8 wood remnants that
    // land at once.
    w.observe.record_leaves(&square(100, 5, LEAVES)[..20]);
    frames(&mut w, &mut p, DT);
    w.observe
        .record_remnants(batch(cube(IVec3::new(20, 4, 0), 2, WOOD), 0, 0));
    frames(&mut w, &mut p, 1.0);
    assert_eq!((p.stats().leaves, p.stats().remnants), (20, 8));
    // 80 more leaves: 108 over a cap of 100.
    w.observe.record_leaves(&square(100, 9, LEAVES)[..80]);
    frames(&mut w, &mut p, DT);
    assert_eq!((p.stats().leaves, p.stats().remnants), (100, 0));
}

/// A particle lying on something that goes falls on with a flight's life,
/// not what was left of its rest.
#[test]
fn a_leaf_whose_ground_goes_falls_to_the_ground() {
    let (mut w, mut p) = calm(4096);
    for z in -8..8 {
        for x in -8..8 {
            w.set_voxel(0, IVec3::new(x, 99, z), STONE).unwrap();
        }
    }
    w.observe.record_leaves(&[(IVec3::new(0, 101, 0), LEAVES)]);
    frames(&mut w, &mut p, 3.0);
    let mut points = Vec::new();
    p.points(&mut points);
    assert_eq!(points.len(), 1);
    assert!(points[0].pos.y < 101.0, "lying on the slab: {points:?}");
    for z in -8..8 {
        for x in -8..8 {
            w.set_voxel(0, IVec3::new(x, 99, z), AIR).unwrap();
        }
    }
    // 6 m at 0.7 m/s: about 9 s, past the 4 s rest.
    frames(&mut w, &mut p, 11.0);
    p.points(&mut points);
    assert_eq!(points.len(), 1, "still there");
    assert!(points[0].pos.y < 1.0, "on the ground: {points:?}");
}

/// A tool striking tree wood shakes leaves loose from the crown above
/// (nothing leaves the world); striking stone does not.
#[test]
fn a_hit_on_tree_wood_shakes_leaves_loose() {
    for (struck, expect) in [(WOOD, true), (STONE, false)] {
        let (mut w, mut p) = calm(4096);
        for z in -40..40 {
            for y in 60..68 {
                for x in -40..40 {
                    w.set_voxel(0, IVec3::new(x, y, z), LEAVES).unwrap();
                }
            }
        }
        w.observe.record_chips(lithium_core::observe::ChipBatch {
            origin: IVec3::new(0, 24, 0),
            dir: IVec3::new(4096, 0, 0),
            force: 300,
            step: 0,
            voxels: Vec::new(),
            struck,
        });
        p.take_sources(&mut w);
        p.step(&w, DVec3::new(0.0, 2.0, 0.0), 0.0, DT);
        let leaves = p.stats().leaves;
        assert_eq!(leaves > 0, expect, "{struck}: {leaves} leaves");
        assert!(leaves <= ParticleSettings::default().leaves.shake_columns);
        assert_eq!(
            count(&w, IVec3::new(-40, 60, -40), IVec3::new(40, 68, 40), LEAVES),
            80 * 80 * 8
        );
    }
}

/// A detached leaf falls through the foliage under it (the crown still
/// hanging) to the ground.
#[test]
fn a_detached_leaf_falls_through_leaves() {
    let (mut w, mut p) = calm(4096);
    for z in -8..8 {
        for y in 60..68 {
            for x in -8..8 {
                w.set_voxel(0, IVec3::new(x, y, z), LEAVES).unwrap();
            }
        }
    }
    w.observe.record_leaves(&[(IVec3::new(0, 70, 0), LEAVES)]);
    // 4.4 m at 0.7 m/s: about 6.5 s.
    frames(&mut w, &mut p, 8.0);
    let mut points = Vec::new();
    p.points(&mut points);
    assert_eq!(points.len(), 1);
    assert!(points[0].pos.y < 1.0, "on the ground: {points:?}");
}
