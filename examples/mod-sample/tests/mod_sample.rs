//! The example mod end to end: its materials, generator stage, rule, tool
//! and custom command in a streamed world, a replay of the session that
//! ends in the same state, and (GPU, `--ignored`) the screenshot.

use std::path::PathBuf;
use std::time::Duration;

use glam::UVec2;
use lithium_core::object::physics::PhysicsReport;
use lithium_core::prelude::*;
use mod_sample::{CLAY_DRIES, Game, KILN};

fn small_game() -> Game {
    let mut game = Game::new(1, WorldConfig::with_level_count(2)).expect("game");
    assert!(game.stream_in(Duration::from_secs(120)), "streamed in");
    game
}

fn count(world: &World, lo: glam::IVec3, hi: glam::IVec3, m: u8) -> usize {
    let mut n = 0;
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                n += (world.get_voxel(0, glam::IVec3::new(x, y, z)) == m) as usize;
            }
        }
    }
    n
}

#[test]
fn the_mod_generates_simulates_and_replays() {
    let mut game = small_game();
    let clay = game.clay;
    // The generator stage: the pit nearest the origin is wet clay.
    let pit = Game::nearest_pit(&game.generator).expect("pit");
    let v = game.pit_voxel(&pit);
    assert_eq!(game.world.get_voxel(0, v), clay.wet);
    assert!(
        game.generator
            .stage_names()
            .contains(&"mod_clay_pits".to_string())
    );
    // Registered by name, open until the first step.
    assert_eq!(game.world.commands.id_of(KILN), Some(0));
    assert_eq!(
        game.world.materials.id_of("mod_clay_fired"),
        Some(clay.fired)
    );
    assert_eq!(game.world.materials.physics(clay.fired).toughness, 24);
    assert!(!game.world.registration_closed());
    game.world.log.start();
    let start = game.world.clock.step;
    let mound = game.play(60.0).expect("play");
    assert!(game.world.registration_closed());
    // The kiln fired the middle of the pit.
    assert_eq!(game.world.get_voxel(0, v), clay.fired);
    let r = glam::IVec3::splat(48);
    let fired = count(&game.world, v - r, v + r, clay.fired);
    assert!(fired > 500, "{fired} fired clay voxels");
    // The rule dried part of the mound in a minute (and only the mound:
    // the pit's generated wet clay is a fixed point).
    let m = (mound * 16.0).floor().as_ivec3();
    let (lo, hi) = (m - 12, m + 12);
    let dried = count(&game.world, lo, hi, clay.fired);
    let left = count(&game.world, lo, hi, clay.wet);
    assert!(
        dried > 100 && left > 0,
        "mound: {dried} dried, {left} still wet"
    );
    let wet = count(&game.world, v - r, v + r, clay.wet);
    assert!(wet > 1000, "{wet} wet clay voxels left in the pit");
    let sim = game
        .session
        .ticks_as::<lithium_sim::Simulation>()
        .expect("simulation");
    assert!(
        sim.rule_table()
            .iter()
            .any(|(id, n)| *id == CLAY_DRIES.0 && n == "mod_clay_dries")
    );
    let end = game.world.clock.step;
    let hash = game.world.state_hash();
    let log = game.world.log.take();
    assert_eq!(log.len(), 3, "kiln, trowel and mound");
    // Replay into a fresh session (the custom command by name).
    let mut other = small_game();
    let table = game.world.commands.table();
    let mut log = log;
    other
        .world
        .commands
        .map_recorded(&table, &mut log)
        .expect("same handlers");
    let mut replay = Session::replay(other.session.physics.settings, log);
    replay.ticks = other.session.ticks.take();
    let mut report = PhysicsReport::default();
    other.world.clock.step = start;
    for _ in start..end {
        replay.step(&mut other.world, &mut report);
    }
    replay.apply_due(&mut other.world);
    assert_eq!(replay.replay_errors, 0);
    assert_eq!(
        other.world.state_hash(),
        hash,
        "the replay ends in the same state"
    );
}

/// The trowel digs wet clay and barely scratches fired clay.
#[test]
fn the_trowel_is_for_soil() {
    let mut game = small_game();
    let pit = Game::nearest_pit(&game.generator).expect("pit");
    let v = game.pit_voxel(&pit);
    let dig = |world: &mut World| {
        let cmd = mod_sample::trowel().command(v, glam::Vec3::NEG_Y, 0.6, 3);
        let plan = world.plan_destroy(&cmd).expect("plan");
        plan.report.broken
    };
    let soft = dig(&mut game.world);
    let kiln = mod_sample::Kiln::command(&game.world, v, 24).expect("kiln");
    game.world.issue(kiln).expect("fire");
    let hard = dig(&mut game.world);
    assert!(soft > 10 * hard.max(1), "wet {soft} voxels, fired {hard}");
}

/// `screenshots/mod_sample.png`: the pit, fired in the middle,
/// dug at the edge, a dried mound beside it.
#[test]
#[ignore = "needs a GPU"]
fn screenshot() {
    let mut game = Game::new(1, WorldConfig::default()).expect("game");
    assert!(game.stream_in(Duration::from_secs(120)));
    game.play(60.0).expect("play");
    game.stream_in(Duration::from_secs(10));
    let path = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../screenshots/mod_sample.png"
    ));
    game.screenshot(UVec2::new(1920, 1080), 64, &path)
        .expect("screenshot");
    assert!(std::fs::metadata(&path).expect("written").len() > 100_000);
}
