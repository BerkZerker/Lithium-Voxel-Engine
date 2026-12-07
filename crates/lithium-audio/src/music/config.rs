//! `music.toml`: a pack's music (`docs/systems/audio.md` "Music"): the
//! tracks, how they follow one another, how the level breathes, and how
//! the places the listener goes change what they hear.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// One track of the pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    /// Its name in logs and reports.
    pub name: String,
    /// The file, relative to the pack (Ogg Vorbis, WAV or FLAC).
    pub file: String,
    /// Level on top of the user's music volume, dB.
    #[serde(default)]
    pub gain_db: f32,
    /// How often it is picked next to the others.
    #[serde(default = "one")]
    pub weight: f32,
}

fn one() -> f32 {
    1.0
}

/// How the places the listener is in colour the music.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentConfig {
    /// Low-pass in a closed cave, Hz (open air is unfiltered).
    pub cave_cutoff_hz: f32,
    /// Reverb send in the open and in a closed cave.
    pub cave_send: [f32; 2],
    /// Seconds between the echoes of a cave.
    pub echo_s: f32,
    /// Each echo's level against the one before, dB.
    pub echo_feedback_db: f32,
    /// Echo share of the sound in a closed, long-ringing cave (0 to 1).
    pub echo_mix: f32,
    /// Low-pass under water, Hz (it burbles around this).
    pub water_cutoff_hz: f32,
    /// Level under water, dB.
    pub water_gain_db: f32,
    /// How fast the burble moves, Hz.
    pub burble_hz: f32,
    /// Level wobble of the burble, +- dB.
    pub burble_db: f32,
    /// Wind speed (m/s) where the music starts to break up, and where it
    /// is as patchy as it gets.
    pub wind_mps: [f32; 2],
    /// Patches per second in a gale.
    pub patch_hz: f32,
    /// How far a patch drops the level in a gale, dB.
    pub patch_db: f32,
    /// How much a gust ducks the music in a gale, dB.
    pub gust_db: f32,
}

impl Default for EnvironmentConfig {
    fn default() -> Self {
        Self {
            cave_cutoff_hz: 2400.0,
            cave_send: [0.25, 1.6],
            echo_s: 0.42,
            echo_feedback_db: -8.0,
            echo_mix: 0.3,
            water_cutoff_hz: 520.0,
            water_gain_db: -5.0,
            burble_hz: 0.8,
            burble_db: 2.5,
            wind_mps: [5.0, 14.0],
            patch_hz: 1.3,
            patch_db: 12.0,
            gust_db: 2.5,
        }
    }
}

/// The whole file (see the module docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MusicConfig {
    /// Silence before the first track after the game starts, seconds.
    pub first_delay_s: f32,
    /// Silence between two tracks, shortest and longest, seconds.
    pub gap_s: [f32; 2],
    /// A track fades in over this long, seconds.
    pub fade_in_s: f32,
    /// A track fades out over its last seconds.
    pub fade_out_s: f32,
    /// The level swells between the floor and the peak over
    /// `swell_s` and the balance wanders (an ambient bed); off plays a
    /// track at its own level.
    pub swell: bool,
    /// Level at the top of a swell, dB.
    pub peak_db: f32,
    /// Level at the bottom of a swell, dB.
    pub floor_db: f32,
    /// Shortest and longest swell, seconds.
    pub swell_s: [f32; 2],
    /// Widest balance either side (1 is one speaker only).
    pub pan_reach: f32,
    /// Environment colouring.
    pub environment: EnvironmentConfig,
    /// The tracks (none: no music).
    #[serde(default, rename = "track", skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Track>,
    /// The pack directory the track files are relative to (set by the
    /// loader; a pack built into the binary has none and plays no music).
    #[serde(skip)]
    pub root: Option<PathBuf>,
}

impl Default for MusicConfig {
    fn default() -> Self {
        Self {
            first_delay_s: 8.0,
            gap_s: [30.0, 90.0],
            fade_in_s: 6.0,
            fade_out_s: 8.0,
            swell: true,
            peak_db: -6.0,
            floor_db: -40.0,
            swell_s: [30.0, 90.0],
            pan_reach: 0.6,
            environment: EnvironmentConfig::default(),
            tracks: Vec::new(),
            root: None,
        }
    }
}

