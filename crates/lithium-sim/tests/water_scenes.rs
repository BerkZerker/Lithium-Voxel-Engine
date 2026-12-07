//! The scene harness: the reference scenes of `lithium_sim::water::scenes`
//! (core reference scenes, feel scenes, behaviours, and the measured pit
//! and flood) run on the water core with 4 simulation threads. Per scene:
//! the water's milliseconds per tick (mean, p99, max over the ticks from
//! the first event), awake tiles, bodies and streams, world seconds to
//! rest after the last disturbance, the lake's level spread, the mass
//! drift, the world's state hash and the water digest, and each of the
//! scene's checks (`Expect`). Target budget: every scene within 8 ms p99
//! on 4 threads. The water's step runs inline (`set_water_off_frame(false)`),
//! so its cost is the tick's.
//!
//! `cargo test --release -p lithium-sim --test water_scenes -- --ignored
//! --nocapture water_core_table` prints the table; `reference_table`
//! prints the reference suite. Environment: `SCENES=reservoir,breach`
//! picks scenes, `SCENE_THREADS` (4), `SCENE_MAX_S` (seconds after the
//! last disturbance, 30), `SCENE_SET=name=value,...` sets `[water]`
//! fields, `SCENE_OFFSET=N` moves every scene N voxels in x and z (off
//! the column grid), `SCENE_TRACE=1` prints a line a second,
//! `SCENE_DRIFT=1` asserts exact mass every tick, `SCENE_GATE=1` also
//! requires all checks and final mass to pass and the scene to have moved
//! then rested. `SCENE_FLUID=name=value,...` sets the water core's
//! settings (`dead_band`, `snap_quiet_ms`, ...), `SCENE_STAGES=1` prints
//! the water core's cost per stage, `SCENE_WINDOW=N` makes the world N
//! chunks a side (7) and `SCENE_REACH=M` the simulation's reach M metres
//! (e.g. a far flood away from the anchor: `SCENE_OFFSET=640
//! SCENE_WINDOW=27 SCENE_REACH=80`).

mod common;
mod scene_harness;

use glam::IVec3;
use lithium_sim::water::WaterConfig;
use lithium_sim::water::scenes::{SceneEvent, Suite, WaterScene};

use scene_harness::*;

/// `c` with the `[water]` field `name=value` set (TOML syntax).
fn set_field(c: WaterConfig, kv: &str) -> WaterConfig {
    let (k, v) = kv.split_once('=').expect("NAME=VALUE");
    let mut t: toml::Table = toml::from_str(&toml::to_string(&c).unwrap()).unwrap();
    t.insert(
        k.to_owned(),
        toml::from_str::<toml::Table>(&format!("x = {v}")).unwrap()["x"].clone(),
    );
    toml::from_str(&toml::to_string(&t).unwrap()).expect("a valid [water] field")
}

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

/// The default water settings with `SCENE_SET` over them.
fn config() -> WaterConfig {
    let mut c = WaterConfig::default();
    for kv in std::env::var("SCENE_SET")
        .unwrap_or_default()
        .split(',')
        .filter(|kv| !kv.is_empty())
    {
        c = set_field(c, kv);
    }
    c
}

/// The scenes `SCENES` picks (all of `suite`, or all, by default), moved
/// by `SCENE_OFFSET`.
fn picked(suite: Option<Suite>) -> Vec<WaterScene> {
    let pick = std::env::var("SCENES").ok();
    let off = env("SCENE_OFFSET", 0);
    WaterScene::all()
        .into_iter()
        .filter(|s| match pick.as_deref() {
            Some(p) => p.split(',').any(|n| n == s.name),
            None => suite.is_none_or(|k| s.suite == k),
        })
        .map(|s| s.shifted(IVec3::new(off, 0, off)))
        .collect()
}

