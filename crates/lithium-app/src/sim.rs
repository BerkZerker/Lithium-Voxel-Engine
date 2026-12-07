//! The tick simulation in the app (`docs/systems/simulation.md`):
//! installing `lithium_sim::Simulation` into the scene's session (it then
//! ticks inside `Session::update`, between streaming and the upload),
//! anchoring it at the camera, the overlay line, the ignite item, and what
//! saves carry of it.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use clap::Args;

use lithium_core::work::PoolConfig;
use lithium_core::{Anchor, Edit, SimSave};
use lithium_sim::{SimConfig, Simulation};

use crate::editing::EditTool;
use crate::scene::Scene;

/// Tick simulation flags (flattened into `RenderArgs`).
#[derive(Debug, Clone, Args)]
pub struct SimArgs {
    /// Run without the tick simulation: no fire, grass spreading or
    /// damage healing (benchmarks; the world stays as edited).
    #[arg(long)]
    pub no_sim: bool,
    /// Simulation ticks per simulated second (a world setting saves keep;
    /// must divide the clock's 120 steps per second).
    #[arg(long, default_value_t = lithium_sim::DEFAULT_TPS, value_parser = parse_tps)]
    pub sim_tps: u32,
    /// Worker threads of each tier of the engine's work pool (a machine
    /// setting: results do not depend on it; `--sim-threads 1` checks
    /// that). Default: physical cores less two (at least one) for the front
    /// tier (the world's steps and ticks), logical cores less two for the
    /// back tier (water steps, terrain, background; the streaming workers'
    /// count).
    #[arg(long)]
    pub sim_threads: Option<usize>,
}

impl SimArgs {
    /// The engine's work pool for this machine (`lithium_core::work`):
    /// `--sim-threads` or the defaults above.
    pub(crate) fn pool_config(&self) -> PoolConfig {
        let front = physical_cores().saturating_sub(2).max(1);
        PoolConfig {
            front_threads: self.sim_threads.unwrap_or(front),
            back_threads: self.sim_threads.unwrap_or(0),
            ..PoolConfig::default()
        }
    }
}

/// Start the engine's work pool with `args`' sizes; a second scene in
/// the same process (a new world, tests) keeps the running one.
pub(crate) fn start_work_pool(args: &SimArgs) {
    if let Err(e) = lithium_core::work::configure(args.pool_config()) {
        log::debug!("{e}: kept");
    }
}

/// Physical CPU cores (logical ones on machines without SMT; on Linux the
/// distinct (package, core) pairs of `/proc/cpuinfo`).
pub(crate) fn physical_cores() -> usize {
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/proc/cpuinfo") {
            let mut cores = std::collections::BTreeSet::new();
            let mut package = 0;
            for line in text.lines() {
                let mut kv = line.splitn(2, ':').map(str::trim);
                match (kv.next(), kv.next()) {
                    (Some("physical id"), Some(v)) => package = v.parse().unwrap_or(0),
                    (Some("core id"), Some(v)) => {
                        cores.insert((package, v.parse::<u32>().unwrap_or(0)));
                    }
                    _ => {}
                }
            }
            if !cores.is_empty() {
                return cores.len().min(logical);
            }
        }
    }
    logical
}

fn parse_tps(s: &str) -> Result<u32, String> {
    let v: u32 = s.parse().map_err(|e| format!("{e}"))?;
    if SimConfig::tps_valid(v) {
        Ok(v)
    } else {
        Err(format!("{v} does not divide 120 (try 10, 20, 30, 40, 60)"))
    }
}

/// Radius of the ember ball the ignite key places (metres): a few voxels.
const IGNITE_RADIUS: f32 = 0.15;

/// Install a simulation for the scene's world and generator (replacing
/// any), with `tps` ticks per second, unless the scene runs `--no-sim`.
pub(crate) fn install(scene: &mut Scene, tps: u32) -> Result<()> {
    if scene.sim_args.no_sim {
        scene.session.ticks = None;
        return Ok(());
    }
    let config = SimConfig {
        seed: scene.seed,
        tps,
        water: scene.water_args.apply(scene.pack.rules.water)?,
        ..Default::default()
    };
    let growth: Arc<dyn lithium_sim::GrowthSource> =
        Arc::new(scene.pack.growth(scene.generator.clone()));
    let rules = scene.pack.rules(growth.clone())?;
    let sim = Simulation::with_rules(
        config,
        &mut scene.world,
        rules,
        growth,
        // The engine's work pool (sized by `--sim-threads` at startup).
        0,
    )
    .context("starting the tick simulation")?;
    let mut sim = sim;
    scene.water_args.check_core(&mut sim)?;
    sim.set_heat(scene.pack.heat_field()?);
    scene.session.ticks = Some(Box::new(sim));
    set_anchors(scene);
    Ok(())
}

