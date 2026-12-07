//! Fall stream and impulse tests: a pit under a fall starts filling one
//! fall time after the lip opens, the water in flight counted in the mass;
//! placed water lands after its fall time; a landing moves when an edit
//! blocks the arc; a jet from a holed tank arcs out; an impact ring
//! conserves volume; the threads change nothing. The whole core runs over
//! core/tests.rs's world; the mass (water voxels, the core's fill with the
//! streams', the ledger) is checked every tick.

use glam::IVec3;
use lithium_core::materials::AIR;

use super::arc::Q;
use super::impulse::Impulse;
use crate::water::core::WaterCore;
use crate::water::core::tests::{F, T, stone, v, water};

/// A tank on a tower 32 voxels high beside a pit dug 48 deep: its
/// water stands 12 deep over the tower's top, 80 voxels (5 m) over the
/// pit's floor; its wall facing the pit is a cell thick at x -20..-16.
fn tower() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-16, -48, -32), v(48, 0, 32), AIR),
        (v(-80, 0, -24), v(-16, 48, 24), stone()),
        (v(-76, 32, -20), v(-20, 48, 20), AIR),
        (v(-76, 32, -20), v(-20, 44, 20), water()),
    ]
}

/// The tower's tank opened at the slot in its wall over the pit.
fn open_slot(t: &mut T) {
    t.edit(v(-20, 32, -4), v(-16, 48, 4), AIR);
}

/// The pit's floor layers.
fn pit_wet(t: &T) -> u32 {
    t.wet_in(v(-16, -48, -32), v(48, -44, 32))
}

/// Ticks of a fall of `h` voxels: √(2h/g) at 20 ticks a second.
fn fall_ticks(h: f64) -> f64 {
    (2.0 * h / 16.0 / 9.81).sqrt() * 20.0
}

#[test]
fn a_pit_under_a_fall_fills_one_fall_time_after_the_lip_opens() {
    let mut t = T::new(&tower(), 2);
    t.tick();
    open_slot(&mut t);
    let (mut first, mut flying) = (None, false);
    for i in 1..=60 {
        t.tick();
        flying |= first.is_none() && t.core.stream_fill() > 0;
        if first.is_none() && pit_wet(&t) > 0 {
            first = Some(i);
        }
    }
    let first = first.expect("water reached the pit");
    let fall = fall_ticks(80.0);
    println!("first water {first} ticks after the edit (fall {fall:.1})");
    assert!(flying, "water was in flight before it landed");
    assert!(
        (18..=30).contains(&first),
        "first water at tick {first}, the fall takes {fall:.1}"
    );
    assert!(!t.core.streams().is_empty(), "the fall runs");
}

#[test]
fn placed_water_in_the_air_lands_after_its_fall_time() {
    let mut t = T::new(&[], 2);
    t.tick();
    t.edit(v(-8, 40, -8), v(8, 44, 8), water());
    let mut first = None;
    for i in 1..=40 {
        t.tick();
        if i == 4 {
            assert!(t.core.stream_fill() > 0, "the water is in flight");
        }
        if first.is_none() && t.wet_in(v(-16, 0, -16), v(16, 2, 16)) > 0 {
            first = Some(i);
        }
    }
    let first = first.expect("the water landed");
    let fall = fall_ticks(40.0);
    println!("landed {first} ticks after the edit (fall {fall:.1})");
    assert!(
        (first as f64) >= fall - 2.0 && (first as f64) <= fall + 6.0,
        "landed at tick {first}, the fall takes {fall:.1}"
    );
}

