//! The local player's prediction (networking.md §9, networking-math §3).
//! A client's world runs behind the server, so its own player would
//! answer the keys a round trip late. The prediction moves a private copy
//! of the player from the last confirmed state (the entity in the
//! client's replayed world) through the inputs the world has not taken in
//! yet, up to the step the server will reach when the newest input
//! arrives. It never writes the world, so a misprediction needs no
//! rollback: the next frame starts again from the confirmed state.
//!
//! It reads whatever step the confirmed world is at, so a world that lags
//! behind the player (the shared simulation pool) only lengthens the
//! replay.

use std::collections::VecDeque;

use lithium_core::World;
use lithium_core::sweep::Sweep;
use lithium_entity::{EntityId, EntitySystem, PlayerInput, PlayerState, Transform};

/// Most steps one prediction replays (a stalled stream does not make a
/// frame replay without bound; past it the prediction stops early).
pub const MAX_PREDICT_STEPS: u64 = 240;

/// An input the client sent.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sent {
    seq: u32,
    /// The step it takes effect at: where the server applied it once
    /// known, else the predicted step it was sent at.
    step: u64,
    /// The server's command for it has arrived.
    acked: bool,
    input: PlayerInput,
}

/// The prediction of the local player.
#[derive(Debug, Default)]
pub struct Predictor {
    sent: VecDeque<Sent>,
    sweep: Sweep,
    /// The last prediction: the step it reached, the transform and state.
    last: Option<(u64, Transform, PlayerState)>,
}

impl Predictor {
    /// Input `seq` was sent at predicted step `step` (it should take
    /// effect there).
    pub fn sent(&mut self, seq: u32, step: u64, input: PlayerInput) {
        self.sent.push_back(Sent {
            seq,
            step,
            acked: false,
            input: input.quantised(),
        });
    }

    /// The server's command for input `seq` arrived, stamped `step`.
    pub fn acked(&mut self, seq: u32, step: u64) {
        if let Some(s) = self.sent.iter_mut().find(|s| s.seq == seq) {
            s.step = step;
            s.acked = true;
        }
    }

    /// The server refused input `seq`: it never takes effect.
    pub fn refused(&mut self, seq: u32) {
        self.sent.retain(|s| s.seq != seq);
    }

    /// Inputs sent and not yet taken in by the confirmed world.
    pub fn unconfirmed(&self) -> usize {
        self.sent.len()
    }

    /// Predict player `id` at step `target` from `world`, the confirmed
    /// world at its clock step (the steps before it have run), with
    /// `system`'s controller. Returns the predicted transform and state
    /// (the state's `previous` is the feet one step earlier, for the
    /// camera's interpolation), or `None` without that player.
    pub fn predict(
        &mut self,
        system: &EntitySystem,
        world: &World,
        id: EntityId,
        target: u64,
    ) -> Option<(Transform, PlayerState)> {
        let confirmed = world.clock.step;
        let mut t = *system.entities.transform(id)?;
        let mut p = *system.entities.player(id)?;
        // Inputs the confirmed world took in are in `p` already.
        while self
            .sent
            .front()
            .is_some_and(|s| s.acked && s.step < confirmed)
        {
            self.sent.pop_front();
        }
        let end = target.clamp(confirmed, confirmed + MAX_PREDICT_STEPS);
        let mut next = 0;
        for step in confirmed..end {
            while let Some(s) = self.sent.get(next).filter(|s| s.step <= step) {
                p.input = s.input;
                next += 1;
            }
            system.step_detached(world, id, &mut t, &mut p, &mut self.sweep);
        }
        self.last = Some((end, t, p));
        Some((t, p))
    }

    /// The last prediction: the step it reached, the transform and state.
    pub fn last(&self) -> Option<(u64, Transform, PlayerState)> {
        self.last
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use glam::{DVec3, IVec3, UVec3};
    use lithium_core::config::{LevelConfig, WorldConfig};
    use lithium_core::testutil::mat::STONE;
    use lithium_core::{PackedChunk, World};
    use lithium_entity::{EntitySystem, PlayerConfig, PlayerInput, Transform};

    use super::*;

    /// One level of 4^3 chunks, stone below y = 0, a player standing on
    /// it after a step.
    fn world() -> (World, EntitySystem, EntityId) {
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
        let mut sys = EntitySystem::new(Arc::new(PlayerConfig::default())).unwrap();
        sys.register_commands(&mut w).unwrap();
        let at = Transform {
            position: DVec3::new(-3.0, 0.0, 0.5),
            yaw: 0.0,
        };
        let id = sys.spawn_player(&mut w, at).unwrap();
        sys.update(&mut w);
        w.clock.step = 1;
        (w, sys, id)
    }

    fn walk() -> PlayerInput {
        PlayerInput {
            forward: 1,
            yaw: -1.2,
            ..Default::default()
        }
    }

    /// The confirmed world run to `to` with `input` taken in at `at`.
    fn confirmed(at: u64, to: u64) -> (World, EntitySystem, EntityId) {
        let (mut w, mut sys, id) = world();
        while w.clock.step < to {
            if w.clock.step == at {
                sys.send_input(&mut w, id, &walk()).unwrap();
            }
            sys.update(&mut w);
            w.clock.step += 1;
        }
        (w, sys, id)
    }

    /// The prediction equals the server's result when the input applies
    /// at the step it was sent for, and after a late application it
    /// starts again from the confirmed state and converges on the
    /// server's result (networking.md §9).
    #[test]
    fn prediction_corrects_a_misprediction() {
        // Confirmed at step 5; the input sent for step 10; predicting to 30.
        let (w, sys, id) = confirmed(u64::MAX, 5);
        let mut p = Predictor::default();
        p.sent(1, 10, walk());
        let (guess, _) = p.predict(&sys, &w, id, 30).unwrap();
        let (on_time, on_sys, _) = confirmed(10, 30);
        assert_eq!(guess, *on_sys.entities.transform(id).unwrap());
        assert_eq!(on_time.clock.step, 30);
        // The server applied it three steps late: the prediction from the
        // same confirmed state now follows the server.
        p.acked(1, 13);
        let (late_guess, _) = p.predict(&sys, &w, id, 30).unwrap();
        let (_, late_sys, _) = confirmed(13, 30);
        assert_eq!(late_guess, *late_sys.entities.transform(id).unwrap());
        assert_ne!(late_guess, guess, "the misprediction is corrected");
        // Once the confirmed world took the input in, it is dropped and
        // the prediction from there is the confirmed state run on.
        let (w20, sys20, _) = confirmed(13, 20);
        let (from20, _) = p.predict(&sys20, &w20, id, 30).unwrap();
        assert_eq!(p.unconfirmed(), 0);
        assert_eq!(from20, late_guess);
        // A refused input never takes effect.
        let mut q = Predictor::default();
        q.sent(2, 10, walk());
        q.refused(2);
        let (still, _) = q.predict(&sys, &w, id, 30).unwrap();
        let (_, idle, _) = confirmed(u64::MAX, 30);
        assert_eq!(still, *idle.entities.transform(id).unwrap());
    }
}
