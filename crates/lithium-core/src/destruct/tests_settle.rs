//! The burn-out settle and the remnant deposit: what fire burnt out
//! leaves hanging falls, landed remnants are stamped, and both replay
//! from recordings.

use glam::IVec3;

use super::tests::{empty_world, paint};
use super::*;
use crate::command::codec::Recording;
use crate::command::{Command, CommandKind, CommandOutcome, DepositCommand};
use crate::materials::*;
use crate::observe::ParticleSources;
use crate::testutil::mat::*;

/// Stone below y = 0, air above.
fn ground() -> World {
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |_| STONE,
    );
    w
}

fn box_of(w: &mut World, lo: IVec3, hi: IVec3, m: u8) {
    paint(w, lo, hi, |_| m);
}

fn count(w: &World, lo: IVec3, hi: IVec3, m: u8) -> usize {
    let mut n = 0;
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                n += (w.get_voxel(0, IVec3::new(x, y, z)) == m) as usize;
            }
        }
    }
    n
}

/// A canopy whose last hold burnt out is left to the foliage checks the
/// settle queues (its leaves detach by their reach), and it falls as
/// leaves, none as remnants.
#[test]
fn a_canopy_whose_last_hold_burnt_falls_as_leaves() {
    // A trunk with a leaf block on its top.
    let mut w = ground();
    box_of(&mut w, IVec3::new(0, 0, 0), IVec3::new(1, 20, 1), WOOD);
    box_of(&mut w, IVec3::new(-4, 20, -4), IVec3::new(5, 25, 5), LEAVES);
    // A stone post holds the canopy: with no wood it dies as leaves (one
    // touching nothing falls as an object).
    box_of(&mut w, IVec3::new(4, 0, 4), IVec3::new(5, 20, 5), STONE);
    w.observe.enable_particles();
    // The leaf on the trunk and the trunk's top burnt out.
    let seeds = [IVec3::new(0, 19, 0), IVec3::new(0, 20, 0)];
    for s in seeds {
        box_of(&mut w, s, s + 1, AIR);
    }
    let out = w
        .apply_consequence(&CommandKind::Settle(SettleCommand::new(seeds)))
        .unwrap();
    assert_eq!(
        out,
        CommandOutcome::Settled {
            objects: 0,
            remnants: 0
        }
    );
    let (lo, hi) = (IVec3::splat(-8), IVec3::new(9, 30, 9));
    let n = 9 * 5 * 9 - 1;
    assert_eq!(count(&w, lo, hi, LEAVES), n, "left to the checks");
    assert!(!w.foliage.checks().is_empty());
    let budget = crate::foliage::FoliageBudget {
        checks: true,
        search: 1 << 17,
        writes: 4096,
    };
    let mut src = ParticleSources::default();
    let mut fell = 0;
    while !w.foliage.is_empty() {
        let mut changed = Vec::new();
        w.step_foliage(budget, &mut changed);
        w.propagate_changed(changed).unwrap();
        w.observe.take_particle_sources(&mut src);
        assert!(src.remnants.is_empty());
        fell += src.leaves.len();
    }
    assert_eq!(fell, n, "every leaf fell as a leaf");
    assert_eq!(count(&w, lo, hi, LEAVES), 0, "no leaf hangs");
    assert_eq!(count(&w, lo, hi, WOOD), 19, "the trunk stands");
}

#[test]
fn a_tree_whose_foot_burnt_away_falls_as_one_object() {
    // A 2x2 trunk with a branch; its foot is the only contact.
    let mut w = ground();
    box_of(&mut w, IVec3::new(0, 0, 0), IVec3::new(2, 24, 2), WOOD);
    box_of(&mut w, IVec3::new(2, 14, 0), IVec3::new(22, 16, 2), WOOD);
    let foot: Vec<IVec3> = (0..2)
        .flat_map(|y| (0..2).flat_map(move |z| (0..2).map(move |x| IVec3::new(x, y, z))))
        .collect();
    for v in &foot {
        box_of(&mut w, *v, *v + 1, AIR);
    }
    let out = w
        .apply_consequence(&CommandKind::Settle(SettleCommand::new(foot)))
        .unwrap();
    assert_eq!(
        out,
        CommandOutcome::Settled {
            objects: 1,
            remnants: 0
        }
    );
    assert_eq!(w.objects.len(), 1);
    let (lo, hi) = (IVec3::new(-2, 0, -2), IVec3::new(24, 30, 4));
    assert_eq!(count(&w, lo, hi, WOOD), 0, "the tree left the world");
    assert!(w.log.is_empty(), "a settle is a consequence, not logged");
}

