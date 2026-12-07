//! Presentation event tests: a fall throws arc and landing events, an
//! impact a burst and a ring, fast water fast-surface events, water at rest
//! and an empty world none, and the events do not depend on the thread
//! count.

use lithium_core::materials::AIR;
use lithium_core::particle::{SprayEvent, SprayKind};

use super::EventScratch;
use crate::water::core::fall::impulse::Impulse;
use crate::water::core::tests::{F, T, stone, v, water};

/// The liquid's foam threshold squared in the tests, (m/s)^2.
const FOAM2: f32 = 4.0;

/// The events of the state now.
fn events(t: &T, work: &mut EventScratch) -> Vec<SprayEvent> {
    let mut out = Vec::new();
    t.core.spray_events(FOAM2, work, None, &mut out);
    out
}

fn of(e: &[SprayEvent], kind: SprayKind) -> Vec<SprayEvent> {
    e.iter().filter(|e| e.kind == kind).copied().collect()
}

/// fall/tests.rs's tower: a tank 32 voxels up beside a pit 48 deep, its
/// wall slotted over the pit after the first tick.
fn tower() -> T {
    let mut t = T::new(
        &[
            (v(-16, -48, -32), v(48, 0, 32), AIR),
            (v(-80, 0, -24), v(-16, 48, 24), stone()),
            (v(-76, 32, -20), v(-20, 48, 20), AIR),
            (v(-76, 32, -20), v(-20, 44, 20), water()),
        ],
        2,
    );
    t.tick();
    t.edit(v(-20, 32, -4), v(-16, 48, 4), AIR);
    t
}

/// core/tests.rs's gate scene: a gate dug away after the first tick.
fn gate(threads: usize) -> T {
    let mut t = T::new(
        &[
            (v(-64, -16, -16), v(64, 0, 16), AIR),
            (v(-64, -16, -16), v(-40, 0, 16), water()),
            (v(-40, -16, -16), v(-38, 0, 16), stone()),
        ],
        threads,
    );
    t.tick();
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
    t
}

#[test]
fn a_fall_throws_arc_and_then_landing_events() {
    let mut t = tower();
    let mut work = EventScratch::default();
    for _ in 0..4 {
        t.tick();
    }
    let e = events(&t, &mut work);
    let arcs = of(&e, SprayKind::Arc);
    assert!(!arcs.is_empty(), "no arc while the water falls");
    for a in &arcs {
        assert!(a.amount > 0.0, "an arc without flux");
        assert!(a.start <= a.end && a.end > 0.0, "{a:?}");
        assert!(
            a.pos.x > -24.0 && a.pos.x < -12.0,
            "the lip is at the slot: {a:?}"
        );
        assert!(a.pos.y > 31.0 && a.pos.y < 48.0, "{a:?}");
    }
    assert!(
        of(&e, SprayKind::Landing).is_empty(),
        "landed before the fall time"
    );
    // The fall time from 32 voxels over the pit's floor 48 down: √(2h/g)
    // = 0.7 s, 21 water steps; give it two seconds.
    let mut landed = Vec::new();
    for _ in 0..60 {
        t.tick();
        landed = of(&events(&t, &mut work), SprayKind::Landing);
        if !landed.is_empty() {
            break;
        }
    }
    assert!(!landed.is_empty(), "the fall never lands");
    for l in &landed {
        assert!(l.vel.y < -3.0, "it lands falling: {l:?}");
        assert!(l.pos.y < 0.0, "it lands in the pit: {l:?}");
        assert!(l.amount > 0.0);
    }
}

/// The spray's arcs and the drawn falls place the water alike (both by each
/// delay line entry's own flight).
#[test]
fn the_arc_events_place_the_water_as_the_drawing_does() {
    let mut t = tower();
    let mut work = EventScratch::default();
    let mut seen = 0;
    for _ in 0..30 {
        t.tick();
        let arcs = of(&events(&t, &mut work), SprayKind::Arc);
        let drawn = t.core.flow.read(|_, _, _, arcs| arcs.to_vec());
        assert_eq!(arcs.len(), drawn.len(), "one an arc");
        for (e, a) in arcs.iter().zip(&drawn) {
            assert_eq!(e.pos, a.from);
            let close = |x: f32, y: f32| (x - y).abs() < 1e-6;
            assert!(
                close(e.start, a.start) && close(e.end, a.end),
                "{e:?} {a:?}"
            );
        }
        seen += arcs.len();
    }
    assert!(seen > 0, "no fall");
}

