//! Small DSP building blocks shared by the procedural voices: fundsp
//! nodes (noise colours, state-variable filters) wrapped for per-sample
//! use with parameters that change per block.

use fundsp::prelude32::*;

/// A noise source of a colour, seeded from stable data.
pub struct NoiseSource {
    node: Box<dyn AudioUnit>,
}

/// Noise colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    /// Flat spectrum.
    White,
    /// -3 dB per octave.
    Pink,
    /// -6 dB per octave.
    Brown,
}

impl NoiseSource {
    /// A source of `colour` seeded with `seed`.
    pub fn new(colour: Colour, seed: u64) -> Self {
        let node: Box<dyn AudioUnit> = match colour {
            Colour::White => Box::new(noise().seed(seed)),
            Colour::Pink => Box::new(pink().seed(seed)),
            Colour::Brown => Box::new(brown().seed(seed)),
        };
        Self { node }
    }

    /// Set the sample rate (brown noise's integrator depends on it).
    pub fn set_sample_rate(&mut self, rate: f32) {
        self.node.set_sample_rate(rate as f64);
    }

    /// Next sample (about unit variance for white).
    #[inline]
    pub fn sample(&mut self) -> f32 {
        self.node.get_mono()
    }
}

/// Filter modes of [`Filter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Low-pass.
    Low,
    /// Band-pass.
    Band,
    /// High-pass.
    High,
}

/// A state-variable filter whose cutoff and Q may change per block.
pub struct Filter {
    node: Box<dyn AudioUnit>,
    cutoff: f32,
    q: f32,
}

impl Filter {
    /// A filter of `mode` at `cutoff` Hz and `q`.
    pub fn new(mode: Mode, cutoff: f32, q: f32) -> Self {
        let node: Box<dyn AudioUnit> = match mode {
            Mode::Low => Box::new(lowpass()),
            Mode::Band => Box::new(bandpass()),
            Mode::High => Box::new(highpass()),
        };
        Self { node, cutoff, q }
    }

    /// Set the sample rate.
    pub fn set_sample_rate(&mut self, rate: f32) {
        self.node.set_sample_rate(rate as f64);
    }

    /// Forget the signal that went through (a new one-shot).
    pub fn reset(&mut self) {
        self.node.reset();
    }

    /// Move the cutoff (Hz, clamped to the audible band) and Q.
    #[inline]
    pub fn set(&mut self, cutoff: f32, q: f32) {
        self.cutoff = cutoff.clamp(20.0, 20_000.0);
        self.q = q.clamp(0.1, 30.0);
    }

    /// Filter one sample.
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let mut out = [0.0f32];
        self.node.tick(&[x, self.cutoff, self.q], &mut out);
        out[0]
    }
}

/// A one-pole low-pass (cheap smoothing of noise into slow modulators).
#[derive(Debug, Clone, Copy, Default)]
pub struct OnePole {
    y: f32,
    a: f32,
}

impl OnePole {
    /// A one-pole at `cutoff` Hz for `rate`.
    pub fn new(cutoff: f32, rate: f32) -> Self {
        let mut p = Self::default();
        p.set(cutoff, rate);
        p
    }

    /// Change the cutoff.
    pub fn set(&mut self, cutoff: f32, rate: f32) {
        self.a = 1.0 - (-std::f32::consts::TAU * cutoff / rate.max(1.0)).exp();
    }

    /// Filter one sample.
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        self.y += (x - self.y) * self.a;
        self.y
    }

    /// The current output.
    #[inline]
    pub fn y_value(&self) -> f32 {
        self.y
    }
}
