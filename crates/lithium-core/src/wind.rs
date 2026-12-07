//! The wind field (`docs/systems/wind.md`, `docs/systems/wind-math.md`):
//! one seeded definition of the wind that the foliage sway and shading,
//! falling leaves, the wind sounds, object drag and the water's ripples
//! all read.
//!
//! [`WindField`] is pure: the same [`WindSettings`], emitters and time
//! give the same vector on every machine. It is the sum of
//!
//! 1. the **prevailing wind**, a direction and a base speed, whose
//!    strength and direction wander slowly with the clock ([`WindCycle`],
//!    integer, `cycle.rs`);
//! 2. **gusts**, a large value-noise octave (about 20 m features) that
//!    scrolls downwind at the gust speed and scales the prevailing speed,
//!    and **turbulence**, a small octave (about 2 m) of two decorrelated
//!    noises that moves 30 % faster and 15 degrees off the wind, so the
//!    small detail evolves inside a gust (Habel et al.'s two octaves);
//! 3. **emitters**, local wind sources and vorticles summed like
//!    point lights, each with a compact smooth
//!    falloff and an attack-hold-release envelope in clock steps.
//!
//! Two faces (wind.md §3): the floating-point field is presentation and
//! state-synchronised physics input; the tick simulation reads only the
//! [`PrevailingWind`], the direction rounded to one of 16 sectors and the
//! speed to 0.25 m/s, so lockstepped state stays integer.
//!
//! Precision: noise positions are level 0 voxel coordinates, and the
//! scroll offset of an octave after hours of play is split into an integer
//! lattice cell and a fraction ([`WindField::octave_offset`]), which is
//! what the GPU twin in `frame.wgsl` receives.

use glam::{DVec2, DVec3, Vec2, Vec3};

use crate::clock::STEPS_PER_SECOND;
use crate::consts::VOXELS_PER_METER;
use crate::hash::{hash_u32, unit};

mod cycle;
mod emitter;
mod pack;
mod weather;

pub use cycle::{CycleNow, STORM_RAMP, WindCycle};
pub use emitter::{EmitterKind, WindEmitter};
pub use pack::{WindFileError, WindPack};
pub use weather::{MAX_WEATHER_S, Weather, WeatherCommand, WeatherKind};

/// Default prevailing speed, m/s.
pub const DEFAULT_SPEED: f32 = 3.0;
/// Default gust amplitude, m/s (at most the base speed: no backflow).
pub const DEFAULT_GUST: f32 = 3.0;
/// Default gust feature size, metres.
pub const DEFAULT_GUST_SCALE_M: f32 = 20.0;
/// Default gust travel speed, m/s.
pub const DEFAULT_GUST_SPEED: f32 = 3.0;
/// Default turbulence amplitude, m/s.
pub const DEFAULT_TURBULENCE: f32 = 0.8;
/// Default turbulence feature size, metres.
pub const DEFAULT_TURBULENCE_SCALE_M: f32 = 2.0;
/// Turbulence travels this much faster than the gusts.
pub const TURBULENCE_SPEEDUP: f64 = 1.3;
/// `(cos, sin)` of the 15 degrees the turbulence octave travels off the
/// prevailing direction (constants, no run-time trigonometry).
const TURN_15: (f64, f64) = (0.965_925_826_289_068_3, 0.258_819_045_102_520_74);
/// Most emitters a field evaluates (brute force stays cheap).
pub const MAX_EMITTERS: usize = 64;

/// Salt of the gust octave's seed.
const GUST_SALT: u32 = 0x5851_F42D;
/// Salts of the turbulence octave's two noises.
const TURB_SALTS: [u32; 2] = [0x4C95_7F2D, 0x2C1B_3C6D];

/// The prevailing wind as the tick simulation sees it (simulation-math
/// §7, wind-math §5): one of 16 directions and a speed in quarter metres
/// per second. Integer simulation state, the same on every machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PrevailingWind {
    /// Direction the wind blows towards: sector `k` is the xz direction
    /// at `k * 22.5` degrees from +x towards +z.
    pub sector: u8,
    /// Speed in 0.25 m/s steps.
    pub speed_q: u16,
}