/// The frame asks for the events while the tick's step is on the pool, its
/// streams and columns away; it gets the last finished tick's.
#[test]
fn the_events_while_a_step_is_away_are_the_last_ticks() {
    let pool = std::sync::Arc::new(lithium_core::work::WorkPool::with_threads(2).expect("a pool"));
    let mut t = tower();
    let mut seen = [0; 3];
    for i in 0..60 {
        if i == 20 {
            t.core.impulse(Impulse {
                at: v(-48, 43, 0),
                radius: 4,
                fill: 4 * 16 * 16 * F,
                speed_mm_s: 1500,
            });
        }
        t.tick();
        let rest = events(&t, &mut EventScratch::default());
        t.core.launch(&pool);
        let away = events(&t, &mut EventScratch::default());
        assert_eq!(away, rest, "tick {i}");
        for (n, kind) in
            seen.iter_mut()
                .zip([SprayKind::Arc, SprayKind::Landing, SprayKind::Impact])
        {
            *n += of(&rest, kind).len();
        }
    }
    assert!(
        seen.iter().all(|&n| n > 0),
        "arcs, landings, impacts: {seen:?}"
    );
}

#[test]
fn an_impact_throws_a_burst_and_a_white_ring() {
    let mut t = T::new(
        &[
            (v(-32, -16, -32), v(32, 0, 32), AIR),
            (v(-32, -16, -32), v(32, -8, 32), water()),
        ],
        2,
    );
    t.tick();
    let mut work = EventScratch::default();
    assert!(
        events(&t, &mut work).is_empty(),
        "a still pool throws nothing"
    );
    t.core.impulse(Impulse {
        at: v(0, -9, 0),
        radius: 4,
        fill: 4 * 16 * 16 * F,
        speed_mm_s: 1500,
    });
    t.tick();
    let e = events(&t, &mut work);
    let hits = of(&e, SprayKind::Impact);
    assert_eq!(hits.len(), 1, "{e:?}");
    assert!(hits[0].amount > 0.0 && (hits[0].vel.y - 1.5).abs() < 1e-3);
    let near = |p: glam::DVec3| (p.x.abs() < 1.0) && (p.z.abs() < 1.0);
    assert!(near(hits[0].pos - glam::DVec3::new(0.5, 0.0, 0.5)));
    let rings = of(&e, SprayKind::Ripple);
    assert!(
        rings
            .iter()
            .any(|r| near(r.pos - glam::DVec3::new(0.5, 0.0, 0.5)))
    );
    for r in &rings {
        assert!(r.amount > 0.0 && r.amount <= 1.0);
    }
}

#[test]
fn fast_water_throws_fast_surface_events_and_rings_as_it_settles() {
    let mut t = gate(2);
    let mut work = EventScratch::default();
    let mut fast = 0;
    for _ in 0..10 {
        t.tick();
        let e = events(&t, &mut work);
        for f in of(&e, SprayKind::Fast) {
            fast += 1;
            assert!(f.amount >= 0.0 && f.width == 4.0);
            assert!(f.pos.y > -16.0 && f.pos.y <= 0.0, "{f:?}");
        }
    }
    assert!(fast > 0, "a dam break throws no fast-surface spray");
    let mut rings = 0;
    for _ in 0..1200 {
        t.tick();
        rings += of(&events(&t, &mut work), SprayKind::Ripple).len();
        if t.core.flow().counts() == (0, 0) {
            break;
        }
    }
    assert!(rings > 0, "the settle rang no white ring");
    // At rest it throws nothing.
    for _ in 0..4 {
        t.tick();
    }
    let e = events(&t, &mut work);
    assert!(e.is_empty(), "water at rest throws {e:?}");
}

#[test]
fn the_pages_drops_throw_the_same_events() {
    // The events take the drops the tick's pages found.
    let mut t = gate(2);
    let (mut own, mut given) = (EventScratch::default(), EventScratch::default());
    let mut pages = crate::water::core::present::CorePresent::default();
    let mut fast = 0;
    for _ in 0..30 {
        t.tick();
        t.core.present_pages(FOAM2, &mut pages, true);
        let mut with = Vec::new();
        t.core
            .spray_events(FOAM2, &mut given, Some(pages.steep()), &mut with);
        fast += of(&with, SprayKind::Fast).len();
        assert_eq!(events(&t, &mut own), with);
    }
    assert!(fast > 0);
}

#[test]
fn an_empty_world_throws_nothing() {
    let mut t = T::new(&[(v(-16, -16, -16), v(16, 0, 16), AIR)], 1);
    t.tick();
    t.tick();
    assert!(events(&t, &mut EventScratch::default()).is_empty());
}

#[test]
fn events_do_not_depend_on_threads() {
    let run = |threads: usize| {
        let mut t = gate(threads);
        let mut work = EventScratch::default();
        let mut all = Vec::new();
        for _ in 0..30 {
            t.tick();
            all.extend(events(&t, &mut work));
        }
        all
    };
    let one = run(1);
    assert!(!one.is_empty());
    assert_eq!(one, run(4));
}