#[test]
fn a_landing_moves_when_an_edit_blocks_the_arc() {
    let mut t = T::new(&tower(), 2);
    t.tick();
    open_slot(&mut t);
    for _ in 0..40 {
        t.tick();
    }
    let lands = |t: &T| -> Vec<i32> {
        t.core
            .streams()
            .iter()
            .filter(|s| s.2 > 0)
            .filter_map(|s| s.4.map(|l| l.y))
            .collect()
    };
    assert!(
        lands(&t).iter().any(|&y| y < -40),
        "it lands on the pit's floor"
    );
    // A slab across the pit under the fall, its top at y -20.
    t.edit(v(-16, -24, -32), v(48, -20, 32), stone());
    t.tick();
    t.tick();
    let now = lands(&t);
    assert!(!now.is_empty(), "the fall still runs");
    assert!(
        now.iter().all(|&y| y >= -20),
        "every landing moved onto the slab: {now:?}"
    );
    for _ in 0..20 {
        t.tick();
    }
    assert!(
        t.wet_in(v(-16, -20, -32), v(48, -16, 32)) > 0,
        "water on the slab"
    );
}

#[test]
fn a_jet_from_a_holed_tank_arcs_and_lands_away_from_the_wall() {
    // A wall one voxel thick at x 0 (a cell boundary), the water 36 deep,
    // a hole at y 11: 25 voxels under the surface, 11 over the ground.
    let mut t = T::new(
        &[
            (v(-64, 0, -16), v(1, 48, 16), stone()),
            (v(-60, 0, -12), v(0, 48, 12), AIR),
            (v(-60, 0, -12), v(0, 36, 12), water()),
        ],
        2,
    );
    t.tick();
    t.edit(v(0, 11, -2), v(1, 12, 2), AIR);
    let mut landed = Vec::new();
    for _ in 0..12 {
        t.tick();
        landed.extend(t.core.streams().iter().filter_map(|s| s.4.map(|l| l.x)));
    }
    // √(2 g 25/16 m) for √(2 · 11.5/16 m / g): about 34 voxels out.
    println!("jet lands at x {landed:?}");
    assert!(
        landed.iter().any(|&x| (24..=44).contains(&x)),
        "the jet lands near x 32: {landed:?}"
    );
    assert!(
        t.wet_in(v(1, 0, -4), v(8, 2, 4)) == 0,
        "none at the wall's foot first"
    );
    assert!(
        t.wet_in(v(20, 0, -8), v(48, 2, 8)) > 0,
        "water where it lands"
    );
}

/// A pool 8 deep, 64 x 64, as one body.
fn pool() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-32, -16, -32), v(32, 0, 32), AIR),
        (v(-32, -16, -32), v(32, -8, 32), water()),
    ]
}

#[test]
fn an_impact_ring_conserves_volume_and_settles() {
    let mut t = T::new(&pool(), 2);
    t.tick();
    assert_eq!(t.core.bodies().count(), 1);
    t.core.impulse(Impulse {
        at: v(0, -9, 0),
        radius: 4,
        fill: 4 * 16 * 16 * F,
        speed_mm_s: 1500,
    });
    t.tick();
    t.tick();
    let mid = t.core.column_level(v(0, -12, 0)).expect("the middle moves");
    let ring = t.core.column_level(v(8, -12, 0)).expect("the ring moves");
    assert!(mid < ring, "the middle {mid} under the ring {ring}");
    let ticks = t.until_rest(1200);
    assert!(ticks < 1200, "still moving after 60 s");
    assert_eq!(t.core.bodies().count(), 1, "one body again");
}

#[test]
fn streams_and_impulses_do_not_depend_on_threads() {
    let run = |threads: usize| {
        let mut t = T::new(&tower(), threads);
        t.tick();
        open_slot(&mut t);
        for i in 0..50 {
            if i == 30 {
                t.core.impulse(Impulse {
                    at: v(0, -46, 0),
                    radius: 4,
                    fill: 16 * F,
                    speed_mm_s: 800,
                });
            }
            t.tick();
        }
        (t.core.digest(), t.core.streams(), t.core.stream_fill())
    };
    let one = run(1);
    assert!(one.2 > 0, "water in flight");
    for threads in [2, 4, 8] {
        assert_eq!(run(threads), one, "{threads} threads");
    }
}

