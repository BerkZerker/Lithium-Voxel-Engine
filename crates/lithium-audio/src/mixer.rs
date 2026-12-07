//! The output side: the [`AudioBackend`] trait and its built-ins
//! (`docs/systems/audio.md` "Output and mixer").
//!
//! The engine describes the mix (a listener, a fixed set of emitters with
//! a voice each, a room) and a backend realises it. [`NullBackend`] plays
//! nothing (tests, `--no-audio`-like runs, `--audio-report`); the kira
//! mixer ([`kira_mixer::KiraMixer`]) runs it through kira, either to the
//! audio device ([`KiraBackend`], feature `playback`) or into a buffer
//! ([`CaptureBackend`], offline WAVs). A game replaces the whole output
//! (FMOD, Wwise, a console SDK) by implementing [`AudioBackend`].

pub mod capture;
pub mod kira_mixer;
pub mod limiter;
pub mod reverb;

use glam::Vec3;
use thiserror::Error;

use crate::voice::Voice;

pub use capture::CaptureBackend;
#[cfg(feature = "playback")]
pub use kira_mixer::KiraBackend;

/// Why an output could not be opened or an emitter added.
#[derive(Debug, Error)]
pub enum AudioError {
    /// The device or the mixer failed to start.
    #[error("audio output: {0}")]
    Output(String),
    /// The mixer has no room for another track.
    #[error("audio mixer: no room for another emitter ({0})")]
    Capacity(String),
    /// A WAV file could not be written.
    #[error("writing {path}: {message}")]
    Wav {
        /// The file.
        path: String,
        /// What went wrong.
        message: String,
    },
}

/// Where the listener is and where it faces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ListenerPose {
    /// Position in world metres (`f64`: the engine measures everything
    /// from a lattice point near it, [`crate::frame::AudioFrame`]).
    pub position: glam::DVec3,
    /// Yaw in radians (0 faces -Z, positive turns left; the camera's).
    pub yaw: f32,
    /// Pitch in radians (positive looks up).
    pub pitch: f32,
}

impl ListenerPose {
    /// The orientation as a rotation of the default listener (facing -Z,
    /// +X to the right).
    pub fn rotation(&self) -> glam::Quat {
        glam::Quat::from_rotation_y(self.yaw) * glam::Quat::from_rotation_x(self.pitch)
    }
}

impl Default for ListenerPose {
    fn default() -> Self {
        Self {
            position: glam::DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
        }
    }
}

/// How an emitter is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// At a position, panned and occluded (virtual emitters, events).
    Spatial,
    /// Around the listener, not panned (the open-air wind, the cave bed).
    Ambient,
}

/// Which volume group an emitter belongs to (machine settings, M1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// The ambience bed.
    Ambience,
    /// Event sounds (footsteps, digs, breaks, impacts, splashes).
    Events,
}

/// An emitter as created.
#[derive(Debug, Clone, PartialEq)]
pub struct EmitterDesc {
    /// Name for logs and reports (`leaves.ne`, `event.3`).
    pub name: String,
    /// Spatial or ambient.
    pub placement: Placement,
    /// Volume group.
    pub group: Group,
}

/// An emitter's per-frame state (the voice's level and parameters go
/// through its [`crate::voice::VoiceControls`] instead).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmitterState {
    /// Position in metres in the engine's [`crate::frame::AudioFrame`]
    /// (ignored for [`Placement::Ambient`]).
    pub position: Vec3,
    /// Low-pass cutoff of the direct path in Hz (occlusion; 20 kHz open).
    pub cutoff_hz: f32,
    /// Linear gain of the send to the reverb.
    pub send: f32,
    /// Whether the emitter sounds: a silent one may be paused (kira skips
    /// a paused track's mixing and panning).
    pub active: bool,
}

impl Default for EmitterState {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            cutoff_hz: OPEN_CUTOFF_HZ,
            send: 0.0,
            active: true,
        }
    }
}

/// Cutoff of an unoccluded path.
pub const OPEN_CUTOFF_HZ: f32 = 20_000.0;

/// The room the listener stands in, as the reverb needs it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoomState {
    /// Decay time in seconds (picks and crossfades the reverb slots).
    pub t60_s: f32,
    /// Delay before the reverb starts, seconds.
    pub predelay_s: f32,
}

