//! Water voices: a stream, white water, lapping at shores (split from
//! `ambience.rs`, whose module docs describe the conventions).

use std::sync::Arc;

use super::ambience::{Base, Grain, Grains, decay};
use super::dsp::{Colour, Filter, Mode, NoiseSource, OnePole};
use crate::voice::{StereoFrame, Voice, VoiceControls};

/// A stream: mid-band noise with a bubbly texture (sine bubbles rising
/// in pitch as they decay, Farnell's bubble model), denser with more flow.
pub struct Stream {
    b: Base,
    noise: NoiseSource,
    band: Filter,
    churn: OnePole,
    bubbles: Grains<32>,
}

impl Stream {
    /// A stream voice.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        Self {
            b: Base::new(controls, seed),
            noise: NoiseSource::new(Colour::Pink, seed as u64),
            band: Filter::new(Mode::Band, 800.0, 0.6),
            churn: OnePole::new(8.0, 48_000.0),
            bubbles: Grains::new(),
        }
    }
}

impl Voice for Stream {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
        self.band.set_sample_rate(rate);
        self.noise.set_sample_rate(rate);
        self.churn.set(8.0, rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        let [flow, ..] = self.b.controls.params();
        let rate = self.b.rate;
        let p = (30.0 + 300.0 * flow) / rate;
        self.band.set(600.0 + 500.0 * flow, 0.6);
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            if self.b.rng.unit() < p {
                let f = 350.0 + 1100.0 * self.b.rng.unit();
                self.bubbles.spawn(Grain {
                    amp: 0.08 + 0.25 * self.b.rng.unit(),
                    decay: decay(0.006 + 0.02 * self.b.rng.unit(), rate),
                    phase: 0.0,
                    freq: f,
                    glide: 1.0 + 3.0 / rate,
                    noisy: false,
                });
            }
            let am = 0.65 + 0.35 * self.churn.tick(self.b.rng.signed() * 25.0).clamp(-1.0, 1.0);
            let x = (self.band.tick(self.noise.sample()) * 1.6 * am
                + self.bubbles.tick(0.0, rate) * 0.8)
                * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}

/// White water: broadband, high-passed noise with a fast churn.
pub struct WhiteWaterVoice {
    b: Base,
    noise: NoiseSource,
    high: Filter,
    band: Filter,
    churn: OnePole,
}

impl WhiteWaterVoice {
    /// A white-water voice.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        Self {
            b: Base::new(controls, seed),
            noise: NoiseSource::new(Colour::White, seed as u64),
            high: Filter::new(Mode::High, 700.0, 0.6),
            band: Filter::new(Mode::Band, 1600.0, 0.5),
            churn: OnePole::new(12.0, 48_000.0),
        }
    }
}

impl Voice for WhiteWaterVoice {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
        self.high.set_sample_rate(rate);
        self.band.set_sample_rate(rate);
        self.noise.set_sample_rate(rate);
        self.churn.set(12.0, rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            let n = self.noise.sample();
            let am = 0.7 + 0.3 * self.churn.tick(self.b.rng.signed() * 20.0).clamp(-1.0, 1.0);
            let x = (self.band.tick(n) * 1.2 + self.high.tick(n) * 0.3) * am * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}

/// Lapping water: low-passed noise in slow swells (one every 2-5 s,
/// jittered), with a few bubbles at each crest.
pub struct Lapping {
    b: Base,
    noise: NoiseSource,
    low: Filter,
    phase: f32,
    period: f32,
    bubbles: Grains<8>,
}

impl Lapping {
    /// A lapping voice.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        Self {
            b: Base::new(controls, seed),
            noise: NoiseSource::new(Colour::Pink, seed as u64),
            low: Filter::new(Mode::Band, 450.0, 0.7),
            phase: (seed % 1000) as f32 / 1000.0,
            period: 1.0,
            bubbles: Grains::new(),
        }
    }
}

impl Voice for Lapping {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
        self.low.set_sample_rate(rate);
        self.noise.set_sample_rate(rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        let [_, hz, ..] = self.b.controls.params();
        let rate = self.b.rate;
        let step = hz.clamp(0.05, 2.0) / rate;
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            self.phase += step * self.period;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                self.period = 0.75 + 0.5 * self.b.rng.unit();
                for _ in 0..3 {
                    self.bubbles.spawn(Grain {
                        amp: 0.1 * self.b.rng.unit(),
                        decay: decay(0.01, rate),
                        phase: 0.0,
                        freq: 500.0 + 900.0 * self.b.rng.unit(),
                        glide: 1.0 + 2.0 / rate,
                        noisy: false,
                    });
                }
            }
            // A swell that rises fast and falls slowly.
            let ph = self.phase;
            let env = if ph < 0.25 {
                (ph / 0.25).powi(2)
            } else {
                (1.0 - (ph - 0.25) / 0.75).powi(3)
            };
            let x = (self.low.tick(self.noise.sample()) * (0.2 + 1.6 * env)
                + self.bubbles.tick(0.0, rate))
                * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}
