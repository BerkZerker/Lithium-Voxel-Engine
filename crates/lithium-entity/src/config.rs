//! `player.toml`: a content pack's player (characters.md §2): the walking
//! box, the controller that moves it and that controller's numbers. Every
//! number is a serde field with a default.

use serde::Deserialize;
use thiserror::Error;

use crate::glider::GliderParams;
use crate::player::{WALKER, WalkerParams};

/// Why `player.toml` was refused.
#[derive(Debug, Error)]
pub enum PlayerConfigError {
    /// Not valid TOML or not the schema.
    #[error("{0}")]
    Toml(#[from] toml::de::Error),
    /// A field is out of range.
    #[error("player: {0}")]
    Invalid(String),
}

/// The player a pack spawns.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlayerConfig {
    /// The controller that moves the player (a
    /// [`crate::player::ControllerRegistry`] name), so a game can swap
    /// the feel without touching the engine.
    pub controller: String,
    /// The walking box's width (x and z), metres.
    pub width_m: f32,
    /// The walking box's height, metres.
    pub height_m: f32,
    /// The default controller's numbers (walking, swimming, flying).
    pub walker: WalkerParams,
    /// The default controller's glider.
    pub glider: GliderParams,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            controller: WALKER.into(),
            width_m: 0.6,
            height_m: 1.8,
            walker: WalkerParams::default(),
            glider: GliderParams::default(),
        }
    }
}

impl PlayerConfig {
    /// Parse `player.toml` and check its numbers.
    pub fn from_toml(text: &str) -> Result<Self, PlayerConfigError> {
        let c: Self = toml::from_str(text)?;
        c.validate()?;
        Ok(c)
    }

    /// Refuse a box or numbers that cannot move a body sensibly.
    pub fn validate(&self) -> Result<(), PlayerConfigError> {
        if [self.width_m, self.height_m]
            .iter()
            .any(|v| !(v.is_finite() && *v > 0.0))
        {
            return Err(PlayerConfigError::Invalid(format!(
                "width_m {} and height_m {} must be positive",
                self.width_m, self.height_m
            )));
        }
        self.walker.validate().map_err(PlayerConfigError::Invalid)?;
        self.glider.validate().map_err(PlayerConfigError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::PlayerConfig;

    #[test]
    fn parses_and_checks() {
        let c = PlayerConfig::from_toml("height_m = 1.6\n[walker]\nspeed_mps = 3.0").unwrap();
        assert_eq!(c.height_m, 1.6);
        assert_eq!(c.width_m, 0.6);
        assert_eq!(c.walker.speed_mps, 3.0);
        assert_eq!(c.controller, "walker");
        assert_eq!(
            PlayerConfig::from_toml("").unwrap(),
            PlayerConfig::default()
        );
        for bad in [
            "width_m = 0",
            "height_m = -1",
            "speed = 3",
            "[walker]\nspeed_mps = -1",
            "[walker]\nrun = 1",
            "[glider]\nstall_mps = 30",
            "[glider]\nwings = 2",
        ] {
            assert!(PlayerConfig::from_toml(bad).is_err(), "{bad}");
        }
    }
}
