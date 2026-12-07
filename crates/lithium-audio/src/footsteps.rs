//! Footsteps: when the walker's feet land, how loud and how bright
//! (`docs/systems/audio.md` "Footsteps", `audio-math.md` §7a).
//!
//! The walker steps by a phase that advances with its real speed, not by
//! the distance a frame happened to move: standing against a wall, being
//! pushed along or stepping up a stair makes no footfall that the legs
//! did not make. A landing is its own footfall (after a real fall, not a
//! stair), softer or harder by how fast the body came down. Everything
//! tunable is `[footsteps]` in `sounds.toml`; this module is pure
//! arithmetic, the engine owns the world reading.

use serde::{Deserialize, Serialize};

use crate::mixer::from_db;

/// The `[footsteps]` table of `sounds.toml`: cadence, level and
/// softening of the walker's steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FootstepConfig {
    /// Steps per second as the walker starts to move.
    pub step_hz: f32,
    /// More steps per second per m/s of speed.
    pub step_hz_per_mps: f32,
    /// The fastest cadence (a sprint lengthens the stride, not the beat).
    pub step_hz_max: f32,
    /// Horizontal speed below which the walker stands, m/s.
    pub min_speed_mps: f32,
    /// How far into its first step interval a walk begins (0 to 1): the
    /// first foot lands this much sooner than a full interval.
    pub first_step: f32,
    /// Standing this long (seconds) ends the walk; a pause shorter than
    /// this keeps the beat.
    pub stop_s: f32,
    /// Smoothing of the speed that sets the cadence and level, seconds.
    pub speed_tau_s: f32,
    /// Time in the air (seconds) before touching down counts as a
    /// landing (a stair or a kerb is not one).
    pub land_air_s: f32,
    /// Fall speed (m/s) below which touching down makes no landing.
    pub land_fall_mps: f32,
    /// Speed (m/s) of the loudest, brightest walking step.
    pub full_speed_mps: f32,
    /// Level (dB, 0 is the sample as it is) of a step at `min_speed_mps`
    /// and at `full_speed_mps`.
    pub gain_db: [f32; 2],
    /// Level (dB) of a landing at `land_fall_mps` and at a 12 m/s fall.
    pub land_gain_db: [f32; 2],
    /// Alternate feet differ by this much, +- dB.
    pub foot_db: f32,
    /// Low-pass (Hz) of a step at `min_speed_mps` and at
    /// `full_speed_mps`: a slow step is dull, a hard one bright.
    pub tone_hz: [f32; 2],
    /// Fade-in of a step, milliseconds (no sharp edge at the start).
    pub attack_ms: f32,
    /// A step ends by this many seconds, fading out (a long recording of
    /// a crunch does not run into the next step).
    pub max_s: f32,
}

impl Default for FootstepConfig {
    fn default() -> Self {
        Self {
            step_hz: 1.5,
            step_hz_per_mps: 0.3,
            step_hz_max: 3.5,
            min_speed_mps: 0.4,
            first_step: 0.5,
            stop_s: 0.2,
            speed_tau_s: 0.12,
            land_air_s: 0.18,
            land_fall_mps: 3.0,
            full_speed_mps: 8.0,
            gain_db: [-13.0, -1.0],
            land_gain_db: [-6.0, 3.0],
            foot_db: 0.6,
            tone_hz: [3200.0, 7500.0],
            attack_ms: 4.0,
            max_s: 0.45,
        }
    }
}

/// Fall speed of the loudest landing, m/s.
const HARD_FALL_MPS: f32 = 12.0;

impl FootstepConfig {
    /// Steps per second at a smoothed `speed` (m/s).
    pub fn cadence_hz(&self, speed: f32) -> f32 {
        (self.step_hz + self.step_hz_per_mps * speed.max(0.0))
            .min(self.step_hz_max.max(self.step_hz))
            .max(0.1)
    }

    /// Metres between two footfalls at `speed`.
    pub fn stride_m(&self, speed: f32) -> f32 {
        speed.max(0.0) / self.cadence_hz(speed)
    }

    /// Where `speed` sits between a walk and the loudest step, 0..1,
    /// eased (a slow step does not jump to a loud one).
    fn vigour(&self, speed: f32) -> f32 {
        let span = (self.full_speed_mps - self.min_speed_mps).max(0.1);
        let u = ((speed - self.min_speed_mps) / span).clamp(0.0, 1.0);
        u * u * (3.0 - 2.0 * u)
    }

