//! The music service (`docs/systems/audio.md` "Music"): a pack's
//! `music.toml` lists tracks; the service picks one after a silence,
//! fades it in, plays it through, fades it out and waits again. While it
//! plays, its level breathes and the place the listener is in colours it
//! from the acoustic state the engine already computed: a cave rings and
//! echoes, water muffles and burbles it, a gale breaks it into patches.
//! Presentation only: driven by real seconds, never the tick.

mod config;
mod drift;
mod environment;
mod playlist;

pub use config::{EnvironmentConfig, MusicConfig, MusicFileError, Track};
pub use drift::MusicDrift;
pub use environment::{MusicEnv, Processing, Processor};
pub use playlist::{Cue, Playlist};

use crate::mixer::{AudioBackend, MusicState, from_db, to_db};

/// The level while muted, dB.
const MUTED_DB: f32 = -80.0;

/// What the service is doing, for reports and the settings menu.
#[derive(Debug, Clone, PartialEq)]
pub struct MusicStatus {
    /// The track playing (its name), if any.
    pub track: Option<String>,
    /// Seconds into it.
    pub position_s: f32,
    /// What the place does to it now.
    pub processing: Processing,
}

/// The service (see the module docs).
pub struct MusicService {
    cfg: MusicConfig,
    playlist: Playlist,
    drift: MusicDrift,
    processor: Processor,
    /// Silenced (the clock and the processing run on underneath).
    pub muted: bool,
    processing: Processing,
}

impl MusicService {
    /// A service for `cfg`; `None` when the pack lists no track.
    pub fn new(cfg: &MusicConfig, seed: u32) -> Option<Self> {
        if cfg.tracks.is_empty() {
            return None;
        }
        let mut processor = Processor::new(cfg.environment.clone(), seed ^ 0x5EED);
        let processing = processor.step(0.0, &MusicEnv::default());
        Some(Self {
            cfg: cfg.clone(),
            playlist: Playlist::new(cfg, seed),
            drift: MusicDrift::new(cfg, seed ^ 0xD21F),
            processor,
            muted: false,
            processing,
        })
    }

    /// The tracks.
    pub fn tracks(&self) -> &[Track] {
        &self.cfg.tracks
    }

    /// The service's state now.
    pub fn status(&self) -> MusicStatus {
        MusicStatus {
            track: self
                .playlist
                .playing()
                .map(|i| self.cfg.tracks[i].name.clone()),
            position_s: self.playlist.position_s().unwrap_or(0.0),
            processing: self.processing,
        }
    }

    /// Advance `dt` real seconds in `env`, with the user's music volume
    /// `user_db`, and steer `backend`.
    pub fn update(
        &mut self,
        dt: f32,
        env: &MusicEnv,
        user_db: f32,
        backend: &mut dyn AudioBackend,
    ) {
        match self.playlist.step(dt) {
            Some(Cue::Start(i)) => self.start(i, backend),
            Some(Cue::Stop) => backend.stop_music(),
            None => {}
        }
        if self.playlist.playing().is_some() && !backend.music_playing() {
            log::debug!("music: the stream ended early");
            self.playlist.ended();
        }
        // The place colours the music whether or not it plays, so a
        // track that starts in a cave starts as a cave track.
        let p = self.processor.step(dt, env);
        self.processing = p;
        let Some(track) = self.playlist.playing() else {
            return;
        };
        let (swell_db, pan) = self.drift.step(dt);
        let volume_db = if self.muted {
            MUTED_DB
        } else {
            to_db(self.playlist.fade())
                + swell_db
                + self.cfg.tracks[track].gain_db
                + user_db
                + p.gain_db
        };
        backend.set_music(&MusicState {
            volume_db,
            pan,
            cutoff_hz: p.cutoff_hz,
            send: p.send,
            echo: p.echo_mix,
        });
    }

    fn start(&mut self, i: usize, backend: &mut dyn AudioBackend) {
        let Some(path) = self.cfg.path(i) else {
            log::warn!("music: the pack has no directory; no music");
            self.playlist.failed();
            return;
        };
        match backend.play_music(&path) {
            Ok(len) => {
                log::info!("music: {} ({:.0} s)", self.cfg.tracks[i].name, len);
                self.playlist.started(len as f32);
            }
            Err(e) => {
                log::warn!("music: {}: {e}", self.cfg.tracks[i].name);
                self.playlist.failed();
            }
        }
    }
}

/// The user's music volume as a linear gain (reports).
pub fn user_gain(user_db: f32) -> f32 {
    from_db(user_db)
}
