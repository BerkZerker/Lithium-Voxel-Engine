//! Event sounds: digging, placing, breaking and footsteps play event
//! voices; a falling stone's impact and its splash come from physics
//! through the world's observer.

mod common;

use common::*;
use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_audio::mixer::ListenerPose;
use lithium_audio::prelude::*;
use lithium_core::command::fixed::fixed_m;
use lithium_core::{
    CommandKind, Edit, FixedEdit, FixedState, ObjectState, Session, SpawnCommand, SpawnShape, World,
};
use lithium_core::{
    materials::AIR,
    testutil::mat::{STONE, WATER},
};

fn flat(water_from_x: Option<i32>) -> World {
    let mut w = empty_world(UVec3::new(8, 4, 8), IVec3::ZERO);
    paint(&mut w, |v| {
        if v.y < 0 {
            STONE
        } else if water_from_x.is_some_and(|x| v.x >= x) && v.y < 8 {
            WATER
        } else {
            AIR
        }
    });
    w
}

fn step(e: &mut AudioEngine, w: &mut World, walker: Option<Walker>, t: f64) {
    e.collect(&mut w.observe);
    let inputs = AudioInputs {
        world: w,
        sim: None,
        listener: ListenerPose {
            position: DVec3::new(0.0, 1.7, 0.0),
            yaw: 0.0,
            pitch: 0.0,
        },
        time_s: t,
        dt: 1.0 / 60.0,
        hour: 12.0,
        walker,
    };
    e.update(&inputs);
}

#[test]
fn edits_play_dig_and_place() {
    let mut w = flat(None);
    let mut e = engine(&mut w);
    step(&mut e, &mut w, None, 0.0);
    let before = e.events_played();
    let dig = Edit::Sphere {
        center: DVec3::new(2.0, 0.0, 0.0),
        radius: 0.5,
        material: AIR,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&dig)))
        .expect("dig");
    step(&mut e, &mut w, None, 0.1);
    assert_eq!(e.events_played(), before + 1, "digging stone is silent");
    let place = Edit::Sphere {
        center: DVec3::new(2.0, 1.0, 0.0),
        radius: 0.3,
        material: STONE,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&place)))
        .expect("place");
    step(&mut e, &mut w, None, 0.2);
    assert_eq!(e.events_played(), before + 2, "placing stone is silent");
    // Digging air makes no sound.
    let air = Edit::Sphere {
        center: DVec3::new(2.0, 5.0, 0.0),
        radius: 0.3,
        material: AIR,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&air)))
        .expect("air");
    step(&mut e, &mut w, None, 0.3);
    assert_eq!(e.events_played(), before + 2);
}

fn walker(x: f32, speed: f32, on_ground: bool, vertical_speed: f32) -> Option<Walker> {
    Some(Walker {
        feet: DVec3::new(x as f64, 0.0, 0.0),
        on_ground,
        speed,
        airspeed: 0.0,
        vertical_speed,
    })
}

#[test]
fn walking_plays_footsteps_by_cadence() {
    let mut w = flat(None);
    let mut e = engine(&mut w);
    // 5 m at 3 m/s, 60 frames a second.
    let frames = (5.0 / 3.0 * 60.0) as usize;
    for i in 0..=frames {
        let x = i as f32 * 3.0 / 60.0;
        step(&mut e, &mut w, walker(x, 3.0, true, 0.0), i as f64 / 60.0);
    }
    let n = e.events_played();
    // About 2.4 steps a second for 1.7 s, the first one early.
    assert!((3..=6).contains(&n), "{n} footsteps over 5 m");
    // Standing still: none.
    for i in 0..60 {
        step(
            &mut e,
            &mut w,
            walker(5.0, 0.0, true, 0.0),
            10.0 + i as f64 / 60.0,
        );
    }
    assert_eq!(e.events_played(), n);
}

#[test]
fn pushing_against_a_wall_and_stairs_are_silent_but_a_fall_lands() {
    let mut w = flat(None);
    let mut e = engine(&mut w);
    // The feet move (a moving platform, a slide) but the body's speed is 0.
    for i in 0..120 {
        step(
            &mut e,
            &mut w,
            walker(i as f32 * 0.02, 0.0, true, 0.0),
            i as f64 / 60.0,
        );
    }
    assert_eq!(e.events_played(), 0);
    // A 0.7 s fall, then touching down: one landing.
    for i in 0..42 {
        step(
            &mut e,
            &mut w,
            walker(0.0, 0.0, false, -7.0),
            3.0 + i as f64 / 60.0,
        );
    }
    step(&mut e, &mut w, walker(0.0, 0.0, true, 0.0), 4.0);
    assert_eq!(e.events_played(), 1);
}