    /// Linear gain of `fall`ing (a landing) or walking at `speed`, with
    /// the foot's alternation.
    pub fn gain(&self, speed: f32, fall: Option<f32>, foot: bool) -> f32 {
        let db = match fall {
            Some(f) => {
                let u = ((f - self.land_fall_mps) / (HARD_FALL_MPS - self.land_fall_mps).max(0.1))
                    .clamp(0.0, 1.0);
                self.land_gain_db[0] + (self.land_gain_db[1] - self.land_gain_db[0]) * u
            }
            None => {
                let u = self.vigour(speed);
                self.gain_db[0] + (self.gain_db[1] - self.gain_db[0]) * u
            }
        };
        let foot = if foot { self.foot_db } else { -self.foot_db };
        from_db(db + foot)
    }

    /// The low-pass (Hz) of a step at `speed`; a landing is always the
    /// brightest.
    pub fn tone(&self, speed: f32, landing: bool) -> f32 {
        let u = if landing { 1.0 } else { self.vigour(speed) };
        self.tone_hz[0] + (self.tone_hz[1] - self.tone_hz[0]) * u
    }
}

/// What the legs are doing this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gait {
    /// Standing on something.
    pub on_ground: bool,
    /// Horizontal speed, m/s.
    pub speed: f32,
    /// Vertical speed, m/s (up is positive).
    pub vertical: f32,
}

/// One foot landing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Footfall {
    /// The smoothed walking speed, m/s.
    pub speed: f32,
    /// How fast the body came down, m/s, when this is a landing.
    pub fall: Option<f32>,
    /// Which foot (alternates).
    pub foot: bool,
}

/// The stepping state machine (see the module docs).
#[derive(Debug, Clone)]
pub struct Cadence {
    cfg: FootstepConfig,
    speed: f32,
    phase: f32,
    walking: bool,
    still_s: f32,
    air_s: f32,
    fall: f32,
    foot: bool,
}

impl Cadence {
    /// A walker standing still.
    pub fn new(cfg: FootstepConfig) -> Self {
        Self {
            cfg,
            speed: 0.0,
            phase: 0.0,
            walking: false,
            still_s: 0.0,
            air_s: 0.0,
            fall: 0.0,
            foot: false,
        }
    }

    /// The configuration.
    pub fn config(&self) -> &FootstepConfig {
        &self.cfg
    }

    /// Forget the walk (a teleport, a load, leaving walk mode).
    pub fn reset(&mut self) {
        *self = Self::new(self.cfg.clone());
    }

    /// Advance `dt` seconds; a footfall when a foot lands.
    pub fn update(&mut self, dt: f32, gait: Gait) -> Option<Footfall> {
        let dt = dt.max(0.0);
        if !gait.on_ground {
            self.air_s += dt;
            self.fall = self.fall.max(-gait.vertical);
            self.still_s = 0.0;
            return None;
        }
        let (air, fall) = (self.air_s, self.fall);
        self.air_s = 0.0;
        self.fall = 0.0;
        let k = 1.0 - (-dt / self.cfg.speed_tau_s.max(1e-3)).exp();
        self.speed += (gait.speed - self.speed) * k;
        if air >= self.cfg.land_air_s && fall >= self.cfg.land_fall_mps {
            // A landing is a footfall and starts the beat afresh.
            self.phase = 0.0;
            self.walking = gait.speed >= self.cfg.min_speed_mps;
            self.still_s = 0.0;
            return Some(self.fall_event(Some(fall)));
        }
        if gait.speed < self.cfg.min_speed_mps {
            self.still_s += dt;
            if self.still_s >= self.cfg.stop_s {
                self.walking = false;
                self.phase = 0.0;
                self.speed = 0.0;
            }
            return None;
        }
        self.still_s = 0.0;
        if !self.walking {
            self.walking = true;
            self.phase = self.cfg.first_step.clamp(0.0, 0.99);
            self.speed = self.speed.max(gait.speed);
        }
        self.phase += dt * self.cfg.cadence_hz(self.speed);
        if self.phase >= 1.0 {
            self.phase = self.phase.fract();
            return Some(self.fall_event(None));
        }
        None
    }

