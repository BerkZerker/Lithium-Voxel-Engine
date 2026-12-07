//! Lithium tick simulation (`docs/systems/simulation.md`).
//!
//! Sparse, deterministic world rules (fire, grass; water) that run only
//! where a command disturbed the world: generated terrain is a fixed point
//! of every rule, so the active set starts empty and nothing scans
//! unvisited terrain.
//!
//! - [`Simulation`]: the per-tick driver, a [`lithium_core::TickSystem`]
//!   the [`lithium_core::Session`] runs at every tick boundary, on the
//!   engine's work pool (`lithium_core::work`): the tick at
//!   [`Priority::Rules`](lithium_core::work::Priority), the water's step
//!   between ticks at `Water`.
//! - [`SimState`]: the active set (512-bit awake masks per level 0 chunk,
//!   quiet counters, disturbed masks, the tickable index), the
//!   [`TimerWheel`] of scheduled ticks, anchors and the running hash.
//! - [`Rule`], [`RuleRegistry`], [`RuleMode`], [`ChangeSink`]: rules
//!   registered per material with stable ids and names ([`rules`] holds
//!   the built-in ones).
//! - Execution modes (simulation.md §5): pull on a snapshot (`exec.rs`),
//!   serial commands in `(tick, origin, rule)` order (`tick.rs`).
//! - [`growth`]: what grows where ([`GrowthSource`], [`TerrainGrowth`]):
//!   grass blades, river flows and ground water.
//! - Where it runs: the level 0 chunks the streamer keeps loaded; a chunk
//!   outside them waits frozen and resumes where it stopped when it loads
//!   again. Save records: [`Simulation::save_data`].
//!
//! Determinism: time is the world clock's integer step, every random value
//! is a hash ([`rng`]), workers only read and results merge in key order,
//! so 1 and 12 threads give the same bytes.

#![warn(missing_docs)]
#![warn(unreachable_pub)]

mod exec;
mod foliage;
pub mod growth;
pub mod heat;
mod keymap;
mod load;
pub mod mask;
pub mod particles;
mod prepare;
pub mod rng;
pub mod rule;
pub mod rules;
mod save_once;
mod state;
mod tick;
pub mod view;
pub mod water;
mod water_api;
pub mod wheel;
pub mod wind;

use std::sync::Arc;

use lithium_core::work::{Priority, WorkPool};
use lithium_core::{Anchor, SimSave, TickSystem, World};
use thiserror::Error;

pub use growth::{GrowthSource, TerrainGrowth};
pub use rule::{
    Activity, Cause, ChangeSink, FIRST_GAME_RULE, FixedPoint, MaterialSet, Rule, RuleError, RuleId,
    RuleMode, RuleRegistry,
};
pub use state::{DEFAULT_TPS, SimConfig, SimState, SimStats};
pub use tick::GRAIN;
pub use view::SimView;
pub use wheel::{Scheduled, TimerWheel};

/// Why a simulation could not be created.
#[derive(Debug, Error)]
pub enum SimError {
    /// `tps` does not divide the clock's 120 steps per second.
    #[error("{0} ticks per second does not divide 120 steps per second")]
    BadTps(u32),
    /// More than 16 random draws per brick.
    #[error("at most 16 random draws per brick, not {0}")]
    BadDraws(u8),
    /// A private work pool could not start.
    #[error("simulation work pool: {0}")]
    Pool(#[from] lithium_core::work::PoolError),
    /// A rule could not be registered.
    #[error(transparent)]
    Rule(#[from] RuleError),
}

/// The tick simulation of one world (see the crate docs).
pub struct Simulation {
    state: SimState,
    /// The work pool the tick and the water's step run on (the engine's,
    /// or a private one of a set size: tests, `--sim-threads`).
    work: Arc<WorkPool>,
    /// The front tier's rayon pool (the tick's parallel stages).
    pool: Arc<rayon::ThreadPool>,
    scratch: tick::Scratch,
    stats: SimStats,
    threads: usize,
    water: water::WaterSim,
    heat: Option<heat::HeatField>,
    foliage_stats: lithium_core::foliage::FoliageStats,
    /// [`Simulation::save_data_once`]'s step and data (cleared by a tick).
    saved_at: Option<(u64, SimSave)>,
}

impl std::fmt::Debug for Simulation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Simulation")
            .field("config", &self.state.config)
            .field("rules", &self.state.rules)
            .field("threads", &self.threads)
            .finish_non_exhaustive()
    }
}

