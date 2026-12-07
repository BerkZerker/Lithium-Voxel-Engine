//! Voices: what a virtual emitter or an event sounds like, rendered on
//! the audio thread (`docs/systems/audio.md` "Voices").
//!
//! A [`Voice`] renders stereo frames into a buffer the mixer hands it; it
//! never allocates and never blocks. The main thread steers it through
//! [`VoiceControls`], a fixed set of atomics (no locks, no queues): the
//! level and four voice parameters, plus a trigger counter for one-shot
//! event voices. Values are smoothed inside the voice, so a parameter
//! written once per frame never clicks.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

pub use kira::Frame as StereoFrame;

/// Number of parameter slots in [`VoiceControls`] besides the level (the
/// last three shape event voices, see `voices::event::slot`).
pub const PARAMS: usize = 9;

/// Lock-free controls shared by the main thread (writer) and one voice on
/// the audio thread (reader).
#[derive(Debug, Default)]
pub struct VoiceControls {
    level: AtomicU32,
    params: [AtomicU32; PARAMS],
    trigger: AtomicU32,
}

impl VoiceControls {
    /// Fresh controls (level 0, parameters 0), shareable.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Set the linear output level.
    pub fn set_level(&self, v: f32) {
        self.level.store(v.to_bits(), Ordering::Relaxed);
    }

    /// The linear output level.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Set parameter `i` (meaning per voice: see each voice's docs).
    pub fn set_param(&self, i: usize, v: f32) {
        if let Some(p) = self.params.get(i) {
            p.store(v.to_bits(), Ordering::Relaxed);
        }
    }

    /// Parameter `i` (0 when out of range).
    pub fn param(&self, i: usize) -> f32 {
        self.params
            .get(i)
            .map_or(0.0, |p| f32::from_bits(p.load(Ordering::Relaxed)))
    }

    /// Every parameter at once.
    pub fn params(&self) -> [f32; PARAMS] {
        std::array::from_fn(|i| self.param(i))
    }

    /// Start a one-shot: the parameters written before this call belong
    /// to it (release ordering pairs with [`VoiceControls::trigger_count`]).
    pub fn trigger(&self) {
        self.trigger.fetch_add(1, Ordering::Release);
    }

    /// How many one-shots were started so far.
    pub fn trigger_count(&self) -> u32 {
        self.trigger.load(Ordering::Acquire)
    }
}

/// A sound source rendered on the audio thread.
pub trait Voice: Send {
    /// Prepare for `sample_rate` (called before the first render and when
    /// the device's rate changes).
    fn set_sample_rate(&mut self, sample_rate: f32);
    /// Add (mix) the next `out.len()` frames into `out`.
    fn render(&mut self, out: &mut [StereoFrame]);
}

/// A one-pole smoother towards a target, per sample.
#[derive(Debug, Clone, Copy)]
pub struct Smooth {
    /// The current value.
    pub value: f32,
    coef: f32,
}

impl Smooth {
    /// Start at `value`, reaching about 63 % of a step in `time_s` at
    /// `sample_rate`.
    pub fn new(value: f32, time_s: f32, sample_rate: f32) -> Self {
        let mut s = Self { value, coef: 0.0 };
        s.set_time(time_s, sample_rate);
        s
    }

    /// Change the time constant.
    pub fn set_time(&mut self, time_s: f32, sample_rate: f32) {
        self.coef = 1.0 - (-1.0 / (time_s.max(1e-4) * sample_rate.max(1.0))).exp();
    }

    /// One sample towards `target`.
    #[inline]
    pub fn next(&mut self, target: f32) -> f32 {
        self.value += (target - self.value) * self.coef;
        self.value
    }
}

/// A small deterministic random source for the audio thread (xorshift32
/// seeded from stable data: the voice's slot and category hash).
#[derive(Debug, Clone, Copy)]
pub struct VoiceRng(u32);

impl VoiceRng {
    /// A generator from `seed` (any value; 0 is remapped).
    pub fn new(seed: u32) -> Self {
        Self(lithium_core::hash::hash_u32(seed) | 1)
    }

    /// Next value in `[0, 1)`.
    #[inline]
    pub fn unit(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Next value in `[-1, 1)`.
    #[inline]
    pub fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}
