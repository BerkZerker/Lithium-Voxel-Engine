//! Per-machine audio settings (presentation only; stored in the machine
//! settings file next to the render quality).

use serde::{Deserialize, Serialize};

/// What a machine chooses for its sound: volumes, the voice budget, the
/// panning strength and the acoustics rate. Never anything the world
/// does.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// Open the audio device (off: compute nothing, play nothing).
    pub enabled: bool,
    /// Master volume in dB.
    pub master_db: f32,
    /// Ambience bed volume in dB.
    pub ambience_db: f32,
    /// Event sounds volume in dB.
    pub events_db: f32,
    /// Background music volume in dB, on top of its swell (the client's
    /// music bed, `lithium-app`'s `audio.rs`).
    pub music_db: f32,
    /// Event voices playing at once (the oldest is reused beyond it).
    pub event_voices: u32,
    /// Panning strength of spatial sounds, 0 (mono) to 1 (hard panning).
    pub spatialization: f32,
    /// Acoustic ray updates per second.
    pub acoustics_hz: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            master_db: 0.0,
            ambience_db: 0.0,
            events_db: 0.0,
            music_db: 0.0,
            event_voices: 16,
            spatialization: 0.7,
            acoustics_hz: 10.0,
        }
    }
}

impl AudioSettings {
    /// The group volumes.
    pub fn volumes(&self) -> crate::mixer::Volumes {
        crate::mixer::Volumes {
            master_db: self.master_db.clamp(-60.0, 12.0),
            ambience_db: self.ambience_db.clamp(-60.0, 12.0),
            events_db: self.events_db.clamp(-60.0, 12.0),
        }
    }
}