#[test]
fn a_small_piece_left_without_support_falls_as_remnants() {
    let mut w = ground();
    box_of(&mut w, IVec3::new(0, 0, 0), IVec3::new(1, 4, 1), WOOD);
    box_of(&mut w, IVec3::new(0, 4, 0), IVec3::new(2, 6, 2), WOOD);
    let seed = IVec3::new(0, 3, 0);
    box_of(&mut w, seed, seed + 1, AIR);
    let out = w
        .apply_consequence(&CommandKind::Settle(SettleCommand::new([seed])))
        .unwrap();
    assert_eq!(
        out,
        CommandOutcome::Settled {
            objects: 0,
            remnants: 8
        }
    );
    assert_eq!(count(&w, IVec3::ZERO, IVec3::splat(8), WOOD), 3);
    assert!(w.objects.is_empty());
}

#[test]
fn a_settle_of_held_voxels_changes_nothing() {
    let mut w = ground();
    box_of(&mut w, IVec3::new(0, 0, 0), IVec3::new(1, 10, 1), WOOD);
    box_of(&mut w, IVec3::new(1, 5, 0), IVec3::new(3, 6, 1), LEAVES);
    let before = w.state_hash();
    // Charcoal stays where the wood burnt: it still holds.
    let seed = IVec3::new(0, 4, 0);
    box_of(&mut w, seed, seed + 1, CHARCOAL);
    let mid = w.state_hash();
    assert_ne!(before, mid);
    let out = w
        .apply_consequence(&CommandKind::Settle(SettleCommand::new([seed])))
        .unwrap();
    assert_eq!(
        out,
        CommandOutcome::Settled {
            objects: 0,
            remnants: 0
        }
    );
    // The foliage check it queued finds the leaves held.
    let mut changed = Vec::new();
    let s = w.step_foliage(crate::foliage::FoliageBudget::default(), &mut changed);
    assert_eq!((s.checks, s.detached), (1, 0));
    assert_eq!(w.state_hash(), mid);
}

#[test]
fn deposits_land_on_support_only() {
    let mut w = ground();
    let d = DepositCommand::new([
        (IVec3::new(0, 1, 0), SAND),
        (IVec3::new(0, 0, 0), SAND),
        (IVec3::new(5, 3, 5), SAND),
        (IVec3::new(1, -1, 1), SAND),
        (IVec3::new(2, 0, 2), AIR),
        (IVec3::new(500, 0, 0), SAND),
    ]);
    assert!(d.is_valid());
    assert_eq!(d.voxels.len(), 5, "air entries are dropped");
    let out = w.issue(CommandKind::Deposit(d)).unwrap();
    // The stacked pair lands (bottom first), the floating one, the
    // occupied one and the unloaded one do not.
    assert_eq!(out, CommandOutcome::Deposited { voxels: 2 });
    assert_eq!(w.get_voxel(0, IVec3::new(0, 0, 0)), SAND);
    assert_eq!(w.get_voxel(0, IVec3::new(0, 1, 0)), SAND);
    assert_eq!(w.get_voxel(0, IVec3::new(5, 3, 5)), AIR);
    assert_eq!(w.get_voxel(0, IVec3::new(1, -1, 1)), STONE);
    assert!(
        w.issue(CommandKind::Deposit(DepositCommand { voxels: vec![] }))
            .is_err()
    );
}

