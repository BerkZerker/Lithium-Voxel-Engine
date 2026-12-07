//! The default ambience voices (Farnell, *Designing Sound*, practicals
//! Wind, Fire, River, Birds, Insects). Each reads its layer's parameters
//! (see `layers.rs`), renders mono (spatial tracks fold to mono before
//! panning) and stays silent, skipping its work, while its level is zero.
//! About unit RMS at level 1; the category's `gain_db` sets the mix.

use std::f32::consts::TAU;
use std::sync::Arc;

use super::dsp::{Colour, Filter, Mode, NoiseSource, OnePole};
use crate::voice::{Smooth, StereoFrame, Voice, VoiceControls, VoiceRng};

/// Shared state of every ambience voice: controls, level smoothing, a
/// random source and the sample rate.
pub(super) struct Base {
    pub(super) controls: Arc<VoiceControls>,
    pub(super) level: Smooth,
    pub(super) rng: VoiceRng,
    pub(super) rate: f32,
}

impl Base {
    pub(super) fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        Self {
            controls,
            level: Smooth::new(0.0, 0.12, 48_000.0),
            rng: VoiceRng::new(seed),
            rate: 48_000.0,
        }
    }

    pub(super) fn set_rate(&mut self, rate: f32) {
        self.rate = rate;
        self.level.set_time(0.12, rate);
    }

    /// The target level, or `None` while silent (skip the block).
    pub(super) fn active(&self) -> Option<f32> {
        let t = self.controls.level();
        (t > 0.0 || self.level.value > 1e-5).then_some(t.max(0.0))
    }
}

/// A pool of short decaying grains (crackles, bubbles, drips, ticks): no
/// allocation after construction.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Grain {
    pub(super) amp: f32,
    pub(super) decay: f32,
    pub(super) phase: f32,
    pub(super) freq: f32,
    pub(super) glide: f32,
    pub(super) noisy: bool,
}

pub(super) struct Grains<const N: usize> {
    g: [Grain; N],
    next: usize,
}

impl<const N: usize> Grains<N> {
    pub(super) fn new() -> Self {
        Self {
            g: [Grain::default(); N],
            next: 0,
        }
    }

    pub(super) fn spawn(&mut self, g: Grain) {
        self.g[self.next] = g;
        self.next = (self.next + 1) % N;
    }

    /// Sum of the live grains for one sample; `noise` is the sample of a
    /// white source for noisy grains.
    #[inline]
    pub(super) fn tick(&mut self, noise: f32, rate: f32) -> f32 {
        let mut y = 0.0;
        for g in &mut self.g {
            if g.amp < 1e-4 {
                continue;
            }
            let s = if g.noisy {
                noise * (TAU * g.phase).sin()
            } else {
                (TAU * g.phase).sin()
            };
            y += s * g.amp;
            g.phase += g.freq / rate;
            if g.phase > 1.0 {
                g.phase -= 1.0;
            }
            g.freq *= g.glide;
            g.amp *= g.decay;
        }
        y
    }
}

/// Per-sample decay factor for an e-folding time of `t` seconds.
pub(super) fn decay(t: f32, rate: f32) -> f32 {
    (-1.0 / (t.max(1e-4) * rate)).exp()
}

/// Leaves: band-passed noise brightened by the wind, with a texture of
/// many small leaf ticks and a slow swell with the gusts.
pub struct Rustle {
    b: Base,
    noise: NoiseSource,
    tick_noise: NoiseSource,
    band: Filter,
    air: Filter,
    swell: OnePole,
    ticks: Grains<24>,
    brightness: f32,
}

impl Rustle {
    /// Parameters: `brightness` (0..1, default 0.7).
    pub fn new(controls: Arc<VoiceControls>, seed: u32, brightness: f32) -> Self {
        Self {
            b: Base::new(controls, seed),
            noise: NoiseSource::new(Colour::White, seed as u64),
            tick_noise: NoiseSource::new(Colour::White, seed as u64 ^ 0x77),
            band: Filter::new(Mode::Band, 3000.0, 0.6),
            air: Filter::new(Mode::High, 6000.0, 0.7),
            swell: OnePole::new(1.5, 48_000.0),
            ticks: Grains::new(),
            brightness,
        }
    }
}

