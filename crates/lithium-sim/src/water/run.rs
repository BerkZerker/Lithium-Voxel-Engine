//! One water tick (water.md "Where it sits in the engine"): objects and blasts strike the
//! water, the core ticks, and what it did goes to the world (the flow
//! sampler, the sound, splashes) and the absorbed-water budget (soaking).

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::IVec3;
use lithium_core::World;
use lithium_core::journal::BrickChange;

use super::WaterSim;
use crate::state::SimState;

/// Per-tick buffers, kept between ticks.
#[derive(Default)]
pub(crate) struct Work {
    /// The core's sound per brick before it is summed (reused).
    pub(crate) sound: super::core::SoundScratch,
    /// The renderer's moving water (`present.rs`).
    pub(crate) present: super::present::Present,
    /// The core's presentation events' memory (`core/events.rs`).
    pub(crate) spray: super::core::events::EventScratch,
    /// Force events since the last tick.
    pub(crate) blasts: Vec<lithium_core::destruct::Blast>,
    /// The objects in the water at the last tick (`objects.rs`), by
    /// serial, with the ticks since their box last held any: one
    /// entering water strikes it once.
    pub(crate) in_water: BTreeMap<u64, u8>,
}

impl WaterSim {
    /// Run the water part of simulation tick `t`, which starts at clock
    /// step `t * steps_per_tick` (see the module docs): `journal` holds
    /// the level 0 writes since the last tick; the level 0 bricks the
    /// core wrote go to `changed`.
    #[allow(clippy::too_many_arguments)] // the tick's borrowed context
    pub(crate) fn tick(
        &mut self,
        world: &mut World,
        state: &mut SimState,
        journal: &[BrickChange],
        pool: &rayon::ThreadPool,
        t: u64,
        steps_per_tick: u64,
        changed: &mut Vec<IVec3>,
    ) {
        // The core displaces a placement's water itself, from the journal;
        // undoing a placement from before this tick dries what the world no
        // longer holds.
        world.mark_placements_taken();
        if !self.is_enabled() {
            return;
        }
        let blast = (self.config().blast_reach_cm, self.config().blast_speed_cm_s);
        // Objects entering water strike it as impulses.
        self.object_impulses(world, t);
        // The rivers' flow layer is written again when the level 0
        // window moves.
        let t0 = std::time::Instant::now();
        let origin = world.levels[0].origin;
        let dims = world.levels[0].dims.as_ivec3();
        self.work.present.window = Some((origin, origin + dims - IVec3::ONE));
        if self.flow_window != Some(origin) {
            self.flow_window = Some(origin);
            self.flows_due = true;
        }
        if std::mem::take(&mut self.flows_due) {
            self.write_flows(world, pool);
        }
        let t1 = std::time::Instant::now();
        let core = &mut self.core;
        // Blasts strike the water as impulses.
        world.take_blasts(&mut self.work.blasts);
        for b in self.work.blasts.drain(..) {
            core.impulse(super::objects::blast_impulse(&b, blast));
        }
        core.tick(world, state, journal, pool, t, steps_per_tick, changed);
        let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f32() * 1000.0;
        log::debug!(
            "water tick {t}: river flows {:.2} ms, core {:.2}",
            ms(t0, t1),
            ms(t1, std::time::Instant::now())
        );
        // The columns' and streams' water for buoyancy, drag, swimming and
        // the rules, and for the sound (below).
        world.flow = core.flow();
        // Water soaked into porous ground leaves the world into the ledger
        // and counts in the absorbed-water budget.
        let soaked = core.soaked();
        core.ledger_mut().soaked += soaked;
        self.absorbed.absorb(soaked, t);
        // Splashes for the observer (presentation: the sound engine): the
        // struck water's kinetic energy.
        for s in core.splashes() {
            let kg = s.fill as f32 / super::FILL as f32 / 4096.0 * 1000.0;
            let v = s.speed_mm_s as f32 / 1000.0;
            world.observe.record_splash(lithium_core::observe::Splash {
                position: (s.at.as_dvec3() + 0.5) / 16.0,
                energy: 0.5 * kg * v * v,
                step: world.clock.step,
            });
        }
        // The sound's sums from the flow snapshot beside the tick's pages:
        // both only read the core.
        let flow = self.core.flow();
        let foam2 = self.foam2;
        let mut sound = std::mem::take(&mut self.work.sound);
        let (mut flows, mut foams) = (
            std::mem::take(&mut self.flows),
            std::mem::take(&mut self.foams),
        );
        pool.join(
            || flow.sound(foam2, &mut sound, &mut flows, &mut foams),
            || self.present_in_tick(pool),
        );
        self.work.sound = sound;
        (self.flows, self.foams) = (flows, foams);
    }

    /// Settle the water now (before a save: `WaterCore::settle`).
    pub(crate) fn settle_all(&mut self, world: &mut World, changed: &mut Vec<IVec3>) {
        self.core.settle(world, changed);
    }

    /// Forget all water state without writing (the world was replaced by
    /// a load or reset).
    pub(crate) fn reset(&mut self) {
        self.join_step();
        self.absorbed.clear();
        self.flow_window = None;
        self.flows.clear();
        self.foams.clear();
        self.flow_cache.clear();
        self.ripples.clear();
        self.work.blasts.clear();
        self.work.in_water.clear();
        self.flows_due = false;
        self.state_gen += 1;
        self.core.reset();
    }

    /// Start the core's water step of the span after this tick on `work`
    /// (called at the end of the tick, after the state hash): the same bits
    /// as in the next tick.
    pub(crate) fn launch_step(&mut self, work: &Arc<lithium_core::work::WorkPool>) {
        if self.is_enabled() && self.off_frame {
            self.core.launch(work);
        }
    }

    /// Wait for the core's water step on the pool, if one runs.
    pub(crate) fn join_step(&mut self) {
        self.core.join();
    }
}

/// Whether the core's water step may run on the pool between ticks (a
/// machine setting, the same bits either way: `LITHIUM_WATER_ASYNC=0`
/// keeps it in the tick, for measurements).
pub(crate) fn async_steps() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LITHIUM_WATER_ASYNC").map_or(true, |v| v != "0"))
}
