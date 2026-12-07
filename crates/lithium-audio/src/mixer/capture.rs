//! Offline output: a kira [`Backend`] that hands the mixer's
//! [`Renderer`] to its owner, who pulls frames into a buffer on demand
//! (`--audio-render`, tests). Nothing touches a device.

use std::path::Path;
use std::time::Instant;

use kira::backend::{Backend, Renderer};

use super::AudioError;
use super::kira_mixer::KiraMixer;

/// The kira backend side of [`CaptureBackend`].
pub struct CaptureOutput {
    renderer: Option<Renderer>,
    sample_rate: u32,
    /// Interleaved stereo scratch (kept between calls).
    scratch: Vec<f32>,
    /// Wall time spent rendering, seconds (the audio-thread load).
    pub render_s: f64,
    /// Audio rendered, seconds.
    pub audio_s: f64,
}

/// Settings of [`CaptureOutput`].
#[derive(Debug, Clone, Copy)]
pub struct CaptureSettings {
    /// Output sample rate in Hz.
    pub sample_rate: u32,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
        }
    }
}

impl Backend for CaptureOutput {
    type Settings = CaptureSettings;
    type Error = std::convert::Infallible;

    fn setup(
        settings: Self::Settings,
        _internal_buffer_size: usize,
    ) -> Result<(Self, u32), Self::Error> {
        Ok((
            Self {
                renderer: None,
                sample_rate: settings.sample_rate,
                scratch: Vec::new(),
                render_s: 0.0,
                audio_s: 0.0,
            },
            settings.sample_rate,
        ))
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), Self::Error> {
        self.renderer = Some(renderer);
        Ok(())
    }
}

impl CaptureOutput {
    /// Render `frames` stereo frames and append them (interleaved) to `out`.
    pub fn render(&mut self, frames: usize, out: &mut Vec<f32>) {
        let Some(r) = self.renderer.as_mut() else {
            out.extend(std::iter::repeat_n(0.0, frames * 2));
            return;
        };
        self.scratch.resize(frames * 2, 0.0);
        let t = Instant::now();
        r.on_start_processing();
        r.process(&mut self.scratch, 2);
        self.render_s += t.elapsed().as_secs_f64();
        self.audio_s += frames as f64 / self.sample_rate as f64;
        out.extend_from_slice(&self.scratch);
    }

    /// Render `frames` into `out` (resized), without allocating once `out`
    /// is large enough: for the no-allocation test.
    pub fn render_into(&mut self, out: &mut [f32]) {
        if let Some(r) = self.renderer.as_mut() {
            r.on_start_processing();
            r.process(out, 2);
        } else {
            out.fill(0.0);
        }
    }
}

/// The kira mixer rendering into memory (see the module docs).
pub type CaptureBackend = KiraMixer<CaptureOutput>;

impl KiraMixer<CaptureOutput> {
    /// An offline mixer at `sample_rate`.
    pub fn capture(sample_rate: u32, spatialization: f32) -> Result<Self, AudioError> {
        Self::with_settings(
            CaptureSettings { sample_rate },
            sample_rate,
            spatialization,
            "capture",
        )
    }

    /// The capture output (render frames through it).
    pub fn output(&mut self) -> &mut CaptureOutput {
        self.kira_backend_mut()
    }
}

/// Write interleaved stereo `samples` at `sample_rate` as a 16-bit WAV.
pub fn write_wav(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), AudioError> {
    let err = |e: hound::Error| AudioError::Wav {
        path: path.display().to_string(),
        message: e.to_string(),
    };
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(err)?;
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        w.write_sample(v).map_err(err)?;
    }
    w.finalize().map_err(err)
}
