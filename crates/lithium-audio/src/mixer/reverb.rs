//! The reverb: a bank of feedback delay networks with fixed decay times,
//! crossfaded by the room estimate (`docs/systems/audio-math.md` §5).
//!
//! Re-tuning a running FDN's feedback makes its tail pump, so the bank
//! keeps four FDNs at fixed $T_{60}$ (0.3, 0.8, 1.8 and 4 s) and moves
//! only their mix weights: the estimate picks the two neighbouring slots
//! and crossfades them on a log scale (Sound Physics Remastered's
//! fixed-slot idea with physical inputs).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use kira::Frame;
use kira::effect::{Effect, EffectBuilder};
use kira::info::Info;

/// Decay times of the slots in seconds.
pub const SLOT_T60: [f32; 4] = [0.3, 0.8, 1.8, 4.0];

/// Delay line lengths at 48 kHz (mutually prime, 30-58 ms).
const LINES: [usize; 8] = [1433, 1601, 1867, 2053, 2251, 2399, 2617, 2797];
/// Longest pre-delay in seconds.
pub const MAX_PREDELAY_S: f32 = 0.1;

/// The crossfade weights for decay time `t60` (seconds): two neighbouring
/// slots, log-interpolated; clamped to the first and last slot.
pub fn slot_weights(t60: f32) -> [f32; 4] {
    let mut w = [0.0; 4];
    let t = t60.max(1e-3);
    if t <= SLOT_T60[0] {
        w[0] = 1.0;
        return w;
    }
    for i in 0..3 {
        let (a, b) = (SLOT_T60[i], SLOT_T60[i + 1]);
        if t <= b {
            let x = (t / a).ln() / (b / a).ln();
            w[i] = 1.0 - x;
            w[i + 1] = x;
            return w;
        }
    }
    w[3] = 1.0;
    w
}

/// What the main thread sets: slot weights and the pre-delay.
#[derive(Debug, Default)]
pub struct ReverbControls {
    weights: [AtomicU32; 4],
    predelay: AtomicU32,
}

impl ReverbControls {
    /// Set the room: decay time and pre-delay in seconds.
    pub fn set_room(&self, t60: f32, predelay_s: f32) {
        for (a, w) in self.weights.iter().zip(slot_weights(t60)) {
            a.store(w.to_bits(), Ordering::Relaxed);
        }
        self.predelay.store(
            predelay_s.clamp(0.0, MAX_PREDELAY_S).to_bits(),
            Ordering::Relaxed,
        );
    }

    fn weights(&self) -> [f32; 4] {
        std::array::from_fn(|i| f32::from_bits(self.weights[i].load(Ordering::Relaxed)))
    }

    fn predelay(&self) -> f32 {
        f32::from_bits(self.predelay.load(Ordering::Relaxed))
    }
}

/// Builds a [`ReverbBank`] for a kira send track; the handle is its
/// controls.
#[derive(Debug, Default)]
pub struct ReverbBankBuilder;

impl EffectBuilder for ReverbBankBuilder {
    type Handle = Arc<ReverbControls>;

    fn build(self) -> (Box<dyn Effect>, Self::Handle) {
        let controls = Arc::new(ReverbControls::default());
        controls.set_room(SLOT_T60[1], 0.01);
        (
            Box::new(ReverbBank::new(controls.clone(), 48_000)),
            controls,
        )
    }
}

/// One 8-line FDN with a Householder feedback matrix and a one-pole
/// damping filter per line.
#[derive(Debug, Clone)]
struct Fdn {
    lines: [Vec<f32>; 8],
    pos: [usize; 8],
    gain: [f32; 8],
    damp: [f32; 8],
    norm: f32,
}

/// High frequencies decay this much faster than the mid band (one-pole
/// coefficient in the loop).
const DAMPING: f32 = 0.25;

impl Fdn {
    fn new(t60: f32, sample_rate: u32) -> Self {
        let scale = sample_rate as f32 / 48_000.0;
        let lens: [usize; 8] = std::array::from_fn(|i| ((LINES[i] as f32 * scale) as usize).max(8));
        let gain: [f32; 8] =
            std::array::from_fn(|i| 10f32.powf(-3.0 * lens[i] as f32 / (t60 * sample_rate as f32)));
        let mean = gain.iter().map(|g| g * g).sum::<f32>() / 8.0;
        Self {
            lines: std::array::from_fn(|i| vec![0.0; lens[i]]),
            pos: [0; 8],
            gain,
            damp: [0.0; 8],
            // Equal tail energy for every slot (the send sets the level).
            norm: (1.0 - mean).max(1e-4).sqrt() * 0.7,
        }
    }

