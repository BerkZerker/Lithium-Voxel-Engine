//! `--water-trace` (the water core's, the only one): run `--simulate` a
//! clock step at a time and print once per world second the columns (awake
//! tiles, wet spans, the water they move in voxels), the fall streams, the
//! bodies, the substeps per water step and the water's milliseconds per
//! tick (mean and slowest), then the slowest ticks by stage, when the water
//! came to rest (no awake tile, no stream, no held water waiting), the
//! session update per 60 Hz frame, the simulation tick, its rules and the
//! state hash, and exit without a GPU. `LITHIUM_TRACE_BLOCKS` lists the
//! spans that keep the columns awake each second, `LITHIUM_TRACE_BODIES`
//! the bodies' volume, the ledger, the bodies whose volume moved most and
//! every 100 s the water balance; `LITHIUM_TRACE_FRAME_MS=16.7` paces the
//! frames (two clock steps each) to that period, sleeping out what the
//! session update left, as a 60 Hz frame would.
//! `LITHIUM_TRACE_BOX=x0,y0,z0,x1,y1,z1` (metres) prints each second the
//! wet voxels in that box (still or moving) and the lowest and highest wet
//! layer there, and once at the start the ground under the box's middle row
//! along x (where water goes).

use std::collections::BTreeMap;

use anyhow::Result;
use glam::{DVec3, IVec3};
use lithium_core::clock::{STEPS_PER_SECOND, steps_from_seconds};
use lithium_sim::water::FILL;
use lithium_sim::water::core::CoreStats;

use crate::scene::Scene;
use crate::timed_edits::TimedRunner;

/// Loud spans listed a second with `LITHIUM_TRACE_BLOCKS`.
const LOUD_LINES: usize = 8;
/// Bodies listed a second with `LITHIUM_TRACE_BODIES`.
const BODY_LINES: usize = 6;

/// `LITHIUM_TRACE_BOX`'s box in level 0 voxels (`lo..hi`), if set.
fn trace_box() -> Option<(IVec3, IVec3)> {
    let s = std::env::var("LITHIUM_TRACE_BOX").ok()?;
    let n: Vec<f64> = s.split(',').filter_map(|p| p.trim().parse().ok()).collect();
    let [x0, y0, z0, x1, y1, z1] = n[..] else {
        log::warn!("LITHIUM_TRACE_BOX: expected x0,y0,z0,x1,y1,z1 (metres), got {s:?}");
        return None;
    };
    let v = |x: f64, y: f64, z: f64| (DVec3::new(x, y, z) * 16.0).floor().as_ivec3();
    let (a, b) = (v(x0, y0, z0), v(x1, y1, z1));
    Some((a.min(b), a.max(b)))
}

/// Wet voxels in `lo..hi` and the lowest and highest wet layer (metres).
fn box_line(
    scene: &Scene,
    core: &lithium_sim::water::core::WaterCore,
    (lo, hi): (IVec3, IVec3),
) -> String {
    let water = scene.world.materials.id_of("water");
    let (mut n, mut ys) = (0u64, None::<(i32, i32)>);
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                if Some(scene.world.get_voxel(0, v)) == water || core.is_moving(v) {
                    n += 1;
                    ys = Some(ys.map_or((y, y), |(a, b)| (a.min(y), b.max(y))));
                }
            }
        }
    }
    let m = |y: i32| y as f64 / 16.0;
    match ys {
        Some((a, b)) => format!("box: {n} wet voxels, layers {:.3} to {:.3} m", m(a), m(b)),
        None => "box: dry".into(),
    }
}

