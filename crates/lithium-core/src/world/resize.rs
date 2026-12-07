//! A world taking new windows and pools (the machine settings' Apply of a
//! view or simulation distance): nothing is resized in place. The world
//! is emptied and its levels and pools are made again at the new size, so
//! the caller saves it first and loads it after (`World::save_to_bytes`,
//! `World::apply_save`), behind a loading screen.

use glam::IVec3;

use super::{BrickPool, World};
use crate::config::{ConfigError, WorldConfig};
use crate::dirty::DirtyTracker;
use crate::level::Level;
use crate::pool::Pool;

/// The levels of a world of `config`, every slot unloaded, centred on
/// the origin until the first recentre.
pub(super) fn levels_for(config: &WorldConfig) -> Vec<Level> {
    config
        .levels
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let mut level = Level::new(
                i as u8,
                config.window_dims(i),
                l.max_trace_distance,
                IVec3::ZERO,
            );
            if i == 0 {
                level.trace_margin = config.sim_margin;
            }
            level
        })
        .collect()
}

impl World {
    /// Take `config`'s levels, simulation margin and pool capacities:
    /// the world is emptied ([`World::reset`]: every chunk, edit and
    /// object goes) and its windows and pools are made again. Everything
    /// else (materials, registries, the clock, the session fields of the
    /// config) stays. On error nothing changed.
    pub fn resize(&mut self, config: &WorldConfig) -> Result<(), ConfigError> {
        config.validate()?;
        self.reset();
        self.config.levels = config.levels.clone();
        self.config.sim_margin = config.sim_margin;
        self.config.brick_pool_capacity = config.brick_pool_capacity;
        self.config.chunk_pool_capacity = config.chunk_pool_capacity;
        self.levels = levels_for(&self.config);
        let slots: Vec<usize> = self.levels.iter().map(|l| l.table.len()).collect();
        self.dirty = DirtyTracker::new(&slots);
        self.bricks = BrickPool::new(self.config.brick_pool_capacity);
        self.chunks = Pool::new(self.config.chunk_pool_capacity);
        Ok(())
    }
}
