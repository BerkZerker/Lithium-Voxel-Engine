//! The water's share of an offscreen `--bench --live-sim` run: per tick,
//! the water core's [`CoreStats`] (the tick's stages, awake tiles, bodies,
//! streams, substeps) and the simulation tick's parts (rules prepare,
//! compute, apply, state hash); per frame, the wall time of the session
//! update that ran them and the object physics' share of it.
//! Printed after the GPU table.

use lithium_core::object::physics::PhysicsReport;
use lithium_sim::Simulation;
use lithium_sim::water::core::CoreStats;

/// One column of the core's [`CoreStats`] as a float.
type CoreColumn = fn(&CoreStats) -> f32;

/// One column of the simulation tick's [`lithium_sim::SimStats`].
type SimColumn = fn(&lithium_sim::SimStats) -> f32;

/// The water's timings of a run (see the module docs).
#[derive(Debug, Default)]
pub(crate) struct WaterBench {
    last_tick: Option<u64>,
    /// The core's stats per tick.
    core: Vec<CoreStats>,
    /// The simulation tick's parts per tick (rules and state hash).
    sim: Vec<lithium_sim::SimStats>,
    /// Session update wall ms per measured frame.
    frames: Vec<f32>,
    /// The moving water's presentation wall ms per measured frame.
    present: Vec<f32>,
    threads: usize,
    /// Upload bytes per frame (moving water voxels, spray).
    uploads: Vec<(u64, u64)>,
    /// Object physics per frame: the physics steps' ms and awake objects.
    physics: Vec<(f32, u32)>,
}

pub(crate) fn summary(mut v: Vec<f32>) -> (f32, f32, f32, f32) {
    if v.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    v.sort_by(f32::total_cmp);
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    let at = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
    (mean, at(0.5), at(0.99), v[v.len() - 1])
}

impl WaterBench {
    /// Note one measured frame: the session update took `update_ms`;
    /// the renderer uploaded `upload` bytes of water.
    pub(crate) fn frame(
        &mut self,
        sim: Option<&Simulation>,
        update_ms: f32,
        upload: (u64, u64),
        physics: &PhysicsReport,
    ) {
        let Some(sim) = sim else {
            return;
        };
        self.physics.push((physics.objects_ms, physics.awake));
        self.threads = sim.threads();
        self.frames.push(update_ms);
        self.present.push(sim.water().present_ms());
        self.uploads.push(upload);
        let t = sim.stats().tick;
        if self.last_tick != Some(t) {
            self.last_tick = Some(t);
            self.core.push(*sim.water().core().stats());
            self.sim.push(*sim.stats());
        }
    }

    /// Print the summary (nothing without frames).
    pub(crate) fn print(&self) {
        if self.frames.is_empty() || self.core.is_empty() {
            return;
        }
        let n = self.frames.len() as f32;
        let present: f32 = self.present.iter().sum();
        self.print_core(n, present);
        self.print_rest(n);
    }