impl Simulation {
    /// A simulation with `rules` on the engine's work pool (`threads` 0)
    /// or on a private one of `threads` workers per tier (tests, tools;
    /// a machine setting: results do not depend on it).
    pub fn new(config: SimConfig, rules: RuleRegistry, threads: usize) -> Result<Self, SimError> {
        let work = if threads == 0 {
            Arc::clone(lithium_core::work::engine())
        } else {
            Arc::new(WorkPool::with_threads(threads)?)
        };
        Self::on(config, rules, work)
    }

    /// [`Simulation::new`] on `work`.
    pub fn on(
        config: SimConfig,
        rules: RuleRegistry,
        work: Arc<WorkPool>,
    ) -> Result<Self, SimError> {
        if !SimConfig::tps_valid(config.tps) {
            return Err(SimError::BadTps(config.tps));
        }
        if config.random_draws > 16 {
            return Err(SimError::BadDraws(config.random_draws));
        }
        let pool = work.rayon(Priority::Rules);
        let threads = work.threads(Priority::Rules);
        Ok(Self {
            state: SimState::new(config, rules),
            work,
            pool,
            scratch: tick::Scratch::default(),
            stats: SimStats::default(),
            threads,
            water: water::WaterSim::disabled(),
            heat: None,
            foliage_stats: Default::default(),
            saved_at: None,
        })
    }

    /// A simulation running the rules a game or a content pack chose
    /// (`rules::RulesFile::build`, plus any Rust rules it registered),
    /// with `growth` for grass blades and the water's river flows and
    /// porous ground (fire reads the world's quantised prevailing wind
    /// every tick); starts the change journal.
    pub fn with_rules(
        config: SimConfig,
        world: &mut World,
        rules: RuleRegistry,
        growth: Arc<dyn GrowthSource>,
        threads: usize,
    ) -> Result<Self, SimError> {
        let mut sim = Self::new(config, rules, threads)?;
        sim.water = water::WaterSim::new(config.water, &world.materials);
        sim.water.set_growth(growth);
        sim.attach(world);
        Ok(sim)
    }

    /// Start recording `world`'s level 0 writes for this simulation
    /// (done by [`Simulation::with_rules`]; call it for a hand-built
    /// one).
    pub fn attach(&self, world: &mut World) {
        world.changes.enable();
    }

    /// The persistent state.
    pub fn state(&self) -> &SimState {
        &self.state
    }

    /// Counters of the last tick.
    pub fn stats(&self) -> &SimStats {
        &self.stats
    }

    /// Worker threads the tick's parallel stages run on.
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// The simulation anchors (the app passes the camera): shared budgets
    /// (the water's, the bodies' first sight) are spent nearest them first. Where the simulation runs is the loaded level
    /// 0 window, not the anchors.
    pub fn set_anchors(&mut self, anchors: &[Anchor]) {
        self.state.set_anchors(anchors);
    }

    /// The simulation tick of clock step `step`.
    pub fn tick_of(&self, step: u64) -> u64 {
        step / self.state.config.steps_per_tick()
    }

    /// Run the tick that starts at the world's current step (the caller,
    /// usually the [`lithium_core::Session`], checks [`TickSystem::due`]).
    pub fn tick(&mut self, world: &mut World) -> &SimStats {
        self.run_tick(world);
        &self.stats
    }

    /// What a save records of the simulation: its rule table, running hash
    /// and the records of the chunks it is simulating (frozen chunks are in
    /// the world's edited store already). The water is settled first
    /// ([`Simulation::settle_water`]): between ticks the core's water step
    /// may be in flight on the pool with its columns, and a save holds no
    /// step in flight.
    pub fn save_data(&mut self, world: &mut World) -> SimSave {
        if let Some((step, data)) = &self.saved_at
            && *step == world.clock.step
        {
            return data.clone();
        }
        self.settle_water(world);
        let t = self.tick_of(world.clock.step);
        SimSave {
            tps: self.state.config.tps,
            registry_version: self.state.rules.version(),
            rules: self.state.rules.table(),
            hash: self.state.hash,
            active: self.state.snapshot(t),
            water: self.water.record(),
            heat: self.heat.as_ref().map(|h| h.record()).unwrap_or_default(),
        }
    }

    /// Install a heat field (`docs/systems/heat.md`; `None` removes it):
    /// built from the pack's `reactions.toml`
    /// (`rules::ReactionsFile::heat_field`).
    pub fn set_heat(&mut self, field: Option<heat::HeatField>) {
        self.heat = field;
    }

    /// The heat field, if any.
    pub fn heat(&self) -> Option<&heat::HeatField> {
        self.heat.as_ref()
    }

    /// What the heat field did in the last tick (zero without one).
    pub fn heat_stats(&self) -> heat::HeatStats {
        self.heat.as_ref().map(|h| *h.stats()).unwrap_or_default()
    }