/// The radius the scene's anchors carry, metres: how far around the
/// camera a replay waits for the terrain to load before it applies the
/// commands there (`World::level0_loaded_around`). The simulation runs
/// in the loaded level 0 window, whatever the radius.
pub(crate) const ANCHOR_RADIUS_M: f32 = 48.0;

/// The scene's simulation, if it runs one.
pub(crate) fn simulation(scene: &Scene) -> Option<&Simulation> {
    scene.session.ticks_as()
}

/// The scene's simulation, mutable.
pub(crate) fn simulation_mut(scene: &mut Scene) -> Option<&mut Simulation> {
    scene.session.ticks_as_mut()
}

/// Anchor the simulation at the camera (the camera is the one anchor of a
/// single-player session).
pub(crate) fn set_anchors(scene: &mut Scene) {
    let pos = scene.camera.position;
    if let Some(s) = simulation_mut(scene) {
        s.set_anchors(&[Anchor::new(pos, ANCHOR_RADIUS_M)]);
    }
}

/// The overlay's simulation line: awake bricks, ticks this frame and
/// their milliseconds.
pub(crate) fn overlay_line(scene: &Scene) -> String {
    let Some(s) = simulation(scene) else {
        return "sim: off (--no-sim)".into();
    };
    let (ticks, ms) = scene.session.last_frame_ticks;
    let st = s.stats();
    let cs = s.water().core().stats();
    format!(
        "sim: {} awake bricks, {} pending, {ticks} ticks/frame, {ms:.2} ms (I ignite)\n\
         water: {} bodies, {} awake tiles, {} streams, {} substeps in {} steps, {:.2} ms tick",
        st.awake_bricks,
        st.pending,
        cs.bodies,
        cs.awake_tiles,
        cs.streams,
        cs.columns.substeps,
        cs.columns.steps,
        cs.tick_ms
    )
}

/// The simulation's water counts for the performance overlay: the core's
/// bodies, awake tiles and streams (`None` without the simulation).
pub(crate) fn water_count(scene: &Scene) -> Option<crate::hud::WaterCount> {
    let c = simulation(scene)?.water().core().stats();
    Some(crate::hud::WaterCount {
        bodies: c.bodies,
        tiles: c.awake_tiles,
        streams: c.streams,
    })
}

/// What a save keeps of the simulation (its moving water settled
/// first, `Simulation::save_data`).
pub(crate) fn save_data(scene: &mut Scene) -> Option<SimSave> {
    let (session, world) = (&mut scene.session, &mut scene.world);
    session
        .ticks_as_mut::<Simulation>()
        .map(|s| s.save_data(world))
}

/// The rule table saves map rule ids through: the running simulation's,
/// or the content pack's without a simulation.
pub(crate) fn rule_table(scene: &Scene) -> Result<Vec<(u16, String)>> {
    match simulation(scene) {
        Some(s) => Ok(s.rule_table()),
        None => {
            let growth = Arc::new(scene.pack.growth(scene.generator.clone()));
            Ok(scene.pack.rules(growth)?.table())
        }
    }
}

/// After a load replaced the world: a fresh simulation for the (maybe
/// new) seed and the save's tick rate, continuing the save's hash.
pub(crate) fn after_load(
    scene: &mut Scene,
    tps: Option<u32>,
    hash: u64,
    water: &lithium_core::WaterRecord,
    heat: &lithium_core::HeatRecord,
) -> Result<()> {
    install(scene, tps.unwrap_or(scene.sim_args.sim_tps))?;
    let (session, world) = (&mut scene.session, &mut scene.world);
    if let Some(s) = session.ticks_as_mut::<Simulation>() {
        s.reset(world, hash);
        s.load_water(world, water);
        s.load_heat(world, heat);
    }
    Ok(())
}

/// The air voxel in front of the surface under the crosshair, in metres.
fn in_front(edit: &EditTool) -> Option<glam::DVec3> {
    let p = edit.pick?;
    if p.hit.object.is_some() {
        return None;
    }
    Some(p.point + (p.normal * (1.0 / 32.0)).as_dvec3())
}

/// Set fire at the crosshair (the ignite item): a small ball of embers placed in front
/// of the surface, through the undoable command path. Igniting is
/// placing embers; the `ember_place` and `fire_ignite` rules do the rest.
pub(crate) fn ignite(scene: &mut Scene, edit: &mut EditTool) {
    let Some(at) = in_front(edit) else {
        edit.status = "ignite: no terrain under the crosshair".into();
        return;
    };
    // By name in the content pack's table.
    let Some(ember) = scene.world.materials.id_of("ember") else {
        edit.status = "ignite: the content pack has no ember".into();
        return;
    };
    let e = Edit::Sphere {
        center: at,
        radius: IGNITE_RADIUS,
        material: ember,
    };
    edit.status = match edit.history.apply(&mut scene.world, &e) {
        Ok(_) if simulation(scene).is_none() => "ignited (but --no-sim: nothing burns)".into(),
        Ok(_) => format!("ignited at {at:.1}"),
        Err(err) => format!("ignite: {err}"),
    };
}