impl Voice for Rustle {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
        self.band.set_sample_rate(rate);
        self.air.set_sample_rate(rate);
        self.noise.set_sample_rate(rate);
        self.tick_noise.set_sample_rate(rate);
        self.swell.set(1.5, rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        let [u, gust, bright, ..] = self.b.controls.params();
        let bright = (bright * self.brightness / 0.7).clamp(0.1, 1.0);
        self.band.set(900.0 + 2200.0 * bright, 0.5);
        let rate = self.b.rate;
        let tick_rate = 40.0 + 60.0 * u;
        let p = tick_rate / rate;
        let d = decay(0.004, rate);
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            if self.b.rng.unit() < p {
                let amp = 0.6 * self.b.rng.unit().powi(2);
                self.ticks.spawn(Grain {
                    amp,
                    decay: d,
                    phase: 0.0,
                    freq: 1500.0 + 3500.0 * self.b.rng.unit(),
                    glide: 1.0,
                    noisy: true,
                });
            }
            let sw = 0.55 + 0.45 * (self.swell.tick(self.b.rng.signed() * 40.0)).clamp(-1.0, 1.0);
            let n = self.noise.sample();
            let body = self.band.tick(n) * (0.7 + 0.6 * gust) * sw;
            let air = self.air.tick(n) * 0.12 * bright;
            let t = self.ticks.tick(self.tick_noise.sample(), rate);
            let x = (body * 1.6 + air + t) * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}

/// Grass: a softer, brighter rustle that swells with the gust octave.
pub struct GrassRustle {
    b: Base,
    noise: NoiseSource,
    band: Filter,
    high: Filter,
    gust: Smooth,
}

impl GrassRustle {
    /// A grass voice.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        Self {
            b: Base::new(controls, seed),
            noise: NoiseSource::new(Colour::White, seed as u64),
            band: Filter::new(Mode::Band, 4500.0, 0.5),
            high: Filter::new(Mode::High, 7000.0, 0.7),
            gust: Smooth::new(0.0, 0.2, 48_000.0),
        }
    }
}

impl Voice for GrassRustle {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
        self.band.set_sample_rate(rate);
        self.high.set_sample_rate(rate);
        self.noise.set_sample_rate(rate);
        self.gust.set_time(0.2, rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        let [_, gust_t, bright, ..] = self.b.controls.params();
        self.band.set(1800.0 + 2500.0 * bright, 0.5);
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            let g = self.gust.next(gust_t);
            let n = self.noise.sample();
            let x = (self.band.tick(n) * 1.4 + self.high.tick(n) * 0.2) * (0.5 + 0.5 * g) * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}

/// Fire: a low flickering roar, crackles (short resonant noise bursts at
/// a rate set by the fire's size) and a faint hiss.
pub struct FireVoice {
    b: Base,
    roar_noise: NoiseSource,
    roar: Filter,
    flicker: OnePole,
    crackle_noise: NoiseSource,
    crackles: Grains<32>,
    hiss: Filter,
}

impl FireVoice {
    /// A fire voice.
    pub fn new(controls: Arc<VoiceControls>, seed: u32) -> Self {
        Self {
            b: Base::new(controls, seed),
            roar_noise: NoiseSource::new(Colour::Brown, seed as u64),
            roar: Filter::new(Mode::Low, 300.0, 0.7),
            flicker: OnePole::new(4.0, 48_000.0),
            crackle_noise: NoiseSource::new(Colour::White, seed as u64 ^ 0x55),
            crackles: Grains::new(),
            hiss: Filter::new(Mode::High, 4000.0, 0.7),
        }
    }
}

impl Voice for FireVoice {
    fn set_sample_rate(&mut self, rate: f32) {
        self.b.set_rate(rate);
        self.roar.set_sample_rate(rate);
        self.hiss.set_sample_rate(rate);
        self.roar_noise.set_sample_rate(rate);
        self.crackle_noise.set_sample_rate(rate);
        self.flicker.set(4.0, rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let Some(target) = self.b.active() else {
            return;
        };
        let [roar, crackle_rate, ..] = self.b.controls.params();
        let rate = self.b.rate;
        self.roar.set(150.0 + 250.0 * roar, 0.8);
        let p = crackle_rate.max(0.0) / rate;
        for o in out.iter_mut() {
            let lvl = self.b.level.next(target);
            if self.b.rng.unit() < p {
                let big = self.b.rng.unit();
                self.crackles.spawn(Grain {
                    amp: 0.15 + 0.85 * big * big * big,
                    decay: decay(0.0015 + 0.008 * self.b.rng.unit(), rate),
                    phase: 0.0,
                    freq: 900.0 + 3500.0 * self.b.rng.unit(),
                    glide: 1.0,
                    noisy: true,
                });
            }
            let n = self.crackle_noise.sample();
            let flick = 0.6
                + 0.4
                    * self
                        .flicker
                        .tick(self.b.rng.signed() * 30.0)
                        .clamp(-1.0, 1.0);
            let r = self.roar.tick(self.roar_noise.sample()) * (0.4 + 1.2 * roar) * flick;
            let c = self.crackles.tick(n, rate);
            let h = self.hiss.tick(n) * 0.05 * roar;
            let x = (r * 0.9 + c * 1.8 + h) * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}