/// Why `music.toml` was refused.
#[derive(Debug, Error)]
pub enum MusicFileError {
    /// Not valid TOML for this schema.
    #[error("music.toml: {0}")]
    Parse(String),
    /// A value is out of range.
    #[error("music.toml: {0}")]
    Invalid(String),
}

impl MusicConfig {
    /// Parse `music.toml` text.
    pub fn from_toml(text: &str) -> Result<Self, MusicFileError> {
        let c: Self = toml::from_str(text).map_err(|e| MusicFileError::Parse(e.to_string()))?;
        c.check()?;
        Ok(c)
    }

    /// The config as `music.toml` text.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// This config as a pack's `music.toml`, with the pack header.
    pub fn to_pack_toml(&self) -> String {
        format!(
            "# Lithium music (docs/systems/audio.md \"Music\"): how tracks follow one\n\
             # another, how their level breathes, how caves, water and wind colour\n\
             # them, and the tracks themselves ([[track]] rows with a name and a\n\
             # file relative to this directory). No tracks, no music. This file is\n\
             # the engine's default written out (a golden test keeps them equal):\n\
             # LITHIUM_WRITE_EXAMPLE_PACK=1 cargo test -p lithium-content\n\
             # the_example_pack rewrites it.\n\n{}",
            self.to_toml()
        )
    }

    /// Refuse ranges that make no sense and tracks without a file.
    pub fn check(&self) -> Result<(), MusicFileError> {
        let bad = |m: String| Err(MusicFileError::Invalid(m));
        if self.gap_s[0] < 0.0 || self.gap_s[1] < self.gap_s[0] {
            return bad(format!("gap_s {:?} is not 0 <= min <= max", self.gap_s));
        }
        if self.swell_s[0] <= 0.0 || self.swell_s[1] < self.swell_s[0] {
            return bad(format!("swell_s {:?} is not 0 < min <= max", self.swell_s));
        }
        if self.fade_in_s < 0.0 || self.fade_out_s < 0.0 || self.first_delay_s < 0.0 {
            return bad("fades and delays must not be negative".into());
        }
        if !(0.0..=1.0).contains(&self.pan_reach) {
            return bad(format!("pan_reach {} is outside 0..=1", self.pan_reach));
        }
        if self.floor_db > self.peak_db {
            return bad("floor_db is above peak_db".into());
        }
        let e = &self.environment;
        if e.wind_mps[1] <= e.wind_mps[0] || e.echo_s <= 0.0 || e.patch_hz <= 0.0 {
            return bad("environment: wind_mps must rise, echo_s and patch_hz be positive".into());
        }
        for t in &self.tracks {
            if t.file.is_empty() || t.weight <= 0.0 {
                return bad(format!(
                    "track {:?} needs a file and a weight above 0",
                    t.name
                ));
            }
        }
        Ok(())
    }

    /// The file of track `i` on disk, when the pack has a directory.
    pub fn path(&self, i: usize) -> Option<PathBuf> {
        Some(self.root.as_ref()?.join(&self.tracks.get(i)?.file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_round_trip_and_unknown_keys_fail() {
        let c = MusicConfig::default();
        let back = MusicConfig::from_toml(&c.to_toml()).expect("parses");
        assert_eq!(c, back);
        assert!(MusicConfig::from_toml("swel = true").is_err());
    }

    #[test]
    fn tracks_parse_with_defaults() {
        let c = MusicConfig::from_toml(
            "[[track]]\nname = \"ambient\"\nfile = \"music/ambient.ogg\"\n\n[[track]]\nname = \"b\"\nfile = \"b.ogg\"\nweight = 2.0\ngain_db = -3.0\n",
        )
        .expect("parses");
        assert_eq!(c.tracks.len(), 2);
        assert_eq!(c.tracks[0].weight, 1.0);
        assert_eq!(c.tracks[1].gain_db, -3.0);
        assert_eq!(c.path(0), None, "no pack directory, no path");
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in [
            "gap_s = [10.0, 5.0]",
            "pan_reach = 2.0",
            "floor_db = 0.0\npeak_db = -6.0",
            "[[track]]\nname = \"x\"\nfile = \"\"\n",
            "[[track]]\nname = \"x\"\nfile = \"a.ogg\"\nweight = 0.0\n",
            "[environment]\nwind_mps = [9.0, 3.0]",
        ] {
            assert!(MusicConfig::from_toml(bad).is_err(), "{bad}");
        }
    }
}
