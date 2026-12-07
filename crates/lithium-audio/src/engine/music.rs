//! The engine's side of the music service: gathering the listener's
//! surroundings from the acoustic state it already holds, and stepping
//! the service once a frame.

use glam::Vec3;
use lithium_core::World;

use crate::engine::{AudioEngine, AudioInputs};
use crate::layers::wind_at_frame;
use crate::music::{MusicEnv, MusicService, MusicStatus};

impl AudioEngine {
    /// The surroundings the music reacts to, at `listener` (frame
    /// metres).
    pub(crate) fn music_env(&self, world: &World, listener: Vec3, time_s: f64) -> MusicEnv {
        // In the water as it is drawn: under the sea's waves, in moving
        // water.
        let underwater = lithium_core::sea::in_liquid(world, self.frame.to_world(listener));
        let (wind_mps, gust) = wind_at_frame(&world.wind, self.frame, listener, time_s);
        MusicEnv {
            enclosure: self.enclosure,
            t60_s: self.room.t60,
            openness: self.openness,
            underwater,
            wind_mps,
            gust,
        }
    }

    /// Step the music service (called by `update`).
    pub(crate) fn update_music(&mut self, inputs: &AudioInputs<'_>, listener: Vec3) {
        if self.music.is_none() {
            return;
        }
        let env = self.music_env(inputs.world, listener, inputs.time_s);
        let user_db = self.settings.music_db.clamp(-60.0, 12.0);
        if let Some(music) = self.music.as_mut() {
            music.update(inputs.dt, &env, user_db, self.backend.as_mut());
        }
    }

    /// The music service, when the pack lists tracks.
    pub fn music(&self) -> Option<&MusicService> {
        self.music.as_ref()
    }

    /// What the music is doing now.
    pub fn music_status(&self) -> Option<MusicStatus> {
        self.music.as_ref().map(MusicService::status)
    }

    /// Silence the music (or not) without stopping its clock.
    pub fn set_music_muted(&mut self, muted: bool) {
        if let Some(m) = self.music.as_mut() {
            m.muted = muted;
        }
    }
}
