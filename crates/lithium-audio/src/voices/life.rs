//! Life and place voices: birds, night insects, the cave bed (split from
//! `ambience.rs`, whose module docs describe the conventions).

use std::f32::consts::TAU;
use std::sync::Arc;

use super::ambience::{Base, Grain, Grains, decay};
use super::dsp::{Colour, Filter, Mode, NoiseSource};
use crate::voice::{StereoFrame, Voice, VoiceControls, VoiceRng};

/// Birds: calls of a few frequency-swept syllables, at a rate the hour
/// and the canopy set; each emitter's seed picks its species' pitch and
/// rhythm (Farnell's chirp synth; samples in a pack sound better).
pub struct BirdsVoice {
    b: Base,
    /// Samples until the next call.
    wait: f32,
    /// Syllables left in the current call.
    left: u32,
    /// Samples until the next syllable.
    gap: f32,
    // Current syllable.
    phase: f32,
    freq: f32,
    sweep: f32,
    amp: f32,
    env: f32,
    len: f32,
    t: f32,
    // Species.
    base_hz: f32,
    syl_s: f32,
}

impl BirdsVoice {
    /// A bird voice; the seed picks the species.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        let mut rng = VoiceRng::new(seed ^ 0xB1D);
        Self {
            b: Base::new(controls, seed),
            wait: 48_000.0 * (0.1 + rng.unit() * 0.8),
            left: 0,
            gap: 0.0,
            phase: 0.0,
            freq: 0.0,
            sweep: 1.0,
            amp: 0.0,
            env: 0.0,
            len: 1.0,
            t: 0.0,
            base_hz: 2600.0 + 1800.0 * rng.unit(),
            syl_s: 0.04 + 0.08 * rng.unit(),
        }
    }

    fn syllable(&mut self) {
        let rate = self.b.rate;
        let r = &mut self.b.rng;
        self.freq = self.base_hz * (0.85 + 0.3 * r.unit());
        let up = r.unit() < 0.5;
        let span = 1.0 + 0.4 * r.unit();
        let end = if up {
            self.freq * span
        } else {
            self.freq / span
        };
        self.len = self.syl_s * (0.6 + 0.8 * r.unit()) * rate;
        self.sweep = (end / self.freq).powf(1.0 / self.len);
        self.amp = 0.4 + 0.6 * r.unit();
        self.t = 0.0;
        self.gap = self.len + rate * (0.03 + 0.06 * r.unit());
    }
}

impl Voice for BirdsVoice {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        let [calls_per_min, ..] = self.b.controls.params();
        let rate = self.b.rate;
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            self.wait -= 1.0;
            if self.wait <= 0.0 && self.left == 0 {
                let per_s = (calls_per_min / 60.0).max(1e-3);
                // Exponential gaps: a Poisson stream of calls.
                self.wait = rate * (-(1.0 - self.b.rng.unit()).ln() / per_s).min(60.0);
                if calls_per_min > 0.1 {
                    self.left = 2 + (self.b.rng.unit() * 5.0) as u32;
                    self.gap = 0.0;
                }
            }
            if self.left > 0 {
                self.gap -= 1.0;
                if self.gap <= 0.0 {
                    self.syllable();
                    self.left -= 1;
                }
            }
            let mut x = 0.0;
            if self.t < self.len {
                let a = self.t / self.len;
                self.env = (std::f32::consts::PI * a).sin().powi(2);
                let vib = 1.0 + 0.02 * (TAU * 40.0 * self.t / rate).sin();
                self.phase = (self.phase + self.freq * vib / rate).fract();
                x = (TAU * self.phase).sin() * self.env * self.amp;
                self.freq *= self.sweep;
                self.t += 1.0;
            }
            let x = x * lvl * 0.8;
            *o += StereoFrame::new(x, x);
        }
    }
}

/// Night insects: a few crickets, each a narrow tone pulsed in short
/// chirps (Farnell's insects), with their own rates.
pub struct InsectsVoice {
    b: Base,
    crickets: [(f32, f32, f32, f32); 3],
    phase: [f32; 3],
    clock: [f32; 3],
}

impl InsectsVoice {
    /// An insect voice; the seed spreads the crickets' pitches and rates.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        let mut rng = VoiceRng::new(seed ^ 0x1C7);
        let crickets = std::array::from_fn(|_| {
            (
                3800.0 + 1400.0 * rng.unit(),     // carrier Hz
                25.0 + 15.0 * rng.unit(),         // pulses per second
                1.5 + 1.5 * rng.unit(),           // chirps per second
                3.0 + (rng.unit() * 3.0).floor(), // pulses per chirp
            )
        });
        Self {
            b: Base::new(controls, seed),
            crickets,
            phase: [0.0; 3],
            clock: std::array::from_fn(|i| i as f32 * 0.37),
        }
    }
}

impl Voice for InsectsVoice {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        let rate = self.b.rate;
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            let mut x = 0.0;
            for (k, &(hz, pulses, chirps, n)) in self.crickets.iter().enumerate() {
                self.clock[k] = (self.clock[k] + chirps / rate).fract();
                let t = self.clock[k] / chirps; // seconds into the chirp period
                let pulse = t * pulses;
                let gate = if pulse < n {
                    (std::f32::consts::PI * pulse.fract()).sin().powi(2)
                } else {
                    0.0
                };
                self.phase[k] = (self.phase[k] + hz / rate).fract();
                x += (TAU * self.phase[k]).sin() * gate;
            }
            let x = x * 0.35 * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}

/// The cave bed: a low brown-noise room tone and drips (short plinks
/// rising in pitch) at a slow random rate.
pub struct CaveVoice {
    b: Base,
    noise: NoiseSource,
    low: Filter,
    drips: Grains<6>,
}

impl CaveVoice {
    /// A cave voice.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        Self {
            b: Base::new(controls, seed),
            noise: NoiseSource::new(Colour::Brown, seed as u64),
            low: Filter::new(Mode::Low, 320.0, 0.7),
            drips: Grains::new(),
        }
    }
}

impl Voice for CaveVoice {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
        self.low.set_sample_rate(rate);
        self.noise.set_sample_rate(rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        let [drips, ..] = self.b.controls.params();
        let rate = self.b.rate;
        let p = drips.max(0.0) / rate;
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            if self.b.rng.unit() < p {
                self.drips.spawn(Grain {
                    amp: 0.3 + 0.5 * self.b.rng.unit(),
                    decay: decay(0.02, rate),
                    phase: 0.0,
                    freq: 700.0 + 900.0 * self.b.rng.unit(),
                    glide: 1.0 + 40.0 / rate,
                    noisy: false,
                });
            }
            let x =
                (self.low.tick(self.noise.sample()) * 1.4 + self.drips.tick(0.0, rate) * 1.2) * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}
