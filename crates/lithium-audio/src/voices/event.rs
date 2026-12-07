//! One-shot event sounds (footsteps, digs, breaks, impacts, splashes,
//! explosions, fire, drips) from a fixed pool of event voices: the main
//! thread writes a kind and its parameters into a voice's controls and
//! bumps its trigger; the voice synthesises the event on the audio
//! thread. Nothing is allocated per event.
//!
//! Every kind is built from the same few parts (Farnell's footsteps and
//! impacts): a noise burst through a band-pass whose centre rises with
//! hardness, a low thump that falls with it, a resonance that rings with
//! `ring`, and grains (crunch, crumble, debris, bubbles) whose number
//! grows with `grit` and `size`.

use std::f32::consts::TAU;
use std::sync::Arc;

use super::dsp::{Colour, Filter, Mode, NoiseSource};
use crate::samples::SampleBank;
use crate::voice::{StereoFrame, Voice, VoiceControls, VoiceRng};

/// What an event voice plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum EventKind {
    /// Nothing.
    None = 0,
    /// A footstep.
    Step,
    /// A knock or impact.
    Knock,
    /// Breaking: a spray of grains.
    Crumble,
    /// Digging: a short scrape.
    Scrape,
    /// Water: a splash with bubbles.
    Splash,
    /// An explosion: a boom with debris.
    Explosion,
    /// Fire catching: a soft whoomph.
    Ignite,
    /// Fire dying: a hiss.
    Hiss,
    /// Foliage brushed: a swish.
    Swish,
    /// Glass or ice breaking.
    Shatter,
    /// A gust of wind.
    Whoosh,
    /// A water drop.
    Drip,
    /// A sample from the bank (parameter 1 is its index).
    Sample,
}

impl EventKind {
    /// The kind of procedural name `name` (`sounds.toml`).
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "step" => Self::Step,
            "knock" => Self::Knock,
            "crumble" => Self::Crumble,
            "scrape" => Self::Scrape,
            "splash" => Self::Splash,
            "explosion" => Self::Explosion,
            "ignite" => Self::Ignite,
            "hiss" => Self::Hiss,
            "swish" => Self::Swish,
            "shatter" => Self::Shatter,
            "whoosh" => Self::Whoosh,
            "drip" => Self::Drip,
            _ => return None,
        })
    }

    /// Every procedural kind's name.
    pub const NAMES: [&'static str; 12] = [
        "step",
        "knock",
        "crumble",
        "scrape",
        "splash",
        "explosion",
        "ignite",
        "hiss",
        "swish",
        "shatter",
        "whoosh",
        "drip",
    ];

    fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Step,
            2 => Self::Knock,
            3 => Self::Crumble,
            4 => Self::Scrape,
            5 => Self::Splash,
            6 => Self::Explosion,
            7 => Self::Ignite,
            8 => Self::Hiss,
            9 => Self::Swish,
            10 => Self::Shatter,
            11 => Self::Whoosh,
            12 => Self::Drip,
            13 => Self::Sample,
            _ => Self::None,
        }
    }
}

/// Parameter slots of an event voice's controls.
pub mod slot {
    /// [`super::EventKind`] as a number.
    pub const KIND: usize = 0;
    /// Hardness 0..1 (or the sample index for samples).
    pub const HARDNESS: usize = 1;
    /// Size 0..1+ (length and low end; explosion and splash size).
    pub const SIZE: usize = 2;
    /// Grit 0..1 (crunchy grains).
    pub const GRIT: usize = 3;
    /// Ring 0..1 (resonance).
    pub const RING: usize = 4;
    /// Pitch factor around 1 (variation per play).
    pub const PITCH: usize = 5;
    /// Low-pass in Hz over the whole sound (0: none).
    pub const TONE: usize = 6;
    /// Fade-in in seconds (0: the sound's own start).
    pub const ATTACK: usize = 7;
    /// Longest the sound lasts, seconds, fading out at the end (0: its
    /// own length).
    pub const TAIL: usize = 8;
}