/// Preserve a rested lower terrace's head too, so a higher thin fringe can
/// still gather independently. Otherwise the merged open group can neither
/// gather nor pass the still-bake proof.
#[test]
fn a_shifted_flood_rests_without_stranding_its_terrace_fringes() {
    let scene = WaterScene::all()
        .into_iter()
        .find(|scene| scene.name == "flood")
        .expect("the flood")
        .shifted(IVec3::new(6, 0, 6));
    let r = run_scene(&scene, WaterConfig::default(), 2, 120);
    assert_eq!(r.drift, 0, "the flood keeps exact mass");
    assert!(r.checks.iter().all(|(_, why)| why.is_none()));
    assert!(
        matches!(r.rest, Rest::After(_)),
        "the terrace water must rest, got {}",
        r.rest
    );
}

#[test]
#[ignore = "a timing table: run with --release --ignored --nocapture"]
fn water_core_table() {
    let threads = env("SCENE_THREADS", 4usize);
    let max_s = env("SCENE_MAX_S", 30u64);
    let base = config();
    let gate = std::env::var("SCENE_GATE").as_deref() == Ok("1");
    let scenes = picked(None);
    assert!(!gate || !scenes.is_empty(), "SCENE_GATE selected no scenes");
    println!(
        "| scene | ms mean | ms p99 | ms max | tiles | bodies | streams | rest s | drift | checks | hash | digest |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    for scene in scenes {
        let r = run_scene(&scene, base, threads, max_s);
        let (mean, p99, max) = Run::stat(&r.ms);
        println!(
            "| {} | {mean:.2} | {p99:.2} | {max:.2} | {} | {} | {} | {} | {} | {} | {:#018x} | {:#018x} |",
            scene.name,
            r.peak_tiles,
            r.peak_bodies,
            r.peak_streams,
            r.rest,
            r.drift,
            r.checks_cell(),
            r.hash,
            r.digest
        );
        for (x, why) in &r.checks {
            if let Some(why) = why {
                println!("    {}: {} failed: {why}", scene.name, x.label());
            }
        }
        for line in &r.bodies {
            println!("    {}: {line}", scene.name);
        }
        if std::env::var("SCENE_STAGES").is_ok() {
            println!("    {}: {}", scene.name, r.stages_line());
            println!("    {}: {}", scene.name, r.slow_line());
        }
        if gate {
            assert_eq!(r.drift, 0, "{}: final mass", scene.name);
            assert!(
                r.checks.iter().all(|(_, why)| why.is_none()),
                "{}: physical checks failed",
                scene.name
            );
            assert!(
                matches!(r.rest, Rest::After(_)),
                "{}: expected movement followed by rest, got {}",
                scene.name,
                r.rest
            );
        }
    }
}

#[test]
#[ignore = "a timing table: run with --release --ignored --nocapture"]
fn reference_table() {
    let threads = env("SCENE_THREADS", 4usize);
    let max_s = env("SCENE_MAX_S", 30u64);
    let c = config();
    println!("| scene | ms mean | ms p99 | ms max | rest s | level spread | drift | hash |");
    println!("|---|---|---|---|---|---|---|---|");
    for scene in picked(Some(Suite::Reference)) {
        let r = run_scene(&scene, c, threads, max_s);
        let (mean, p99, max) = Run::stat(&r.ms);
        println!(
            "| {} | {mean:.2} | {p99:.2} | {max:.2} | {} | {} | {} | {:#018x} |",
            scene.name, r.rest, r.level_spread, r.drift, r.hash
        );
    }
}

/// Every scene runs on the water core: its bodies take the still water in
/// and its columns move what flows, with the mass exact.
#[test]
fn every_scene_runs_on_the_v2_core() {
    let c = WaterConfig::default();
    for scene in WaterScene::all() {
        let r = run_scene(&scene, c, 2, 0);
        assert_eq!(r.drift, 0, "{}", scene.name);
        assert_eq!(r.checks.len(), scene.expect.len());
    }
}

/// A stone thrown into a pool comes to rest and is stamped into the world;
/// the bodies keep the water it displaces, so the pool rises and nothing
/// is lost.
#[test]
fn a_stamped_stone_raises_the_pool_on_the_v2_core() {
    let c = WaterConfig::default();
    let mut scene = WaterScene::named("splash").expect("the splash scene");
    let before = run_scene(&scene, c, 2, 0);
    // Past the stamp: the stone lands, sleeps and is stamped at 6.4 s.
    scene.settle_from = 10 * lithium_sim::water::scenes::TICKS_PER_SECOND;
    let after = run_scene(&scene, c, 2, 0);
    assert_eq!(after.drift, 0);
    assert!(
        after.lake_water > before.lake_water,
        "{} then {}",
        before.lake_water,
        after.lake_water
    );
}

