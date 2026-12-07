//! The kira mixer behind [`super::KiraBackend`] and
//! [`super::CaptureBackend`]: one spatial (or plain) sub-track per
//! emitter under an ambience and an events group, a low-pass filter per
//! emitter for occlusion, a send to the [`super::reverb::ReverbBank`] track, and the
//! [`super::limiter::Limiter`] on the main track.
//!
//! Spatial tracks pan with `spatialization_strength` 0.7 by default
//! (gentle cross-feed avoids fatiguing hard panning on headphones) and
//! no kira distance attenuation:
//! the engine's aggregation already folds distance into each emitter's
//! level.

use std::sync::Arc;
use std::time::Duration;

use kira::effect::delay::{DelayBuilder, DelayHandle};
use kira::effect::filter::{FilterBuilder, FilterHandle};
use kira::listener::ListenerHandle;
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle};
use kira::sound::{FromFileError, Sound, SoundData};
use kira::track::{
    MainTrackBuilder, SendTrackBuilder, SendTrackHandle, SpatialTrackBuilder, SpatialTrackHandle,
    TrackBuilder, TrackHandle,
};
use kira::{AudioManager, AudioManagerSettings, Decibels, Frame, Mix, Panning, Tween};

use super::limiter::LimiterBuilder;
use super::reverb::{ReverbBankBuilder, ReverbControls};
use super::{
    AudioBackend, AudioError, EmitterDesc, EmitterId, EmitterState, Group, MusicState, Placement,
    RoomState, Volumes,
};
use crate::voice::Voice;

/// Kira's internal buffer (frames per mixer pass).
pub const INTERNAL_BUFFER: usize = 256;

/// The device output (cpal: ALSA on Linux, CoreAudio on macOS).
#[cfg(feature = "playback")]
pub type KiraBackend = KiraMixer<kira::backend::cpal::CpalBackend>;

/// Plays a [`Voice`] as a kira sound that never finishes.
struct VoiceSound {
    voice: Box<dyn Voice>,
    rate: f32,
}

impl Sound for VoiceSound {
    fn process(&mut self, out: &mut [Frame], dt: f64, _info: &kira::info::Info) {
        let rate = (1.0 / dt) as f32;
        if rate != self.rate {
            self.rate = rate;
            self.voice.set_sample_rate(rate);
        }
        self.voice.render(out);
    }

    fn finished(&self) -> bool {
        false
    }
}

struct VoiceSoundData(Box<dyn Voice>);

impl SoundData for VoiceSoundData {
    type Error = ();
    type Handle = ();

    fn into_sound(self) -> Result<(Box<dyn Sound>, Self::Handle), Self::Error> {
        Ok((
            Box::new(VoiceSound {
                voice: self.0,
                rate: 0.0,
            }),
            (),
        ))
    }
}

enum Track {
    Spatial(SpatialTrackHandle),
    Plain(TrackHandle),
}

struct Emitter {
    track: Track,
    filter: FilterHandle,
    last: Option<EmitterState>,
}

/// The music: its track (filter, echo and reverb send) and the stream
/// playing on it.
struct Music {
    track: TrackHandle,
    filter: FilterHandle,
    echo: DelayHandle,
    sound: Option<StreamingSoundHandle<FromFileError>>,
    last: Option<MusicState>,
}

/// Parameter changes glide over this long (positions, filters, sends).
const GLIDE: Duration = Duration::from_millis(120);

fn glide() -> Tween {
    Tween {
        duration: GLIDE,
        ..Default::default()
    }
}

fn mint(v: glam::Vec3) -> mint::Vector3<f32> {
    mint::Vector3 {
        x: v.x,
        y: v.y,
        z: v.z,
    }
}

fn mint_quat(q: glam::Quat) -> mint::Quaternion<f32> {
    mint::Quaternion {
        v: mint(glam::Vec3::new(q.x, q.y, q.z)),
        s: q.w,
    }
}

fn send_db(gain: f32) -> Decibels {
    Decibels(super::to_db(gain).max(Decibels::SILENCE.0))
}

/// A kira mixer over the kira backend `B` (see the module docs).
pub struct KiraMixer<B: kira::backend::Backend> {
    manager: AudioManager<B>,
    listener: ListenerHandle,
    ambience: TrackHandle,
    events: TrackHandle,
    reverb: SendTrackHandle,
    reverb_controls: Arc<ReverbControls>,
    emitters: Vec<Emitter>,
    music: Option<Music>,
    spatialization: f32,
    sample_rate: u32,
    name: String,
}

