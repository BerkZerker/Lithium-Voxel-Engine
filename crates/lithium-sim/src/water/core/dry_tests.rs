//! Stray water dries (clearing isolated shallow puddles and single voxels
//! left on terrain): small shallow bodies lose whole voxels, the most open
//! first, and column water lying on the ground dries or soaks, a voxel or
//! two a tick at most; lakes are never touched. The mass is checked every
//! tick ([`T`]): what dries leaves into the ledger's `evaporated`, what
//! soaks into the ground stores.

use super::tests::{T, stone, v, water};
use lithium_core::materials::AIR;

fn grass() -> u8 {
    lithium_core::testutil::id("grass")
}

/// The default pack's drying: a lone voxel lasts 7.5 s, two voxels a tick.
fn drying(t: &mut T) {
    let p = &mut t.core.fluids_mut().of_mut(water()).expect("water").params;
    p.dry_ms = 7500;
    p.dry_budget = 2;
}

/// Grass soaks at the default pack's rate.
fn porous_grass(t: &mut T) {
    let mut rates = vec![0u16; 256];
    rates[grass() as usize] = 1;
    t.core.set_porous(&rates);
}

fn dry(t: &T) -> bool {
    t.voxels() == 0 && t.core.column_fill() == 0
}

/// A 4 x 4 sheet a voxel deep on open ground, at rest as one puddle of
/// 16 voxels (`under` beneath it).
fn puddle(under: u8) -> T {
    let mut t = T::new(&[(v(-64, -1, -64), v(64, 0, 64), under)], 2);
    t.edit(v(0, 0, 0), v(4, 1, 4), water());
    for _ in 0..400 {
        t.tick();
    }
    let b: Vec<_> = t.core.bodies().map(|b| b.voxels()).collect();
    assert_eq!(b, vec![16], "one puddle at rest");
    assert_eq!(t.core.column_fill(), 0);
    t
}

#[test]
fn a_puddle_dries_a_voxel_at_a_time_and_its_last_voxel_in_seconds() {
    let mut t = puddle(stone());
    drying(&mut t);
    let (mut last, mut lone) = (16, None);
    for i in 0..1000u32 {
        t.tick();
        let n = t.voxels();
        assert!(last - n <= 1, "one voxel at a time at tick {i}");
        if n == 1 && last == 2 {
            lone = Some(i);
        }
        last = n;
        if n == 0 {
            let s = (i - lone.expect("a lone voxel")) as f32 / 20.0;
            assert!((5.0..=10.0).contains(&s), "the lone voxel lasted {s} s");
            assert!(i > 400, "the puddle took {i} ticks");
            assert_eq!(t.core.ledger().evaporated, 16 * 1024);
            return;
        }
    }
    panic!("the puddle never dried: {last} voxels");
}

#[test]
fn a_lone_voxel_on_grass_soaks_away() {
    // As column water (a voxel placed alone spreads over its cell).
    let mut t = T::new(&[(v(-64, -1, -64), v(64, 0, 64), grass())], 2);
    porous_grass(&mut t);
    drying(&mut t);
    t.edit(v(0, 0, 0), v(1, 1, 1), water());
    for _ in 0..200 {
        t.tick();
    }
    assert!(dry(&t), "gone within 10 s");
    assert_eq!((t.soaked, t.core.ledger().evaporated), (1024, 0));
    // As a puddle's voxels: the last of them soaks within 5-10 s.
    let mut t = puddle(grass());
    porous_grass(&mut t);
    drying(&mut t);
    let mut lone = None;
    for i in 0..1000u32 {
        t.tick();
        if t.voxels() == 1 && lone.is_none() {
            lone = Some(i);
        }
        if dry(&t) {
            let s = (i - lone.expect("a lone voxel")) as f32 / 20.0;
            assert!((5.0..=10.0).contains(&s), "the lone voxel lasted {s} s");
            break;
        }
    }
    assert!(dry(&t), "the puddle soaked away");
    assert_eq!((t.soaked, t.core.ledger().evaporated), (16 * 1024, 0));
}

