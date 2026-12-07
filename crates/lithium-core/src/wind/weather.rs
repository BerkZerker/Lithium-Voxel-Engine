//! Weather set by the `/weather` command (`docs/systems/wind.md` §3,
//! `wind-math.md` §2a): a storm or
//! a calm for a while, over the cycle's own storms. A
//! [`crate::CommandKind::SetWeather`] sets it, so it is logged, recorded,
//! replayed and sent to every client like the time of day; the server's
//! policy keeps it the host's.
//!
//! The command's weather blends from the wind of the moment it was
//! issued into its own over its ramp, and back into the schedule's over
//! the ramp before it ends: issuing one over another never jumps the
//! wind.

use super::WindCycle;
use super::cycle::smoothstep;
use crate::clock::STEPS_PER_SECOND;

/// Longest weather one command sets, seconds (an hour).
pub const MAX_WEATHER_S: u32 = 3600;

/// What a [`WeatherCommand`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherKind {
    /// The wind blows at the pack's storm strength
    /// ([`WindCycle::storm_strength`]).
    Storm,
    /// No storm: the wind blows at its cycle's strength.
    Clear,
}

/// [`crate::CommandKind::SetWeather`]'s fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeatherCommand {
    /// Storm or calm.
    pub kind: WeatherKind,
    /// How long it lasts from the command's step, seconds (1 to
    /// [`MAX_WEATHER_S`]).
    pub seconds: u32,
    /// How long the wind takes to turn to it, and back to the schedule
    /// at its end, seconds (0: at once; at most half of `seconds`).
    pub ramp_s: u32,
}

impl WeatherCommand {
    /// Whether the fields are in range.
    pub fn is_valid(&self) -> bool {
        (1..=MAX_WEATHER_S).contains(&self.seconds) && self.ramp_s <= self.seconds / 2
    }
}

/// The weather the last [`WeatherCommand`] set (part of
/// [`super::WindField`], saved with the wind): inert outside its steps.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Weather {
    /// What it is (`None`: no command yet; the schedule's storms).
    pub kind: Option<WeatherKind>,
    /// The clock step it was issued at.
    pub from: u64,
    /// The clock step it ends at.
    pub until: u64,
    /// Steps the wind takes to turn to it and back.
    pub ramp: u64,
    /// The storms' multiplier at `from`: where the blend starts.
    pub start: f32,
}

/// The save's names of [`Weather`]'s fields (beside the wind settings'
/// names, `save/sim.rs`).
const NAMES: [&str; 5] = [
    "weather",
    "weather_from_step",
    "weather_until_step",
    "weather_ramp_steps",
    "weather_start",
];

impl Weather {
    /// The weather `c` sets at clock `step`, blending from `now` (the
    /// storms' multiplier at `step`).
    pub fn new(c: &WeatherCommand, step: u64, now: f32) -> Self {
        let per = STEPS_PER_SECOND as u64;
        Self {
            kind: Some(c.kind),
            from: step,
            until: step.saturating_add(c.seconds as u64 * per),
            ramp: c.ramp_s.min(c.seconds / 2) as u64 * per,
            start: now,
        }
    }

    /// Whether it blows at `step`.
    pub fn is_on(&self, step: u64) -> bool {
        self.kind.is_some() && (self.from..self.until).contains(&step)
    }

    /// The storms' multiplier of the wind at `step` under `cycle` and
    /// the wind's `seed`: the schedule's ([`WindCycle::storm_at`]) outside
    /// the command's steps; inside, the blend from `start` into the
    /// target (the pack's storm strength, or 1 for a calm) over the ramp,
    /// and from it back into the schedule over the ramp before `until`.
    pub fn storm(&self, cycle: &WindCycle, seed: u32, step: u64) -> f32 {
        let scheduled = cycle.storm_at(seed, step);
        let Some(kind) = self.kind.filter(|_| self.is_on(step)) else {
            return scheduled;
        };
        let target = match kind {
            WeatherKind::Storm => cycle.storm_strength,
            WeatherKind::Clear => 1.0,
        };
        let rise = |d: u64| {
            if self.ramp == 0 {
                1.0
            } else {
                smoothstep(d as f32 / self.ramp as f32)
            }
        };
        let blown = self.start + (target - self.start) * rise(step - self.from);
        scheduled + (blown - scheduled) * rise(self.until - step)
    }

    /// The save's names and values (none before the first command).
    pub fn to_pairs(&self) -> Vec<(&'static str, f64)> {
        let Some(kind) = self.kind else {
            return Vec::new();
        };
        let kind = match kind {
            WeatherKind::Storm => 1.0,
            WeatherKind::Clear => 2.0,
        };
        let values = [
            kind,
            self.from as f64,
            self.until as f64,
            self.ramp as f64,
            self.start as f64,
        ];
        NAMES.into_iter().zip(values).collect()
    }

    /// Whether `name` is one of [`Self::to_pairs`]'s.
    pub fn is_name(name: &str) -> bool {
        NAMES.contains(&name)
    }

