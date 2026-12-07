//! What the engine reads and plays: the per-frame [`AudioInputs`] and the
//! pack's [`AudioContent`] (split from `engine.rs`).

use lithium_core::World;

use crate::mixer::ListenerPose;
use crate::samples::SampleSource;
use crate::table::SoundTable;

/// What the engine reads each frame (always after `Session::update`
/// returned, so at a tick boundary).
#[derive(Clone, Copy)]
pub struct AudioInputs<'a> {
    /// The world (read only).
    pub world: &'a World,
    /// The tick simulation, when one runs (water flux and foam).
    pub sim: Option<&'a lithium_sim::Simulation>,
    /// The listener (the camera).
    pub listener: ListenerPose,
    /// Presentation time in seconds (the wind's clock, as the renderer's).
    pub time_s: f64,
    /// Real seconds since the previous update.
    pub dt: f32,
    /// Hour of the day, 0..24 (birds, insects).
    pub hour: f32,
    /// The walking player, for footsteps (`None` while flying).
    pub walker: Option<crate::engine_events::Walker>,
}

/// What the engine plays: the sound table, where the pack's sample files
/// are, and the pack's tool presets (to name a destroy's tool).
#[derive(Debug, Clone)]
pub struct AudioContent {
    /// `sounds.toml`.
    pub table: SoundTable,
    /// Where sample files are read from ([`SampleSource::None`]: every
    /// sound plays its procedural voice).
    pub samples: SampleSource,
    /// Play sample sets (`--audio-samples off` clears it: procedural
    /// voices only, for A/B).
    pub use_samples: bool,
    /// Tool names and parameters (`tools.toml`).
    pub tools: Vec<(String, lithium_core::destruct::ToolParams)>,
    /// `music.toml`: the music service plays when it lists tracks.
    pub music: crate::music::MusicConfig,
}

impl Default for AudioContent {
    fn default() -> Self {
        Self {
            table: SoundTable::default(),
            samples: SampleSource::None,
            use_samples: true,
            tools: Vec::new(),
            music: crate::music::MusicConfig::default(),
        }
    }
}
