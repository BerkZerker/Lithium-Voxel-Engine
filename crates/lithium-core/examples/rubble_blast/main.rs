//! Rubble blast benchmark: one explosive event frees about 1,000 masonry bricks
//! as real debris objects, which a `Session` then steps at 1/120 s with
//! the default physics settings (sleeping, and stamping back after
//! `stamp_after`) until the rubble is world voxels again.
//!
//! `cargo run --release -p lithium-core --example rubble_blast --
//! <bricks> [threads] [seconds] [throw|drop]` prints one JSON line: the
//! events' plan and apply times (one blast per block of up to 1,000
//! bricks, all in the first step; more than 4,096 bricks need the
//! `bench-objects` feature), the objects made, the physics step time
//! (p50 / p99 / max over the first 5 s and over the run), the stamps (the
//! most in one step, the time of a stamping step beyond its physics) and
//! the final state hash (the same on any thread count). `drop` takes the
//! tool's throw away, so the bricks fall as one heap.

mod scene;

use std::time::Instant;

use glam::Vec3;
use lithium_core::destruct::{MAX_DEBRIS_OBJECTS, ToolPreset};
use lithium_core::object::physics::{PhysicsReport, PhysicsSettings};
use lithium_core::{EditHistory, Session};

/// Steps of the first 5 s (the fall).
const FALL_STEPS: usize = 600;

/// The `q` quantile of `v` (sorted in place).
fn quantile(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn stats(v: &[f64]) -> String {
    let mut v = v.to_vec();
    let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
    format!(
        "{{\"mean\":{mean:.3},\"p50\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
        quantile(&mut v, 0.5),
        quantile(&mut v, 0.99),
        quantile(&mut v, 1.0)
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: rubble_blast <bricks> [threads] [seconds] [throw|drop]");
        std::process::exit(2);
    }
    let bricks: usize = args[1].parse().expect("brick count");
    let threads: usize = args.get(2).map_or(1, |s| s.parse().expect("thread count"));
    let seconds: f32 = args.get(3).map_or(20.0, |s| s.parse().expect("seconds"));
    let throw = args.get(4).is_none_or(|s| s != "drop");
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .expect("thread pool builds");
    pool.install(|| run(bricks, threads, seconds, throw));
}

fn run(bricks: usize, threads: usize, seconds: f32, throw: bool) {
    let t = Instant::now();
    let blocks = scene::blocks(bricks);
    let mut world = scene::build_world(&blocks);
    let setup_ms = t.elapsed().as_secs_f64() * 1e3;
    // A round blast that throws its rubble (force set below, bias 0).
    let mut explosive = ToolPreset::new("blast", 4.0, 0.0);
    explosive.throw = 1.0;
    explosive.broken = lithium_core::destruct::BrokenAs::Chunks;
    let (mut plan_ms, mut apply_ms, mut pieces, mut floating) = (0.0, 0.0, 0, 0);
    let mut history = EditHistory::default();
    for block in &blocks {
        let serial = world.allocate_object_serials(MAX_DEBRIS_OBJECTS);
        let mut cmd = explosive
            .command(block.charge(), Vec3::ZERO, 5.4, 7)
            .with_serial(serial);
        if !throw {
            cmd.tool.throw = 0;
        }
        let t = Instant::now();
        let plan = world.plan_destroy(&cmd).expect("the blast plans");
        plan_ms += t.elapsed().as_secs_f64() * 1e3;
        pieces += plan.debris.len();
        floating += plan.report.floating;
        let t = Instant::now();
        history
            .destroy(&mut world, plan)
            .expect("the blast applies");
        apply_ms += t.elapsed().as_secs_f64() * 1e3;
    }
    let made = world.objects.len();

    let mut session = Session::new(PhysicsSettings::default());
    let steps = (seconds * 120.0).round() as usize;
    let (mut physics, mut extra) = (Vec::with_capacity(steps), Vec::new());
    let (mut stamps, mut most_stamps, mut most_stamps_ms) = (0u32, 0u32, 0.0f64);
    let mut asleep_at = None;
    for step in 0..steps {
        let mut r = PhysicsReport::default();
        let t = Instant::now();
        session.step(&mut world, &mut r);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        physics.push(r.objects_ms as f64);
        if r.stamped > 0 {
            stamps += r.stamped;
            extra.push((ms - r.objects_ms as f64) / r.stamped as f64);
            if r.stamped > most_stamps {
                most_stamps = r.stamped;
                most_stamps_ms = ms;
            }
        }
        if asleep_at.is_none() && world.objects.iter().all(|(_, o)| o.sleeping) {
            asleep_at = Some(step as f64 / 120.0);
        }
    }
    let p = session.physics.profile();
    let phases: Vec<String> = lithium_core::object::physics::PHASES
        .iter()
        .zip(p.ms)
        .map(|(name, ms)| format!("\"{name}\":{:.4}", ms / steps as f64))
        .collect();
    eprintln!(
        "mean ms per step by phase (bench-objects feature only): {{{}}}; per step {:.0} contacts, {:.0} dynamic bodies",
        phases.join(","),
        p.contacts as f64 / steps as f64,
        p.dynamic as f64 / steps as f64
    );
    for (_, o) in world.objects.iter().take(4) {
        eprintln!(
            "left: serial {} asleep {} rest {} at {:.2?} v {:.3?}",
            o.serial, o.sleeping, o.rest_steps, o.state.position, o.state.velocity
        );
    }
    let fall = &physics[..FALL_STEPS.min(physics.len())];
    let rest = &physics[FALL_STEPS.min(physics.len())..];
    println!(
        "{{\"bricks\":{bricks},\"threads\":{threads},\"throw\":{throw},\"setup_ms\":{setup_ms:.1},\
         \"plan_ms\":{plan_ms:.2},\"apply_ms\":{apply_ms:.2},\"floating\":{floating},\"pieces\":{pieces},\
         \"objects\":{},\"fall_step_ms\":{},\"after_step_ms\":{},\"all_asleep_s\":{},\
         \"stamped\":{stamps},\"most_stamps_in_a_step\":{most_stamps},\"that_step_ms\":{most_stamps_ms:.3},\
         \"stamp_ms_each\":{},\"objects_left\":{},\"hash\":\"{:016x}\"}}",
        made,
        stats(fall),
        stats(rest),
        asleep_at.map_or("null".into(), |s| format!("{s:.2}")),
        stats(&extra),
        world.objects.len(),
        world.state_hash()
    );
}