/// The water core's bodies give the same state on any thread count.
#[test]
fn bodies_do_not_depend_on_threads() {
    let c = WaterConfig::default();
    for name in ["utube", "siphon", "thin", "breach"] {
        let scene = WaterScene::named(name).expect("a scene");
        let runs: Vec<Run> = [1, 2, 4, 8]
            .into_iter()
            .map(|t| run_scene(&scene, c, t, 0))
            .collect();
        for r in &runs[1..] {
            assert_eq!(r.hash, runs[0].hash, "{name}");
            assert_eq!(r.digest, runs[0].digest, "{name}");
            assert_eq!(r.bodies, runs[0].bodies, "{name}");
        }
        assert_eq!(runs[0].drift, 0, "{name}");
    }
}

/// A tank whose walls stand off the column grid holds its water.
#[test]
#[ignore = "release only: run with --release --ignored"]
fn a_tank_off_the_column_grid_holds_its_water() {
    let scene = WaterScene::named("reservoir")
        .expect("the reservoir scene")
        .shifted(IVec3::new(3, 0, 1));
    let mut short = scene.clone();
    // The balls, not the plug.
    short
        .events
        .retain(|e| matches!(e.1, SceneEvent::Ball { .. }));
    short.settle_from = short.events.last().map_or(0, |e| e.0);
    let r = run_scene(&short, config(), 4, 4);
    assert_eq!(r.drift, 0);
    assert_eq!(r.lake_water, 0, "water reached the pit");
}

/// The reference scenes give the same state on any thread count and keep
/// their mass.
#[test]
#[ignore = "release only: run with --release --ignored"]
fn reference_scenes_do_not_depend_on_threads() {
    let scene = WaterScene::named("ledge").expect("the ledge scene");
    let a = run_scene(&scene, config(), 1, 1);
    let b = run_scene(&scene, config(), 3, 1);
    assert_eq!(a.hash, b.hash);
    assert_eq!(a.digest, b.digest);
    assert_eq!(a.drift, 0);
}

/// The feel scenes (`Suite::Feel`) give the same state on any thread count;
/// `water_core_table` with `SCENES=dam,merge,splash,wade` prints the table.
#[test]
fn feel_scenes_do_not_depend_on_threads() {
    for name in ["dam", "wade"] {
        let scene = WaterScene::named(name).expect("a feel scene");
        let a = run_scene(&scene, config(), 1, 2);
        let b = run_scene(&scene, config(), 3, 2);
        assert_eq!(a.hash, b.hash, "{name}");
        assert_eq!(a.digest, b.digest, "{name}");
    }
}

/// The neck scene (covered necks and a tunnel in columns) drains its pool
/// to the hole's level and its chamber to the tunnel's, one level across
/// the baffle, with exact mass, and comes to rest within `NECK_REST_S`
/// world seconds of the hole opening (180 s: the pool's jet down to the
/// hole's top takes about 55 s and its last voxel's weir down to a film
/// about 85 s; 89-177 s across grid offsets).
#[test]
#[ignore = "release only: run with --release --ignored"]
fn the_neck_scene_drains_to_its_openings_and_rests() {
    const NECK_REST_S: f32 = 180.0;
    let scene = WaterScene::named("neck").expect("the neck scene");
    let off = env("SCENE_OFFSET", 0);
    let r = run_scene(&scene.shifted(IVec3::new(off, 0, off)), config(), 4, 600);
    assert_eq!(r.drift, 0, "mass");
    for (x, why) in &r.checks {
        assert!(why.is_none(), "{}: {why:?}", x.label());
    }
    match r.rest {
        Rest::After(s) => assert!(s <= NECK_REST_S, "rest after {s} s"),
        other => panic!("rest: {other}"),
    }
}