/// Longest fade-out of a capped sound, seconds.
const TAIL_FADE_S: f32 = 0.12;

#[derive(Debug, Clone, Copy, Default)]
struct Grain {
    at: f32,
    amp: f32,
    decay: f32,
    freq: f32,
    phase: f32,
    glide: f32,
    tonal: bool,
}

const GRAINS: usize = 48;

/// One event voice (see the module docs).
pub struct EventVoice {
    controls: Arc<VoiceControls>,
    samples: Option<Arc<SampleBank>>,
    seen: u32,
    kind: EventKind,
    gain: f32,
    t: f32,
    len: f32,
    hardness: f32,
    size: f32,
    ring: f32,
    pitch: f32,
    noise: NoiseSource,
    brown: NoiseSource,
    band: Filter,
    reso: Filter,
    low: Filter,
    tone: Filter,
    tone_on: bool,
    attack: f32,
    fade: f32,
    thump_phase: f32,
    thump_hz: f32,
    grains: [Grain; GRAINS],
    sample: usize,
    sample_pos: f32,
    rng: VoiceRng,
    rate: f32,
}

impl EventVoice {
    /// An event voice steered by `controls`, playing samples from
    /// `samples`.
    pub fn new(controls: Arc<VoiceControls>, seed: u32, samples: Option<Arc<SampleBank>>) -> Self {
        Self {
            seen: controls.trigger_count(),
            controls,
            samples,
            kind: EventKind::None,
            gain: 0.0,
            t: 0.0,
            len: 0.0,
            hardness: 0.5,
            size: 0.5,
            ring: 0.0,
            pitch: 1.0,
            noise: NoiseSource::new(Colour::White, seed as u64),
            brown: NoiseSource::new(Colour::Brown, seed as u64 ^ 0xB0),
            band: Filter::new(Mode::Band, 1000.0, 0.8),
            reso: Filter::new(Mode::Band, 1000.0, 8.0),
            low: Filter::new(Mode::Low, 400.0, 0.7),
            tone: Filter::new(Mode::Low, 20_000.0, 0.7),
            tone_on: false,
            attack: 0.0,
            fade: 0.0,
            thump_phase: 0.0,
            thump_hz: 90.0,
            grains: [Grain::default(); GRAINS],
            sample: 0,
            sample_pos: 0.0,
            rng: VoiceRng::new(seed),
            rate: 48_000.0,
        }
    }

    fn grain(&mut self, at_s: f32, amp: f32, decay_s: f32, freq: f32, glide: f32, tonal: bool) {
        if let Some(g) = self.grains.iter_mut().find(|g| g.amp < 1e-4) {
            *g = Grain {
                at: at_s * self.rate,
                amp,
                decay: (-1.0 / (decay_s.max(1e-4) * self.rate)).exp(),
                freq,
                phase: 0.0,
                glide,
                tonal,
            };
        }
    }

