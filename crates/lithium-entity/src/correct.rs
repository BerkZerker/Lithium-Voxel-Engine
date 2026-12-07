//! `lithium.player_state`: the authority's copy of one player's movement
//! state, as a command (networking.md §9). A server issues it for each
//! player about once a second. Every machine moves every player from the
//! same input commands, bit for bit on one architecture, so the
//! correction changes nothing there; where a machine's walker drifted
//! (x86 against ARM: the walker calls the platform's `sin`, `cos` and
//! `exp`) it puts the player back. The input is left alone: an input the
//! same step applied before the correction stays in force.
//!
//! The payload is the entity save section's record of the player
//! (`save.rs`): every float as its bits, so the copy is exact.

use lithium_core::World;
use lithium_core::command::CommandError;
use lithium_core::command::custom::CommandHandler;

use crate::command::{Event, SharedState};
use crate::player::PlayerState;
use crate::store::{EntityId, Transform};

/// Name of the correction command.
pub const PLAYER_STATE: &str = "lithium.player_state";

/// The payload of `lithium.player_state` for player `id` at `transform`
/// in state `player`.
pub fn state_payload(id: EntityId, transform: &Transform, player: &PlayerState) -> Vec<u8> {
    crate::save::entity_record(id, transform, player)
}

/// Read a correction's payload.
pub fn read_state_payload(bytes: &[u8]) -> Option<(EntityId, Transform, PlayerState)> {
    crate::save::read_entity_record(bytes).ok()
}

/// `lithium.player_state` (see the module docs).
pub struct PlayerStateHandler {
    shared: SharedState,
}

impl PlayerStateHandler {
    /// A handler queueing into `shared`.
    pub fn new(shared: SharedState) -> Self {
        Self { shared }
    }
}

impl CommandHandler for PlayerStateHandler {
    fn name(&self) -> &str {
        PLAYER_STATE
    }

    fn apply(&self, _world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        let (id, transform, player) =
            read_state_payload(payload).ok_or(CommandError::Invalid("player_state payload"))?;
        if !lithium_core::coords::inside_world(transform.position) {
            return Err(CommandError::OutsideWorld);
        }
        crate::command::queue_event(
            &self.shared,
            id,
            Event::State(id, transform, Box::new(player)),
        )
    }
}