/// The ground (highest solid voxel) under the box's middle row, every
/// metre along x.
fn print_profile(scene: &Scene, (lo, hi): (IVec3, IVec3)) {
    let z = (lo.z + hi.z) / 2;
    let mut line = String::new();
    for x in (lo.x..hi.x).step_by(16) {
        let top = (lo.y..hi.y).rev().find(|&y| {
            scene
                .world
                .materials
                .solid(scene.world.get_voxel(0, IVec3::new(x, y, z)))
        });
        line.push_str(&format!(
            " {:.1}:{}",
            x as f64 / 16.0,
            top.map_or("-".into(), |y| format!("{:.2}", (y + 1) as f64 / 16.0))
        ));
    }
    println!(
        "ground along x at z {:.2} (x:top m):{line}",
        z as f64 / 16.0
    );
}

/// One world second's sums.
#[derive(Default)]
struct Second {
    ms: f64,
    max: f32,
    ticks: u32,
    steps: u32,
    substeps: u32,
    snapped: u32,
    woken: u32,
    refreshed: u32,
}

/// The bodies' line of a world second (`LITHIUM_TRACE_BODIES`): the
/// finite bodies' volume, those with outlets, the ledger and the bodies
/// whose volume moved most since the last second (`last`: id to volume).
fn print_bodies(core: &lithium_sim::water::core::WaterCore, last: &mut BTreeMap<u32, i64>) {
    let f = FILL as f64;
    let (mut finite, mut with_outlets) = (0i64, 0usize);
    let mut moved: Vec<(i64, u32)> = Vec::new();
    let mut now = BTreeMap::new();
    for b in core.bodies().filter(|b| !b.is_infinite()) {
        finite += b.volume();
        with_outlets += usize::from(b.outlet_count() > 0);
        let before = last.get(&b.id()).copied().unwrap_or(0);
        moved.push(((b.volume() - before).abs(), b.id()));
        now.insert(b.id(), b.volume());
    }
    *last = now;
    let l = core.ledger();
    println!(
        "        bodies: {:.1} voxels finite, {with_outlets} with outlets; ledger films evaporated {:.1}, sea {:.1}, basins {:.1}, displaced {:.1}",
        finite as f64 / f,
        l.evaporated as f64 / f,
        l.sea as f64 / f,
        l.basins as f64 / f,
        l.displaced as f64 / f,
    );
    moved.sort_by_key(|m| (std::cmp::Reverse(m.0), m.1));
    for (d, id) in moved.into_iter().take(BODY_LINES).filter(|m| m.0 > 0) {
        let Some(b) = core.body(id) else { continue };
        let lowest = b.outlets().iter().map(|o| o.open.y).min();
        println!(
            "        body {id}: {:.1} voxels ({d:+.1} moved), level {:.3}, {} voxels written, cap {:?}, excess {:.1}, {} outlets (lowest open y {lowest:?}), first {:?}",
            b.volume() as f64 / f,
            b.level() as f64 / f,
            b.voxels(),
            b.cap(),
            b.excess() as f64 / f,
            b.outlet_count(),
            b.outlets().first().map(|o| (o.cell, o.open, o.head)),
            d = d as f64 / f,
        );
    }
}