impl<B: kira::backend::Backend> KiraMixer<B>
where
    B::Error: std::fmt::Display,
{
    /// Open the mixer on a kira backend with `settings`; `spatialization`
    /// is the spatial tracks' strength (0 mono, 1 hard panning).
    pub fn with_settings(
        settings: B::Settings,
        sample_rate: u32,
        spatialization: f32,
        name: &str,
    ) -> Result<Self, AudioError> {
        let mut manager = AudioManager::<B>::new(AudioManagerSettings {
            main_track_builder: MainTrackBuilder::new().with_effect(LimiterBuilder::default()),
            internal_buffer_size: INTERNAL_BUFFER,
            backend_settings: settings,
            capacities: Default::default(),
        })
        .map_err(|e| AudioError::Output(e.to_string()))?;
        let cap = |what: &str| AudioError::Capacity(what.to_string());
        let mut send = SendTrackBuilder::new();
        let reverb_controls = send.add_effect(ReverbBankBuilder);
        let reverb = manager
            .add_send_track(send)
            .map_err(|_| cap("reverb send track"))?;
        let ambience = manager
            .add_sub_track(TrackBuilder::new())
            .map_err(|_| cap("ambience group"))?;
        let events = manager
            .add_sub_track(TrackBuilder::new())
            .map_err(|_| cap("events group"))?;
        let listener = manager
            .add_listener(mint(glam::Vec3::ZERO), mint_quat(glam::Quat::IDENTITY))
            .map_err(|_| cap("listener"))?;
        Ok(Self {
            manager,
            listener,
            ambience,
            events,
            reverb,
            reverb_controls,
            emitters: Vec::new(),
            music: None,
            spatialization: spatialization.clamp(0.0, 1.0),
            sample_rate,
            name: name.to_string(),
        })
    }

    /// The underlying kira backend (the capture output renders through it).
    pub fn kira_backend_mut(&mut self) -> &mut B {
        self.manager.backend_mut()
    }
}

#[cfg(feature = "playback")]
impl KiraMixer<kira::backend::cpal::CpalBackend> {
    /// Open the default audio device. A machine without one gets an
    /// error (the caller falls back to [`super::NullBackend`] with a
    /// warning).
    pub fn open_device(spatialization: f32) -> Result<Self, AudioError> {
        use cpal::traits::{DeviceTrait as _, HostTrait as _};
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioError::Output("no default output device".into()))?;
        let rate = device
            .default_output_config()
            .map(|c| c.sample_rate())
            .unwrap_or(48_000);
        log::info!(
            "audio: {} output, {} Hz",
            device
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| "default".into()),
            rate
        );
        // Without a device of its own kira asks cpal for the default
        // device and its config every 500 ms to follow a change; on Linux
        // each ask opens the ALSA default PCM through the PipeWire
        // plugin, a new PipeWire context with real-time threads twice a
        // second. There the default PCM follows the system's default sink
        // itself, so the device is handed over (a lost device still
        // restarts on the default); elsewhere kira keeps following it.
        let settings = kira::backend::cpal::CpalBackendSettings {
            device: cfg!(target_os = "linux").then_some(device),
            config: None,
        };
        Self::with_settings(settings, rate, spatialization, "kira")
    }
}