#[test]
fn deposits_and_settles_round_trip_through_recordings() {
    let rec = Recording {
        seed: 9,
        commands: vec![
            (
                3,
                Command::local(CommandKind::Deposit(DepositCommand::new([
                    (IVec3::new(4, -2, 9), GRAVEL),
                    (IVec3::new(-1, 0, 2), DIRT),
                ]))),
            ),
            (
                5,
                Command::local(CommandKind::Settle(SettleCommand::new([
                    IVec3::new(3, 2, 1),
                    IVec3::new(-7, 30, 2),
                ]))),
            ),
        ],
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("lithium-settle-rec-{}", std::process::id()));
    let path = dir.join("r.lcmd");
    rec.save(&path).unwrap();
    let back = Recording::load(&path).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(back, rec);
}

#[test]
fn a_settle_names_its_object_whatever_the_authority_reserved() {
    // A burn-out settle is a consequence every peer applies; its object's
    // serial must not depend on serials only the authority reserved.
    let settle = |reserve: bool| {
        let mut w = ground();
        if reserve {
            w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
        }
        box_of(&mut w, IVec3::new(0, 0, 0), IVec3::new(2, 24, 2), WOOD);
        let foot: Vec<IVec3> = (0..2)
            .flat_map(|y| (0..2).flat_map(move |z| (0..2).map(move |x| IVec3::new(x, y, z))))
            .collect();
        for v in &foot {
            box_of(&mut w, *v, *v + 1, AIR);
        }
        w.apply_consequence(&CommandKind::Settle(SettleCommand::new(foot)))
            .unwrap();
        let serials: Vec<u64> = w.objects.iter().map(|(_, o)| o.serial).collect();
        (serials, w.state_hash())
    };
    let (serials, hash) = settle(false);
    assert_eq!(serials, [crate::serial::APPLIED_SERIAL_BASE]);
    assert_eq!(settle(true), (serials, hash));
}

/// Groups are planned at once, but a group whose box an earlier group
/// wrote into reads the world after those writes: one settle leaves what
/// settles of its groups in turn leave, even for a beam whose two posts'
/// burnt tops fall in neighbouring groups.
#[test]
fn a_settle_of_overlapping_groups_matches_settles_in_turn() {
    let build = || {
        let mut w = ground();
        box_of(&mut w, IVec3::new(0, 0, 0), IVec3::new(2, 10, 2), WOOD);
        box_of(&mut w, IVec3::new(10, 0, 0), IVec3::new(12, 10, 2), WOOD);
        box_of(&mut w, IVec3::new(0, 10, 0), IVec3::new(12, 12, 2), WOOD);
        // A lone burnt voxel 15 bricks to the left opens the first group,
        // so the posts' tops (bricks 0 and 1) fall in two groups.
        let lone = IVec3::new(-120, 5, 0);
        let mut seeds = vec![lone];
        for x in [0, 1, 10, 11] {
            for z in [0, 1] {
                seeds.push(IVec3::new(x, 9, z));
            }
        }
        for s in &seeds {
            box_of(&mut w, *s, *s + 1, AIR);
        }
        (w, seeds)
    };
    let settled = |w: &mut World, seeds: Vec<IVec3>| match w
        .apply_consequence(&CommandKind::Settle(SettleCommand::new(seeds)))
        .unwrap()
    {
        CommandOutcome::Settled { objects, remnants } => (objects, remnants),
        o => panic!("{o:?}"),
    };
    let (mut one, seeds) = build();
    let once = settled(&mut one, seeds.clone());
    let (mut turn, _) = build();
    let (first, second): (Vec<IVec3>, Vec<IVec3>) = seeds.iter().partition(|v| v.x < 8);
    let a = settled(&mut turn, first);
    let b = settled(&mut turn, second);
    assert_eq!(once, (a.0 + b.0, a.1 + b.1));
    assert_ne!(once, (0, 0), "the beam fell");
    assert_eq!(b, (0, 0), "the first group took the beam");
    assert_eq!(one.objects.len(), turn.objects.len());
    let (lo, hi) = (IVec3::new(-4, 0, -4), IVec3::new(16, 16, 6));
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                assert_eq!(one.get_voxel(0, v), turn.get_voxel(0, v), "{v}");
            }
        }
    }
}
