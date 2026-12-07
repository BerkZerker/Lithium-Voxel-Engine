//! A 1,000-brick blasted wall physics benchmark, stepped by Lithium's
//! object physics at 1/120 s to measure step timing and resting quality.
//! Stamping is off and the environment's forces are removed.
//!
//! `cargo run --release -p lithium-core --features bench-objects --example
//! brick_wall -- <bricks> [threads] [seconds] [seed] [nosleep]` prints one
//! JSON line; the step runs on a rayon pool of `threads` threads. `BRICK_WALL_STEPS=<file>` also writes every step's time (ms),
//! one per line.

mod metrics;
mod scene;

use std::time::Instant;

use glam::IVec3;
use lithium_core::World;
use lithium_core::object::physics::{Forces, ObjectPhysics, PhysicsSettings};
use lithium_core::object::{ObjectState, pack_dense};

use metrics::BodyState;

fn read(world: &World, out: &mut Vec<BodyState>) {
    out.clear();
    let mut objects: Vec<_> = world.objects.iter().map(|(_, o)| o).collect();
    objects.sort_by_key(|o| o.serial);
    out.extend(objects.iter().map(|o| BodyState {
        position: o.state.position,
        rotation: o.state.rotation,
        velocity: o.state.velocity,
        angular_velocity: o.state.angular_velocity,
        awake: !o.sleeping,
    }));
}

/// The process's CPU time (ns, all threads) from the scheduler's
/// statistics (Linux), so steady comparisons survive a busy machine; 0
/// elsewhere.
fn process_cpu_ns() -> u64 {
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    tasks
        .flatten()
        .filter_map(|t| std::fs::read_to_string(t.path().join("schedstat")).ok())
        .filter_map(|s| s.split_whitespace().next()?.parse::<u64>().ok())
        .sum()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: brick_wall <bricks> [threads] [seconds] [seed] [nosleep]");
        std::process::exit(2);
    }
    let bricks: usize = args[1].parse().expect("brick count");
    let threads: usize = args.get(2).map_or(1, |s| s.parse().expect("thread count"));
    let seconds: f32 = args.get(3).map_or(12.0, |s| s.parse().expect("seconds"));
    let seed: u64 = args.get(4).map_or(1, |s| s.parse().expect("seed"));
    let sleep = args.get(5).is_none_or(|s| s != "nosleep");

    let t = Instant::now();
    let mut world = scene::build_world();
    let wall = scene::wall(bricks, seed);
    let brick = pack_dense(|v| {
        if v.cmplt(scene::BRICK_VOX).all() {
            scene::BRICK
        } else {
            0
        }
    });
    for b in &wall {
        let mut s = ObjectState::at(b.position, IVec3::ZERO);
        s.velocity = b.velocity;
        s.angular_velocity = b.angular_velocity;
        world
            .add_object(&brick, s)
            .expect("the scene has room for every brick");
    }
    let mut physics = ObjectPhysics::new(PhysicsSettings {
        friction: scene::FRICTION,
        restitution: scene::RESTITUTION,
        stamp_after: None,
        sleep_after: if sleep {
            PhysicsSettings::default().sleep_after
        } else {
            None
        },
        ..Default::default()
    });
    physics.forces = Forces::none();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .expect("thread pool builds");
    let setup_ms = t.elapsed().as_secs_f64() * 1e3;

    let steps = (seconds / scene::DT).round() as u32;
    let mut run = metrics::Run::new(steps);
    let mut states = Vec::new();
    let fall_start_cpu = process_cpu_ns();
    let mut fall_cpu_ns = 0;
    for step in 0..steps {
        let t = Instant::now();
        pool.install(|| physics.step(&mut world));
        world.clock.advance();
        run.record(t.elapsed().as_secs_f64());
        if step as usize + 1 == metrics::FALL_STEPS.min(steps as usize) {
            fall_cpu_ns = process_cpu_ns() - fall_start_cpu;
        }
        if step + 1 >= metrics::REST_FROM {
            read(&world, &mut states);
            run.observe(step + 1, &states);
        }
    }
    read(&world, &mut states);
    if let Ok(path) = std::env::var("BRICK_WALL_STEPS") {
        let lines: Vec<String> = run
            .steps()
            .iter()
            .map(|s| format!("{:.4}", s * 1e3))
            .collect();
        std::fs::write(path, lines.join("\n")).expect("step log writes");
    }
    let profile: Vec<String> = lithium_core::object::physics::PHASES
        .iter()
        .zip(physics.profile().ms)
        .map(|(name, ms)| format!("\"{name}\":{:.4}", ms / steps as f64))
        .collect();
    let p = physics.profile();
    eprintln!(
        "mean ms per step by phase: {{{}}}; per step {:.0} contacts, {:.0} dynamic bodies",
        profile.join(","),
        p.contacts as f64 / steps as f64,
        p.dynamic as f64 / steps as f64
    );
    println!(
        "{{\"bricks\":{bricks},\"threads\":{threads},\"seed\":{seed},\"sleep\":{sleep},\"setup_ms\":{setup_ms:.1},\"fall_cpu_ms\":{:.4},{}}}",
        fall_cpu_ns as f64 / 1e6 / steps.min(metrics::FALL_STEPS as u32) as f64,
        run.json(&states, &wall)
    );
}