    /// The heat field's temperature of level 0 brick `brick`, m°C, if it
    /// is hot (a game's heat damage, a furnace): `None` means ambient.
    pub fn heat_at(&self, brick: glam::IVec3) -> Option<i32> {
        self.heat.as_ref()?.cell(brick).map(|c| c.t)
    }

    /// The temperature level 0 voxel `v` feels, m°C, and whether a heat
    /// source's sphere holds it (what reaction rows read; heat-math §4):
    /// `None` without a heat field.
    pub fn temperature_at(&self, v: glam::IVec3) -> Option<(i32, bool)> {
        self.heat.as_ref().map(|h| h.temperature_at(v))
    }

    /// Take a save's heat field, after [`Simulation::reset`] (a field
    /// must be installed; a save's cells without one are dropped).
    pub fn load_heat(&mut self, world: &mut World, record: &lithium_core::HeatRecord) {
        if let Some(h) = self.heat.as_mut() {
            h.restore(record);
        }
        world.sim_hash = self.world_hash();
    }

    /// Forget the active set and the wheel and take `hash` as the running
    /// hash: after `world` was replaced by a save (whose records wait in
    /// the edited store and thaw as their chunks come into reach) or
    /// reset. The journal keeps the writes a save carried and records on.
    pub fn reset(&mut self, world: &mut World, hash: u64) {
        self.state.active.clear();
        self.water.reset();
        if let Some(h) = self.heat.as_mut() {
            h.clear();
        }
        self.state.wheel.reset(self.tick_of(world.clock.step));
        self.state.hash = hash;
        self.state.frozen_digest = world.edited.sim_records().iter().fold(0u64, |acc, (c, r)| {
            acc.wrapping_add(state::record_digest(*c, r))
        });
        self.stats = SimStats::default();
        world.changes.enable();
        world.sim_hash = self.world_hash();
    }

    /// The last tick's falling foliage.
    pub fn foliage_stats(&self) -> lithium_core::foliage::FoliageStats {
        self.foliage_stats
    }

    /// The work pool the simulation runs on.
    pub fn work(&self) -> &Arc<WorkPool> {
        &self.work
    }

    /// What the world's state hash folds in (`World::sim_hash`): the
    /// rules' state, the water's and the heat's.
    pub(crate) fn world_hash(&mut self) -> u64 {
        let h = self.state.world_hash();
        let h = match self.water.digest() {
            0 => h,
            d => lithium_core::hash::mix64(h ^ d.rotate_left(29)),
        };
        match self.heat.as_ref().map_or(0, |f| f.digest()) {
            0 => h,
            d => lithium_core::hash::mix64(h ^ d.rotate_left(43)),
        }
    }

    /// Wake every level 0 brick in `lo..hi` (global brick coordinates,
    /// max exclusive) whose chunk can simulate now: a game's way to make
    /// rules look at terrain no command touched (a season change). Returns how many bricks woke. Waking generated
    /// terrain is safe: it is a fixed point of every built-in rule.
    pub fn wake_bricks(&mut self, world: &mut World, lo: glam::IVec3, hi: glam::IVec3) -> u32 {
        let t = self.tick_of(world.clock.step);
        let mut n = 0;
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let (ck, b) = state::brick_key(glam::IVec3::new(x, y, z));
                    let c = state::unkey(&ck);
                    if !self.state.active.contains_key(&ck) {
                        if !self.state.in_region(world, c) {
                            continue;
                        }
                        let r = world.edited.take_sim_record(c);
                        self.state.thaw(c, r, t);
                    }
                    if let Some(a) = self.state.active.get_mut(&ck) {
                        mask::set(&mut a.awake, b as usize);
                        a.quiet[b as usize] = 0;
                        n += 1;
                    }
                }
            }
        }
        n
    }

    /// The rule registry's `(id, name)` table (saves map rules by name).
    pub fn rule_table(&self) -> Vec<(u16, String)> {
        self.state.rules.table()
    }
}

/// Everything most users of the crate need: the simulation, rules and
/// their registry, the data rules of `rules.toml`, growth sources.
pub mod prelude {
    pub use crate::rng::{SimRng, threshold};
    pub use crate::rules::{GrowthConfig, RulesFile, TransformConfig, builtins_with};
    pub use crate::{
        Activity, Cause, ChangeSink, FIRST_GAME_RULE, FixedPoint, GrowthSource, MaterialSet, Rule,
        RuleError, RuleId, RuleMode, RuleRegistry, SimConfig, SimError, SimView, Simulation,
        TerrainGrowth,
    };
}

impl TickSystem for Simulation {
    fn due(&self, step: u64) -> bool {
        step.is_multiple_of(self.state.config.steps_per_tick())
    }

    fn tick(&mut self, world: &mut World) -> f32 {
        self.run_tick(world);
        self.stats.total_ms()
    }
}
