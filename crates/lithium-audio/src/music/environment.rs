//! How the listener's place colours the music (`docs/systems/audio-math.md`
//! §10): a cave rings and echoes, water muffles and burbles it, a gale
//! breaks it into patches. Pure arithmetic on the acoustic state the
//! engine already computed; the service sends the result to the mixer.

use lithium_core::hash::hash_u32;

use super::config::EnvironmentConfig;
use crate::mixer::OPEN_CUTOFF_HZ;

/// What the engine knows about the listener's surroundings.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MusicEnv {
    /// How enclosed the listener is, 0 open air to 1 a closed room.
    pub enclosure: f32,
    /// The room's reverberation time, seconds.
    pub t60_s: f32,
    /// How open the sky is above, 0 to 1.
    pub openness: f32,
    /// The listener's head is in water.
    pub underwater: bool,
    /// Wind speed at the listener, m/s.
    pub wind_mps: f32,
    /// The gust wave at the listener, 0 to 1.
    pub gust: f32,
}

/// What the environment does to the music this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Processing {
    /// Level change, dB (zero or below).
    pub gain_db: f32,
    /// Low-pass, Hz.
    pub cutoff_hz: f32,
    /// Linear reverb send.
    pub send: f32,
    /// Echo share, 0 to 1.
    pub echo_mix: f32,
    /// How much of the cave the music is in, 0 to 1 (reports).
    pub cave: f32,
    /// How far under water, 0 to 1 (reports).
    pub water: f32,
    /// How windy for the music, 0 to 1 (reports).
    pub wind: f32,
}

/// Time constants of the blends, seconds.
const CAVE_IN_S: f32 = 1.2;
const CAVE_OUT_S: f32 = 2.0;
const WATER_S: f32 = 0.35;
const WIND_S: f32 = 1.0;
/// A cave must ring this long to count as a cave, and this long to be
/// all cave, seconds.
const RING_S: [f32; 2] = [0.5, 2.5];

/// Enclosure below which the listener is in the open (ground and a few
/// trees enclose a little), and above which it is in a cave.
const ENCLOSED: [f32; 2] = [0.5, 0.9];

fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let u = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

fn glide(value: &mut f32, target: f32, tau: f32, dt: f32) {
    *value += (target - *value) * (1.0 - (-dt / tau.max(1e-3)).exp());
}

/// The smooth random value in 0..1 at time `t` of a lattice with
/// `rate` cells a second (the patches of a gale).
fn noise(seed: u32, t: f32, rate: f32) -> f32 {
    let x = t * rate;
    let cell = x.floor();
    let u = x - cell;
    let at =
        |k: i64| hash_u32(seed ^ (k as u32).wrapping_mul(0x9E37_79B9)) as f32 / u32::MAX as f32;
    let (a, b) = (at(cell as i64), at(cell as i64 + 1));
    let s = u * u * (3.0 - 2.0 * u);
    a + (b - a) * s
}

/// The blends and the clock (see the module docs).
#[derive(Debug, Clone)]
pub struct Processor {
    cfg: EnvironmentConfig,
    seed: u32,
    t: f32,
    cave: f32,
    water: f32,
    wind: f32,
}

impl Processor {
    /// A processor for the open air.
    pub fn new(cfg: EnvironmentConfig, seed: u32) -> Self {
        Self {
            cfg,
            seed,
            t: 0.0,
            cave: 0.0,
            water: 0.0,
            wind: 0.0,
        }
    }

