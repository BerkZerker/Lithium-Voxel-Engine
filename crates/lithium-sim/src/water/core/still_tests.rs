//! A world at rest costs nothing: once the water has settled no body is
//! refreshed, no water wakes or snaps, no tile is awake and no stream
//! flows, tick after tick. Each case lets the water come to rest, then
//! counts the work of the next ticks.

use super::tests::{T, stone, v, water};
use lithium_core::materials::AIR;

/// Run until the core is at rest (at most `max` ticks), then `n` more
/// ticks with every counter of work at zero.
fn rests_and_stays_asleep(t: &mut T, max: u32, n: u32) {
    let mut rest = None;
    for i in 0..max {
        t.tick();
        if t.core.is_at_rest() {
            // A depth-rested sheet may keep exact fractional fill in frozen
            // columns. Rest means no solver work, rather than requiring
            // every sheet to have become a body.
            assert!(t.core.column_fill() == 0 || !t.core.baked().is_empty());
            rest = Some(i);
            break;
        }
    }
    assert!(rest.is_some(), "at rest within {max} ticks");
    // The tick after rest may still book the last snap's refresh.
    t.tick();
    for i in 0..n {
        t.tick();
        let s = t.core.stats();
        assert_eq!(
            (
                s.refreshed,
                s.columns.woken,
                s.columns.snapped,
                s.awake_tiles,
                s.streams,
                s.traced
            ),
            (0, 0, 0, 0, 0, 0),
            "work {i} ticks after rest"
        );
    }
}

#[test]
fn a_still_lake_costs_nothing() {
    let mut t = T::new(
        &[
            (v(-40, -12, -40), v(40, 0, 40), AIR),
            (v(-40, -12, -40), v(40, -4, 40), water()),
        ],
        2,
    );
    rests_and_stays_asleep(&mut t, 10, 100);
}

#[test]
fn water_poured_into_a_pit_settles_and_costs_nothing() {
    let mut t = T::new(&[(v(-16, -8, -16), v(16, 0, 16), AIR)], 2);
    t.tick();
    t.edit(v(-4, 8, -4), v(4, 16, 4), water());
    rests_and_stays_asleep(&mut t, 1200, 200);
}

#[test]
fn water_poured_beside_a_lake_settles_and_costs_nothing() {
    // A lake in a pit, a pour on the ground beside it that runs in.
    let mut t = T::new(
        &[
            (v(-40, -12, -40), v(0, 0, 40), AIR),
            (v(-40, -12, -40), v(0, -4, 40), water()),
        ],
        2,
    );
    t.tick();
    t.edit(v(4, 0, -8), v(12, 6, 8), water());
    rests_and_stays_asleep(&mut t, 1200, 200);
}

#[test]
fn water_poured_on_open_ground_settles_and_costs_nothing() {
    // A pour on a flat floor with a low rim: a wide, shallow pool.
    let mut t = T::new(
        &[
            (v(-48, 0, -48), v(48, 2, 48), stone()),
            (v(-46, 0, -46), v(46, 2, 46), AIR),
        ],
        2,
    );
    t.tick();
    t.edit(v(-6, 2, -6), v(6, 10, 6), water());
    rests_and_stays_asleep(&mut t, 1200, 200);
}

// Ignored diagnostic test: how bodies treat whole voxels on flat floors.
fn show(t: &T, tag: &str) {
    let b: Vec<String> = t
        .core
        .bodies()
        .map(|b| {
            format!(
                "#{} vox {} vol/F {:.2} lvl {} cap {:?} outl {}",
                b.id(),
                b.voxels(),
                b.volume() as f64 / 1024.0,
                b.level(),
                b.cap(),
                b.outlet_count()
            )
        })
        .collect();
    eprintln!(
        "{tag} t{} col {} evap {} bodies {:?}",
        t.t,
        t.core.column_fill(),
        t.core.ledger().evaporated,
        b
    );
}

fn plant(t: &mut T, lo: glam::IVec3, hi: glam::IVec3) {
    let before = t.total();
    let mut cells = super::body::flood::Cells::new();
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                super::body::flood::insert(&mut cells, v(x, y, z));
            }
        }
    }
    let d = hi - lo;
    let n = (d.x * d.y * d.z) as i64;
    let writes: super::body::write::Writes =
        cells.iter().map(|(k, m)| (*k, (*m, [0; 8]))).collect();
    let mut owned = super::body::flood::Cells::new();
    let mut changed = Vec::new();
    super::body::write::apply(&mut t.w, water(), &writes, &mut owned, &mut changed);
    t.core.columns.touch(changed.iter().copied());
    t.core.bodies.adopt(owned, n * 1024);
    let after = t.total();
    t.core.ledger_mut().commands -= after - before;
}

#[test]
#[ignore]
fn w123_probe() {
    let mut t = T::new(
        &[
            (v(-48, 0, -48), v(48, 2, 48), stone()),
            (v(-46, 0, -46), v(46, 2, 46), AIR),
        ],
        2,
    );
    t.tick();
    t.edit(v(-6, 2, -6), v(6, 10, 6), water());
    for i in 0..1200 {
        t.tick();
        if i % 200 == 0 {
            show(&t, "pour");
        }
        if t.core.is_at_rest() && t.core.column_fill() == 0 {
            break;
        }
    }
    show(&t, "pour rest");
    let mut t = T::new(
        &[
            (v(-48, 0, -48), v(48, 2, 48), stone()),
            (v(-46, 1, -46), v(46, 2, 46), AIR),
        ],
        2,
    );
    t.tick();
    plant(&mut t, v(0, 1, 0), v(10, 2, 10));
    for i in 0..300 {
        t.tick();
        if i % 30 == 0 {
            show(&t, "rim");
        }
    }
    let mut t = T::new(&[(v(-40, 0, -40), v(0, 8, 40), stone())], 2);
    t.tick();
    plant(&mut t, v(-12, 8, 0), v(-2, 9, 10));
    for i in 0..300 {
        t.tick();
        if i % 30 == 0 {
            show(&t, "roof");
        }
    }
}
