//! Flooded passages and pressure: a U-bend through a tunnel under a ceiling
//! equalises, a sealed cave beside a lake fills to the lake's level (its
//! air escapes), a siphon over a crest runs and breaks when its intake
//! surfaces, and the threads change nothing. The whole core runs over
//! [`T`]'s world (stone below `y = 0`); the mass is checked after every
//! tick.

use glam::IVec3;
use lithium_core::materials::AIR;

use super::tests::{T, stone, v, water};

/// A scene's boxes: (lo, hi, material) painted in order.
type Boxes = Vec<(IVec3, IVec3, u8)>;

/// The box a command opens.
type Open = (IVec3, IVec3);

/// Ticks until the core has rested for a second (at most `max`); how
/// many ran to the first of those quiet ticks.
fn settle(t: &mut T, max: u32) -> u32 {
    let mut quiet = 0;
    for i in 0..max {
        t.tick();
        quiet = if t.core.is_at_rest() && t.core.column_fill() == 0 {
            quiet + 1
        } else {
            0
        };
        if quiet == 20 {
            return i + 1 - 20;
        }
    }
    max
}

/// The highest wet voxel of column `(x, z)` in `lo..hi`.
fn top_wet(t: &T, x: i32, z: i32, lo: i32, hi: i32) -> Option<i32> {
    (lo..hi).rev().find(|&y| t.wet(v(x, y, z)))
}

/// A basin (x -48..-24, 24 x 24, water 28 deep to y -4) and a shaft open
/// to the sky (x 24..40, 16 x 16), joined at their floors by a tunnel
/// (8 wide, 6 tall, under 20 voxels of stone) shut by a stone gate at
/// x -24..-22.
fn u_bend() -> Boxes {
    vec![
        (v(-48, -32, -12), v(-24, 0, 12), AIR),
        (v(-48, -32, -12), v(-24, -4, 12), water()),
        (v(-22, -32, -4), v(24, -26, 4), AIR),
        (v(24, -32, -8), v(40, 0, 8), AIR),
    ]
}

/// Opened, the gate lets the basin through the tunnel (full, under the
/// basin's level: a flooded passage) into the far shaft, which rises to
/// the basin's level: one level within a voxel at rest, where the shared
/// volume puts it (16,128 voxels over the 832 voxels a layer above the
/// ceiling: y -15.4).
#[test]
fn a_u_bend_through_a_tunnel_equalises() {
    let mut t = T::new(&u_bend(), 4);
    t.tick();
    t.edit(v(-24, -32, -4), v(-22, -26, 4), AIR);
    let ticks = settle(&mut t, 2400);
    assert!(ticks < 2400, "still moving after 120 s");
    println!("at rest after {} s", ticks as f32 / 20.0);
    let near = top_wet(&t, -36, 0, -32, 0).expect("the basin holds water");
    let far = top_wet(&t, 32, 0, -32, 0).expect("the shaft holds water");
    assert!((near - far).abs() <= 1, "basin top {near}, shaft top {far}");
    assert!((-17..=-15).contains(&near), "the shared level: top {near}");
    // The tunnel stays full.
    for x in [-20, 0, 20] {
        assert!(t.wet(v(x, -27, 0)), "tunnel at x {x}");
    }
}

/// A lake (x -48..-16, 32 x 24, water to y -4) beside a cave sealed in
/// the stone (x -8..24, 32 x 24, ceiling y -8); a command opens a hole
/// (8 long, 4 x 4) between their floors.
fn sealed_cave() -> Boxes {
    vec![
        (v(-48, -32, -12), v(-16, 0, 12), AIR),
        (v(-48, -32, -12), v(-16, -4, 12), water()),
        (v(-8, -32, -12), v(24, -8, 12), AIR),
    ]
}

/// The cave fills through the hole to the lake's level (no air pressure:
/// its air escapes), which falls to where the shared volume puts it (21,376
/// voxels over 1,536 a layer: y -18.1), under the cave's ceiling.
#[test]
fn a_sealed_cave_fills_to_the_outside_level() {
    let mut t = T::new(&sealed_cave(), 4);
    t.tick();
    t.edit(v(-16, -32, -2), v(-8, -28, 2), AIR);
    let ticks = settle(&mut t, 2400);
    assert!(ticks < 2400, "still moving after 120 s");
    println!("at rest after {} s", ticks as f32 / 20.0);
    let lake = top_wet(&t, -32, 0, -32, 0).expect("the lake holds water");
    for (x, z) in [(-4, -8), (8, 0), (20, 8)] {
        let cave = top_wet(&t, x, z, -32, -8).expect("the cave holds water");
        assert!((lake - cave).abs() <= 1, "lake top {lake}, cave top {cave}");
    }
    assert!((-20..=-18).contains(&lake), "the shared level: top {lake}");
}