#[test]
fn a_puddle_shrinks_from_its_edges() {
    let mut t = T::new(&[(v(-64, -1, -64), v(64, 0, 64), stone())], 2);
    t.edit(v(0, 0, 0), v(8, 1, 8), water());
    for _ in 0..400 {
        t.tick();
    }
    assert_eq!(t.voxels(), 64, "one puddle at rest");
    drying(&mut t);
    let wet = |t: &T, x: i32, z: i32| t.w.get_voxel(0, v(x, 0, z)) == water();
    while t.voxels() > 64 - 16 {
        t.tick();
    }
    // A quarter of it gone: the middle is whole, and the rim lost voxels
    // on every side.
    for z in 2..6 {
        for x in 2..6 {
            assert!(wet(&t, x, z), "({x}, {z})");
        }
    }
    let side = |f: &dyn Fn(i32) -> (i32, i32)| (0..8).any(|i| !wet(&t, f(i).0, f(i).1));
    assert!(side(&|i| (i, 0)) && side(&|i| (i, 7)) && side(&|i| (0, i)) && side(&|i| (7, i)));
}

#[test]
fn a_lake_beside_stray_water_keeps_its_water() {
    // A lake 14 voxels deep in a stone basin, a voxel of water on its bank
    // and a puddle beyond.
    let mut t = T::new(
        &[
            (v(-64, -16, -48), v(0, 0, 48), AIR),
            (v(-64, -16, -48), v(0, -2, 48), water()),
        ],
        2,
    );
    drying(&mut t);
    t.edit(v(16, 0, 0), v(17, 1, 1), water());
    t.edit(v(32, 0, 0), v(36, 1, 4), water());
    let lake = |t: &T| {
        t.core
            .bodies()
            .filter(|b| b.voxels() > 1024)
            .map(|b| (b.id(), b.volume(), b.level(), b.voxels()))
            .collect::<Vec<_>>()
    };
    t.tick();
    let before = lake(&t);
    for _ in 0..1600 {
        t.tick();
        assert_eq!(lake(&t), before, "the lake is untouched at tick {}", t.t);
    }
    assert_eq!(before.len(), 1, "one lake");
    assert_eq!(t.voxels(), before[0].3 as i64, "only the lake is left");
    assert_eq!(t.core.column_fill(), 0);
    assert_eq!(
        t.core.ledger().evaporated,
        17 * 1024,
        "the stray water left"
    );
}

#[test]
fn a_sheet_dries_under_the_budget() {
    // A sheet a quarter voxel deep over 64 x 64 voxels: more than the
    // budget a tick would dry, so the budget holds it.
    let mut t = T::new(
        &[
            (v(-32, -1, -32), v(32, 0, 32), stone()),
            (v(-33, 0, -33), v(33, 2, 33), stone()),
            (v(-32, 0, -32), v(32, 2, 32), AIR),
        ],
        2,
    );
    t.edit(v(-32, 0, -32), v(32, 1, -16), water());
    for _ in 0..400 {
        t.tick();
    }
    let wet = t.voxels() * 1024 + t.core.fill();
    assert_eq!(wet, 64 * 16 * 1024);
    drying(&mut t);
    let (mut gone, mut full) = (0, 0);
    for _ in 0..4000 {
        t.tick();
        let e = t.core.ledger().evaporated;
        assert!(e - gone <= 2 * 1024, "{} fill in a tick", e - gone);
        full += (e - gone == 2 * 1024) as u32;
        gone = e;
        if dry(&t) {
            break;
        }
    }
    assert!(dry(&t), "the sheet dried");
    assert!(full > 0, "the budget held some ticks");
}

#[test]
fn nothing_dries_by_default() {
    let mut t = T::new(&[], 2);
    t.edit(v(0, 0, 0), v(4, 1, 4), water());
    t.edit(v(20, 0, 20), v(24, 2, 24), water());
    let wet = |t: &T| t.voxels() * 1024 + t.core.fill();
    let start = wet(&t);
    for _ in 0..1200 {
        t.tick();
    }
    assert_eq!(wet(&t), start);
    assert_eq!(t.core.ledger().evaporated, 0);
}
