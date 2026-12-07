//! The master limiter: a peak limiter on the main track so a burst of
//! events never clips (kira clamps at full scale).

use kira::Frame;
use kira::effect::{Effect, EffectBuilder};
use kira::info::Info;

/// Peak ceiling: -1 dBFS.
pub const CEILING: f32 = 0.891;

/// Builds a [`Limiter`] for a kira track.
#[derive(Debug, Clone, Copy)]
pub struct LimiterBuilder {
    /// Release time constant in seconds.
    pub release_s: f32,
}

impl Default for LimiterBuilder {
    fn default() -> Self {
        Self { release_s: 0.25 }
    }
}

impl EffectBuilder for LimiterBuilder {
    type Handle = ();

    fn build(self) -> (Box<dyn Effect>, Self::Handle) {
        (Box::new(Limiter::new(self.release_s)), ())
    }
}

/// Instant attack, exponential release; gain never above 1.
#[derive(Debug, Clone)]
pub struct Limiter {
    gain: f32,
    release_s: f32,
    coef: f32,
}

impl Limiter {
    /// A limiter releasing with time constant `release_s`.
    pub fn new(release_s: f32) -> Self {
        let mut l = Self {
            gain: 1.0,
            release_s,
            coef: 0.0,
        };
        l.set_rate(48_000);
        l
    }

    fn set_rate(&mut self, sample_rate: u32) {
        self.coef = 1.0 - (-1.0 / (self.release_s.max(1e-3) * sample_rate.max(1) as f32)).exp();
    }

    /// Limit one frame.
    #[inline]
    pub fn frame(&mut self, f: Frame) -> Frame {
        let peak = f.left.abs().max(f.right.abs());
        let target = if peak > CEILING { CEILING / peak } else { 1.0 };
        if target < self.gain {
            self.gain = target;
        } else {
            self.gain += (target - self.gain) * self.coef;
        }
        let out = f * self.gain;
        // Guard against NaN reaching the device.
        if out.left.is_finite() && out.right.is_finite() {
            out
        } else {
            Frame::ZERO
        }
    }
}

impl Effect for Limiter {
    fn init(&mut self, sample_rate: u32, _internal_buffer_size: usize) {
        self.set_rate(sample_rate);
    }

    fn on_change_sample_rate(&mut self, sample_rate: u32) {
        self.set_rate(sample_rate);
    }

    fn process(&mut self, input: &mut [Frame], _dt: f64, _info: &Info) {
        for f in input.iter_mut() {
            *f = self.frame(*f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaks_stay_under_the_ceiling() {
        let mut l = Limiter::new(0.1);
        for i in 0..48_000 {
            let x = 3.0 * ((i as f32) * 0.05).sin();
            let y = l.frame(Frame::new(x, -x));
            assert!(y.left.abs() <= CEILING + 1e-6 && y.right.abs() <= CEILING + 1e-6);
        }
        // Quiet input passes unchanged once released.
        for _ in 0..48_000 {
            l.frame(Frame::new(0.1, 0.1));
        }
        let y = l.frame(Frame::new(0.1, 0.1));
        assert!((y.left - 0.1).abs() < 1e-3);
        assert_eq!(l.frame(Frame::new(f32::NAN, 0.0)), Frame::ZERO);
    }
}