    fn fall_event(&mut self, fall: Option<f32>) -> Footfall {
        self.foot = !self.foot;
        Footfall {
            speed: self.speed,
            fall,
            foot: self.foot,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    fn walk(c: &mut Cadence, seconds: f32, speed: f32) -> Vec<(f32, Footfall)> {
        let mut out = Vec::new();
        let mut t = 0.0;
        while t < seconds {
            let g = Gait {
                on_ground: true,
                speed,
                vertical: 0.0,
            };
            if let Some(f) = c.update(DT, g) {
                out.push((t, f));
            }
            t += DT;
        }
        out
    }

    #[test]
    fn cadence_rises_with_speed_and_the_stride_lengthens() {
        let c = FootstepConfig::default();
        assert!(c.cadence_hz(1.4) < c.cadence_hz(4.5));
        assert!(c.cadence_hz(4.5) < c.cadence_hz(9.0) + 1e-6);
        assert_eq!(c.cadence_hz(30.0), c.step_hz_max);
        // A walk is about two steps a second and under a metre a step; a
        // sprint is a beat that stops speeding up.
        assert!((1.7..2.2).contains(&c.cadence_hz(1.4)));
        assert!(c.stride_m(1.4) < 1.0);
        assert!(c.stride_m(9.0) > 2.0 * c.stride_m(3.0) - 0.5);
    }

    #[test]
    fn steps_follow_the_beat_and_alternate_feet() {
        let mut c = Cadence::new(FootstepConfig::default());
        let steps = walk(&mut c, 4.0, 4.5);
        // About 2.85 steps a second after the half-interval start.
        assert!((10..=12).contains(&steps.len()), "{} steps", steps.len());
        for w in steps.windows(2) {
            assert_ne!(w[0].1.foot, w[1].1.foot, "feet alternate");
            let gap = w[1].0 - w[0].0;
            assert!((0.3..0.4).contains(&gap), "gap {gap}");
        }
        // The first foot lands sooner than a whole interval.
        assert!(steps[0].0 < 0.25, "{}", steps[0].0);
    }

    #[test]
    fn standing_or_pushing_on_a_wall_makes_no_step() {
        let mut c = Cadence::new(FootstepConfig::default());
        assert!(walk(&mut c, 3.0, 0.0).is_empty());
        assert!(walk(&mut c, 3.0, 0.3).is_empty());
    }

    #[test]
    fn a_short_pause_keeps_the_beat_and_a_long_one_restarts_it() {
        let mut c = Cadence::new(FootstepConfig::default());
        walk(&mut c, 1.0, 4.0);
        let pause = walk(&mut c, 0.1, 0.0);
        assert!(pause.is_empty());
        // Back on the move within stop_s: no fresh half-interval start.
        let again = walk(&mut c, 0.5, 4.0);
        assert!(again.len() <= 2);
        walk(&mut c, 1.0, 0.0);
        let fresh = walk(&mut c, 0.5, 4.0);
        assert!(fresh[0].0 < 0.25, "a new walk starts with a step soon");
    }

    #[test]
    fn a_stair_is_not_a_landing_but_a_fall_is() {
        let mut c = Cadence::new(FootstepConfig::default());
        walk(&mut c, 1.0, 4.0);
        // A step down: 0.1 s in the air, slow.
        for _ in 0..6 {
            c.update(
                DT,
                Gait {
                    on_ground: false,
                    speed: 4.0,
                    vertical: -2.0,
                },
            );
        }
        let g = Gait {
            on_ground: true,
            speed: 4.0,
            vertical: 0.0,
        };
        assert!(c.update(DT, g).is_none_or(|f| f.fall.is_none()));
        // A jump: 0.65 s up and down, landing at 6.5 m/s.
        for _ in 0..39 {
            c.update(
                DT,
                Gait {
                    on_ground: false,
                    speed: 0.0,
                    vertical: -6.5,
                },
            );
        }
        let land = c.update(DT, g).expect("a landing");
        assert!((land.fall.expect("fall") - 6.5).abs() < 1e-4);
    }

    #[test]
    fn nothing_steps_in_the_air() {
        let mut c = Cadence::new(FootstepConfig::default());
        for _ in 0..120 {
            let g = Gait {
                on_ground: false,
                speed: 5.0,
                vertical: 0.0,
            };
            assert!(c.update(DT, g).is_none());
        }
    }

    #[test]
    fn level_and_tone_grow_with_speed_and_landings_with_the_fall() {
        let c = FootstepConfig::default();
        assert!(c.gain(1.0, None, true) < c.gain(5.0, None, true));
        assert!(c.gain(5.0, None, true) < c.gain(9.0, None, true));
        assert!(c.gain(2.0, None, true) > c.gain(2.0, None, false));
        assert!(c.gain(0.0, Some(4.0), true) < c.gain(0.0, Some(11.0), true));
        assert!(c.tone(1.0, false) < c.tone(8.0, false));
        assert_eq!(c.tone(0.0, true), c.tone_hz[1]);
        assert!(c.gain(20.0, None, true) <= from_db(c.gain_db[1] + c.foot_db) + 1e-6);
    }

    #[test]
    fn the_table_round_trips_through_toml() {
        let c = FootstepConfig::default();
        let text = toml::to_string(&c).expect("serialises");
        let back: FootstepConfig = toml::from_str(&text).expect("parses");
        assert_eq!(c, back);
        assert!(toml::from_str::<FootstepConfig>("cadance = 3").is_err());
    }
}
