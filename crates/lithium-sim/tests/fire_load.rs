//! Structural load check after rule writes: pieces whose support
//! a rule takes away (a post burning out) fall through the load check the
//! tick issues, the same on every thread count; a burnt plank becomes
//! residue (gap G2), which grounds nothing.

mod common;

use glam::{IVec3, UVec3};
use lithium_core::attr::StructureByte;
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_sim::SimConfig;

use common::*;

/// Top of the stone ground.
const GROUND: i32 = 31;
/// The post's voxels (`lo..hi`).
const POST: (IVec3, IVec3) = (IVec3::new(0, 32, 0), IVec3::new(2, 40, 2));

/// Voxels `lo..hi` of `material` as one piece of `colour`, grain
/// `grain`.
fn piece(w: &mut World, material: u8, lo: IVec3, hi: IVec3, colour: u8, grain: u8) {
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                w.set_voxel(0, v, material).unwrap();
                let b = StructureByte::new(grain, colour, true).unwrap();
                w.set_structure(v, b).unwrap();
            }
        }
    }
}

/// Stone ground, a plank post on it and a beam of two stone blocks
/// reaching out from its top (within stone's cantilever of 2 pieces; the
/// beam does not burn).
fn scene() -> World {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| if v.y <= GROUND { STONE } else { AIR });
    piece(&mut w, PLANK, POST.0, POST.1, 1, 2);
    for (i, colour) in [2u8, 3].into_iter().enumerate() {
        let x = 2 + 4 * i as i32;
        piece(
            &mut w,
            STONE,
            IVec3::new(x, 38, 0),
            IVec3::new(x + 4, 40, 2),
            colour,
            0,
        );
    }
    w
}

fn beam_voxels(w: &World) -> usize {
    count(w, IVec3::new(2, 38, 0), IVec3::new(10, 40, 2), STONE)
}

/// Set the post alight (a command's embers: they burn out to air after
/// 60 ticks and issue no settle) and run 90 ticks on `threads`.
fn burn(threads: usize) -> (World, Vec<u64>) {
    let mut w = scene();
    let mut s = sim(&mut w, SimConfig::default(), threads);
    let e = Edit::Box {
        min: POST.0.as_dvec3() / 16.0,
        max: POST.1.as_dvec3() / 16.0,
        material: EMBER,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .unwrap();
    // A burning plank is no longer a piece and has no grain (G2).
    let v = POST.0 + IVec3::new(1, 3, 1);
    assert_eq!(w.get_voxel(0, v), EMBER);
    assert_eq!(w.structure(v), StructureByte(StructureByte::BUILT));
    let hashes = run(&mut w, &mut s, 90);
    (w, hashes)
}

#[test]
fn a_beam_falls_when_its_post_burns_out() {
    let w = scene();
    let check = w
        .load_check_for([POST.0 >> 3, POST.1 >> 3])
        .expect("pieces near the post");
    assert_eq!(w.plan_load(&check).dropped, 0, "the beam holds on its post");
    let (w, _) = burn(1);
    assert_eq!(count(&w, POST.0, POST.1, EMBER), 0, "the post burnt out");
    assert_eq!(count(&w, POST.0, POST.1, AIR), 32);
    assert_eq!(beam_voxels(&w), 0, "the beam fell");
    assert_eq!(w.objects.len(), 2, "one object per block");
}

#[test]
fn the_fall_is_the_same_on_every_thread_count() {
    let (a, ha) = burn(1);
    let (b, hb) = burn(4);
    assert_eq!(ha, hb);
    assert_eq!(a.state_hash(), b.state_hash());
}

#[test]
fn burnt_planks_become_residue() {
    // A plank block set alight by one ember beside it: what the fire rules
    // turn to embers and charcoal becomes residue (built, colour 0, no
    // grain); the planks left keep their byte (G2).
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| if v.y <= GROUND { STONE } else { AIR });
    let (lo, hi) = (IVec3::new(0, 32, 0), IVec3::new(4, 36, 4));
    piece(&mut w, PLANK, lo, hi, 1, 2);
    let mut s = sim(&mut w, SimConfig::default(), 1);
    let e = Edit::Box {
        min: IVec3::new(4, 32, 1).as_dvec3() / 16.0,
        max: IVec3::new(5, 33, 2).as_dvec3() / 16.0,
        material: EMBER,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .unwrap();
    run(&mut w, &mut s, 600);
    let (mut burnt, mut kept) = (0, 0);
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                let b = w.structure(v);
                match w.get_voxel(0, v) {
                    PLANK => {
                        kept += 1;
                        assert_eq!(b, StructureByte::new(2, 1, true).unwrap(), "{v}");
                    }
                    EMBER | EMBER_DYING | CHARCOAL => {
                        burnt += 1;
                        assert_eq!(b, StructureByte::RESIDUE_BYTE, "{v}");
                    }
                    AIR => assert_eq!(b, StructureByte::NONE),
                    m => panic!("{v}: unexpected material {m}"),
                }
            }
        }
    }
    assert!(burnt > 0, "the fire reached the planks (kept {kept})");
}

