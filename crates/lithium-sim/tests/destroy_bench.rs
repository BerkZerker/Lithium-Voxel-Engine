//! `cargo test --release -p lithium-sim --test destroy_bench -- --ignored
//! --nocapture`: wall time of a pickaxe break, a big blast (planned, then
//! applied) and the fade of the wear they leave, each with the
//! world's state hash so a change that must not alter results shows it.

mod common;

use glam::{IVec3, UVec3, Vec3};
use lithium_core::destruct::WEAR_STAGES;
use lithium_core::materials::*;
use lithium_core::object::physics::PhysicsSettings;
use lithium_core::testutil::mat::*;
use lithium_core::{EditHistory, Session, World};
use lithium_sim::SimConfig;

use common::*;

/// Dirt down to y = 20, stone below, air above y = 31.
fn ground(v: IVec3) -> u8 {
    match v.y {
        y if y > 31 => AIR,
        y if y > 20 => DIRT,
        _ => STONE,
    }
}

fn setup() -> (World, Session) {
    let mut w = empty_world(UVec3::new(8, 5, 8));
    paint(&mut w, ground);
    let s = sim(&mut w, SimConfig::default(), 2);
    let mut session = Session::new(PhysicsSettings::default());
    session.ticks = Some(Box::new(s));
    (w, session)
}

/// CPU time this thread has run, in ns (`/proc/thread-self/schedstat`):
/// timings stay comparable while other jobs share the machine.
fn cpu_ns() -> u64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

/// A start mark for [`ms`]: thread CPU time, or wall time off Linux.
struct Instant(u64, std::time::Instant);

impl Instant {
    fn now() -> Self {
        Self(cpu_ns(), std::time::Instant::now())
    }
}

fn ms(t: Instant) -> f64 {
    match cpu_ns() {
        0 => t.1.elapsed().as_secs_f64() * 1e3,
        n => (n - t.0) as f64 / 1e6,
    }
}

#[test]
#[ignore]
fn destroy_cost() {
    let mut tools = lithium_core::testutil::tools::dig();
    tools.register(lithium_core::testutil::tools::blast());
    let t = Instant::now();
    for _ in 0..100 {
        std::hint::black_box(lithium_core::destruct::DestroyScratch::default());
    }
    println!("fresh scratch {:.3} ms each", ms(t) / 100.0);
    let (mut w, mut session) = setup();
    let mut h = EditHistory::default();
    for (name, at, force) in [
        ("pickaxe", IVec3::new(0, 18, 0), 0.6),
        ("blast", IVec3::new(30, 22, 0), 4.0),
        ("blast x3", IVec3::new(-30, 22, 0), 12.0),
    ] {
        let preset = if name == "pickaxe" {
            "pickaxe"
        } else {
            "blast"
        };
        let cmd = tools
            .get(preset)
            .unwrap()
            .command(at, Vec3::NEG_Y, force, 11);
        let t = Instant::now();
        let job = w.destroy_job(&cmd).unwrap();
        let job_ms = ms(t);
        let t = Instant::now();
        let plan = w.plan_destroy(&cmd).unwrap();
        drop(job);
        let plan_ms = ms(t);
        let cracked = plan.wear.len();
        let r = &plan.report;
        let (compute, post, pops, coarse) = (r.compute_ms, r.plan_ms, r.pops, r.coarse);
        let t = Instant::now();
        h.destroy(&mut w, plan).unwrap();
        println!(
            "{name:9} job {job_ms:6.2} plan {plan_ms:8.2} ms  apply {:8.2} ms  cracked {cracked}  [compute {compute:.1} post {post:.1} pops {pops} coarse {coarse}]  hash {:016x}",
            ms(t),
            w.state_hash()
        );
    }
    let t = Instant::now();
    let fade = tools.get("blast").unwrap().params().fade_steps() as u32;
    let steps = (WEAR_STAGES as u32 + 1) * fade;
    session.advance(&mut w, steps);
    println!(
        "fade      {steps} steps {:8.2} ms  hash {:016x}",
        ms(t),
        w.state_hash()
    );
}
