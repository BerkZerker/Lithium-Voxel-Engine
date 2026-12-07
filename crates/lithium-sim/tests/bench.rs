//! `cargo test --release -p lithium-sim --test bench -- --ignored
//! --nocapture`: CPU cost of a burning copse. Prints per-tick milliseconds
//! by phase for 1, 2, 4 and 8 simulation threads. `forest_fire_cost` lights
//! the same copse on 2 threads and prints, per 100 ticks, the mean compute
//! and total milliseconds, the work items and the voxels the fire wrote
//! (its spread, to compare the fire's speed across rule changes).

mod common;

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_core::coords::world_to_chunk;
use lithium_core::testutil::mat::EMBER;
use lithium_core::{Anchor, CommandKind, Edit, FixedEdit};
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

use common::*;

/// The copse's centre and its fires: embers at the foot of every tree
/// within 18 m and a grid of small ground fires every 4 m.
fn light_copse(g: &lithium_gen::GeneratorPipeline, w: &mut lithium_core::World, centre_m: Vec3) {
    let mut trees = Vec::new();
    g.trees_in_box(
        centre_m - Vec3::new(18.0, 30.0, 18.0),
        centre_m + Vec3::new(18.0, 30.0, 18.0),
        &mut trees,
    );
    for t in &trees {
        let e = Edit::Box {
            min: (t.base + Vec3::new(-0.6, 0.02, -0.6)).as_dvec3(),
            max: (t.base + Vec3::new(0.6, 0.3, 0.6)).as_dvec3(),
            material: EMBER,
        };
        let _ = w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)));
    }
    for i in -4..=4 {
        for j in -4..=4 {
            let (x, z) = (centre_m.x + i as f32 * 4.0, centre_m.z + j as f32 * 4.0);
            let y = g.height_at(x, z);
            let e = Edit::Box {
                min: Vec3::new(x - 0.3, y + 0.02, z - 0.3).as_dvec3(),
                max: Vec3::new(x + 0.3, y + 0.2, z + 0.3).as_dvec3(),
                material: EMBER,
            };
            let _ = w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)));
        }
    }
}

#[test]
#[ignore]
fn forest_fire_cost() {
    // Every candidate (the fire before its random-tick budget), then the
    // default budget.
    for budget in [0, lithium_sim::rules::fire::DEFAULT_BUDGET] {
        forest_fire(budget);
    }
}