/// A save keeps the water in flight (format 25): a core restored from
/// the record of one with placed water falling goes on alike.
#[test]
fn streams_in_flight_survive_a_record_and_restore() {
    let run = |restore: bool| {
        let mut t = T::new(&[], 2);
        t.tick();
        t.edit(v(-8, 40, -8), v(8, 44, 8), water());
        t.tick();
        t.tick();
        assert!(t.core.stream_fill() > 0, "the water is in flight");
        assert_eq!(t.core.column_fill(), 0, "no water in the columns");
        // As the app saves (the settle completes the tick's step).
        t.save(false);
        if restore {
            let mut r = lithium_core::WaterRecord::default();
            t.core.record(&mut r);
            assert!(!r.streams.is_empty(), "the record holds the streams");
            let ledger = *t.core.ledger();
            t.core = WaterCore::new(water());
            *t.core.ledger_mut() = ledger;
            t.core.restore(&mut t.w, &r);
        }
        // (Dry column tiles are not saved: the digests match from the
        // first tick, which builds them again.)
        let mut digests = vec![t.core.stream_fill() as u64];
        for _ in 0..30 {
            t.tick();
            digests.push(t.core.digest());
        }
        digests
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn a_jet_past_the_frontier_runs_down_it_and_lands() {
    // The jet test's tank with its wall at x 108 (a cell boundary): the arc would
    // land near x 141, past the loaded world's edge at x 128 (it waited in the
    // air for ever). It runs down the frontier as down a wall.
    let mut t = T::new(
        &[
            (v(44, 0, -16), v(109, 48, 16), stone()),
            (v(48, 0, -12), v(108, 48, 12), AIR),
            (v(48, 0, -12), v(108, 36, 12), water()),
        ],
        2,
    );
    t.tick();
    t.edit(v(108, 11, -2), v(109, 12, 2), AIR);
    let mut landed = Vec::new();
    for i in 0..40 {
        t.tick();
        for s in t.core.streams().iter().filter(|s| s.2 > 0) {
            let at =
                s.4.unwrap_or_else(|| panic!("tick {i}: the stream at {} lands nowhere", s.0));
            landed.push(at);
        }
    }
    println!("lands at {:?}", &landed[..landed.len().min(4)]);
    assert!(
        landed.iter().any(|l| l.x == 127 && l.y == 0),
        "the jet lands at the frontier's foot: {landed:?}"
    );
    assert!(
        t.wet_in(v(112, 0, -16), v(128, 4, 16)) > 0 || t.core.column_fill() > 0,
        "its water is on the ground"
    );
}

/// A raised pool (inner x -64..`wall`, 24 wide, floor y 0) whose wall
/// (x `wall`..`wall + thick`) stands over a pit 48 deep; the water `h`
/// deep. A 1-voxel hole at the wall's foot (y 0..1) opens at tick 1.
fn holed_pool(h: i32, wall: i32, thick: i32) -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-68, 0, -16), v(wall + thick, 60, 16), stone()),
        (v(-64, 0, -12), v(wall, 60, 12), AIR),
        (v(-64, 0, -12), v(wall, h, 12), water()),
        (v(wall + thick, -48, -32), v(124, 0, 32), AIR),
    ]
}

/// The pool's water level at its middle (the top of its wet voxels).
fn pool_level(t: &T) -> i32 {
    (0..60)
        .rev()
        .find(|&y| t.wet(v(-40, y, 0)))
        .map_or(0, |y| y + 1)
}

/// Run `holed_pool(h, wall, thick)` with its hole open for `ticks`: the
/// throw of its jet (voxels from the wall's outer face to the landing,
/// the most in flight) and the pool's level at the end.
fn jet_throw(h: i32, wall: i32, thick: i32, ticks: u32) -> (i32, i32) {
    let mut t = T::new(&holed_pool(h, wall, thick), 4);
    t.tick();
    t.edit(v(wall, 0, 0), v(wall + thick, 1, 1), AIR);
    let mut throw = None;
    for _ in 0..ticks {
        t.tick();
        let best = t
            .core
            .streams()
            .into_iter()
            .filter(|s| s.1 < 4 && s.2 > 0)
            .max_by_key(|s| s.2);
        if let Some(l) = best.and_then(|s| s.4) {
            throw = Some(l.x - (wall + thick));
        }
    }
    (throw.expect("the jet runs"), pool_level(&t))
}

