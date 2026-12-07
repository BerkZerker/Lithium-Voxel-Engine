//! The music's slow movement (`docs/systems/audio.md` "Music"): the
//! level swells between near silence and a quiet peak over a random span
//! and the balance wanders left and right. Presentation only: driven by
//! real seconds, never the tick.

use super::config::MusicConfig;
use crate::mixer::{from_db, to_db};

/// Time constant of the glide towards the balance target, seconds.
const PAN_TAU_S: f32 = 4.0;
/// Shortest and longest hold of one balance target, seconds.
const PAN_HOLD_S: (f32, f32) = (8.0, 20.0);

/// The swell and balance (see the module docs).
#[derive(Debug, Clone)]
pub struct MusicDrift {
    seed: u32,
    draws: u32,
    swell: bool,
    peak_db: f32,
    floor_db: f32,
    swell_s: [f32; 2],
    pan_reach: f32,
    /// Seconds into the current swell.
    swell_t: f32,
    swell_len: f32,
    pan: f32,
    pan_target: f32,
    pan_left: f32,
}

impl MusicDrift {
    /// A drift of `cfg`'s settings, starting at the bottom of a swell.
    pub fn new(cfg: &MusicConfig, seed: u32) -> Self {
        let mut d = Self {
            seed,
            draws: 0,
            swell: cfg.swell,
            peak_db: cfg.peak_db,
            floor_db: cfg.floor_db,
            swell_s: cfg.swell_s,
            pan_reach: cfg.pan_reach,
            swell_t: 0.0,
            swell_len: 0.0,
            pan: 0.0,
            pan_target: 0.0,
            pan_left: 0.0,
        };
        d.swell_len = d.range(d.swell_s[0], d.swell_s[1]);
        d.pan_left = d.range(PAN_HOLD_S.0, PAN_HOLD_S.1);
        d
    }

    /// A uniform draw in `lo..hi`.
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        self.draws += 1;
        let h = lithium_core::hash::hash_u32(self.seed ^ self.draws.wrapping_mul(0x9E37_79B9));
        lo + (hi - lo) * (h as f32 / u32::MAX as f32)
    }

    /// Advance `dt` real seconds; the level (dB, 0 with no swell) and the
    /// balance.
    pub fn step(&mut self, dt: f32) -> (f32, f32) {
        self.swell_t += dt;
        if self.swell_t >= self.swell_len {
            self.swell_t -= self.swell_len;
            self.swell_len = self.range(self.swell_s[0], self.swell_s[1]);
        }
        self.pan_left -= dt;
        if self.pan_left <= 0.0 {
            self.pan_left = self.range(PAN_HOLD_S.0, PAN_HOLD_S.1);
            self.pan_target = self.range(-self.pan_reach, self.pan_reach);
        }
        self.pan += (self.pan_target - self.pan) * (1.0 - (-dt / PAN_TAU_S).exp());
        if !self.swell {
            return (0.0, 0.0);
        }
        // A raised cosine in amplitude: silent, up to the peak, back down.
        let phase = self.swell_t / self.swell_len;
        let rise = 0.5 - 0.5 * (std::f32::consts::TAU * phase).cos();
        let (floor, peak) = (from_db(self.floor_db), from_db(self.peak_db));
        (to_db(floor + (peak - floor) * rise), self.pan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swells_stay_in_range_and_pan_wanders() {
        let cfg = MusicConfig::default();
        let mut d = MusicDrift::new(&cfg, 7);
        let (mut lo, mut hi, mut left, mut right) = (f32::MAX, f32::MIN, 0.0f32, 0.0f32);
        for _ in 0..(600 * 60) {
            let (db, pan) = d.step(1.0 / 60.0);
            lo = lo.min(db);
            hi = hi.max(db);
            left = left.min(pan);
            right = right.max(pan);
            assert!(pan.abs() <= cfg.pan_reach + 1e-4);
        }
        assert!(
            lo < cfg.floor_db + 1.0 && hi > cfg.peak_db - 1.0,
            "{lo} {hi}"
        );
        assert!(hi <= cfg.peak_db + 1e-3);
        assert!(left < -0.1 && right > 0.1, "{left} {right}");
    }

    #[test]
    fn without_a_swell_the_track_plays_at_its_own_level() {
        let cfg = MusicConfig {
            swell: false,
            ..MusicConfig::default()
        };
        let mut d = MusicDrift::new(&cfg, 7);
        for _ in 0..600 {
            assert_eq!(d.step(0.1), (0.0, 0.0));
        }
    }
}