    /// One sample in, stereo out.
    #[inline]
    fn tick(&mut self, x: f32) -> (f32, f32) {
        let mut y = [0.0f32; 8];
        for (i, v) in y.iter_mut().enumerate() {
            *v = self.lines[i][self.pos[i]];
        }
        let sum: f32 = y.iter().sum::<f32>() * (2.0 / 8.0);
        let (mut l, mut r) = (0.0, 0.0);
        for (i, &yi) in y.iter().enumerate() {
            if i % 2 == 0 {
                l += yi;
            } else {
                r += yi;
            }
            let fb = (yi - sum) * self.gain[i];
            self.damp[i] += (fb - self.damp[i]) * (1.0 - DAMPING);
            let sign = if i % 3 == 0 { -1.0 } else { 1.0 };
            self.lines[i][self.pos[i]] = self.damp[i] + sign * x;
            self.pos[i] += 1;
            if self.pos[i] == self.lines[i].len() {
                self.pos[i] = 0;
            }
        }
        (l * self.norm, r * self.norm)
    }
}

/// The reverb bank effect (see the module docs).
#[derive(Debug)]
pub struct ReverbBank {
    controls: Arc<ReverbControls>,
    slots: Vec<Fdn>,
    predelay: Vec<f32>,
    pre_pos: usize,
    sample_rate: u32,
    weights: [f32; 4],
}

impl ReverbBank {
    /// A bank at `sample_rate` steered by `controls`.
    pub fn new(controls: Arc<ReverbControls>, sample_rate: u32) -> Self {
        let mut b = Self {
            controls,
            slots: Vec::new(),
            predelay: Vec::new(),
            pre_pos: 0,
            sample_rate,
            weights: [0.0; 4],
        };
        b.build(sample_rate);
        b
    }

    fn build(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate;
        self.slots = SLOT_T60.iter().map(|&t| Fdn::new(t, sample_rate)).collect();
        self.predelay = vec![0.0; (MAX_PREDELAY_S * sample_rate as f32) as usize + 1];
        self.pre_pos = 0;
    }

    /// Process `input` in place: the reverberated signal replaces it.
    pub fn run(&mut self, input: &mut [Frame]) {
        let target = self.controls.weights();
        let delay = ((self.controls.predelay() * self.sample_rate as f32) as usize)
            .min(self.predelay.len() - 1);
        let n = self.predelay.len();
        let step = 1.0 / input.len().max(1) as f32;
        let start = self.weights;
        for (k, f) in input.iter_mut().enumerate() {
            let a = (k + 1) as f32 * step;
            let x = (f.left + f.right) * 0.5;
            self.predelay[self.pre_pos] = x;
            let read = (self.pre_pos + n - delay) % n;
            let xd = self.predelay[read];
            self.pre_pos = (self.pre_pos + 1) % n;
            let (mut l, mut r) = (0.0, 0.0);
            for (s, slot) in self.slots.iter_mut().enumerate() {
                let w = start[s] + (target[s] - start[s]) * a;
                // Every slot runs (its tail must keep decaying) but only
                // the weighted ones are heard.
                let (sl, sr) = slot.tick(xd);
                l += sl * w;
                r += sr * w;
            }
            *f = Frame::new(l, r);
        }
        self.weights = target;
    }
}

impl Effect for ReverbBank {
    fn init(&mut self, sample_rate: u32, _internal_buffer_size: usize) {
        if sample_rate != self.sample_rate {
            self.build(sample_rate);
        }
    }

    fn on_change_sample_rate(&mut self, sample_rate: u32) {
        self.build(sample_rate);
    }

    fn process(&mut self, input: &mut [Frame], _dt: f64, _info: &Info) {
        self.run(input);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_crossfade_neighbouring_slots() {
        assert_eq!(slot_weights(0.1), [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(slot_weights(10.0), [0.0, 0.0, 0.0, 1.0]);
        let w = slot_weights(1.2);
        assert!(w[0] == 0.0 && w[3] == 0.0 && (w[1] + w[2] - 1.0).abs() < 1e-6);
        assert!(w[1] > 0.0 && w[2] > 0.0);
        let w = slot_weights(0.8);
        assert!((w[1] - 1.0).abs() < 1e-6);
    }

    /// Time for the energy of an impulse response to fall 30 dB, doubled
    /// (extrapolated to).
    fn measured_t60(t60: f32) -> f32 {
        let rate = 48_000;
        let mut fdn = Fdn::new(t60, rate);
        let n = (t60 * 1.5 * rate as f32) as usize;
        let mut env = Vec::with_capacity(n);
        for i in 0..n {
            let (l, r) = fdn.tick(if i == 0 { 1.0 } else { 0.0 });
            env.push(l * l + r * r);
        }
        // Schroeder backward integration.
        let mut acc = 0.0f64;
        let mut edc = vec![0.0f64; n];
        for i in (0..n).rev() {
            acc += env[i] as f64;
            edc[i] = acc;
        }
        let db = |i: usize| 10.0 * (edc[i] / edc[0]).log10();
        let t5 = (0..n).find(|&i| db(i) < -5.0).unwrap_or(n - 1);
        let t35 = (0..n).find(|&i| db(i) < -35.0).unwrap_or(n - 1);
        2.0 * (t35 - t5) as f32 / rate as f32
    }

    #[test]
    fn each_slot_decays_in_its_time() {
        for &t in &SLOT_T60 {
            let m = measured_t60(t);
            assert!((m / t - 1.0).abs() < 0.25, "slot {t} s decays in {m} s");
        }
    }
}
