//! An example mod for Lithium: **clay**, built only through the engine's
//! public API, the way a game would (the walkthrough in
//! `docs/systems/extending.md` follows this crate step by step).
//!
//! 1. Two materials with destruction physics ([`Clay::register`]): wet
//!    clay, soft and granular, and fired clay, hard and brittle, with a
//!    cracked damage stage.
//! 2. A generator stage ([`ClayPits`]): discs of wet clay in the meadow on
//!    a hashed 24 m grid, inserted after the default `strata` stage.
//! 3. A tick rule ([`ClayDries`]): wet clay a player dug or placed dries
//!    into fired clay unless water touches it.
//! 4. A tool preset ([`trowel`]): a narrow, weak digging tool that is
//!    full strength only on soil-like (granular) materials.
//! 5. A custom command ([`Kiln`]): fire every wet clay voxel within a
//!    radius at once, through the command path, so it is logged, recorded
//!    and replayed by name.
//!
//! [`Game`] wires it all into a session: the default content pack plus
//! the mod, a streamer, the tick simulation and an offscreen renderer.
//! `cargo run --release -p mod-sample` writes a screenshot.

#![warn(missing_docs)]
#![warn(unreachable_pub)]

mod game;
mod kiln;
mod pits;
mod rule;

pub use game::Game;
pub use kiln::{KILN, Kiln};
pub use pits::{ClayPits, Pit};
pub use rule::{CLAY_DRIES, ClayDries};

use lithium_core::destruct::{DebrisMode, MaterialPhysics, ToolClass, ToolPreset};
use lithium_core::materials::{Look, MaterialRegistry, PaletteError};

/// The mod's materials, by id in the world's registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clay {
    /// `mod_clay_wet`.
    pub wet: u8,
    /// `mod_clay_fired`.
    pub fired: u8,
    /// The pack's `water` (what keeps clay wet).
    pub water: u8,
}

impl Clay {
    /// Register the clay materials in `materials` (before the first step:
    /// the registry closes then). Names carry the mod's prefix; saves
    /// store names, so a pack that renumbers the table still loads.
    pub fn register(materials: &mut MaterialRegistry) -> Result<Self, PaletteError> {
        // Wet clay: softer than dirt (dirt drains 1.0), slumps like soil
        // into steep piles and holds a little overhang.
        let wet = materials.register_look(
            "mod_clay_wet",
            Look::srgb([0.47, 0.42, 0.40]).with_roughness(0.6),
            MaterialPhysics::solid(0.8, 0.9, 1800.0)
                .granular(40.0, 0.3)
                .with_halo(0.1),
        )?;
        // Fired clay: hard and brittle, two hits of a power 12 tool, then
        // it shatters into rigid chunks.
        let fired = materials.register_look(
            "mod_clay_fired",
            Look::srgb([0.80, 0.40, 0.22]).with_roughness(0.8),
            MaterialPhysics::solid(5.0, 0.85, 2000.0)
                .with_feel(0.7, 0.3)
                .with_debris(DebrisMode::Rigid),
        )?;
        materials.set_toughness(fired, 24);
        let water = materials
            .id_of("water")
            .ok_or_else(|| PaletteError::Missing("water".into()))?;
        Ok(Self { wet, fired, water })
    }
}

/// The trowel: a small force (it removes about 0.3 m of dirt), strongly
/// forward like a narrow scoop, full strength on soil (sand, dirt, wet
/// clay) and foliage and a tenth on everything else.
pub fn trowel() -> ToolPreset {
    let mut t = ToolPreset::new("mod_trowel", 0.3, 3.0);
    t.strength = [0.1; ToolClass::COUNT];
    t.strength[ToolClass::Soil.index()] = 1.0;
    t.strength[ToolClass::Foliage.index()] = 1.0;
    t
}