    /// Advance `dt` real seconds in `env`.
    pub fn step(&mut self, dt: f32, env: &MusicEnv) -> Processing {
        let c = &self.cfg;
        self.t += dt;
        // A cave: enclosed, and ringing for a while.
        let ring = smoothstep(RING_S[0], RING_S[1], env.t60_s);
        let cave_target = if env.underwater {
            0.0
        } else {
            smoothstep(ENCLOSED[0], ENCLOSED[1], env.enclosure) * (0.4 + 0.6 * ring)
        };
        let tau = if cave_target > self.cave {
            CAVE_IN_S
        } else {
            CAVE_OUT_S
        };
        glide(&mut self.cave, cave_target, tau, dt);
        glide(
            &mut self.water,
            if env.underwater { 1.0 } else { 0.0 },
            WATER_S,
            dt,
        );
        let wind_target = smoothstep(c.wind_mps[0], c.wind_mps[1], env.wind_mps)
            * (0.5 + 0.5 * env.gust.clamp(0.0, 1.0))
            * env.openness.clamp(0.0, 1.0);
        glide(&mut self.wind, wind_target, WIND_S, dt);

        let mut gain_db = 0.0;
        let mut cutoff = OPEN_CUTOFF_HZ;
        // Cave: dull, ringing, echoing.
        let cave_cut = OPEN_CUTOFF_HZ * (c.cave_cutoff_hz / OPEN_CUTOFF_HZ).powf(self.cave);
        cutoff = cutoff.min(cave_cut);
        let send = c.cave_send[0] + (c.cave_send[1] - c.cave_send[0]) * self.cave;
        let echo_mix = c.echo_mix * self.cave;
        // Water: muffled, quieter, and the cutoff and level wander.
        if self.water > 1e-3 {
            let tau = std::f32::consts::TAU;
            let w = 0.6 * (tau * c.burble_hz * self.t).sin()
                + 0.4 * (tau * c.burble_hz * 2.7 * self.t + 1.3).sin();
            let burble_cut = c.water_cutoff_hz * (1.0 + 0.4 * w);
            let water_cut = OPEN_CUTOFF_HZ * (burble_cut / OPEN_CUTOFF_HZ).powf(self.water);
            cutoff = cutoff.min(water_cut);
            let tremolo =
                (tau * c.burble_hz * 5.5 * self.t + 0.8 * (tau * 0.31 * self.t).sin()).sin();
            gain_db += self.water * (c.water_gain_db + c.burble_db * tremolo);
        }
        // Wind: patches where the level and the brightness drop, and a
        // duck on each gust.
        if self.wind > 1e-3 {
            let n = noise(self.seed, self.t, c.patch_hz);
            let threshold = 0.85 - 0.5 * self.wind;
            let dip = smoothstep(threshold, threshold + 0.2, n);
            gain_db -= self.wind * (dip * c.patch_db + env.gust.clamp(0.0, 1.0) * c.gust_db);
            cutoff *= 1.0 - 0.5 * dip * self.wind;
        }
        Processing {
            gain_db,
            cutoff_hz: cutoff.max(100.0),
            send,
            echo_mix,
            cave: self.cave,
            water: self.water,
            wind: self.wind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(env: MusicEnv, seconds: f32) -> (Processor, Processing) {
        let mut p = Processor::new(EnvironmentConfig::default(), 3);
        let mut out = p.step(0.0, &env);
        let mut t = 0.0;
        while t < seconds {
            out = p.step(1.0 / 60.0, &env);
            t += 1.0 / 60.0;
        }
        (p, out)
    }

    const OPEN: MusicEnv = MusicEnv {
        enclosure: 0.0,
        t60_s: 0.2,
        openness: 1.0,
        underwater: false,
        wind_mps: 1.0,
        gust: 0.5,
    };

    #[test]
    fn open_calm_air_leaves_the_music_alone() {
        let (_, o) = settle(OPEN, 5.0);
        assert!(o.gain_db.abs() < 0.1, "{}", o.gain_db);
        assert!(o.cutoff_hz > 19_000.0);
        assert!(o.echo_mix < 1e-3);
        assert!((o.send - EnvironmentConfig::default().cave_send[0]).abs() < 0.01);
    }

    #[test]
    fn a_ringing_cave_echoes_dulls_and_wets() {
        let cave = MusicEnv {
            enclosure: 1.0,
            t60_s: 3.0,
            openness: 0.0,
            ..OPEN
        };
        let (_, o) = settle(cave, 12.0);
        let c = EnvironmentConfig::default();
        assert!(o.cave > 0.95);
        assert!((o.cutoff_hz - c.cave_cutoff_hz).abs() < 0.05 * c.cave_cutoff_hz);
        assert!(o.echo_mix > 0.9 * c.echo_mix);
        assert!(o.send > 0.95 * c.cave_send[1]);
        // A closed but dead room (a padded closet) echoes much less.
        let dead = MusicEnv { t60_s: 0.2, ..cave };
        let (_, d) = settle(dead, 12.0);
        assert!(d.echo_mix < 0.5 * o.echo_mix);
    }

    #[test]
    fn open_ground_that_encloses_a_little_is_not_a_cave() {
        let meadow = MusicEnv {
            enclosure: 0.35,
            t60_s: 1.2,
            ..OPEN
        };
        let (_, o) = settle(meadow, 10.0);
        assert!(o.cave < 0.01, "{}", o.cave);
        assert!(o.cutoff_hz > 19_000.0);
    }

    #[test]
    fn the_cave_fades_in_slowly_and_out_slower() {
        let cave = MusicEnv {
            enclosure: 1.0,
            t60_s: 3.0,
            ..OPEN
        };
        let (mut p, o) = settle(cave, 0.5);
        assert!(o.cave < 0.5, "{}", o.cave);
        for _ in 0..(10 * 60) {
            p.step(1.0 / 60.0, &cave);
        }
        let out = p.step(1.0 / 60.0, &OPEN);
        assert!(out.cave > 0.9, "leaving does not snap");
    }

    #[test]
    fn under_water_it_burbles() {
        let wet = MusicEnv {
            underwater: true,
            ..OPEN
        };
        let mut p = Processor::new(EnvironmentConfig::default(), 3);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        let (mut glo, mut ghi) = (f32::MAX, f32::MIN);
        for i in 0..(20 * 60) {
            let o = p.step(1.0 / 60.0, &wet);
            if i > 5 * 60 {
                lo = lo.min(o.cutoff_hz);
                hi = hi.max(o.cutoff_hz);
                glo = glo.min(o.gain_db);
                ghi = ghi.max(o.gain_db);
            }
        }
        let c = EnvironmentConfig::default();
        assert!(
            hi < 1.5 * c.water_cutoff_hz && lo > 0.4 * c.water_cutoff_hz,
            "{lo} {hi}"
        );
        assert!(
            hi - lo > 0.3 * c.water_cutoff_hz,
            "the cutoff moves: {lo} {hi}"
        );
        assert!(ghi - glo > c.burble_db, "the level wobbles: {glo} {ghi}");
        assert!(ghi < 0.0, "quieter under water");
    }

    #[test]
    fn a_gale_is_patchy_and_a_breeze_is_not() {
        let run = |wind: f32| {
            let env = MusicEnv {
                wind_mps: wind,
                gust: 1.0,
                ..OPEN
            };
            let mut p = Processor::new(EnvironmentConfig::default(), 11);
            let mut gains = Vec::new();
            for i in 0..(60 * 60) {
                let o = p.step(1.0 / 60.0, &env);
                if i > 5 * 60 {
                    gains.push(o.gain_db);
                }
            }
            gains
        };
        let breeze = run(4.0);
        assert!(breeze.iter().all(|g| g.abs() < 0.1));
        let gale = run(18.0);
        let c = EnvironmentConfig::default();
        let (lo, hi) = gale
            .iter()
            .fold((f32::MAX, f32::MIN), |(l, h), &g| (l.min(g), h.max(g)));
        assert!(lo < -0.6 * c.patch_db, "dips reach {lo}");
        assert!(hi > -c.gust_db - 0.5, "and recover to the duck: {hi}");
        // Patches, not a constant duck: a good share of the time it
        // sits near the top and a good share well below.
        let top = gale.iter().filter(|&&g| g > hi - 2.0).count() as f32 / gale.len() as f32;
        let low = gale.iter().filter(|&&g| g < -6.0).count() as f32 / gale.len() as f32;
        assert!(top > 0.2 && low > 0.05, "top {top} low {low}");
    }

    #[test]
    fn shelter_from_the_wind_keeps_the_music_whole() {
        let sheltered = MusicEnv {
            wind_mps: 18.0,
            gust: 1.0,
            openness: 0.0,
            enclosure: 1.0,
            t60_s: 0.2,
            ..OPEN
        };
        let (_, o) = settle(sheltered, 20.0);
        assert!(o.wind < 0.01);
    }

    #[test]
    fn it_is_deterministic() {
        let env = MusicEnv {
            wind_mps: 12.0,
            gust: 0.7,
            ..OPEN
        };
        let a = settle(env, 10.0).1;
        let b = settle(env, 10.0).1;
        assert_eq!(a, b);
    }
}
