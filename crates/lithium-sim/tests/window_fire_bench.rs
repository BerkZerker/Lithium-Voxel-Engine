//! `cargo test --release -p lithium-sim --test window_fire_bench --
//! --ignored --nocapture --test-threads=1`: the tick of a fire burning
//! inside the level 0 window with every coarse level loaded (measuring
//! propagation cost without the GPU). Prints per-tick wall milliseconds
//! (p50, mean), the apply phase (where propagation runs) and the end state
//! hash, which must not differ between builds. `window_propagation_cost`
//! times `World::propagate_changed` alone over the same world's surface
//! bricks.
//! `ember_bed_tick_cost` runs a 30 x 30 m bed of embers a quarter metre
//! deep on the meadow around the oak, timing its ticks while it dims and
//! burns out (30-90k rule writes a tick) by phase; the burning oak's
//! foliage check runs every fifth tick. `BED_TRACE=1` prints every tick
//! over 5 ms.

mod common;

use std::sync::Arc;
use std::time::Instant;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::{
    Anchor, ChunkBase, ChunkRef, CommandKind, Edit, FixedEdit, PackedChunk, RecenterDelta, World,
};
use lithium_gen::GeneratedBase;
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

use common::*;

/// The meadow's chunk (its young oak): every window is centred on it.
const CENTRE: IVec3 = IVec3::new(-3, 1, -3);
/// Level 0 reaches 32 m around it in every direction, the coarse levels
/// further: the fire and the simulation's reach stay inside every window.
const DIMS: [UVec3; 4] = [
    UVec3::new(16, 16, 16),
    UVec3::new(16, 8, 16),
    UVec3::new(16, 6, 16),
    UVec3::new(16, 4, 16),
];
const RADIUS_M: u32 = 24;
const TICKS: usize = 300;
/// Simulation threads (`BENCH_THREADS` overrides: 1 is the steadiest on a
/// shared machine).
fn threads() -> usize {
    std::env::var("BENCH_THREADS")
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(4)
}
const ROUNDS: usize = 3;

fn centre_m() -> DVec3 {
    DVec3::new(-188.0, 68.0, -185.0) / 16.0
}

fn base() -> Arc<dyn ChunkBase> {
    Arc::new(GeneratedBase::new(Arc::new(meadow_generator(
        SimConfig::default().seed,
    ))))
}

/// Every window filled as the streamer fills it.
fn world() -> World {
    let levels = DIMS
        .iter()
        .map(|&dims| LevelConfig {
            dims,
            max_trace_distance: f32::INFINITY,
        })
        .collect();
    let mut w = lithium_gen::testutil::test_world(WorldConfig::from_levels(levels));
    let b = base();
    w.set_chunk_base(b.clone());
    let mut d = RecenterDelta::default();
    for li in 0..w.levels.len() {
        w.recenter_level(li, CENTRE >> li as i32, &mut d)
            .expect("recentre");
    }
    let mut p = PackedChunk::empty();
    for li in 0..w.levels.len() {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            if w.chunk_ref(li, c) != ChunkRef::UNLOADED {
                continue;
            }
            if li > 0 {
                assert!(w.derive_coarse_now(li, c).expect("derive"));
                continue;
            }
            b.base_chunk(0, c, &mut p);
            w.insert_packed(0, c, &p).expect("insert");
        }
    }
    w
}

/// The highest solid voxel of column (x, z) (voxels).
fn surface(w: &World, x: i32, z: i32) -> IVec3 {
    let top = (CENTRE.y + DIMS[0].y as i32 / 2) * 64;
    (top - 16 * 64..top)
        .rev()
        .map(|y| IVec3::new(x, y, z))
        .find(|&v| w.get_voxel(0, v) != 0)
        .expect("ground in the window")
}