impl Default for PrevailingWind {
    /// The quantised default [`WindSettings`]: +x at 3 m/s.
    fn default() -> Self {
        WindSettings::default().prevailing()
    }
}

/// `round(65536 cos(k * 22.5 deg))` for k = 0..4 (the rest by symmetry).
const COS_Q16: [i64; 5] = [65536, 60547, 46341, 25080, 0];

impl PrevailingWind {
    /// Unit direction (x, z) in Q16, from an integer table (no trig).
    pub fn dir_q16(&self) -> (i64, i64) {
        let k = (self.sector % 16) as usize;
        let cos = |k: usize| -> i64 {
            match k {
                0..=4 => COS_Q16[k],
                5..=8 => -COS_Q16[8 - k],
                9..=12 => -COS_Q16[k - 8],
                _ => COS_Q16[16 - k],
            }
        };
        (cos(k), cos((k + 12) % 16))
    }

    /// Speed in m/s.
    pub fn speed_m_s(&self) -> f64 {
        self.speed_q as f64 * 0.25
    }
}

/// The wind's parameters: a **world/session setting**, equal for every
/// participant, saved by name and value (save format 3,
/// [`WindSettings::to_pairs`]). Never a machine setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindSettings {
    /// Seed of the gust and turbulence noise.
    pub seed: u32,
    /// Direction the wind blows towards, degrees from +x towards +z.
    pub direction_deg: f32,
    /// Prevailing (base) speed, m/s.
    pub speed: f32,
    /// Gust amplitude, m/s: the along-wind speed varies by up to this.
    pub gust: f32,
    /// Gust feature size, metres.
    pub gust_scale_m: f32,
    /// Speed at which the gust pattern travels downwind, m/s.
    pub gust_speed: f32,
    /// Turbulence amplitude, m/s.
    pub turbulence: f32,
    /// Turbulence feature size, metres.
    pub turbulence_scale_m: f32,
    /// The slow wander of strength and direction (off by default).
    pub cycle: WindCycle,
}

impl Default for WindSettings {
    fn default() -> Self {
        Self {
            seed: 0,
            direction_deg: 0.0,
            speed: DEFAULT_SPEED,
            gust: DEFAULT_GUST,
            gust_scale_m: DEFAULT_GUST_SCALE_M,
            gust_speed: DEFAULT_GUST_SPEED,
            turbulence: DEFAULT_TURBULENCE,
            turbulence_scale_m: DEFAULT_TURBULENCE_SCALE_M,
            cycle: WindCycle::default(),
        }
    }
}

/// A [`WindSettings`] field name that does not exist, or a value out of
/// range.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum WindSettingError {
    /// No field has this name.
    #[error("unknown wind setting {0:?}")]
    Unknown(String),
    /// The value is not finite or out of range for the field.
    #[error("wind setting {name} = {value} is out of range")]
    Range {
        /// Field name.
        name: &'static str,
        /// Rejected value.
        value: f64,
    },
}

impl WindSettings {
    /// Field names, in save order.
    pub const NAMES: [&'static str; 14] = [
        "seed",
        "direction_deg",
        "speed",
        "gust",
        "gust_scale_m",
        "gust_speed",
        "turbulence",
        "turbulence_scale_m",
        "cycle_period_s",
        "cycle_strength",
        "cycle_veer_deg",
        "cycle_storm_every_s",
        "cycle_storm_s",
        "cycle_storm_strength",
    ];

    /// Calm air: no wind at all (still the same seed and scales).
    pub fn calm(self) -> Self {
        Self {
            speed: 0.0,
            gust: 0.0,
            turbulence: 0.0,
            ..self
        }
    }

