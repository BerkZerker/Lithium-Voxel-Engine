//! The open-air wind bed.
//!
//! Pink noise through a resonant band-pass whose centre wanders with the
//! gust envelope, two decorrelated channels for width, and a low brown
//! "body" layer that comes in above about 6 m/s.
//!
//! Parameters: 0 wind speed in m/s at the listener, 1 gust envelope
//! (0..1, the gust octave at the listener).

use super::dsp::{Colour, Filter, Mode, NoiseSource, OnePole};
use crate::voice::{Smooth, StereoFrame, Voice, VoiceControls, VoiceRng};
use std::sync::Arc;

/// The wind bed voice.
pub struct WindVoice {
    controls: Arc<VoiceControls>,
    noise: [NoiseSource; 2],
    body_noise: NoiseSource,
    band: [Filter; 2],
    body: OnePole,
    wander: OnePole,
    rng: VoiceRng,
    level: Smooth,
    speed: Smooth,
    gust: Smooth,
    rate: f32,
}

impl WindVoice {
    /// A wind voice steered by `controls`, seeded by `seed`.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        let s = seed as u64;
        Self {
            controls,
            noise: [
                NoiseSource::new(Colour::Pink, s ^ 0x11),
                NoiseSource::new(Colour::Pink, s ^ 0x22),
            ],
            body_noise: NoiseSource::new(Colour::Brown, s ^ 0x33),
            band: [
                Filter::new(Mode::Band, 600.0, 0.9),
                Filter::new(Mode::Band, 600.0, 0.9),
            ],
            body: OnePole::new(180.0, 48_000.0),
            wander: OnePole::new(0.15, 48_000.0),
            rng: VoiceRng::new(seed),
            level: Smooth::new(0.0, 0.08, 48_000.0),
            speed: Smooth::new(0.0, 0.5, 48_000.0),
            gust: Smooth::new(0.0, 0.3, 48_000.0),
            rate: 48_000.0,
        }
    }
}

impl Voice for WindVoice {
    fn set_sample_rate(&mut self, rate: f32) {
        self.rate = rate;
        for f in &mut self.band {
            f.set_sample_rate(rate);
        }
        for n in &mut self.noise {
            n.set_sample_rate(rate);
        }
        self.body_noise.set_sample_rate(rate);
        self.body.set(180.0, rate);
        self.wander.set(0.15, rate);
        self.level.set_time(0.08, rate);
        self.speed.set_time(0.5, rate);
        self.gust.set_time(0.3, rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let level_t = self.controls.level();
        let [speed_t, gust_t, ..] = self.controls.params();
        if level_t <= 0.0 && self.level.value < 1e-5 {
            return;
        }
        // Filter settings follow per block (cheap: one coefficient update).
        let speed = self.speed.value;
        let gust = self.gust.value;
        let wander = (self.wander.y_value() * 150.0).clamp(-1.0, 1.0);
        let centre = 250.0 + 70.0 * speed + 500.0 * gust + 300.0 * wander;
        let q = 0.7 + 0.25 * gust;
        for f in &mut self.band {
            f.set(centre, q);
        }
        let body_amt = 0.2 + 0.8 * ((speed - 4.0) / 6.0).clamp(0.0, 1.0);
        for o in out.iter_mut() {
            let lvl = self.level.next(level_t);
            self.speed.next(speed_t);
            self.gust.next(gust_t);
            self.wander.tick(self.rng.signed());
            let l = self.band[0].tick(self.noise[0].sample());
            let r = self.band[1].tick(self.noise[1].sample());
            let b = self.body.tick(self.body_noise.sample()) * body_amt * 0.8;
            *o += StereoFrame::new((l + b) * lvl, (r + b) * lvl);
        }
    }
}
