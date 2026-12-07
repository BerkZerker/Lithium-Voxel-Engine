//! `--audio-render` and `--audio-report`: the sound of an offscreen
//! scene without a GPU or an audio device. The world runs on a fixed
//! clock (1/60 s per frame) so a run is reproducible. With `--fly` the
//! camera flies and streams like the interactive app at 60 fps (no frames
//! drawn): the main-thread audio cost of a flight, as the app pays it
//! (the sound map is not waited for).

use std::time::Duration;

use anyhow::{Context as _, Result};
use lithium_audio::AudioEngine;
use lithium_audio::mixer::CaptureBackend;
use lithium_audio::mixer::capture::write_wav;

use crate::cli::RenderArgs;
use crate::scene::Scene;
use crate::settings::MachineSettings;

/// Frames per second of the fixed clock.
const FPS: u32 = 60;
/// Output sample rate of `--audio-render`.
const SAMPLE_RATE: u32 = 48_000;

/// Run the session and the sound engine for `--audio-seconds`, then write
/// the WAV (`--audio-render`) and print the report (`--audio-report`).
pub(crate) fn run(scene: &mut Scene, args: &RenderArgs, machine: &MachineSettings) -> Result<()> {
    let a = &args.audio;
    let settings = machine.audio;
    let backend = CaptureBackend::capture(SAMPLE_RATE, settings.spatialization)?;
    let mut view = crate::audio::AudioView::with_backend(
        Box::new(backend),
        settings,
        a.use_samples(),
        false,
        scene,
    )
    .context("sound engine")?;
    view.settled = args.fly.is_none();
    let frames = (a.audio_seconds * FPS as f32).round().max(1.0) as u32;
    let per_frame = (SAMPLE_RATE / FPS) as usize;
    let render = a.audio_render.is_some();
    let mut samples = Vec::with_capacity(if render {
        frames as usize * per_frame * 2
    } else {
        0
    });
    let dt = 1.0 / FPS as f32;
    for _ in 0..frames {
        if let Some(v) = args.fly {
            scene.fly(v, dt);
            scene
                .streamer
                .update(&mut scene.world, scene.camera.position);
        }
        scene
            .session
            .update(&mut scene.world, Duration::from_secs_f64(1.0 / FPS as f64));
        view.update(scene, dt, None);
        if render && let Some(out) = view.engine.as_mut().and_then(AudioEngine::capture_output) {
            out.render(per_frame, &mut samples);
        }
    }
    let Some(engine) = view.engine.as_mut() else {
        return Ok(());
    };
    if let Some(path) = &a.audio_render {
        write_wav(path, &samples, SAMPLE_RATE)?;
        let (load, secs) = engine.capture_output().map_or((0.0, 0.0), |o| {
            (o.render_s / o.audio_s.max(1e-9), o.audio_s)
        });
        log::info!(
            "audio: {:.1} s written to {} (audio thread load {:.1} % of one core)",
            secs,
            path.display(),
            load * 100.0
        );
    }
    if a.audio_report {
        let listener = crate::audio::listener(scene);
        print!("{}", engine.report(&listener));
        eprint!("{}", engine.timing_report());
    }
    Ok(())
}