    /// The core's rows.
    fn print_core(&self, n: f32, present: f32) {
        let col = |f: CoreColumn| summary(self.core.iter().map(f).collect());
        let water: f32 = self.core.iter().map(|s| s.tick_ms).sum::<f32>() + present;
        println!(
            "water: {} ticks over {} frames on {} sim threads; water wall {:.2} ms per frame (of which presentation {:.2})",
            self.core.len(),
            self.frames.len(),
            self.threads,
            water / n,
            present / n
        );
        println!("  water ms per tick          mean       p50       p99       max");
        let rows: [(&str, CoreColumn); 62] = [
            ("tick", |s| s.tick_ms),
            ("  bodies", |s| s.stages.bodies),
            ("    leave", |s| s.body.leave_ms),
            ("      window moved", |s| s.body.window_ms),
            ("      let go: masks", |s| s.body.let_go_owned_ms),
            ("        index", |s| s.body.let_go_index_ms),
            ("        brick lists", |s| s.body.let_go_list_ms),
            ("        columns", |s| s.body.let_go_cols_ms),
            ("    scan", |s| s.body.scan_ms),
            ("      front", |s| s.body.front_ms),
            ("      read", |s| s.body.read_ms),
            ("      read work", |s| s.body.call_ms),
            ("      slowest read", |s| s.body.call_max_ms),
            ("    book", |s| s.body.book_ms),
            ("    join", |s| s.body.join_ms),
            ("    discover", |s| s.body.discover_ms),
            ("      flood", |s| s.body.flood_ms),
            ("      sea joins", |s| s.body.sea_ms),
            ("        index", |s| s.body.sea_index_ms),
            ("        frontier", |s| s.body.sea_frontier_ms),
            ("      stop list", |s| s.body.stop_ms),
            ("      sight order", |s| s.body.sight_ms),
            ("        walk", |s| s.body.order_walk_ms),
            ("        select", |s| s.body.order_select_ms),
            ("      seeds", |s| s.body.seed_ms),
            ("      reached", |s| s.body.reached_ms),
            ("      handed on", |s| {
                s.body.held_back_ms + s.body.to_refresh_ms + s.body.to_columns_ms + s.body.forgot_ms
            }),
            ("      merge", |s| s.body.merge_ms),
            ("      make", |s| s.body.make_ms),
            ("    refresh", |s| s.body.refresh_ms),
            ("  intake", |s| s.stages.intake),
            ("  rebuild", |s| s.stages.rebuild),
            ("  links", |s| s.stages.links),
            ("  layout", |s| s.stages.layout),
            ("  copy", |s| s.stages.copy),
            ("  solve", |s| s.stages.solve),
            ("  upkeep", |s| s.stages.upkeep),
            ("  snap", |s| s.stages.snap),
            ("  flow", |s| s.stages.flow),
            ("awake tiles", |s| s.awake_tiles as f32),
            ("bodies", |s| s.bodies as f32),
            ("streams", |s| s.streams as f32),
            ("substeps", |s| s.columns.substeps as f32),
            ("bodies refreshed", |s| s.refreshed as f32),
            ("take-in chunks read", |s| s.body.chunks_read as f32),
            ("bricks flooded", |s| s.body.bricks_flooded as f32),
            ("  read from the world", |s| s.body.flood_reads as f32),
            ("    of mixed bricks", |s| s.body.flood_mixed as f32),
            ("    their reads ms", |s| s.body.flood_read_ms),
            ("  queue pops", |s| s.body.flood_pops as f32),
            ("    reaching nothing", |s| s.body.flood_idle as f32),
            ("  fill passes", |s| s.body.flood_passes as f32),
            ("  eligibility ms", |s| s.body.flood_eligible_ms),
            ("  reached built ms", |s| s.body.flood_out_ms),
            ("floods' maps grown", |s| s.body.map_grown as f32),
            ("floods' queues grown", |s| s.body.queue_grown as f32),
            ("floods' kept MB", |s| s.body.kept_mb),
            ("readers' caches MB", |s| s.body.mask_maps_mb),
            ("loose bricks", |s| s.body.loose_bricks as f32),
            ("bricks held back", |s| s.body.held_bricks as f32),
            ("bricks joined", |s| s.body.bricks_joined as f32),
            ("floods started again", |s| s.body.restarts as f32),
        ];
        for (name, f) in rows {
            let (m, p50, p99, max) = col(f);
            println!("    {name:<22}{m:>8.2}  {p50:>8.2}  {p99:>8.2}  {max:>8.2}");
        }
    }

    /// The simulation tick's rows, the session update, the object physics
    /// and the water uploads.
    fn print_rest(&self, n: f32) {
        println!("  simulation ms per tick     mean       p50       p99       max");
        let sim_rows: [(&str, SimColumn); 5] = [
            ("tick", |s| s.total_ms()),
            ("  prepare", |s| s.prepare_ms),
            ("  compute", |s| s.compute_ms),
            ("  apply (with water)", |s| s.apply_ms),
            ("  state hash", |s| s.hash_ms),
        ];
        for (name, f) in sim_rows {
            let (m, p50, p99, max) = summary(self.sim.iter().map(f).collect());
            println!("    {name:<22}{m:>8.2}  {p50:>8.2}  {p99:>8.2}  {max:>8.2}");
        }
        let (m, p50, p99, max) = summary(self.frames.clone());
        println!(
            "  session update ms per frame: mean {m:.2}, p50 {p50:.2}, p99 {p99:.2}, max {max:.2}"
        );
        let (m, p50, p99, max) = summary(self.physics.iter().map(|p| p.0).collect());
        let awake = self.physics.iter().map(|p| p.1 as f32).sum::<f32>() / n;
        println!(
            "  object physics ms per frame: mean {m:.2}, p50 {p50:.2}, p99 {p99:.2}, max {max:.2} ({awake:.1} objects awake, mean)"
        );
        let (d, s) = self
            .uploads
            .iter()
            .fold((0u64, 0u64), |a, u| (a.0 + u.0, a.1 + u.1));
        println!(
            "  water upload per frame: voxels {:.1} KB, spray {:.1} KB (mean)",
            d as f64 / n as f64 / 1024.0,
            s as f64 / n as f64 / 1024.0
        );
    }
}
