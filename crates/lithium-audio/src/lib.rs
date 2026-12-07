//! Lithium's sound engine: a voxel-driven ambience with ray-traced reverb
//! and occlusion (`docs/systems/audio.md`, `docs/systems/audio-math.md`).
//!
//! Presentation only: the engine reads the world after `Session::update`
//! returns (always at a tick boundary) and never writes it; nothing it
//! holds enters saves, recordings or state hashes, and its random numbers
//! come from `lithium_core::hash` of stable data.
//!
//! - [`voice`]: what an emitter sounds like on the audio thread, steered
//!   by lock-free [`voice::VoiceControls`].
//! - [`mixer`]: the [`mixer::AudioBackend`] trait, the null, device and
//!   capture outputs, the reverb bank and the limiter.
//! - [`soundmap`] and [`aggregate`]: per-chunk counts of sounding
//!   voxels, patched from the world's observer, aggregated into a fixed
//!   budget of listener-relative virtual emitters.
//! - [`category`], [`layers`], [`table`]: categories, the layers that
//!   drive them, and `sounds.toml`.
//! - [`engine`]: [`AudioEngine`], updated once per frame.

#![warn(missing_docs)]
#![warn(unreachable_pub)]

pub mod acoustics;
pub mod aggregate;
pub mod category;
pub mod engine;
pub mod engine_events;
pub mod events;
pub mod footsteps;
pub mod frame;
pub mod layers;
pub mod mixer;
pub mod music;
pub mod report;
pub mod sample_set;
pub mod samples;
pub mod settings;
pub mod sound_ref;
pub mod soundmap;
pub mod table;
pub mod timing;
pub mod voice;
pub mod voices;

pub use category::{AmbienceLayer, AmbienceRegistry, CategoryDef};
pub use engine::{AudioContent, AudioEngine, AudioInputs};
pub use events::SoundEvent;
pub use frame::AudioFrame;
pub use settings::AudioSettings;
pub use sound_ref::SoundRef;
pub use table::SoundTable;
pub use voices::VoiceRegistry;

/// What a game uses.
pub mod prelude {
    pub use crate::category::{
        AmbienceLayer, AmbienceRegistry, CategoryDef, Drive, DriveContext, EmitterInput,
    };
    pub use crate::engine::{AudioContent, AudioEngine, AudioInputs};
    pub use crate::engine_events::Walker;
    pub use crate::events::SoundEvent;
    pub use crate::mixer::{
        AudioBackend, AudioError, CaptureBackend, EmitterDesc, EmitterState, ListenerPose,
        NullBackend, RoomState, Volumes,
    };
    pub use crate::sample_set::{Pick, SampleLibrary, SampleSet};
    pub use crate::samples::{SampleBank, SampleSource};
    pub use crate::settings::AudioSettings;
    pub use crate::sound_ref::SoundRef;
    pub use crate::table::SoundTable;
    pub use crate::voice::{Voice, VoiceControls};
    pub use crate::voices::{VoiceArgs, VoiceRegistry};
}
