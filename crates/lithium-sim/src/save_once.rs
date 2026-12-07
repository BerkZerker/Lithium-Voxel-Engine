//! One settle per checkpoint (networking.md §8): at a join's or a save's
//! checkpoint every peer settles its water exactly once, however many saves
//! and snapshots the server writes there. [`Simulation::save_data_once`]
//! settles and keeps the data; a [`Simulation::save_data`] at the same step
//! returns it again instead of settling a second time, until the next tick.
//! Single player never calls it.

use lithium_core::{SimSave, World};

use crate::Simulation;

impl Simulation {
    /// [`Simulation::save_data`], kept for the rest of this step (module
    /// docs).
    pub fn save_data_once(&mut self, world: &mut World) -> SimSave {
        let data = self.save_data(world);
        self.saved_at = Some((world.clock.step, data.clone()));
        data
    }
}