    fn start(&mut self) {
        let p = self.controls.params();
        self.kind = EventKind::from_u32(p[slot::KIND] as u32);
        self.gain = self.controls.level();
        self.hardness = p[slot::HARDNESS].clamp(0.0, 1.0);
        self.size = p[slot::SIZE].max(0.0);
        let grit = p[slot::GRIT].clamp(0.0, 1.0);
        self.ring = p[slot::RING].clamp(0.0, 1.0);
        self.pitch = if p[slot::PITCH] > 0.0 {
            p[slot::PITCH]
        } else {
            1.0
        };
        self.t = 0.0;
        for g in &mut self.grains {
            g.amp = 0.0;
        }
        let (h, s, r, pitch) = (self.hardness, self.size, self.ring, self.pitch);
        let rng = |v: &mut Self| v.rng.unit();
        match self.kind {
            EventKind::None => self.len = 0.0,
            EventKind::Step => {
                self.len = 0.12 + 0.1 * (1.0 - h);
                self.band.set((400.0 + 2600.0 * h) * pitch, 0.9);
                self.thump_hz = 70.0 + 50.0 * h;
                for k in 0..(2.0 + 10.0 * grit) as usize {
                    let at = 0.005 + 0.05 * rng(self) * (k as f32 / 10.0 + 0.5);
                    let f = (1500.0 + 4000.0 * rng(self)) * pitch;
                    let a = 0.2 + 0.4 * rng(self);
                    self.grain(at, a * grit.max(0.2), 0.002, f, 1.0, false);
                }
            }
            EventKind::Knock => {
                self.len = 0.15 + 0.5 * r;
                self.band.set((300.0 + 2500.0 * h) * pitch, 1.0);
                self.reso.set((500.0 + 2500.0 * h) * pitch, 4.0 + 30.0 * r);
                self.thump_hz = 60.0 + 80.0 * h;
            }
            EventKind::Crumble => {
                self.len = 0.25 + 0.5 * s.min(2.0);
                self.band.set((600.0 + 2500.0 * h) * pitch, 0.8);
                self.thump_hz = 55.0 + 40.0 * h;
                let n = (6.0 + 30.0 * s.min(1.5)) as usize;
                for _ in 0..n.min(GRAINS) {
                    let at = self.len * 0.8 * rng(self).powf(1.5);
                    let f = (500.0 + 3500.0 * h * rng(self) + 400.0 * rng(self)) * pitch;
                    let a = 0.15 + 0.6 * rng(self).powi(2);
                    let d = 0.004 + 0.01 * rng(self);
                    self.grain(at, a, d, f, 1.0, false);
                }
            }
            EventKind::Scrape => {
                self.len = 0.18 + 0.12 * rng(self);
                self.band.set((700.0 + 2500.0 * h) * pitch, 1.4);
                self.thump_hz = 0.0;
            }
            EventKind::Splash => {
                self.len = 0.25 + 0.45 * s.min(2.0);
                self.band.set(1500.0 * pitch, 0.5);
                self.thump_hz = 50.0;
                let n = (8.0 + 20.0 * s.min(1.5)) as usize;
                for _ in 0..n.min(GRAINS) {
                    let at = self.len * 0.9 * rng(self);
                    let f = (400.0 + 1600.0 * rng(self)) * pitch;
                    let a = 0.1 + 0.25 * rng(self);
                    let glide = 1.0 + 4.0 / self.rate;
                    self.grain(at, a, 0.012, f, glide, true);
                }
            }
            EventKind::Explosion => {
                self.len = 1.6 + 1.2 * s.min(2.0);
                self.low.set(2500.0, 0.7);
                self.thump_hz = 42.0;
                for _ in 0..GRAINS {
                    let at = 0.2 + (self.len - 0.4) * rng(self).powf(1.3);
                    let f = 600.0 + 3000.0 * rng(self);
                    let a = 0.05 + 0.3 * rng(self).powi(3);
                    self.grain(at, a, 0.006, f, 1.0, false);
                }
            }
            EventKind::Ignite => {
                self.len = 0.6;
                self.low.set(600.0, 0.7);
                self.thump_hz = 0.0;
            }
            EventKind::Hiss => {
                self.len = 0.7 + 0.5 * rng(self);
                self.band.set(5000.0, 0.6);
                self.thump_hz = 0.0;
            }
            EventKind::Swish => {
                self.len = 0.16 + 0.1 * s.min(2.0);
                self.band.set(4500.0 * pitch, 0.6);
                self.thump_hz = 0.0;
            }
            EventKind::Shatter => {
                self.len = 0.45;
                self.band.set(5000.0, 0.8);
                self.thump_hz = 0.0;
                for _ in 0..30 {
                    let at = 0.25 * rng(self).powi(2);
                    let f = 2500.0 + 6000.0 * rng(self);
                    let a = 0.1 + 0.4 * rng(self);
                    let d = 0.02 + 0.05 * rng(self);
                    self.grain(at, a, d, f, 1.0, true);
                }
            }
            EventKind::Whoosh => {
                self.len = 0.8;
                self.band.set(500.0, 0.8);
                self.thump_hz = 0.0;
            }
            EventKind::Drip => {
                self.len = 0.08;
                self.thump_hz = 0.0;
                let f = (700.0 + 900.0 * rng(self)) * pitch;
                self.grain(0.0, 0.7, 0.02, f, 1.0 + 40.0 / self.rate, true);
            }
            EventKind::Sample => {
                self.sample = p[slot::HARDNESS] as usize;
                self.sample_pos = 0.0;
                self.len = self
                    .samples
                    .as_ref()
                    .and_then(|b| b.get(self.sample))
                    .map_or(0.0, |s| s.seconds() / pitch.max(0.1));
            }
        }
        let tail = p[slot::TAIL];
        self.fade = 0.0;
        if tail > 0.0 && self.len > tail {
            self.len = tail;
            self.fade = TAIL_FADE_S.min(0.4 * tail) * self.rate;
        }
        self.tone_on = p[slot::TONE] > 0.0;
        if self.tone_on {
            self.tone.reset();
            self.tone.set(p[slot::TONE], 0.7);
        }
        self.attack = p[slot::ATTACK].max(0.0);
        self.len *= self.rate;
        self.thump_phase = 0.0;
    }