/// A tank (x -56..-24, 32 x 24, water to y 32) in a stone block, and a
/// primed 4 x 4 tube from an intake in its wall (y 8..12) over a crest
/// at y 44..48 and down through the ground to a plugged outlet at the
/// floor of a dry pit (x 8..40, y -24..0): the plug is the stone at
/// x 4..8.
fn siphon() -> Boxes {
    vec![
        (v(-60, 0, -16), v(-20, 44, 16), stone()),
        (v(-56, 4, -12), v(-24, 44, 12), AIR),
        (v(-56, 4, -12), v(-24, 32, 12), water()),
        (v(-24, 0, -6), v(4, 52, 6), stone()),
        (v(-24, 8, -2), v(-16, 12, 2), water()),
        (v(-20, 8, -2), v(-16, 48, 2), water()),
        (v(-20, 44, -2), v(0, 48, 2), water()),
        (v(-4, -24, -2), v(0, 48, 2), water()),
        (v(0, -24, -2), v(4, -20, 2), water()),
        (v(8, -24, -16), v(40, 0, 16), AIR),
    ]
}

/// With the plug pulled the siphon lifts the tank's water over a crest
/// 12 voxels above its surface into the pit, until the tank falls to the
/// intake's top (y 12): air gets in there, the tube drains (into the pit
/// and back to the tank, up to a layer of it) and the tank stops.
#[test]
fn a_siphon_over_a_crest_runs_and_breaks_when_its_intake_surfaces() {
    let mut t = T::new(&siphon(), 4);
    t.tick();
    let tank0 = t.wet_in(v(-56, 4, -12), v(-24, 44, 12));
    t.edit(v(4, -24, -2), v(8, -20, 2), AIR);
    let ticks = settle(&mut t, 2400);
    assert!(ticks < 2400, "still moving after 120 s");
    println!("at rest after {} s", ticks as f32 / 20.0);
    let tank = top_wet(&t, -40, 0, 4, 44).expect("the tank keeps water");
    assert!((11..=13).contains(&tank), "the tank's top {tank}");
    let pit = t.wet_in(v(8, -24, -16), v(40, 0, 16));
    println!("tank top {tank}, pit {pit} voxels");
    assert!(
        pit > 13_000,
        "the pit holds {pit} voxels of the tank's {tank0}"
    );
    // The tube is empty over the tank's level.
    for p in [v(-18, 30, 0), v(-10, 46, 0), v(-2, 30, 0)] {
        assert!(!t.wet(p), "tube water at {p}");
    }
    assert!(t.core.bodies().all(|b| b.held_voxels() == 0));
}

/// The three on 1, 2, 4 and 8 threads: the same digest, world hash and
/// ledger after 10 s.
#[test]
fn flooded_passages_do_not_depend_on_threads() {
    let cases: [(Boxes, Open); 3] = [
        (u_bend(), (v(-24, -32, -4), v(-22, -26, 4))),
        (sealed_cave(), (v(-16, -32, -2), v(-8, -28, 2))),
        (siphon(), (v(4, -24, -2), v(8, -20, 2))),
    ];
    for (boxes, (lo, hi)) in cases {
        let mut out = Vec::new();
        for threads in [1, 2, 4, 8] {
            let mut t = T::new(&boxes, threads);
            t.tick();
            t.edit(lo, hi, AIR);
            for _ in 0..200 {
                t.tick();
            }
            out.push((t.core.digest(), t.w.state_hash(), t.core.ledger().total()));
        }
        assert!(out.windows(2).all(|w| w[0] == w[1]), "{out:?}");
    }
}

/// The siphon run to tick `save` after its plug is pulled, then saved as
/// the app saves (settled; with `restore`, recorded and taken into a
/// fresh core): the core's digest, the world's hash and the broken set's
/// size after each of the next `n` ticks.
fn siphon_after_save(save: u32, restore: bool, n: u32) -> Vec<(u64, u64, usize)> {
    let mut t = T::new(&siphon(), 2);
    t.tick();
    t.edit(v(4, -24, -2), v(8, -20, 2), AIR);
    for _ in 0..save {
        t.tick();
    }
    t.save(restore);
    let mut out = vec![(
        t.core.digest(),
        t.w.state_hash(),
        t.core.bodies.broken.len(),
    )];
    for _ in 0..n {
        t.tick();
        out.push((
            t.core.digest(),
            t.w.state_hash(),
            t.core.bodies.broken.len(),
        ));
    }
    out
}

/// A save mid-siphon replays exactly (`replay_from_save`): the run saved
/// (settled as the app saves) at tick 10 (a settle's spill), 20 (a held
/// group whose anchor dried) and 77-78 (held water broken at the save), and
/// the same run restored from the record into a fresh core: the same
/// digest, world hash and broken set after every one of the next 60 ticks.
#[test]
fn a_siphon_saved_mid_run_replays_alike() {
    for save in [10, 20, 77, 78] {
        let straight = siphon_after_save(save, false, 60);
        let loaded = siphon_after_save(save, true, 60);
        if save == 77 {
            assert!(straight[0].2 > 0, "save {save}: no held water broken");
        }
        let first = straight.iter().zip(&loaded).position(|(a, b)| a != b);
        assert_eq!(first, None, "save {save}: the replay differs");
    }
}