    /// Every field by name, in [`WindSettings::NAMES`] order (saves).
    pub fn to_pairs(&self) -> [(&'static str, f64); 14] {
        [
            ("seed", self.seed as f64),
            ("direction_deg", self.direction_deg as f64),
            ("speed", self.speed as f64),
            ("gust", self.gust as f64),
            ("gust_scale_m", self.gust_scale_m as f64),
            ("gust_speed", self.gust_speed as f64),
            ("turbulence", self.turbulence as f64),
            ("turbulence_scale_m", self.turbulence_scale_m as f64),
            ("cycle_period_s", self.cycle.period_s as f64),
            ("cycle_strength", self.cycle.strength as f64),
            ("cycle_veer_deg", self.cycle.veer_deg as f64),
            ("cycle_storm_every_s", self.cycle.storm_every_s as f64),
            ("cycle_storm_s", self.cycle.storm_s as f64),
            ("cycle_storm_strength", self.cycle.storm_strength as f64),
        ]
    }

    /// Set field `name` to `value` (a save or a settings file). Speeds
    /// and amplitudes must be finite and at least 0, scales at least one
    /// voxel, the seed a `u32`; the cycle's period 1 s to an hour, its
    /// strength 0 to 1 and its veer 0 to 90 degrees; storms every 0 (none)
    /// or 1 minute to a day, 1 s to an hour long, 1 to 10 times the wind.
    pub fn set(&mut self, name: &str, value: f64) -> Result<(), WindSettingError> {
        let range = |name: &'static str, ok: bool| {
            if ok && value.is_finite() {
                Ok(value as f32)
            } else {
                Err(WindSettingError::Range { name, value })
            }
        };
        let min_scale = 1.0 / VOXELS_PER_METER as f64;
        match name {
            "seed" => {
                if value.is_finite() && value >= 0.0 && value <= u32::MAX as f64 {
                    self.seed = value as u32;
                    return Ok(());
                }
                return Err(WindSettingError::Range {
                    name: "seed",
                    value,
                });
            }
            "direction_deg" => self.direction_deg = range("direction_deg", true)?,
            "speed" => self.speed = range("speed", value >= 0.0)?,
            "gust" => self.gust = range("gust", value >= 0.0)?,
            "gust_scale_m" => self.gust_scale_m = range("gust_scale_m", value >= min_scale)?,
            "gust_speed" => self.gust_speed = range("gust_speed", value >= 0.0)?,
            "turbulence" => self.turbulence = range("turbulence", value >= 0.0)?,
            "turbulence_scale_m" => {
                self.turbulence_scale_m = range("turbulence_scale_m", value >= min_scale)?
            }
            "cycle_period_s" => {
                self.cycle.period_s = range("cycle_period_s", (1.0..=3600.0).contains(&value))?
            }
            "cycle_strength" => {
                self.cycle.strength = range("cycle_strength", (0.0..=1.0).contains(&value))?
            }
            "cycle_veer_deg" => {
                self.cycle.veer_deg = range("cycle_veer_deg", (0.0..=90.0).contains(&value))?
            }
            "cycle_storm_every_s" => {
                self.cycle.storm_every_s = range(
                    "cycle_storm_every_s",
                    value == 0.0 || (60.0..=86_400.0).contains(&value),
                )?
            }
            "cycle_storm_s" => {
                self.cycle.storm_s = range("cycle_storm_s", (1.0..=3600.0).contains(&value))?
            }
            "cycle_storm_strength" => {
                self.cycle.storm_strength =
                    range("cycle_storm_strength", (1.0..=10.0).contains(&value))?
            }
            other => return Err(WindSettingError::Unknown(other.to_string())),
        }
        Ok(())
    }

    /// The quantised prevailing wind (wind-math §5): the sector nearest
    /// the direction and the speed rounded to 0.25 m/s. Division and
    /// rounding only, so it is bit-exact on every platform.
    pub fn prevailing(&self) -> PrevailingWind {
        let k = (self.direction_deg as f64 / 22.5).round().rem_euclid(16.0) as u8;
        let q = (self.speed as f64 * 4.0)
            .round()
            .clamp(0.0, u16::MAX as f64) as u16;
        PrevailingWind {
            sector: k % 16,
            speed_q: q,
        }
    }

    /// Unit prevailing direction in the xz plane (`x`, `z`).
    pub fn direction(&self) -> Vec2 {
        direction_of(self.direction_deg)
    }

    /// Gust lattice cell edge in level 0 voxels (at least 1).
    pub fn gust_cell_voxels(&self) -> u32 {
        cell_voxels(self.gust_scale_m)
    }