fn forest_fire(budget: u16) {
    println!("fire budget {budget}");
    let g = lithium_gen::testutil::world_pipeline(1);
    let centre_m = Vec3::new(8.0, g.height_at(8.0, -12.0), -12.0);
    let centre = world_to_chunk(centre_m, 0);
    let mut w = generated_world(&g, UVec3::new(10, 5, 10), centre);
    let growth = Arc::new(TerrainGrowth::new(Arc::new(
        lithium_gen::testutil::world_pipeline(1),
    )));
    let names: Vec<&str> = lithium_sim::rules::BUILTIN_RULES
        .iter()
        .map(|(_, n)| *n)
        .collect();
    let file = lithium_sim::rules::RulesFile {
        fire: lithium_sim::rules::FireConfig { budget },
        ..example_rules()
    };
    let rules =
        lithium_sim::rules::builtins_with(&names, &w.materials, growth.clone(), &file).unwrap();
    let mut s = Simulation::with_rules(SimConfig::default(), &mut w, rules, growth, 2).unwrap();
    s.set_anchors(&[Anchor::new(centre_m.as_dvec3(), 48.0)]);
    light_copse(&g, &mut w, centre_m);
    println!(
        "ticks | awake (mean) | work | fire writes (sum) | leaf checks (sum) | leaf visits (sum) | queued (end) | prepare | compute | apply (water) | hash | total ms/tick"
    );
    let (mut total_compute, mut total_ms, mut total_writes) = (0f64, 0f64, 0u64);
    for block in 0..12 {
        let (mut awake, mut work, mut writes) = (0u64, 0u64, 0u64);
        let (mut checks, mut visits) = (0u64, 0u64);
        let (mut compute, mut total) = (0f64, 0f64);
        let mut parts = [0f64; 4];
        for _ in 0..100 {
            run(&mut w, &mut s, 1);
            let st = *s.stats();
            awake += st.awake_bricks as u64;
            work += st.work as u64;
            writes += st.writes as u64;
            let fs = s.foliage_stats();
            checks += fs.checks as u64;
            visits += fs.visited as u64;
            compute += st.compute_ms as f64;
            total += st.total_ms() as f64;
            parts[0] += st.prepare_ms as f64;
            parts[1] += st.apply_ms as f64;
            parts[2] += st.water_ms as f64;
            parts[3] += st.hash_ms as f64;
        }
        total_compute += compute;
        total_ms += total;
        total_writes += writes;
        println!(
            "{}-{} | {} | {} | {writes} | {checks} | {visits} | {} | {:.2} | {:.2} | {:.2} ({:.2}) | {:.2} | {:.2}",
            block * 100,
            block * 100 + 99,
            awake / 100,
            work / 100,
            w.foliage.checks().len(),
            parts[0] / 100.0,
            compute / 100.0,
            parts[1] / 100.0,
            parts[2] / 100.0,
            parts[3] / 100.0,
            total / 100.0
        );
    }
    println!(
        "1200 ticks: {total_writes} writes, compute {:.2} ms/tick, total {:.2} ms/tick, hash {:016x}",
        total_compute / 1200.0,
        total_ms / 1200.0,
        w.sim_hash
    );
}

#[test]
#[ignore]
fn burning_copse_cost() {
    let g = lithium_gen::testutil::world_pipeline(1);
    // The pine copse north of the origin.
    let centre_m = Vec3::new(8.0, g.height_at(8.0, -12.0), -12.0);
    let centre = world_to_chunk(centre_m, 0);
    println!(
        "threads | ticks measured | awake bricks (mean) | work | writes/tick | prepare | compute | apply | total ms/tick"
    );
    for threads in [1, 2, 4, 8] {
        let mut w = generated_world(&g, UVec3::new(10, 5, 10), centre);
        let growth = Arc::new(TerrainGrowth::new(Arc::new(
            lithium_gen::testutil::world_pipeline(1),
        )));
        let mut s = builtin_sim(SimConfig::default(), &mut w, growth, threads).unwrap();
        s.set_anchors(&[Anchor::new(centre_m.as_dvec3(), 48.0)]);
        light_copse(&g, &mut w, centre_m);
        let mut sum = [0f64; 4];
        let (mut n, mut awake, mut work, mut writes) = (0u32, 0u64, 0u64, 0u64);
        let mut peak = 0;
        for _ in 0..1200 {
            run(&mut w, &mut s, 1);
            let st = *s.stats();
            peak = peak.max(st.awake_bricks);
            if (9_000..=11_000).contains(&st.awake_bricks) {
                n += 1;
                awake += st.awake_bricks as u64;
                work += st.work as u64;
                writes += st.writes as u64;
                sum[0] += st.prepare_ms as f64;
                sum[1] += st.compute_ms as f64;
                sum[2] += st.apply_ms as f64;
                sum[3] += st.total_ms() as f64;
            }
        }
        let m = |x: f64| x / n.max(1) as f64;
        println!(
            "{threads} | {n} | {:.0} (peak {peak}) | {:.0} | {:.0} | {:.2} | {:.2} | {:.2} | {:.2}",
            m(awake as f64),
            m(work as f64),
            m(writes as f64),
            m(sum[0]),
            m(sum[1]),
            m(sum[2]),
            m(sum[3])
        );
        let _ = (IVec3::ZERO, DVec3::ZERO);
    }
}
