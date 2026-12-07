//! The sound engine in the reference client: flags, the engine's
//! construction (device, null or capture output), and the per-frame update
//! after `Session::update` (`docs/systems/audio.md`).

use std::path::PathBuf;

use clap::Args;
use lithium_audio::mixer::{AudioBackend, ListenerPose, NullBackend};
use lithium_audio::{AudioEngine, AudioInputs, AudioSettings};

use crate::cli::parse_finite;
use crate::scene::Scene;

/// Sound flags.
#[derive(Debug, Clone, Args)]
pub struct AudioArgs {
    /// Run without sound: no audio device is opened and the sound engine
    /// does not run.
    #[arg(long)]
    pub no_audio: bool,
    /// Offscreen: render the sound at the camera to this WAV file (fixed
    /// clock, the world simulating; no GPU, no audio device), then exit.
    #[arg(long)]
    pub audio_render: Option<PathBuf>,
    /// Length of --audio-render in seconds (0.1 to 600).
    #[arg(long, default_value_t = 10.0, value_parser = parse_seconds)]
    pub audio_seconds: f32,
    /// Offscreen: print what the sound engine hears at the camera
    /// (categories, virtual emitters, the room estimate, timings) after
    /// --audio-seconds of simulation; no GPU, no audio device.
    #[arg(long)]
    pub audio_report: bool,
    /// Play the content pack's sample sets (on), or only the procedural
    /// voices they fall back to (off: A/B).
    #[arg(long, value_enum, default_value_t = OnOff::On)]
    pub audio_samples: OnOff,
}

/// A switch flag's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OnOff {
    /// On.
    On,
    /// Off.
    Off,
}

fn parse_seconds(s: &str) -> Result<f32, String> {
    let v = parse_finite(s)?;
    if (0.1..=600.0).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside 0.1..=600 s"))
    }
}

impl AudioArgs {
    /// Whether this offscreen run renders or reports sound instead of
    /// frames.
    pub(crate) fn offline(&self) -> bool {
        self.audio_render.is_some() || self.audio_report
    }

    /// Whether sample sets play (`--audio-samples`).
    pub(crate) fn use_samples(&self) -> bool {
        self.audio_samples == OnOff::On
    }
}

/// The engine as the client runs it.
pub(crate) struct AudioView {
    /// `None` with `--no-audio` (or when the machine settings turn sound
    /// off).
    pub engine: Option<AudioEngine>,
    /// M: the master volume is pulled to silence while muted.
    pub muted: bool,
    /// Wait for the sound map every frame (offline renders and reports).
    pub settled: bool,
    /// The background music is silenced (Shift+M or the Settings box).
    pub music_muted: bool,
}

/// The listener at the camera.
pub(crate) fn listener(scene: &Scene) -> ListenerPose {
    ListenerPose {
        position: scene.camera.position,
        yaw: scene.camera.yaw,
        pitch: scene.camera.pitch,
    }
}

impl AudioView {
    /// No sound.
    pub(crate) fn off() -> Self {
        Self {
            engine: None,
            muted: false,
            settled: false,
            music_muted: false,
        }
    }

    /// An engine on `backend`, attached to the scene's world.
    pub(crate) fn with_backend(
        backend: Box<dyn AudioBackend>,
        settings: AudioSettings,
        use_samples: bool,
        music: bool,
        scene: &mut Scene,
    ) -> anyhow::Result<Self> {
        let tools = scene
            .pack
            .tools
            .iter()
            .map(|t| (t.name.clone(), t.params()))
            .collect();
        let content = lithium_audio::AudioContent {
            table: scene.pack.sounds.clone(),
            samples: scene.pack.sample_source(),
            use_samples,
            tools,
            music: if music {
                scene.pack.music.clone()
            } else {
                Default::default()
            },
        };
        let engine = AudioEngine::new(
            backend,
            settings,
            content,
            &lithium_audio::VoiceRegistry::with_builtins(),
            &mut scene.world,
        )?;
        log::info!("audio: {} output", engine.backend().name());
        Ok(Self {
            engine: Some(engine),
            muted: false,
            settled: false,
            music_muted: false,
        })
    }

    /// The interactive app's sound: the audio device when the `playback`
    /// feature is built and a device exists; otherwise the engine runs on
    /// the null output with a warning (a missing device is never an
    /// error).
    pub(crate) fn interactive(
        args: &AudioArgs,
        machine: &AudioSettings,
        scene: &mut Scene,
    ) -> anyhow::Result<Self> {
        let settings = *machine;
        if args.no_audio || !settings.enabled {
            log::info!("audio: off");
            return Ok(Self::off());
        }
        Self::with_backend(
            device_backend(&settings),
            settings,
            args.use_samples(),
            true,
            scene,
        )
    }