    /// Turbulence lattice cell edge in level 0 voxels (at least 2, even,
    /// so the second noise's half-cell offset is a whole voxel).
    pub fn turbulence_cell_voxels(&self) -> u32 {
        (cell_voxels(self.turbulence_scale_m) / 2).max(1) * 2
    }

    /// Seeds of the gust noise and the two turbulence noises.
    pub fn noise_seeds(&self) -> [u32; 3] {
        [
            hash_u32(self.seed ^ GUST_SALT),
            hash_u32(self.seed ^ TURB_SALTS[0]),
            hash_u32(self.seed ^ TURB_SALTS[1]),
        ]
    }
}

/// The unit xz direction `deg` degrees from +x towards +z.
fn direction_of(deg: f32) -> Vec2 {
    let a = deg.to_radians();
    Vec2::new(libm::cosf(a), libm::sinf(a))
}

/// The clock step presentation time `time_s` falls in (the world clock's
/// step: presentation time is the clock plus less than a step).
pub fn step_of(time_s: f64) -> u64 {
    (time_s * STEPS_PER_SECOND as f64 + 1e-6).floor().max(0.0) as u64
}

/// The wind's global terms at one moment: the settings with the slow
/// cycle applied ([`WindField::now`]). The gust and turbulence patterns
/// still scroll along the settings' direction at their own speeds
/// ([`WindField::octave_offsets`]), so the cycle never jumps them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindNow {
    /// Unit direction the wind pushes towards (x, z): the settings'
    /// turned by the cycle's veer.
    pub direction: Vec2,
    /// Base speed, m/s.
    pub speed: f32,
    /// Gust amplitude, m/s.
    pub gust: f32,
    /// Turbulence amplitude, m/s.
    pub turbulence: f32,
    /// The cycle's strength multiplier (1 with the cycle off).
    pub strength: f32,
}

fn cell_voxels(scale_m: f32) -> u32 {
    (scale_m as f64 * VOXELS_PER_METER as f64)
        .round()
        .clamp(1.0, (1u32 << 24) as f64) as u32
}

/// The integer lattice cell and fraction of an octave's scroll offset
/// (wind-math §6): `offset / cell_voxels = cell + frac`, `frac` in
/// `[0, 1)`. Cells wrap at 2^32 like the shader's `i32`s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OctaveOffset {
    /// Whole lattice cells.
    pub cell: [i32; 2],
    /// Fraction of a cell.
    pub frac: [f32; 2],
}

/// The world's wind: settings and the live emitters. Pure: everything
/// it returns is a function of its fields and the arguments.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindField {
    /// The parameters (a world/session setting).
    pub settings: WindSettings,
    /// Local sources, at most [`MAX_EMITTERS`] are evaluated; spawned
    /// and expired by `lithium_sim::wind`.
    pub emitters: Vec<WindEmitter>,
    /// The weather the last `SetWeather` command set (saved).
    pub weather: Weather,
}

/// The hash of wind lattice point `(x, z)` under `seed`: one lowbias32
/// round of the seed and both coordinates (cheaper than
/// [`crate::hash::hash2`]'s three; the shader evaluates four per octave
/// per foliage pixel). The one lattice every wind noise reads: the float
/// field ([`lattice_value`], its top 24 bits) and the sway's integer
/// noise (`sway::noise::lattice12`, its top 12). WGSL twin: `wind_hash`
/// in `common.wgsl`.
#[inline]
pub fn lattice_hash(seed: u32, x: i32, z: i32) -> u32 {
    hash_u32(seed ^ (x as u32).wrapping_mul(0x9E37_79B1) ^ (z as u32).wrapping_mul(0x85EB_CA77))
}

/// The value of lattice point `(x, z)` under `seed`, in `[0, 1)`
/// ([`lattice_hash`]'s top 24 bits). WGSL twin: `wind_lattice` in
/// `frame.wgsl`.
#[inline]
pub fn lattice_value(seed: u32, x: i32, z: i32) -> f32 {
    unit(lattice_hash(seed, x, z))
}