impl<B: kira::backend::Backend + 'static> AudioBackend for KiraMixer<B>
where
    B::Error: std::fmt::Display,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn add_emitter(
        &mut self,
        desc: &EmitterDesc,
        voice: Box<dyn Voice>,
    ) -> Result<EmitterId, AudioError> {
        let cap = || AudioError::Capacity(desc.name.clone());
        let group = match desc.group {
            Group::Ambience => &mut self.ambience,
            Group::Events => &mut self.events,
        };
        let reverb = self.reverb.id();
        let (track, filter) = match desc.placement {
            Placement::Spatial => {
                let mut b = SpatialTrackBuilder::new()
                    .sound_capacity(2)
                    .sub_track_capacity(1)
                    .attenuation_function(None)
                    .spatialization_strength(self.spatialization)
                    .with_send(reverb, Decibels::SILENCE);
                let filter = b.add_effect(FilterBuilder::new().cutoff(20_000.0));
                let mut t = group
                    .add_spatial_sub_track(&self.listener, mint(glam::Vec3::ZERO), b)
                    .map_err(|_| cap())?;
                t.play(VoiceSoundData(voice)).map_err(|_| cap())?;
                (Track::Spatial(t), filter)
            }
            Placement::Ambient => {
                let mut b = TrackBuilder::new()
                    .sound_capacity(2)
                    .sub_track_capacity(1)
                    .with_send(reverb, Decibels::SILENCE);
                let filter = b.add_effect(FilterBuilder::new().cutoff(20_000.0));
                let mut t = group.add_sub_track(b).map_err(|_| cap())?;
                t.play(VoiceSoundData(voice)).map_err(|_| cap())?;
                (Track::Plain(t), filter)
            }
        };
        self.emitters.push(Emitter {
            track,
            filter,
            last: None,
        });
        Ok(self.emitters.len() - 1)
    }

    fn set_listener(&mut self, position: glam::Vec3, rotation: glam::Quat) {
        self.listener.set_position(mint(position), glide());
        self.listener.set_orientation(mint_quat(rotation), glide());
    }

    fn set_emitter(&mut self, id: EmitterId, state: &EmitterState) {
        let reverb = self.reverb.id();
        let Some(e) = self.emitters.get_mut(id) else {
            return;
        };
        let last = e.last.unwrap_or(EmitterState {
            position: glam::Vec3::splat(f32::NAN),
            cutoff_hz: -1.0,
            send: -1.0,
            active: true,
        });
        if state.active != last.active {
            let t = Tween::default();
            match (&mut e.track, state.active) {
                (Track::Spatial(tr), true) => tr.resume(t),
                (Track::Spatial(tr), false) => tr.pause(t),
                (Track::Plain(tr), true) => tr.resume(t),
                (Track::Plain(tr), false) => tr.pause(t),
            }
        }
        // Only changes reach the command queues.
        if (state.cutoff_hz - last.cutoff_hz).abs() > 1.0 {
            e.filter.set_cutoff(state.cutoff_hz as f64, glide());
        }
        let send_changed = (state.send - last.send).abs() > 1e-4;
        match &mut e.track {
            Track::Spatial(t) => {
                if state.position.distance_squared(last.position) > 1e-6 || last.position.x.is_nan()
                {
                    t.set_position(mint(state.position), glide());
                }
                if send_changed {
                    let _ = t.set_send(reverb, send_db(state.send), glide());
                }
            }
            Track::Plain(t) => {
                if send_changed {
                    let _ = t.set_send(reverb, send_db(state.send), glide());
                }
            }
        }
        e.last = Some(*state);
    }

    fn set_room(&mut self, room: &RoomState) {
        self.reverb_controls.set_room(room.t60_s, room.predelay_s);
    }

    fn set_volumes(&mut self, v: &Volumes) {
        let t = glide();
        self.manager
            .main_track()
            .set_volume(Decibels(v.master_db), t);
        self.ambience.set_volume(Decibels(v.ambience_db), t);
        self.events.set_volume(Decibels(v.events_db), t);
    }

    fn play_music(&mut self, path: &std::path::Path) -> Result<f64, AudioError> {
        let fail =
            |e: &dyn std::fmt::Display| AudioError::Output(format!("{}: {e}", path.display()));
        let data = StreamingSoundData::from_file(path)
            .map_err(|e| fail(&e))?
            .volume(Decibels::SILENCE);
        let seconds = data.duration().as_secs_f64();
        if self.music.is_none() {
            let mut b = TrackBuilder::new()
                .sound_capacity(2)
                .with_send(self.reverb.id(), Decibels::SILENCE);
            let filter = b.add_effect(FilterBuilder::new().cutoff(20_000.0));
            let echo = b.add_effect(
                DelayBuilder::new()
                    .delay_time(Duration::from_millis(420))
                    .feedback(Decibels(-8.0))
                    .mix(Mix::DRY),
            );
            let track = self
                .manager
                .add_sub_track(b)
                .map_err(|_| AudioError::Capacity("music".into()))?;
            self.music = Some(Music {
                track,
                filter,
                echo,
                sound: None,
                last: None,
            });
        }
        let m = self.music.as_mut().expect("the music track was just made");
        if let Some(old) = m.sound.as_mut() {
            old.stop(glide());
        }
        m.sound = Some(
            m.track
                .play(data)
                .map_err(|_| AudioError::Capacity("music".into()))?,
        );
        // The new stream starts silent: the next state sets everything.
        m.last = None;
        Ok(seconds)
    }

    fn stop_music(&mut self) {
        if let Some(sound) = self.music.as_mut().and_then(|m| m.sound.as_mut()) {
            sound.stop(glide());
        }
    }

    fn music_playing(&self) -> bool {
        self.music
            .as_ref()
            .and_then(|m| m.sound.as_ref())
            .is_some_and(|s| s.state() != kira::sound::PlaybackState::Stopped)
    }

    fn set_music(&mut self, state: &MusicState) {
        let reverb = self.reverb.id();
        let Some(m) = self.music.as_mut() else {
            return;
        };
        let Some(sound) = m.sound.as_mut() else {
            return;
        };
        let last = m.last.unwrap_or(MusicState {
            volume_db: f32::NAN,
            pan: f32::NAN,
            cutoff_hz: -1.0,
            send: -1.0,
            echo: -1.0,
        });
        // Only changes reach the command queues.
        if last.volume_db.is_nan() || (state.volume_db - last.volume_db).abs() >= 0.1 {
            sound.set_volume(Decibels(state.volume_db), glide());
        }
        if last.pan.is_nan() || (state.pan - last.pan).abs() >= 0.005 {
            sound.set_panning(Panning(state.pan), glide());
        }
        if (state.cutoff_hz - last.cutoff_hz).abs() > 1.0 {
            m.filter.set_cutoff(state.cutoff_hz as f64, glide());
        }
        if (state.send - last.send).abs() > 1e-4 {
            let _ = m.track.set_send(reverb, send_db(state.send), glide());
        }
        if (state.echo - last.echo).abs() > 1e-3 {
            m.echo.set_mix(Mix(state.echo.clamp(0.0, 1.0)), glide());
        }
        m.last = Some(*state);
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