/// Run `secs` of the session on `scene` with the timed edits of
/// `timed`, printing the core's water each world second (see the
/// module docs).
pub(crate) fn run(scene: &mut Scene, secs: f32, timed: &mut TimedRunner) -> Result<()> {
    let steps = steps_from_seconds(secs);
    let per_second = STEPS_PER_SECOND as u64;
    println!(
        "water trace: {secs} s; per world second: awake tiles, wet spans, moving water (voxels), streams, bodies, substeps per water step, water ms per tick (mean, slowest)"
    );
    let detail = std::env::var_os("LITHIUM_TRACE_BLOCKS").is_some();
    let bodies = std::env::var_os("LITHIUM_TRACE_BODIES").is_some();
    let mut last_volumes = std::collections::BTreeMap::new();
    let watch = trace_box();
    if let Some(b) = watch {
        print_profile(scene, b);
    }
    let period = std::env::var("LITHIUM_TRACE_FRAME_MS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .map(|ms| std::time::Duration::from_secs_f64(ms / 1000.0));
    let mut frame_start = std::time::Instant::now();
    let (mut frames, mut frame_ms) = (Vec::new(), 0f32);
    let (mut sim_ms, mut rules_ms, mut hash_ms) = (Vec::new(), Vec::new(), Vec::new());
    // Every tick's water ms, when, and the core's stats: the slowest are
    // printed with their stages.
    let mut worst: Vec<(f32, f64, CoreStats)> = Vec::new();
    let mut sec = Second::default();
    let (mut last_tick, mut total_ms) = (None, 0f64);
    let (mut rest_at, mut seen) = (None::<f64>, false);
    for i in 1..=steps {
        timed.update(&mut scene.world, &scene.session)?;
        let t0 = std::time::Instant::now();
        scene.session.advance(&mut scene.world, 1);
        frame_ms += t0.elapsed().as_secs_f32() * 1000.0;
        if i % 2 == 0 {
            frames.push(std::mem::take(&mut frame_ms));
            if let Some(d) = period {
                std::thread::sleep(d.saturating_sub(frame_start.elapsed()));
            }
            frame_start = std::time::Instant::now();
        }
        let Some(sim) = crate::sim::simulation(scene) else {
            continue;
        };
        let core = sim.water().core();
        let st = *core.stats();
        let now = i as f64 / per_second as f64;
        let tick = sim.stats().tick;
        if last_tick != Some(tick) {
            last_tick = Some(tick);
            let s = sim.stats();
            sim_ms.push(s.total_ms());
            rules_ms.push(s.prepare_ms + s.compute_ms);
            hash_ms.push(s.hash_ms);
            sec.ms += st.tick_ms as f64;
            sec.max = sec.max.max(st.tick_ms);
            sec.ticks += 1;
            sec.steps += st.columns.steps;
            sec.substeps += st.columns.substeps;
            sec.snapped += st.columns.snapped;
            sec.woken += st.columns.woken;
            sec.refreshed += st.refreshed;
            total_ms += st.tick_ms as f64;
            worst.push((st.tick_ms, now, st));
        }
        let resting = core.is_at_rest();
        seen |= !resting;
        match (resting, rest_at) {
            (true, None) if seen => rest_at = Some(now),
            (false, Some(_)) => rest_at = None,
            _ => {}
        }
        if i % per_second as u32 == 0 {
            println!(
                "  {:>4} s: {:>5} tiles, {:>6} spans, {:>9.1} voxels moving, {:>4} streams, {:>5} bodies, {:.2} substeps/step, {:.2} ms (slowest {:.2})",
                i as u64 / per_second,
                st.awake_tiles,
                st.columns.wet_spans,
                core.column_fill() as f64 / FILL as f64,
                st.streams,
                st.bodies,
                sec.substeps as f64 / sec.steps.max(1) as f64,
                sec.ms / sec.ticks.max(1) as f64,
                sec.max
            );
            if let Some(b) = watch {
                println!("        {}", box_line(scene, core, b));
            }
            if bodies {
                print_bodies(core, &mut last_volumes);
                let second = i as u64 / per_second;
                if second.is_multiple_of(100) || second <= 3 || i == steps {
                    let held = held(&scene.world, sim);
                    let ledger = core.ledger().total();
                    println!(
                        "        balance: held {:.1} + ledger {:.1} = {:.1} voxels (the window's loose water, the core's fill)",
                        held as f64 / FILL as f64,
                        ledger as f64 / FILL as f64,
                        (held + ledger) as f64 / FILL as f64
                    );
                }
                println!(
                    "        {} snapped, {} woken, {} refreshed this second; {} ready, {} asleep",
                    sec.snapped, sec.woken, sec.refreshed, st.columns.ready, st.columns.asleep
                );
            }
            if std::env::var_os("LITHIUM_TRACE_STREAMS").is_some() {
                for (lip, dir, fill, steps, at) in core.streams() {
                    let near = |v: glam::IVec3| core.body_at(v).map(|b| b.id());
                    println!(
                        "        stream {lip} dir {dir}: {:.2} in flight, {steps} steps, lands {at:?}; body at lip {:?} below {:?} landing {:?}; material at lip {}, behind {}",
                        fill as f64 / FILL as f64,
                        near(lip),
                        near(lip - glam::IVec3::Y),
                        at.and_then(near),
                        scene.world.get_voxel(0, lip),
                        scene.world.get_voxel(
                            0,
                            lip - [
                                glam::IVec3::X,
                                glam::IVec3::NEG_X,
                                glam::IVec3::Z,
                                glam::IVec3::NEG_Z,
                                glam::IVec3::NEG_Y
                            ][dir.min(4) as usize]
                        ),
                    );
                }
            }
            if detail {
                let (n, lines) = core.loud_spans(LOUD_LINES);
                println!("        {n} spans not yet quiet");
                for l in lines {
                    println!("        {l}");
                }
            }
            sec = Second::default();
        }
    }
    worst.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (ms, at, st) in worst.iter().take(5) {
        let g = &st.stages;
        println!(
            "  slow tick {ms:.1} ms at {at:.2} s: bodies {:.1}, intake {:.1}, rebuild {:.1}, links {:.1}, layout {:.1}, copy {:.1}, solve {:.1}, upkeep {:.1}, snap {:.1}, flow {:.1}; {} tiles, {} substeps, {} bodies refreshed, {} arcs traced",
            g.bodies,
            g.intake,
            g.rebuild,
            g.links,
            g.layout,
            g.copy,
            g.solve,
            g.upkeep,
            g.snap,
            g.flow,
            st.awake_tiles,
            st.columns.substeps,
            st.refreshed,
            st.traced
        );
    }
    match rest_at {
        Some(t) => println!("water at rest from {t:.2} s"),
        None if seen => println!("water still moving at the end"),
        None => println!("no water moved"),
    }
    let line = |v: Vec<f32>| {
        let (m, p50, p99, max) = crate::water_bench::summary(v);
        format!("mean {m:.2}, p50 {p50:.2}, p99 {p99:.2}, max {max:.2}")
    };
    println!("session update ms per frame: {}", line(frames));
    println!("simulation tick ms: {}", line(sim_ms));
    println!("  rules (prepare + compute) ms: {}", line(rules_ms));
    println!("  state hash ms: {}", line(hash_ms));
    println!(
        "water ms over the run: {total_ms:.1}; state hash at step {}: {:#018x}",
        scene.world.clock.step,
        scene.world.state_hash()
    );
    Ok(())
}

/// The water the world holds: still water in the window (full voxels), and
/// the core's fill (bodies' balances, columns, streams). With the ledger it
/// must not change.
fn held(world: &lithium_core::World, sim: &lithium_sim::Simulation) -> i64 {
    use lithium_core::refs::BrickRefKind;
    let w = sim.water();
    let liquid = w.liquid();
    let mut q = w.core().fill();
    if liquid == 0 {
        return q;
    }
    for c in world.levels[0].window_coords() {
        for b in 0..512usize {
            let r = world.brick_ref(0, c, b);
            let base = c * 64 + IVec3::new(b as i32 & 7, (b as i32 >> 3) & 7, b as i32 >> 6) * 8;
            let voxels = match r.kind() {
                BrickRefKind::Uniform(m) if m == liquid => None,
                BrickRefKind::Pool(_) => Some(world.expand_brick(r)),
                _ => continue,
            };
            for i in 0..512usize {
                if voxels.as_ref().is_some_and(|v| v.voxels[i] != liquid) {
                    continue;
                }
                let v = base + IVec3::new(i as i32 & 7, (i as i32 >> 3) & 7, i as i32 >> 6);
                if !w.is_owned(v) {
                    q += FILL as i64;
                }
            }
        }
    }
    q
}
