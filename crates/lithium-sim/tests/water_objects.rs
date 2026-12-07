//! Objects and blasts in the water (water-math §17): moving water carries a
//! floating log through the core's flow sampler, a crate dropped into a
//! pool and a blast under water strike it as impulses, and none of it
//! depends on the thread count.

mod common;

use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_core::object::physics::PhysicsSettings;
use lithium_core::object::{ObjectState, pack_dense};
use lithium_core::{CommandKind, Edit, FixedEdit, Session, World};
use lithium_core::{
    materials::AIR,
    testutil::mat::{STONE, WATER, WOOD},
};
use lithium_sim::{SimConfig, Simulation};

use common::*;

/// The box's inside (voxels, max exclusive), within chunk (0, 0, 0).
const LO: IVec3 = IVec3::new(8, 8, 8);
const HI: IVec3 = IVec3::new(40, 40, 24);
/// Water stands this high on both sides of a dam.
const BELOW: i32 = 14;

/// A closed stone box; water below `top`, and a one-voxel dam at `dam`
/// (water only on its low side) when given.
fn box_world(top: i32, dam: Option<i32>) -> World {
    sized_box_world(3, top, dam)
}

/// [`box_world`] in a window of `n`^3 chunks (a blast needs room).
fn sized_box_world(n: u32, top: i32, dam: Option<i32>) -> World {
    let mut w = empty_world(UVec3::splat(n));
    paint(&mut w, |v| {
        let inside = v.cmpge(LO).all() && v.cmplt(HI).all();
        let shell = v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(64)).all();
        if !shell {
            AIR
        } else if !inside || Some(v.x) == dam {
            STONE
        } else if v.y < top && dam.is_none_or(|d| v.x < d) || v.y < BELOW {
            WATER
        } else {
            AIR
        }
    });
    w
}

fn session(w: &mut World, threads: usize) -> Session {
    let mut s = sim(
        w,
        SimConfig {
            seed: 3,
            ..Default::default()
        },
        threads,
    );
    // The tests read the water between ticks: its step runs in the tick
    // (the same bits).
    s.set_water_off_frame(false);
    let mut session = Session::new(PhysicsSettings::default());
    session.ticks = Some(Box::new(s));
    session
}

fn water(session: &Session) -> &lithium_sim::water::WaterSim {
    session
        .ticks_as::<Simulation>()
        .expect("the simulation")
        .water()
}

/// A solid block of `material`, `size` voxels, centred at `centre`
/// (voxels); returns its serial.
fn add_block(w: &mut World, material: u8, size: IVec3, centre: Vec3) -> u64 {
    let packed = pack_dense(|v| if v.cmplt(size).all() { material } else { AIR });
    let id = w
        .add_object(
            &packed,
            ObjectState::at(centre.as_dvec3() / 16.0, IVec3::ZERO),
        )
        .expect("room for the object");
    w.objects.get(id).expect("the object").serial
}

fn position(w: &World, serial: u64) -> DVec3 {
    let id = w.objects.find(serial).expect("the object");
    w.objects.get(id).expect("the object").state.position * 16.0
}