/// Value noise in `[-1, 1)` at lattice point `cell + frac` (`frac` in
/// `[0, 1)`): [`lattice_value`] at the corners, smoothstep-interpolated.
/// The WGSL twin is `wind_noise` in `frame.wgsl`.
pub fn value_noise(seed: u32, cell: [i32; 2], frac: [f64; 2]) -> f32 {
    let s = |t: f64| (t * t * (3.0 - 2.0 * t)) as f32;
    let (sx, sz) = (s(frac[0]), s(frac[1]));
    let v = |a: i32, b: i32| lattice_value(seed, a, b);
    let (x0, z0) = (cell[0], cell[1]);
    let (x1, z1) = (x0.wrapping_add(1), z0.wrapping_add(1));
    let a = v(x0, z0) + (v(x1, z0) - v(x0, z0)) * sx;
    let b = v(x0, z1) + (v(x1, z1) - v(x0, z1)) * sx;
    2.0 * (a + (b - a) * sz) - 1.0
}

/// Noise of one octave at level 0 voxel position `x` (xz), lattice edge
/// `cell` voxels, scrolled by `off`: the CPU twin of the shader's
/// cell-and-fraction evaluation.
fn octave(seed: u32, x: DVec2, cell: u32, off: &OctaveOffset) -> f32 {
    let c = cell as f64;
    let mut ip = [0i32; 2];
    let mut fp = [0f64; 2];
    for i in 0..2 {
        let q = (x[i] / c).floor();
        let r = x[i] - q * c;
        let mut f = r / c - off.frac[i] as f64;
        let mut n = (q as i64 as i32).wrapping_sub(off.cell[i]);
        if f < 0.0 {
            f += 1.0;
            n = n.wrapping_sub(1);
        }
        ip[i] = n;
        fp[i] = f.clamp(0.0, 1.0);
    }
    value_noise(seed, ip, fp)
}

impl WindField {
    /// A field with `settings` and no emitters.
    pub fn new(settings: WindSettings) -> Self {
        Self {
            settings,
            emitters: Vec::new(),
            weather: Weather::default(),
        }
    }

    /// The quantised prevailing wind the tick simulation reads (the
    /// settings without the cycle).
    pub fn prevailing(&self) -> PrevailingWind {
        self.settings.prevailing()
    }

    /// The global terms at presentation time `time_s`: the cycle at the
    /// clock step it falls in ([`WindCycle::at`]) applied to the
    /// settings.
    pub fn now(&self, time_s: f64) -> WindNow {
        let s = &self.settings;
        let step = step_of(time_s);
        let c = s.cycle.at_with_storm(s.seed, step, self.storm(step));
        WindNow {
            direction: direction_of(s.direction_deg + c.veer_deg),
            speed: s.speed * c.strength,
            gust: s.gust * c.strength,
            turbulence: s.turbulence * c.strength,
            strength: c.strength,
        }
    }

    /// The wind a sea builds under at presentation time `time_s`, m/s:
    /// the settings' speed under the storms, without the slow cycle's
    /// lulls and gusts (a sea takes hours to build and fall, so a storm's
    /// swell holds through its lulls).
    pub fn sea_speed(&self, time_s: f64) -> f32 {
        self.settings.speed * self.storm(step_of(time_s))
    }

    /// The storms' multiplier of the wind at clock `step`: the cycle's
    /// schedule under the weather a command set.
    pub fn storm(&self, step: u64) -> f32 {
        let s = &self.settings;
        self.weather.storm(&s.cycle, s.seed, step)
    }

    /// Scroll offsets of the gust and turbulence octaves at presentation
    /// time `time_s` (seconds), in lattice cells.
    pub fn octave_offsets(&self, time_s: f64) -> [OctaveOffset; 2] {
        let s = &self.settings;
        let d = s.direction().as_dvec2();
        let v = s.gust_speed as f64 * VOXELS_PER_METER as f64 * time_s;
        let turned = DVec2::new(
            d.x * TURN_15.0 - d.y * TURN_15.1,
            d.x * TURN_15.1 + d.y * TURN_15.0,
        );
        [
            Self::octave_offset(d * v, s.gust_cell_voxels()),
            Self::octave_offset(
                turned * (v * TURBULENCE_SPEEDUP),
                s.turbulence_cell_voxels(),
            ),
        ]
    }