/// Torricelli's throw `2 √(h y)` of a hole at a pool's foot under `h`
/// voxels of water: its middle stands 0.5 over the pool's floor, its
/// landing voxel's top 48 under it.
fn torricelli_throw(h: i32) -> f64 {
    2.0 * ((h as f64 - 0.5) * 48.5).sqrt()
}

/// A hole's jet leaves at `√(2 g h)` for its head, so its throw over a drop
/// `y` is `2 √(h y)`: a 1 m pool throws a short arc, a 3.5 m reservoir a
/// long one, and both shorten as the pool drains.
#[test]
fn a_jet_throws_as_far_as_its_head_drives_it() {
    let mut out = Vec::new();
    for h in [16, 32, 56] {
        let (throw, level) = jet_throw(h, -5, 4, 40);
        let want = torricelli_throw(h);
        println!("head {h}: throw {throw} voxels, 2√(h y) = {want:.1}");
        let ratio = throw as f64 / want;
        assert!(
            (0.8..=1.1).contains(&ratio),
            "head {h}: thrown {throw}, Torricelli {want:.1}"
        );
        assert!(level <= h, "the pool drains");
        out.push(throw);
    }
    assert!(
        out[0] < out[1] && out[1] < out[2],
        "deeper throws farther: {out:?}"
    );
}

/// A hole through a wall exactly a cell thick on the grid is a tunnel span
/// of its own, full and closed, its level capped at its ceiling; the head
/// pressing into it drives the jet (`solve::head`), so it throws as far as
/// a hole in a thicker wall (it ran 0.7 m/s and landed 8 voxels out).
#[test]
fn a_hole_through_a_wall_a_cell_thick_jets_at_its_head() {
    for h in [16, 32] {
        let (throw, level) = jet_throw(h, -4, 4, 40);
        let want = torricelli_throw(h);
        println!("cell-aligned, head {h}: throw {throw} voxels, 2√(h y) = {want:.1}");
        let ratio = throw as f64 / want;
        assert!(
            (0.8..=1.1).contains(&ratio),
            "head {h}: thrown {throw}, Torricelli {want:.1}"
        );
        assert!(level <= h, "the pool drains");
    }
}

/// A pool behind a wall thinner than a water cell and off the cell grid
/// drains through a 1-voxel hole at the orifice rate (`C_d A √(2 g h)`,
/// about 42 voxels a second under 1 m of head; the pool's layers are 1,488
/// voxels): the cell's two sides stay separate spans joined by a covered
/// neck (`geom::layer_parts`) the orifice law runs. Before, the hole joined
/// them into one span and the pool fell 16 -> 8 voxels in 5 s, as if the
/// wall were gone over the cell. The jet throws as a thick wall's does.
#[test]
fn a_hole_in_a_thin_wall_drains_at_the_orifice_rate() {
    let mut t = T::new(&holed_pool(16, -2, 1), 4);
    t.tick();
    t.edit(v(-2, 0, 0), v(-1, 1, 1), AIR);
    // The pool's water: its body's and the spans' inside the wall.
    let pool = |t: &T| {
        let body = t
            .core
            .bodies
            .owner(v(-40, 0, 0))
            .and_then(|id| t.core.bodies.get(id))
            .map_or(0, |b| b.volume());
        body + t.core.column_fill() - t.core.columns.fill_from_x(-1)
    };
    let (mut throw, mut at20) = (None, 0);
    for i in 1..=100 {
        t.tick();
        if i == 20 {
            at20 = pool(&t);
        }
        let best = t
            .core
            .streams()
            .into_iter()
            .filter(|s| s.1 < 4 && s.2 > 0)
            .max_by_key(|s| s.2);
        if let Some(l) = best.and_then(|s| s.4) {
            throw = Some(l.x + 1);
        }
    }
    let level = pool_level(&t);
    // The rate over the last 4 s (the first second starts the jet).
    let rate = (at20 - pool(&t)) as f64 / F as f64 / 4.0;
    let want = 0.6 * (2.0 * 9.81 * 15.5 / 16.0f64).sqrt() / 256.0 * 4096.0;
    let throw = throw.expect("the jet runs");
    println!(
        "thin wall: level {level}, drains {rate:.1} voxels/s (orifice {want:.1}), throw {throw} (2√(h y) = {:.1})",
        torricelli_throw(16)
    );
    assert!(level >= 15, "the pool fell to {level} in 5 s");
    assert!(
        (0.5 * want..=1.5 * want).contains(&rate),
        "drains {rate:.1} voxels a second, the orifice {want:.1}"
    );
    let ratio = throw as f64 / torricelli_throw(16);
    assert!((0.8..=1.1).contains(&ratio), "thrown {throw}");
}