/// Remove the dam at `x` (a command).
fn break_dam(w: &mut World, x: i32) {
    let m = |v: IVec3| v.as_vec3() / 16.0;
    let e = Edit::Box {
        min: (m(IVec3::new(x, LO.y, LO.z))).as_dvec3(),
        max: (m(IVec3::new(x + 1, HI.y, HI.z))).as_dvec3(),
        material: AIR,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("box command");
}

/// The dam break's surge carries a log floating in the shallow water
/// beyond the dam away from it.
#[test]
fn moving_water_carries_a_log() {
    {
        let mut w = box_world(28, Some(18));
        let mut s = session(&mut w, 4);
        let log = add_block(
            &mut w,
            WOOD,
            IVec3::new(8, 4, 4),
            Vec3::new(26.0, 13.0, 16.0),
        );
        s.advance(&mut w, 120);
        let before = position(&w, log);
        break_dam(&mut w, 18);
        s.advance(&mut w, 240);
        let after = position(&w, log);
        assert!(
            after.x - before.x > 4.0,
            "the log moved from {before} to {after}"
        );
    }
}

/// A log floating on a river's surface flow (the flow the generator
/// gives a river, written into the world as the water simulation does)
/// drifts downstream.
#[test]
fn a_log_drifts_down_a_river() {
    {
        let mut w = box_world(24, None);
        // +x at 0.4 m/s (angle 0, speed 20 x 2 cm/s) on the top layer.
        let mut page = [0u16; 512];
        for z in 0..8 {
            for x in 0..8 {
                page[lithium_core::consts::brick_index_v(glam::UVec3::new(x, 7, z))] = 20 << 8;
            }
        }
        for bz in 1..3 {
            for bx in 1..5 {
                w.set_water_flow(IVec3::new(bx, 2, bz), &page);
            }
        }
        let mut s = session(&mut w, 4);
        let log = add_block(
            &mut w,
            WOOD,
            IVec3::new(8, 4, 4),
            Vec3::new(14.0, 23.0, 16.0),
        );
        s.advance(&mut w, 60);
        let before = position(&w, log);
        s.advance(&mut w, 360);
        let after = position(&w, log);
        assert!(
            after.x - before.x > 8.0 && (after.z - before.z).abs() < 2.0,
            "the log moved from {before} to {after}"
        );
    }
}

/// The crate strikes the pool (an impulse), which wakes it into the
/// columns and throws water up the ring around it, with a ripple ring
/// and a splash for the sound.
#[test]
fn a_crate_dropped_into_a_pool_splashes() {
    let mut w = box_world(24, None);
    let mut s = session(&mut w, 4);
    s.advance(&mut w, 12);
    let core = || water(&s).core();
    assert_eq!(core().column_fill(), 0);
    add_block(&mut w, STONE, IVec3::splat(8), Vec3::new(24.0, 34.0, 16.0));
    let mut woke = 0;
    let mut top = 0i64;
    let mut splashes = 0;
    for _ in 0..120 {
        s.advance(&mut w, 1);
        let c = water(&s).core();
        woke = woke.max(c.column_fill());
        splashes += c.splashes().len();
        for z in LO.z..HI.z {
            for x in LO.x..HI.x {
                if let Some(l) = c.column_level(IVec3::new(x, 24, z)) {
                    top = top.max(l);
                }
            }
        }
    }
    assert!(woke > 0, "the crate woke no water");
    assert!(
        top > 24 * 1024,
        "no water rose above the surface (top {top})"
    );
    assert!(splashes > 0, "no splash");
    assert!(water(&s).ripples().count() > 0, "no ripple ring");
}

/// A float riding the sea's waves stays in the water: the crests lift it
/// clear of the voxels the water rests in and the troughs set it back among
/// them, which is no entry: the sea stays at rest.
#[test]
fn a_float_on_the_waves_does_not_strike_the_sea() {
    let mut w = empty_world(UVec3::splat(3));
    paint(&mut w, |v| if v.y < 24 { WATER } else { AIR });
    w.wind.settings.speed = 10.0;
    w.sea = lithium_core::sea::SeaSettings {
        height_per_ms: 0.12,
        height_power: 1.0,
        height_max_m: 1.5,
        swell: 1.0,
        swell_steepness: 0.03,
        ..Default::default()
    };
    let mut s = session(&mut w, 4);
    let float = add_block(&mut w, WOOD, IVec3::splat(8), Vec3::new(24.0, 24.0, 16.0));
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    let (mut woke, mut splashes) = (0, 0);
    for _ in 0..1800 {
        s.advance(&mut w, 1);
        let y = position(&w, float).y;
        (lo, hi) = (lo.min(y), hi.max(y));
        let c = water(&s).core();
        woke = woke.max(c.column_fill());
        splashes += c.splashes().len();
    }
    assert!(hi - lo > 12.0, "the sea is up: the float rode {lo} to {hi}");
    assert_eq!((woke, splashes), (0, 0), "the float struck the sea");
}

fn blast(w: &mut World, at: IVec3) {
    let cmd = lithium_core::testutil::tools::blast().command(at, Vec3::Y, 4.0, 1);
    w.issue(CommandKind::Destroy(cmd)).expect("the blast");
}

/// A blast under water strikes it as an impulse: the water around it wakes
/// into the columns and the struck disk is pushed out to the ring around it
/// (the surface over the blast dips under the pool's).
#[test]
fn a_blast_under_water_strikes_it_as_an_impulse() {
    let mut w = sized_box_world(5, 32, None);
    let mut s = session(&mut w, 4);
    s.advance(&mut w, 12);
    assert_eq!(water(&s).core().column_fill(), 0, "the pool rests");
    blast(&mut w, IVec3::new(24, 8, 16));
    let (mut woke, mut dip) = (0, i64::MAX);
    for _ in 0..24 {
        s.advance(&mut w, 1);
        let c = water(&s).core();
        woke = woke.max(c.column_fill());
        for z in LO.z..HI.z {
            for x in LO.x..HI.x {
                if let Some(l) = c.column_level(IVec3::new(x, 31, z)) {
                    dip = dip.min(l);
                }
            }
        }
    }
    assert!(woke > 0, "the blast woke no water");
    assert!(
        dip < 31 * 1024,
        "the struck water stayed (lowest level {dip})"
    );
}

/// Objects and blasts leave the water identical on 1 and 8 threads.
#[test]
fn objects_and_blasts_do_not_depend_on_threads() {
    let digest = |threads: usize| {
        let mut w = sized_box_world(5, 28, Some(18));
        let mut s = session(&mut w, threads);
        add_block(
            &mut w,
            WOOD,
            IVec3::new(8, 4, 4),
            Vec3::new(12.0, 27.0, 16.0),
        );
        add_block(&mut w, STONE, IVec3::splat(6), Vec3::new(30.0, 30.0, 16.0));
        s.advance(&mut w, 60);
        break_dam(&mut w, 18);
        s.advance(&mut w, 60);
        blast(&mut w, IVec3::new(12, 9, 16));
        s.advance(&mut w, 240);
        let wtr = water(&s);
        let moving = wtr.core().fill();
        (wtr.digest(), moving, w.state_hash())
    };
    let one = digest(1);
    assert!(one.1 > 0, "no moving water");
    assert_eq!(one, digest(8));
}