impl Default for RoomState {
    fn default() -> Self {
        Self {
            t60_s: 0.8,
            predelay_s: 0.01,
        }
    }
}

/// Group volumes in decibels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volumes {
    /// Everything.
    pub master_db: f32,
    /// The ambience bed.
    pub ambience_db: f32,
    /// Event sounds.
    pub events_db: f32,
}

/// The music's state ([`crate::music::MusicService`] produces it each
/// frame): a stereo track outside the emitters, never spatialised.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MusicState {
    /// Level in dB (-60 and below is silence).
    pub volume_db: f32,
    /// Left/right balance, -1 left to 1 right.
    pub pan: f32,
    /// Low-pass cutoff in Hz (muffled when enclosed).
    pub cutoff_hz: f32,
    /// Linear gain of the send to the reverb.
    pub send: f32,
    /// Share of the echo in the sound, 0 (none) to 1.
    pub echo: f32,
}

/// Index of an emitter in its backend (dense, in creation order).
pub type EmitterId = usize;

/// The output: realises the engine's mix description.
pub trait AudioBackend {
    /// Short name for logs and reports.
    fn name(&self) -> &str;
    /// Output sample rate in Hz.
    fn sample_rate(&self) -> u32;
    /// Create an emitter playing `voice` (once; emitters live as long as
    /// the backend). Returns its id.
    fn add_emitter(
        &mut self,
        desc: &EmitterDesc,
        voice: Box<dyn Voice>,
    ) -> Result<EmitterId, AudioError>;
    /// Move the listener to `position` (metres in the engine's
    /// [`crate::frame::AudioFrame`], as every emitter position) facing
    /// `rotation` ([`ListenerPose::rotation`]).
    fn set_listener(&mut self, position: Vec3, rotation: glam::Quat);
    /// Update one emitter's placement, occlusion and send.
    fn set_emitter(&mut self, id: EmitterId, state: &EmitterState);
    /// Update the room (reverb).
    fn set_room(&mut self, room: &RoomState);
    /// Set the group volumes.
    fn set_volumes(&mut self, volumes: &Volumes);
    /// Start playing the music file at `path` once (the last one stops),
    /// silent until the first [`AudioBackend::set_music`]; returns its
    /// length in seconds. Outputs without music report a refusal.
    fn play_music(&mut self, _path: &std::path::Path) -> Result<f64, AudioError> {
        Err(AudioError::Output("this output plays no music".into()))
    }
    /// Stop the music track now (the service has faded it out).
    fn stop_music(&mut self) {}
    /// Whether a music track is still playing.
    fn music_playing(&self) -> bool {
        false
    }
    /// Steer the music.
    fn set_music(&mut self, _state: &MusicState) {}
    /// The backend as `Any`, to reach a concrete type (the capture
    /// output renders through [`CaptureBackend::output`]).
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }
}

/// Plays nothing: every call is accepted and dropped. For tests, headless
/// runs and machines without an audio device.
#[derive(Debug, Default)]
pub struct NullBackend {
    emitters: usize,
}

impl NullBackend {
    /// A null output.
    pub fn new() -> Self {
        Self::default()
    }
}

impl AudioBackend for NullBackend {
    fn name(&self) -> &str {
        "null"
    }

    fn sample_rate(&self) -> u32 {
        48_000
    }

    fn add_emitter(&mut self, _: &EmitterDesc, _: Box<dyn Voice>) -> Result<EmitterId, AudioError> {
        self.emitters += 1;
        Ok(self.emitters - 1)
    }

    fn set_listener(&mut self, _: Vec3, _: glam::Quat) {}

    fn set_emitter(&mut self, _: EmitterId, _: &EmitterState) {}

    fn set_room(&mut self, _: &RoomState) {}

    fn set_volumes(&mut self, _: &Volumes) {}
}

/// Linear gain to decibels (at least -120).
pub fn to_db(gain: f32) -> f32 {
    if gain <= 1e-6 {
        -120.0
    } else {
        20.0 * gain.log10()
    }
}

/// Decibels to linear gain.
pub fn from_db(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}
