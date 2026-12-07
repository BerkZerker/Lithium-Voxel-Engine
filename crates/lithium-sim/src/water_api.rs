//! The [`Simulation`]'s water API (simulation.md §5; water.md): the water
//! simulation it runs as its own system, its save record, the absorbed
//! budget a game reads, the core's step off the frame, what the renderer
//! draws and the settle a save waits for.

use lithium_core::World;

use crate::{Simulation, water};

impl Simulation {
    /// Take a save's water bookkeeping (basins, the absorbed budget), after
    /// [`Simulation::reset`]; `world`'s state hash then includes it.
    pub fn load_water(&mut self, world: &mut World, record: &lithium_core::WaterRecord) {
        self.water.restore(record);
        self.water.restore_bodies(world, record);
        world.flow = self.water.flow_sampler();
        world.sim_hash = self.world_hash();
    }

    /// The water simulation.
    pub fn water(&self) -> &water::WaterSim {
        &self.water
    }

    /// Set a game's threshold on the absorbed-water budget
    /// ([`water::WaterSim::absorbed`]; `None` clears it): each time the
    /// budget rises to it, a crossing waits for
    /// [`Simulation::take_absorbed_crossings`]. A game setting, not saved.
    pub fn set_absorbed_threshold(&mut self, threshold: Option<i64>) {
        self.water.absorbed.threshold = threshold;
    }

    /// Spend up to `fill` of the absorbed-water budget: a game that acted
    /// on it (started a rain) takes it down. Moves no water; returns what
    /// was spent.
    pub fn spend_absorbed(&mut self, fill: i64) -> i64 {
        let a = &mut self.water.absorbed;
        let spent = fill.clamp(0, a.total.max(0));
        a.total -= spent;
        spent
    }

    /// The budget's rises to the threshold since the last call, oldest
    /// first, into `out`.
    pub fn take_absorbed_crossings(&mut self, out: &mut Vec<water::AbsorbedCrossing>) {
        out.append(&mut self.water.absorbed.crossings);
    }

    /// The water core, to add water to its bodies or take it.
    pub fn water_core_mut(&mut self) -> &mut water::core::WaterCore {
        self.water.core_mut()
    }

    /// Let the water core's step run on the pool between ticks (`true`, the
    /// default unless `LITHIUM_WATER_ASYNC=0`) or in the tick: a machine
    /// setting, the same bits either way.
    pub fn set_water_off_frame(&mut self, on: bool) {
        self.water.join_step();
        self.water.off_frame = on;
    }

    /// The moving water as the renderer draws it this frame (presentation
    /// only): the core's columns' and fall streams' water into `moving`.
    /// The latest published state only: when the core published no flow
    /// snapshot since the last call, `moving` is left as it is (its
    /// `generation` too, so the renderer sends nothing).
    pub fn water_present(&mut self, moving: &mut lithium_core::water::MovingWater) {
        let w = &mut self.water;
        let state = w.present_gen();
        if w.presented_gen == Some(state) {
            w.work.present.ms = 0.0;
            return;
        }
        w.presented_gen = Some(state);
        w.present(moving);
    }

    /// Draw the water core's moving water with `look`: the foam speed, the
    /// foam drop and the cover a voxel needs to be drawn (presentation
    /// only; `docs/systems/water.md`).
    pub fn set_water_draw_look(&mut self, look: water::MovingWaterLook) {
        self.water.set_draw_look(look);
    }

    /// The water's presentation events (what throws the GPU's visual
    /// spray and draws white ripple rings; presentation only) into `out`
    /// when the water changed since generation `*seen`: then `*seen` moves
    /// on and the result is true, else `out` is left as it is.
    pub fn water_spray_events(
        &mut self,
        seen: &mut u64,
        out: &mut Vec<lithium_core::particle::SprayEvent>,
    ) -> bool {
        self.water.spray_events(seen, out)
    }

    /// Replace the water simulation (a game's own configuration); the old one's particles are dropped unsettled.
    pub fn set_water(&mut self, water: water::WaterSim) {
        self.water = water;
    }

    /// Settle the water now (before a save: the core finishes the step in
    /// flight, books pending writes and brings every body up to date; it
    /// moves no water).
    pub fn settle_water(&mut self, world: &mut World) {
        let mut changed = Vec::new();
        let prev = world
            .changes
            .set_source(lithium_core::journal::ChangeSource::Water);
        self.water.settle_all(world, &mut changed);
        world.changes.set_source(prev);
        if !changed.is_empty()
            && let Err(e) = world.propagate_changed(changed)
        {
            log::warn!("water: propagation failed: {e}");
        }
        // The settle changed what a save keeps: the state hash is the one a load of the save computes.
        world.sim_hash = self.world_hash();
    }
}
