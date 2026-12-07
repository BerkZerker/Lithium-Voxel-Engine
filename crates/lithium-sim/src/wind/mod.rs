//! The stateful side of the wind (`docs/systems/wind.md`): the field itself
//! is pure and lives in `lithium_core::wind`; this module keeps what
//! changes over time.
//!
//! - [`Emitters`]: spawning local wind sources into the world's
//!   [`lithium_core::WindField`] with fresh ids, and expiring them when
//!   their envelope ends.
//!
//! Foliage motion is drawn by the shaders from the sway field
//! (`lithium_core::sway`).

mod emitters;

pub use emitters::{EmitterId, Emitters};