/// An ember box 16 x 1.1 x 16 m on the meadow east of the oak (the
/// recipe's 24 m box, scaled to the window).
fn ignite(w: &mut World) {
    let c = (centre_m() * 16.0).as_ivec3() + IVec3::new(8 * 16, 0, 0);
    let g = surface(w, c.x, c.z);
    let ember = w.materials.id_of("ember").expect("ember");
    let lo = (g - IVec3::new(8 * 16, 8, 8 * 16)).as_dvec3() / 16.0;
    let e = Edit::Box {
        min: lo,
        max: lo + DVec3::new(16.0, 1.1, 16.0),
        material: ember,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("ignite");
}

fn simulation(w: &mut World) -> Simulation {
    let config = SimConfig::default();
    let growth = Arc::new(TerrainGrowth::new(Arc::new(meadow_generator(config.seed))));
    let mut s = builtin_sim(config, w, growth, threads()).expect("simulation");
    s.set_anchors(&[Anchor::new(centre_m(), RADIUS_M as f32)]);
    s
}

/// The process's CPU time so far (user + system, every thread), in ms:
/// steadier than wall time on a shared machine.
fn cpu_ms() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit(')').next().unwrap_or("");
    let f: Vec<f64> = after
        .split_whitespace()
        .skip(11)
        .take(2)
        .filter_map(|x| x.parse().ok())
        .collect();
    // Clock ticks of 10 ms (USER_HZ 100 on Linux).
    f.iter().sum::<f64>() * 10.0
}

