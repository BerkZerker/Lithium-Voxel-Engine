//! Lithium players (characters.md; E24): player entities with stable
//! serials, spawned by command, moved at the fixed step by a
//! [`Controller`] from their recorded input, saved and hashed.
//!
//! - [`config`]: `player.toml`, a content pack's [`PlayerConfig`].
//! - [`correct`]: `lithium.player_state`, the authority's correction of
//!   a player's movement state (networking).
//! - [`command`]: `lithium.spawn_entity`, `lithium.despawn_entity`,
//!   `lithium.teleport_entity` and `lithium.player_input`.
//! - [`carry`]: `lithium.carry_object`: a player holds an object in
//!   front of its eye, throws it or drops it.
//! - [`player`]: the player's recorded input, its movement state and the
//!   [`Controller`] that moves it.
//! - [`walker`]: the default controller, [`Walker`]: walking, swimming,
//!   flying, pushes and weight on objects.
//! - [`save`]: the entity save section.
//! - [`store`]: [`Entities`], the components in serial order.
//! - [`system`]: [`EntitySystem`], the per-step work a
//!   [`lithium_core::session::Session`] runs through its
//!   [`lithium_core::session::EntityStep`] hook.
//!
//! The crate depends on `lithium-core` only; core knows nothing of it.

pub mod carry;
pub mod command;
pub mod config;
pub mod correct;
pub mod glider;
pub mod player;
pub mod save;
pub mod store;
pub mod system;
pub mod walker;

#[cfg(test)]
pub(crate) mod testutil;

pub use carry::{CARRY_OBJECT, CarryOrder, Holding, carry_payload};
pub use config::{PlayerConfig, PlayerConfigError};
pub use glider::{GliderParams, GliderState, MAX_GLIDER_SHAKE_RAD, Steering};
pub use player::{
    Control, Controller, ControllerRegistry, MoveMode, PlayerInput, PlayerState, WalkerParams,
};
pub use save::{ENTITY_SECTION, EntitySaveError};
pub use store::{Entities, EntityId, Transform};
pub use system::{EntityStats, EntitySystem, EntitySystemError};
pub use walker::Walker;