#[test]
fn a_falling_stone_hits_the_ground_and_splashes() {
    // Stone ground; water to the east (x >= 3 m), half a metre deep.
    let mut w = flat(Some(48));
    let mut e = engine(&mut w);
    let mut session = Session::default();
    let spawn = |w: &mut World, at: DVec3| {
        let serial = w.allocate_object_serial();
        let mut state = ObjectState::at(at, IVec3::ZERO);
        state.velocity = Vec3::new(0.0, -6.0, 0.0);
        w.issue(CommandKind::Spawn(SpawnCommand {
            serial,
            shape: SpawnShape::Ball {
                radius: fixed_m(0.3),
                material: STONE,
            },
            state: FixedState::from_state(&state),
        }))
        .expect("spawn");
    };
    spawn(&mut w, DVec3::new(-2.0, 2.0, 0.0));
    spawn(&mut w, DVec3::new(5.0, 2.0, 0.0));
    let mut impacts = 0;
    for i in 0..120 {
        session.advance(&mut w, 1);
        impacts += w.observe.impacts().len();
        step(&mut e, &mut w, None, i as f64 / 120.0);
    }
    assert!(impacts > 0, "no impact reached the observer");
    assert!(e.events_played() >= 2, "{} events", e.events_played());
}

#[test]
fn a_tool_destroy_plays_the_tools_own_sound() {
    let registry = lithium_core::testutil::tools::dig();
    let tools: Vec<_> = registry
        .iter()
        .map(|t| (t.name.clone(), t.params()))
        .collect();
    let pickaxe = registry.get("pickaxe").expect("the fixture's pickaxe");
    // Events one pickaxe strike plays: `tools` names the destroy's tool
    // at construction, through `set_tools`, or not at all.
    let strike = |built_with: bool, set_after: bool| {
        let mut w = flat(None);
        let content = AudioContent {
            tools: if built_with {
                tools.clone()
            } else {
                Vec::new()
            },
            ..example_content()
        };
        let mut e = AudioEngine::new(
            Box::new(NullBackend::new()),
            AudioSettings::default(),
            content,
            &VoiceRegistry::with_builtins(),
            &mut w,
        )
        .expect("engine");
        if set_after {
            e.set_tools(tools.clone());
        }
        step(&mut e, &mut w, None, 0.0);
        let before = e.events_played();
        // Hard enough to break stone, not only crack it.
        let cmd = pickaxe.command(IVec3::new(32, -1, 0), Vec3::NEG_Y, 3.0, 3);
        w.issue(CommandKind::Destroy(cmd)).expect("strike");
        step(&mut e, &mut w, None, 0.1);
        e.events_played() - before
    };
    let unnamed = strike(false, false);
    assert!(unnamed >= 1, "the stone breaking is silent");
    assert_eq!(strike(true, false), unnamed + 1, "no pickaxe sound");
    assert_eq!(strike(false, true), unnamed + 1, "set_tools names nothing");
}

#[test]
fn the_ground_is_the_larger_share_under_the_foot() {
    use lithium_core::testutil::mat::DIRT;
    // Stone below 0.125 m, dirt beyond. A foot spans 0.36 m and its
    // centre counts double.
    let mut w = empty_world(UVec3::new(8, 4, 8), IVec3::ZERO);
    paint(&mut w, |v| {
        if v.y >= 0 {
            AIR
        } else if v.x < 2 {
            STONE
        } else {
            DIRT
        }
    });
    let mut e = engine(&mut w);
    step(&mut e, &mut w, None, 0.0);
    let at = |e: &AudioEngine, w: &World, x: f64| e.ground_under(w, DVec3::new(x, 0.0, 0.0));
    assert_eq!(at(&e, &w, -0.5), STONE);
    assert_eq!(at(&e, &w, 0.5), DIRT);
    // Centre on stone with one side probe on dirt: stone (2 + 1 votes).
    assert_eq!(at(&e, &w, 0.05), STONE);
    // Centre on dirt, three probes there: dirt.
    assert_eq!(at(&e, &w, 0.2), DIRT);
}