    /// Offscreen frames: the engine runs on the null output (frames must
    /// not depend on it), unless `--no-audio`.
    pub(crate) fn offscreen(
        args: &AudioArgs,
        machine: &AudioSettings,
        scene: &mut Scene,
    ) -> anyhow::Result<Self> {
        if args.no_audio {
            return Ok(Self::off());
        }
        Self::with_backend(
            Box::new(NullBackend::new()),
            *machine,
            args.use_samples(),
            false,
            scene,
        )
    }

    /// Read the scene and steer the sound (after `Session::update`);
    /// `walker` is the walking player's feet and ground contact.
    pub(crate) fn update(
        &mut self,
        scene: &mut Scene,
        dt: f32,
        walker: Option<lithium_audio::engine_events::Walker>,
    ) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        engine.collect(&mut scene.world.observe);
        let inputs = AudioInputs {
            world: &scene.world,
            sim: scene.session.ticks_as::<lithium_sim::Simulation>(),
            listener: listener(scene),
            time_s: crate::wind::presentation_time(&scene.world, scene.ahead),
            dt,
            hour: scene.world.clock.hour() as f32,
            walker,
        };
        if self.settled {
            // Offline: every chunk in reach counted before each frame, so
            // a run does not depend on the counting thread's timing.
            engine.settle(&inputs);
        }
        engine.update(&inputs);
    }

    /// New volumes (the settings' Audio tab); a muted engine stays
    /// muted.
    pub(crate) fn set_settings(&mut self, settings: AudioSettings) {
        if let Some(engine) = self.engine.as_mut() {
            engine.set_settings(settings);
            if self.muted {
                engine.set_muted(true);
            }
        }
    }

    /// Whether the pack has music.
    pub(crate) fn has_music(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| e.music().is_some())
    }

    /// Whether the background music plays (not muted with Shift+M).
    pub(crate) fn music_on(&self) -> bool {
        self.has_music() && !self.music_muted
    }

    /// M: mute or unmute; returns the status line.
    pub(crate) fn toggle_mute(&mut self) -> String {
        let Some(engine) = self.engine.as_mut() else {
            return "sound is off (--no-audio)".into();
        };
        self.muted = !self.muted;
        engine.set_muted(self.muted);
        if self.muted {
            "sound muted"
        } else {
            "sound on"
        }
        .into()
    }

    /// Shift+M: mute or unmute only the music; returns the status line.
    pub(crate) fn toggle_music(&mut self) -> String {
        let Some(engine) = self.engine.as_mut().filter(|e| e.music().is_some()) else {
            return "this pack has no music".into();
        };
        self.music_muted = !self.music_muted;
        engine.set_music_muted(self.music_muted);
        if self.music_muted {
            "music muted"
        } else {
            "music on"
        }
        .into()
    }

    /// One line for the overlay.
    pub(crate) fn overlay_line(&mut self) -> String {
        match self.engine.as_mut() {
            None => "audio: off".into(),
            Some(e) => {
                let s = e.timings.main.summary();
                format!(
                    "audio: {}{}, main {:.3} ms (p99 {:.3})",
                    e.backend().name(),
                    if self.muted { " (muted)" } else { "" },
                    s.mean,
                    s.p99
                )
            }
        }
    }

    /// Print the main-thread timings (at exit with `--bench`).
    pub(crate) fn print_timings(&mut self) {
        if let Some(e) = self.engine.as_mut() {
            let m = e.timings.main.summary();
            println!(
                "audio main thread: mean {:.3} ms, p50 {:.3}, p99 {:.3}, max {:.3} over {} frames ({} output)",
                m.mean,
                m.p50,
                m.p99,
                m.max,
                m.n,
                e.backend().name()
            );
        }
    }
}

#[cfg(feature = "playback")]
fn device_backend(settings: &AudioSettings) -> Box<dyn AudioBackend> {
    match lithium_audio::mixer::KiraBackend::open_device(settings.spatialization) {
        Ok(b) => Box::new(b),
        Err(e) => {
            log::warn!("audio: {e}; running without sound output");
            Box::new(NullBackend::new())
        }
    }
}

#[cfg(not(feature = "playback"))]
fn device_backend(_: &AudioSettings) -> Box<dyn AudioBackend> {
    log::warn!("audio: built without the playback feature; running without sound output");
    Box::new(NullBackend::new())
}
