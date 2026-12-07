//! Predicted edits (networking.md §7): a client's own brush edits show at
//! once instead of a round trip later. Each one is applied to the
//! client's world through a private [`EditHistory`] the moment it is
//! sent, and taken back out ([`EditPredictor::retract`]) before the world
//! does anything of its own: the server's commands, the steps, the
//! checkpoints' hashes and repairs. Afterwards the edits the world has
//! not applied from the server yet go back on
//! ([`EditPredictor::reapply`]), each re-run against the world as it is
//! now, so a step that changed the same bricks is never overwritten by a
//! stale snapshot.
//!
//! The world proper never sees a prediction: the simulation's change
//! journal and the networking change set are paused while one is put on
//! or taken off, and the world steps only while they are off. So the
//! rollback is exact, the simulation reacts only to the server's order,
//! and a refused edit simply disappears. Only brush edits are predicted;
//! the other commands (break events, cuts, placements) wait for the
//! server.

use lithium_core::{CommandKind, EditHistory, FixedEdit, World};

/// Snapshots a prediction may hold (the history's cap; a stalled stream
/// does not grow it without bound, the oldest predictions drop first).
pub const PREDICTION_BYTES: usize = 32 << 20;

/// One predicted edit.
#[derive(Debug, Clone, Copy)]
struct Predicted {
    seq: u32,
    edit: FixedEdit,
    /// The step the server stamped it with, once its command arrived.
    step: Option<u64>,
}

/// A client's predicted edits (module docs).
#[derive(Debug)]
pub struct EditPredictor {
    pending: Vec<Predicted>,
    history: EditHistory,
    /// Steps of `history` on the world now.
    on: usize,
}

impl Default for EditPredictor {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            history: EditHistory::new(PREDICTION_BYTES),
            on: 0,
        }
    }
}

/// Run `f` with the world's change journal, change set and command log
/// paused (the log's position too: a prediction is not in the stream).
fn unseen<R>(world: &mut World, f: impl FnOnce(&mut World) -> R) -> R {
    let journal = world.changes.set_recording(false);
    let noting = world.changed_chunks.set_noting(false);
    let logging = world.log.is_recording();
    let position = world.log.position;
    world.log.stop();
    let r = f(world);
    world.changes.set_recording(journal);
    world.changed_chunks.set_noting(noting);
    if logging {
        world.log.start();
    }
    world.log.position = position;
    r
}

impl EditPredictor {
    /// Whether `kind` is predicted.
    pub fn predicts(kind: &CommandKind) -> bool {
        matches!(kind, CommandKind::Edit(_))
    }

    /// Request `seq` (`kind`) was sent: show it now if it is predicted.
    pub fn sent(&mut self, world: &mut World, seq: u32, kind: &CommandKind) {
        let CommandKind::Edit(edit) = kind else {
            return;
        };
        self.pending.push(Predicted {
            seq,
            edit: *edit,
            step: None,
        });
        let history = &mut self.history;
        if unseen(world, |w| history.apply_fixed(w, edit)).is_ok() {
            self.on += 1;
        }
    }

    /// The server's command for request `seq` arrived, stamped `step`.
    pub fn acked(&mut self, seq: u32, step: u64) {
        if let Some(p) = self.pending.iter_mut().find(|p| p.seq == seq) {
            p.step = Some(step);
        }
    }

    /// The server refused request `seq`: it goes at the next
    /// [`EditPredictor::reapply`].
    pub fn refused(&mut self, seq: u32) {
        self.pending.retain(|p| p.seq != seq);
    }

    /// Predicted edits not applied by the world yet.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Take every prediction off the world (before the world's own work).
    pub fn retract(&mut self, world: &mut World) {
        if self.on == 0 {
            return;
        }
        let history = &mut self.history;
        let on = self.on;
        unseen(world, |w| {
            for _ in 0..on {
                match history.undo(w) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        log::warn!("net: taking a predicted edit back: {e}");
                        break;
                    }
                }
            }
        });
        self.history.clear();
        self.on = 0;
    }

    /// Put the predictions the world has not applied yet back on (after
    /// the world's work). A command stamped `S` is applied once the world
    /// stepped past `S`.
    pub fn reapply(&mut self, world: &mut World) {
        debug_assert_eq!(self.on, 0, "retract first");
        let now = world.clock.step;
        self.pending.retain(|p| p.step.is_none_or(|s| s >= now));
        let history = &mut self.history;
        let mut on = 0;
        unseen(world, |w| {
            for p in &self.pending {
                if history.apply_fixed(w, &p.edit).is_ok() {
                    on += 1;
                }
            }
        });
        self.on = on;
    }

    /// Forget every prediction (left the server, the world replaced).
    pub fn clear(&mut self) {
        self.pending.clear();
        self.history.clear();
        self.on = 0;
    }
}

#[cfg(test)]
mod tests {
    use glam::{DVec3, IVec3, UVec3};
    use lithium_core::config::{LevelConfig, WorldConfig};
    use lithium_core::testutil::mat::STONE;
    use lithium_core::{Edit, PackedChunk};

    use super::*;

    /// One level of 4^3 chunks, stone below y = 0.
    fn flat_world() -> World {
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
        w
    }

    /// The content of every chunk (what the checkpoints compare).
    fn content(w: &World) -> Vec<Option<u64>> {
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        coords.iter().map(|&c| w.chunk_hash(0, c)).collect()
    }

    fn dig(at: DVec3) -> FixedEdit {
        FixedEdit::from_edit(&Edit::Sphere {
            center: at,
            radius: 0.5,
            material: lithium_core::materials::AIR,
        })
    }

    #[test]
    fn a_prediction_shows_retracts_exactly_and_goes_when_applied() {
        let mut w = flat_world();
        w.changes.enable();
        w.changed_chunks.enable();
        let before = content(&w);
        let mut p = EditPredictor::default();
        let e = dig(DVec3::new(1.0, 0.0, 1.0));
        p.sent(&mut w, 7, &CommandKind::Edit(e));
        assert_ne!(content(&w), before, "shown at once");
        assert!(w.changes.is_empty(), "the simulation never sees it");
        assert!(w.changed_chunks.is_empty());
        p.retract(&mut w);
        assert_eq!(content(&w), before, "taken back exactly");
        p.reapply(&mut w);
        let predicted = content(&w);
        assert_ne!(predicted, before);
        // The server's command arrives and the world applies it.
        p.retract(&mut w);
        p.acked(7, w.clock.step);
        w.issue(CommandKind::Edit(e)).unwrap();
        w.clock.step += 1;
        let applied = content(&w);
        p.reapply(&mut w);
        assert_eq!(p.pending(), 0);
        assert_eq!(content(&w), applied);
    }

    #[test]
    fn a_refused_prediction_disappears() {
        let mut w = flat_world();
        let before = content(&w);
        let mut p = EditPredictor::default();
        p.sent(
            &mut w,
            3,
            &CommandKind::Edit(dig(DVec3::new(2.0, 0.0, 2.0))),
        );
        p.retract(&mut w);
        p.refused(3);
        p.reapply(&mut w);
        assert_eq!(content(&w), before);
    }
}