/// Stone ground; a stone beam of three pieces (colours 2-4) at
/// y 40..42 across x 0..12, on plank posts (pieces of colour 1) at
/// x 0..2 and 10..12 when `on_posts`, else on natural stone pillars with
/// a plank post under its middle. Embers beside each plank post's foot
/// set it alight; returns the tick the beam fell (if it did in
/// `ticks`) and the post voxels left that are not air at that tick.
fn burn_under_beam(on_posts: bool, ticks: u32) -> (Option<u32>, usize) {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| if v.y <= GROUND { STONE } else { AIR });
    let posts: &[i32] = if on_posts { &[0, 10] } else { &[5] };
    for &x in posts {
        piece(
            &mut w,
            PLANK,
            IVec3::new(x, 32, 0),
            IVec3::new(x + 2, 40, 2),
            1,
            2,
        );
    }
    if !on_posts {
        for x in [0, 10] {
            for z in 0..2 {
                for y in 32..40 {
                    for dx in 0..2 {
                        w.set_voxel(0, IVec3::new(x + dx, y, z), STONE).unwrap();
                    }
                }
            }
        }
    }
    for (i, colour) in [2u8, 3, 4].into_iter().enumerate() {
        let x = 4 * i as i32;
        piece(
            &mut w,
            STONE,
            IVec3::new(x, 40, 0),
            IVec3::new(x + 4, 42, 2),
            colour,
            0,
        );
    }
    let mut s = sim(&mut w, SimConfig::default(), 1);
    for &x in posts {
        let at = IVec3::new(x, 32, 2);
        let e = Edit::Box {
            min: at.as_dvec3() / 16.0,
            max: (at + IVec3::new(2, 4, 1)).as_dvec3() / 16.0,
            material: EMBER,
        };
        w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
            .unwrap();
    }
    let beam = |w: &World| count(w, IVec3::new(0, 40, 0), IVec3::new(12, 42, 2), STONE);
    assert_eq!(beam(&w), 48);
    for t in 0..ticks {
        run(&mut w, &mut s, 1);
        if beam(&w) < 48 {
            let left: usize = posts
                .iter()
                .map(|&x| 32 - count(&w, IVec3::new(x, 32, 0), IVec3::new(x + 2, 40, 2), AIR))
                .sum();
            return (Some(t), left);
        }
    }
    (None, 0)
}

#[test]
fn a_beam_falls_when_its_posts_are_residue_only() {
    let (fell, left) = burn_under_beam(true, 2_000);
    let tick = fell.expect("the beam fell");
    assert!(
        left > 0,
        "it fell at tick {tick} while embers and charcoal stood, not once they were air"
    );
}

#[test]
fn a_beam_on_natural_ledges_stands_beside_a_burnt_post() {
    let (fell, _) = burn_under_beam(false, 600);
    assert_eq!(fell, None, "natural stone holds the beam");
}