    #[inline]
    fn grains_tick(&mut self, n: f32) -> f32 {
        let mut y = 0.0;
        let rate = self.rate;
        for g in &mut self.grains {
            if g.amp < 1e-4 {
                continue;
            }
            if g.at > 0.0 {
                g.at -= 1.0;
                continue;
            }
            g.phase = (g.phase + g.freq / rate).fract();
            let s = (TAU * g.phase).sin();
            y += if g.tonal { s } else { s * n } * g.amp;
            g.freq *= g.glide;
            g.amp *= g.decay;
        }
        y
    }
}

impl Voice for EventVoice {
    fn set_sample_rate(&mut self, rate: f32) {
        self.rate = rate;
        self.band.set_sample_rate(rate);
        self.reso.set_sample_rate(rate);
        self.low.set_sample_rate(rate);
        self.tone.set_sample_rate(rate);
        self.noise.set_sample_rate(rate);
        self.brown.set_sample_rate(rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let count = self.controls.trigger_count();
        if count != self.seen {
            self.seen = count;
            self.start();
        }
        if self.kind == EventKind::None || self.t >= self.len {
            return;
        }
        let rate = self.rate;
        for o in out.iter_mut() {
            if self.t >= self.len {
                break;
            }
            let x = self.t / self.len.max(1.0);
            let secs = self.t / rate;
            let n = self.noise.sample();
            let y = match self.kind {
                EventKind::Step => {
                    let env = (1.0 - x).powi(4) * (secs * 400.0).min(1.0);
                    self.thump_phase = (self.thump_phase + self.thump_hz / rate).fract();
                    let thump = (TAU * self.thump_phase).sin()
                        * (-secs * 40.0).exp()
                        * (1.0 - self.hardness);
                    self.band.tick(n) * env * 1.5 + thump * 0.8 + self.grains_tick(n)
                }
                EventKind::Knock => {
                    let env = (-secs * (60.0 - 50.0 * self.ring)).exp();
                    self.thump_phase = (self.thump_phase + self.thump_hz / rate).fract();
                    let thump = (TAU * self.thump_phase).sin() * (-secs * 30.0).exp();
                    let click = self.band.tick(n) * (-secs * 200.0).exp();
                    let ring = self.reso.tick(n) * env * 4.0 * self.ring;
                    click * 1.5 + thump * 0.7 + ring
                }
                EventKind::Crumble => {
                    self.thump_phase = (self.thump_phase + self.thump_hz / rate).fract();
                    let thump = (TAU * self.thump_phase).sin() * (-secs * 12.0).exp() * 0.6;
                    let body = self.band.tick(n) * (1.0 - x).powi(2) * 0.5;
                    thump + body + self.grains_tick(n) * 1.4
                }
                EventKind::Scrape => {
                    let env = (std::f32::consts::PI * x).sin();
                    let wobble = 1.0 + 0.3 * (TAU * 23.0 * secs).sin();
                    self.band.tick(n) * env * wobble * 1.2
                }
                EventKind::Splash => {
                    let env = (secs * 60.0).min(1.0) * (1.0 - x).powi(2);
                    self.thump_phase = (self.thump_phase + self.thump_hz / rate).fract();
                    let thump = (TAU * self.thump_phase).sin()
                        * (-secs * 20.0).exp()
                        * 0.3
                        * self.size.min(1.5);
                    self.band.tick(n) * env + thump + self.grains_tick(n)
                }
                EventKind::Explosion => {
                    let cut = 2500.0 * (-secs * 3.0).exp() + 90.0;
                    self.low.set(cut, 0.7);
                    let env = (secs * 300.0).min(1.0) * (-secs * 2.2).exp();
                    self.thump_phase =
                        (self.thump_phase + self.thump_hz * (1.0 - 0.3 * x) / rate).fract();
                    let boom = (TAU * self.thump_phase).sin() * (-secs * 3.0).exp() * 1.2;
                    let roar = self.low.tick(self.brown.sample() * 3.0 + n * 0.5) * env * 2.0;
                    boom + roar + self.grains_tick(n)
                }
                EventKind::Ignite => {
                    let env = (std::f32::consts::PI * x.powf(0.6)).sin();
                    self.low.tick(self.brown.sample() * 2.0) * env * 1.2
                }
                EventKind::Hiss => {
                    let env = (secs * 40.0).min(1.0) * (1.0 - x).powi(2);
                    self.band.tick(n) * env * 0.6
                }
                EventKind::Swish => {
                    let env = (std::f32::consts::PI * x).sin().powi(2);
                    self.band.tick(n) * env * 1.2
                }
                EventKind::Shatter => {
                    let env = (-secs * 25.0).exp();
                    self.band.tick(n) * env * 0.8 + self.grains_tick(n) * 0.9
                }
                EventKind::Whoosh => {
                    self.band
                        .set(300.0 + 1500.0 * (std::f32::consts::PI * x).sin(), 0.9);
                    let env = (std::f32::consts::PI * x).sin().powi(2);
                    self.band.tick(n) * env * 1.4
                }
                EventKind::Drip => self.grains_tick(n),
                EventKind::Sample => self
                    .samples
                    .as_ref()
                    .and_then(|b| b.get(self.sample))
                    .map_or(0.0, |s| {
                        let y = s.at(self.sample_pos);
                        self.sample_pos += s.rate as f32 / rate * self.pitch;
                        // A 3 ms fade at the end: no click if a file
                        // stops above zero.
                        y * ((self.len - self.t) / (0.003 * rate)).min(1.0)
                    }),
                EventKind::None => 0.0,
            };
            let mut y = y;
            if self.tone_on {
                y = self.tone.tick(y);
            }
            if self.attack > 0.0 {
                let a = (secs / self.attack).min(1.0);
                y *= a * a * (3.0 - 2.0 * a);
            }
            if self.fade > 0.0 {
                let left = (self.len - self.t) / self.fade;
                if left < 1.0 {
                    y *= 0.5 - 0.5 * (std::f32::consts::PI * left.max(0.0)).cos();
                }
            }
            let y = y * self.gain;
            *o += StereoFrame::new(y, y);
            self.t += 1.0;
        }
    }
}