fn p50(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
#[ignore]
fn window_fire_tick_cost() {
    println!(
        "round | ticks | changed bricks/tick | p50 ms | mean ms | apply mean ms | cpu ms/tick | state hash"
    );
    for round in 0..ROUNDS {
        let mut w = world();
        let mut s = simulation(&mut w);
        run(&mut w, &mut s, 2);
        ignite(&mut w);
        let mut wall = Vec::with_capacity(TICKS);
        let (mut apply, mut changed) = (0f64, 0u64);
        let spt = s.state().config().steps_per_tick();
        let cpu0 = cpu_ms();
        for _ in 0..TICKS {
            let t = Instant::now();
            s.tick(&mut w);
            wall.push(t.elapsed().as_secs_f64() * 1e3);
            w.clock.step += spt;
            apply += s.stats().apply_ms as f64;
            changed += s.stats().changed_bricks as u64;
        }
        let n = TICKS as f64;
        let cpu = (cpu_ms() - cpu0) / n;
        let mean = wall.iter().sum::<f64>() / n;
        println!(
            "{round} | {TICKS} | {:.0} | {:.3} | {:.3} | {:.3} | {cpu:.3} | {:016x}",
            changed as f64 / n,
            p50(&mut wall),
            mean,
            apply / n,
            w.state_hash()
        );
    }
}

#[test]
#[ignore]
fn window_propagation_cost() {
    let mut w = world();
    // One voxel above the ground in every column 8 voxels apart over the
    // middle 48 m: about 9k level 0 bricks, flipped between grass-free air
    // and ember and propagated in batches of 512.
    let c = (centre_m() * 16.0).as_ivec3();
    let mut voxels = Vec::new();
    for z in (-24 * 16..24 * 16).step_by(8) {
        for x in (-24 * 16..24 * 16).step_by(8) {
            voxels.push(surface(&w, c.x + x, c.z + z) + IVec3::Y);
        }
    }
    let ember = w.materials.id_of("ember").expect("ember");
    println!("round | bricks | batches | p50 ms/batch | mean ms/batch | total ms | state hash");
    for round in 0..ROUNDS * 2 {
        let mut times = Vec::new();
        let mut bricks = 0;
        for (i, batch) in voxels.chunks(512).enumerate() {
            let m = if (round + i) % 2 == 0 { ember } else { 0 };
            let mut changed: Vec<IVec3> = Vec::with_capacity(batch.len());
            for &v in batch {
                if w.set_voxel(0, v, m).expect("set") {
                    changed.push(v >> 3);
                }
            }
            changed.sort_unstable_by_key(|v| (v.z, v.y, v.x));
            changed.dedup();
            bricks += changed.len();
            let t = Instant::now();
            w.propagate_changed(changed).expect("propagate");
            times.push(t.elapsed().as_secs_f64() * 1e3);
        }
        let total: f64 = times.iter().sum();
        let n = times.len();
        println!(
            "{round} | {bricks} | {n} | {:.3} | {:.3} | {total:.2} | {:016x}",
            p50(&mut times),
            total / n as f64,
            w.state_hash()
        );
    }
}

/// [`simulation`] with the tests' reactions and heat field (the pack's
/// fire has both: the bed's heat is a share of its tick).
fn bed_simulation(w: &mut World) -> Simulation {
    let config = SimConfig::default();
    let growth = Arc::new(TerrainGrowth::new(Arc::new(meadow_generator(config.seed))));
    let file = default_reactions();
    let mut rules = builtin_rules(&w.materials, growth.clone()).expect("rules");
    if let Some(r) = file.rule(&w.materials).expect("reaction rows") {
        rules.register(r).expect("register");
    }
    let mut s = Simulation::with_rules(config, w, rules, growth, threads()).expect("simulation");
    s.set_heat(file.heat_field(&w.materials).expect("heat field"));
    s.set_anchors(&[Anchor::new(centre_m(), RADIUS_M as f32)]);
    s
}

/// Ember bed benchmark fixture: embers 30 x 30 x 0.25 m on the ground at the centre.
fn bed(w: &mut World) {
    let c = (centre_m() * 16.0).as_ivec3();
    let g = surface(w, c.x, c.z);
    let ember = w.materials.id_of("ember").expect("ember");
    let lo = (g + IVec3::new(-15 * 16, 1, -15 * 16)).as_dvec3() / 16.0;
    let e = Edit::Box {
        min: lo,
        max: lo + DVec3::new(30.0, 0.25, 30.0),
        material: ember,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .expect("bed");
}

#[test]
#[ignore]
fn ember_bed_tick_cost() {
    const BED_TICKS: usize = 120;
    let trace = std::env::var("BED_TRACE").is_ok();
    println!(
        "round | bed ticks | p50 ms | max ms | over 10 ms | prepare | compute | apply | water | hash | foliage rounds p50 / max ms | first tick ms | state hash"
    );
    for round in 0..ROUNDS {
        let mut w = world();
        let mut s = bed_simulation(&mut w);
        run(&mut w, &mut s, 2);
        bed(&mut w);
        let spt = s.state().config().steps_per_tick();
        // The bed's ticks (ms and phases), the foliage rounds' ticks (ms).
        let (mut bed_ticks, mut rounds) = (Vec::new(), Vec::new());
        let mut first = 0.0;
        for i in 0..BED_TICKS {
            let t = Instant::now();
            s.tick(&mut w);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            w.clock.step += spt;
            let st = s.stats();
            let foliage = s.foliage_stats();
            if trace && ms > 5.0 {
                println!(
                    "tick {i}: {ms:.2} ms, prepare {:.2} compute {:.2} apply {:.2} water {:.2} hash {:.2}, {} writes, {} bricks, {foliage:?}",
                    st.prepare_ms,
                    st.compute_ms,
                    st.apply_ms,
                    st.water_ms,
                    st.hash_ms,
                    st.writes,
                    st.changed_bricks,
                );
            }
            if i == 0 {
                first = ms;
            } else if foliage.checks > 0 {
                rounds.push(ms);
            } else if st.writes > 10_000 {
                bed_ticks.push([
                    ms,
                    st.prepare_ms as f64,
                    st.compute_ms as f64,
                    st.apply_ms as f64,
                    st.water_ms as f64,
                    st.hash_ms as f64,
                ]);
            }
        }
        let col = |k: usize| p50(&mut bed_ticks.iter().map(|t| t[k]).collect::<Vec<_>>());
        let max = bed_ticks.iter().map(|t| t[0]).fold(0.0, f64::max);
        let over = bed_ticks.iter().filter(|t| t[0] > 10.0).count();
        let round_max = rounds.iter().copied().fold(0.0, f64::max);
        println!(
            "{round} | {} | {:.2} | {max:.2} | {over} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.1} / {round_max:.1} | {first:.1} | {:016x}",
            bed_ticks.len(),
            col(0),
            col(1),
            col(2),
            col(3),
            col(4),
            col(5),
            p50(&mut rounds),
            w.state_hash()
        );
    }
}