    /// Split a scroll offset of `voxels` (xz) into whole lattice cells of
    /// `cell` voxels and a fraction (wind-math §6).
    pub fn octave_offset(voxels: DVec2, cell: u32) -> OctaveOffset {
        let p = voxels / cell as f64;
        let fl = p.floor();
        // Cells wrap like i32s (after about 3e8 km of scrolling).
        let wrap = |v: f64| (v.rem_euclid(4_294_967_296.0) as u64 as u32) as i32;
        let f = p - fl;
        OctaveOffset {
            cell: [wrap(fl.x), wrap(fl.y)],
            frac: [
                (f.x as f32).min(0.999_999_94),
                (f.y as f32).min(0.999_999_94),
            ],
        }
    }

    /// The gust noise `N_g` in `[-1, 1)` at world `pos` and time `time_s`.
    pub fn gust_noise(&self, pos: DVec3, time_s: f64) -> f32 {
        let s = &self.settings;
        let x = DVec2::new(pos.x, pos.z) * VOXELS_PER_METER as f64;
        let [g, _] = self.octave_offsets(time_s);
        octave(s.noise_seeds()[0], x, s.gust_cell_voxels(), &g)
    }

    /// The field without emitters (prevailing wind, gusts, turbulence) at
    /// world `pos`, horizontal, m/s: what shading uses.
    pub fn sample_global(&self, pos: DVec3, time_s: f64) -> Vec2 {
        self.at(time_s).sample_global(pos)
    }

    /// The whole field at world `pos`: [`WindField::sample_global`] plus
    /// every emitter, m/s. `time_s` is presentation time in seconds
    /// (clock steps over [`STEPS_PER_SECOND`], fractions allowed).
    pub fn sample(&self, pos: DVec3, time_s: f64) -> Vec3 {
        self.at(time_s).sample(pos)
    }

    /// The field frozen at time `time_s`, with everything that depends
    /// only on the time computed once: for many samples at one moment
    /// (the grass sway samples thousands per step).
    pub fn at(&self, time_s: f64) -> WindSampler<'_> {
        let s = &self.settings;
        let [gust_off, turb_off] = self.octave_offsets(time_s);
        WindSampler {
            field: self,
            step: time_s * STEPS_PER_SECOND as f64,
            now: self.now(time_s),
            seeds: s.noise_seeds(),
            gust_cell: s.gust_cell_voxels(),
            turb_cell: s.turbulence_cell_voxels(),
            gust_off,
            turb_off,
        }
    }
}

/// [`WindField::at`]: the field at one moment.
#[derive(Debug, Clone, Copy)]
pub struct WindSampler<'a> {
    field: &'a WindField,
    step: f64,
    now: WindNow,
    seeds: [u32; 3],
    gust_cell: u32,
    turb_cell: u32,
    gust_off: OctaveOffset,
    turb_off: OctaveOffset,
}

impl WindSampler<'_> {
    /// [`WindField::sample_global`] at this moment.
    pub fn sample_global(&self, pos: DVec3) -> Vec2 {
        let n = &self.now;
        let x = DVec2::new(pos.x, pos.z) * VOXELS_PER_METER as f64;
        let gust = octave(self.seeds[0], x, self.gust_cell, &self.gust_off);
        let half = DVec2::splat((self.turb_cell / 2) as f64);
        let turb = Vec2::new(
            octave(self.seeds[1], x, self.turb_cell, &self.turb_off),
            octave(self.seeds[2], x + half, self.turb_cell, &self.turb_off),
        );
        n.direction * (n.speed + n.gust * gust) + turb * n.turbulence
    }

    /// [`WindField::sample`] at this moment.
    pub fn sample(&self, pos: DVec3) -> Vec3 {
        let g = self.sample_global(pos);
        let mut w = Vec3::new(g.x, 0.0, g.y);
        for e in self.field.emitters.iter().take(MAX_EMITTERS) {
            w += e.sample(pos, self.step);
        }
        w
    }
}

#[cfg(test)]
#[path = "wind_tests.rs"]
mod tests;