    /// Set the field `name` names to `value`; `Err` with the reason if
    /// the value is not one the field takes.
    pub fn set(&mut self, name: &str, value: f64) -> Result<(), String> {
        // Steps are integers below 2^53 (f64 holds them exactly).
        let step = || {
            ((0.0..9.0e15).contains(&value) && value.fract() == 0.0)
                .then_some(value as u64)
                .ok_or_else(|| format!("{name}: {value} is not a clock step"))
        };
        match name {
            "weather" => {
                self.kind = Some(if value == 1.0 {
                    WeatherKind::Storm
                } else if value == 2.0 {
                    WeatherKind::Clear
                } else {
                    return Err(format!("weather: {value} is not a weather"));
                })
            }
            "weather_from_step" => self.from = step()?,
            "weather_until_step" => self.until = step()?,
            "weather_ramp_steps" => self.ramp = step()?,
            "weather_start" => {
                if !(0.0..=10.0).contains(&value) {
                    return Err(format!("weather_start: {value} out of range"));
                }
                self.start = value as f32;
            }
            _ => return Err(format!("unknown weather field `{name}`")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stormy() -> WindCycle {
        WindCycle {
            storm_every_s: 600.0,
            storm_s: 120.0,
            storm_strength: 4.5,
            ..WindCycle::default()
        }
    }

    /// Steps of `s` seconds.
    fn s(s: u64) -> u64 {
        s * STEPS_PER_SECOND as u64
    }

    /// A step of `cycle` under seed 7 at which no scheduled storm blows
    /// for the next `len` steps.
    fn calm_from(cycle: &WindCycle, len: u64) -> u64 {
        (0..)
            .step_by(s(1) as usize)
            .find(|&a| {
                (a..a + len)
                    .step_by(60)
                    .all(|t| cycle.storm_at(7, t) == 1.0)
            })
            .expect("a calm spell")
    }

    /// A storm by command rises over its ramp to the pack's strength,
    /// holds, and falls back to the schedule's calm, smoothly.
    #[test]
    fn a_commanded_storm_rises_holds_and_falls_smoothly() {
        let c = stormy();
        let from = calm_from(&c, s(100));
        let cmd = WeatherCommand {
            kind: WeatherKind::Storm,
            seconds: 90,
            ramp_s: 20,
        };
        assert!(cmd.is_valid());
        let w = Weather::new(&cmd, from, c.storm_at(7, from));
        let mut prev = w.storm(&c, 7, from);
        assert_eq!(prev, 1.0);
        for step in from..from + s(95) {
            let m = w.storm(&c, 7, step);
            assert!((1.0..=4.5).contains(&m), "{m}");
            assert!((m - prev).abs() < 0.01, "smooth at step {step}");
            prev = m;
        }
        assert_eq!(w.storm(&c, 7, from + s(45)), 4.5);
        assert_eq!(w.storm(&c, 7, from + s(90)), 1.0);
        // The wind of the moment follows it.
        let field = super::super::WindField {
            settings: super::super::WindSettings {
                seed: 7,
                cycle: c,
                ..Default::default()
            },
            weather: w,
            ..Default::default()
        };
        let t = (from + s(45)) as f64 / STEPS_PER_SECOND as f64;
        assert_eq!(field.now(t).strength, 4.5);
    }

    /// A calm by command stills a scheduled storm, smoothly, and the
    /// storm comes back when the calm ends if it is still due.
    #[test]
    fn a_commanded_calm_stills_a_storm_smoothly() {
        let c = stormy();
        let (start, _) = c.storm_spell(7, 0).expect("storms");
        let at = start + s(40);
        let now = c.storm_at(7, at);
        assert_eq!(now, 4.5, "the storm is at its height");
        let cmd = WeatherCommand {
            kind: WeatherKind::Clear,
            seconds: 30,
            ramp_s: 10,
        };
        let w = Weather::new(&cmd, at, now);
        let mut prev = now;
        for step in at..at + s(35) {
            let m = w.storm(&c, 7, step);
            assert!((m - prev).abs() < 0.01, "smooth at step {step}");
            prev = m;
        }
        assert_eq!(w.storm(&c, 7, at + s(15)), 1.0);
        assert_eq!(w.storm(&c, 7, at + s(31)), 4.5);
    }

    /// A ramp of 0 turns the wind at once; a command over another
    /// starts from the wind of its moment.
    #[test]
    fn a_new_command_starts_from_the_wind_of_its_moment() {
        let c = stormy();
        let from = calm_from(&c, s(200));
        let storm = WeatherCommand {
            kind: WeatherKind::Storm,
            seconds: 60,
            ramp_s: 0,
        };
        let a = Weather::new(&storm, from, 1.0);
        assert_eq!(a.storm(&c, 7, from), 4.5);
        let at = from + s(20);
        let calm = WeatherCommand {
            kind: WeatherKind::Clear,
            seconds: 60,
            ramp_s: 30,
        };
        let b = Weather::new(&calm, at, a.storm(&c, 7, at));
        assert_eq!(b.ramp, s(30));
        assert_eq!(b.storm(&c, 7, at), 4.5);
        assert!(b.storm(&c, 7, at + s(15)) < 4.5);
        assert_eq!(b.storm(&c, 7, at + s(30)), 1.0);
        assert!(!WeatherCommand { ramp_s: 31, ..calm }.is_valid());
    }

    #[test]
    fn the_weather_round_trips_through_its_pairs() {
        let w = Weather::new(
            &WeatherCommand {
                kind: WeatherKind::Clear,
                seconds: 300,
                ramp_s: 25,
            },
            123_456_789,
            3.25,
        );
        let mut back = Weather::default();
        for (name, value) in w.to_pairs() {
            assert!(Weather::is_name(name));
            back.set(name, value).expect("valid");
        }
        assert_eq!(back, w);
        assert!(Weather::default().to_pairs().is_empty());
        assert!(back.set("weather", 3.0).is_err());
        assert!(back.set("weather_from_step", 1.5).is_err());
    }
}