/// A channel 12 wide (floor y `floor`, on the ground at 0) fed by a tank
/// (water 16 deep) running off a ledge at x `end` over a pit 60 under
/// the ground.
fn ledge_run(end: i32, floor: i32) -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-100, 0, -10), v(end, 40, 10), stone()),
        (v(-96, floor, -6), v(end, 40, 6), AIR),
        (v(-96, floor, -6), v(-64, floor + 16, 6), water()),
        (v(end, -60, -32), v(124, 40, 32), AIR),
    ]
}

/// The streams off the ledge at x `end` after `ticks`: (direction,
/// horizontal speed m/s, width, landing x past the ledge, lip x past
/// the ledge).
fn ledge_streams(end: i32, floor: i32, ticks: u32) -> Vec<(u8, f64, u32, Option<i32>, i32)> {
    let mut t = T::new(&ledge_run(end, floor), 4);
    t.tick();
    for _ in 0..ticks {
        t.tick();
    }
    t.core
        .streams
        .list
        .iter()
        .filter(|(_, s)| !s.ring.is_empty())
        .map(|(k, s)| {
            let u = (s.vel[0].abs() + s.vel[2].abs()) as f64 / Q as f64 * 30.0 / 16.0;
            let land = s.arc.hit.map(|h| match h {
                super::arc::Hit::Open(v) | super::arc::Hit::Water(v) => v.x - end,
            });
            (k.3, u, s.width, land, k.2 - end)
        })
        .collect()
}

/// Water running off a ledge leaves it forward with the flow's speed,
/// whether the ledge stands on the cell grid or inside a cell (a ledge over
/// a drop past `LEDGE_DROP` inside a cell makes a vertical stream from a
/// parent span into its child: the floor at 8, a drop of 68; the brink read
/// no head there and poured at 0 m/s).
#[test]
fn water_runs_off_a_ledge_forward_on_and_off_the_grid() {
    for (end, floor) in [(0, 0), (-2, 0), (-2, 8)] {
        let s = ledge_streams(end, floor, 60);
        println!("ledge at x {end}, floor {floor}: {s:?}");
        assert!(!s.is_empty(), "ledge at {end}: the fall runs");
        assert!(
            s.iter()
                .any(|&(d, u, _, l, _)| d == 0 && u > 0.3 && l.is_some_and(|l| l > 2)),
            "ledge at {end}: the water leaves forward: {s:?}"
        );
        if floor > 0 {
            assert!(
                s.iter().any(|&(d, u, _, l, x)| d == 0
                    && x == 0
                    && u > 0.3
                    && l.is_some_and(|l| l > 2)),
                "ledge at {end}, floor {floor}: the brink pours forward: {s:?}"
            );
        }
    }
}
