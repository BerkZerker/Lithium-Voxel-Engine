//! Where the sun stands at an hour of the world's day
//! (`docs/systems/lighting.md` "Sun and sky").
//!
//! The hour is world state ([`crate::WorldClock::hour`]); the path the
//! sun takes through the sky is a property of the planet a game puts its
//! world on (latitude, season), so it lives here where rules, sound and
//! the renderer all read the same sun. Directions are presentation
//! (`f32` trigonometry); only the hour is state.

use glam::{Mat3, Vec3};
use thiserror::Error;

use crate::clock::{DEFAULT_DAY_LENGTH_S, DEFAULT_START_HOUR, DayCycle, DayPhase};

/// The sun's daily path: an observer at `latitude_deg` on a day when the
/// sun's declination is `declination_deg` (0: an equinox, 12 hours of
/// daylight; positive: summer in the northern hemisphere, longer days).
/// The world's +Z is south, +X east and +Y up: the sun rises towards +X
/// and culminates towards +Z.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SunPath {
    /// Latitude of the observer, degrees (35: the noon sun of an equinox
    /// stands 55 degrees high).
    pub latitude_deg: f32,
    /// Declination of the sun, degrees (-23.44 to 23.44 on Earth).
    pub declination_deg: f32,
}

impl Default for SunPath {
    fn default() -> Self {
        Self {
            latitude_deg: 35.0,
            declination_deg: 0.0,
        }
    }
}

/// Degrees to radians as `deg * pi / 180` (keeping consistent rounding
/// so frames at the same hour stay byte-identical).
fn radians(deg: f32) -> f32 {
    deg * std::f32::consts::PI / 180.0
}

impl SunPath {
    /// Hour angle of `hours` (radians; 0 at noon).
    fn hour_angle(hours: f32) -> f32 {
        (hours - 12.0) / 24.0 * std::f32::consts::TAU
    }

    /// Unit direction towards the sun at `hours` (0 to 24, 12 = noon):
    /// on an equinox it rises in the east (+X) at 6, culminates in the
    /// south (+Z) at 12 and sets in the west (-X) at 18.
    // reason: sun and star directions are presentation; the state
    // is the integer DayPhase they are drawn from.
    #[allow(clippy::disallowed_methods)]
    pub fn sun_dir(&self, hours: f32) -> Vec3 {
        let h = Self::hour_angle(hours);
        let (sl, cl) = radians(self.latitude_deg).sin_cos();
        let equator = Vec3::new(-h.sin(), cl * h.cos(), sl * h.cos());
        if self.declination_deg == 0.0 {
            return equator.normalize();
        }
        let (sd, cd) = radians(self.declination_deg).sin_cos();
        (equator * cd + self.pole() * sd).normalize()
    }

    /// Unit direction towards the celestial pole the sky turns about
    /// (north: -Z, raised by the latitude).
    // reason: sun and star directions are presentation; the state
    // is the integer DayPhase they are drawn from.
    #[allow(clippy::disallowed_methods)]
    pub fn pole(&self) -> Vec3 {
        let (sl, cl) = radians(self.latitude_deg).sin_cos();
        Vec3::new(0.0, sl, -cl)
    }

    /// The rotation from world directions to the star sphere at `hours`:
    /// fixed stars keep their place relative to the sun's hour angle (a
    /// solar day stands in for the sidereal one), so the night sky turns
    /// about [`SunPath::pole`] once a day. Rows are the sphere's axes in
    /// world space.
    // reason: sun and star directions are presentation; the state
    // is the integer DayPhase they are drawn from.
    #[allow(clippy::disallowed_methods)]
    pub fn sky_rotation(&self, hours: f32) -> Mat3 {
        let h = Self::hour_angle(hours);
        let (sl, cl) = radians(self.latitude_deg).sin_cos();
        let meridian = Vec3::new(0.0, cl, sl);
        let east = Vec3::X;
        let a = meridian * h.cos() - east * h.sin();
        let b = meridian * h.sin() + east * h.cos();
        Mat3::from_cols(a, b, self.pole()).transpose()
    }
}

/// How a world's day runs (`sky.toml` `[time]`): world settings every
/// participant shares (the clock's [`DayCycle`] starts from them).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DaySettings {
    /// Seconds of simulated time per day (0: the time of day stands
    /// still).
    pub day_length_s: u32,
    /// Hour of a new world, 0 to 24.
    pub start_hour: f64,
}

impl Default for DaySettings {
    fn default() -> Self {
        Self {
            day_length_s: DEFAULT_DAY_LENGTH_S,
            start_hour: DEFAULT_START_HOUR,
        }
    }
}

impl DaySettings {
    /// The clock's day for a world starting at `step`.
    pub fn cycle(&self, step: u64) -> DayCycle {
        DayCycle::new(
            step,
            DayPhase::from_hours(self.start_hour),
            self.day_length_s,
        )
    }
}

/// The moon (`sky.toml` `[moon]`): a dim light on the path opposite the
/// sun, the key light while the sun is down (presentation).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MoonSettings {
    /// Irradiance scale above the atmosphere, in the units of the
    /// renderer's sun intensity (the sun is 3.2).
    pub intensity: f32,
    /// Colour above the atmosphere (linear RGB).
    pub color: [f32; 3],
    /// Angular radius of the drawn disc and of the shadow penumbra,
    /// degrees.
    pub radius_deg: f32,
}

impl Default for MoonSettings {
    fn default() -> Self {
        Self {
            intensity: 0.02,
            color: [0.75, 0.85, 1.0],
            radius_deg: 0.6,
        }
    }
}

/// The star field (`sky.toml` `[stars]`), drawn while the sun is well
/// below the horizon and turning about the celestial pole with the hour.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StarSettings {
    /// Brightness scale (0: no stars).
    pub intensity: f32,
    /// Share of star-field cells (about a third of a degree each) that
    /// hold a star, 0 to 1.
    pub density: f32,
}

impl Default for StarSettings {
    fn default() -> Self {
        Self {
            intensity: 1.0,
            density: 0.35,
        }
    }
}

/// The 3D voxel cloud layer (`sky.toml` `[clouds]`; `docs/systems/sky.md`):
/// cubic cells of `cell_m` metres in cumulus columns from `altitude_m` up to
/// `height_cells` cells, drawn by the renderer from the integer cloud
/// field ([`crate::clouds`]), which drifts with the world's prevailing
/// wind tick by tick.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CloudSettings {
    /// Edge of one cloud cell, metres (a cube).
    pub cell_m: f32,
    /// Height of the layer's base above the world's y = 0, metres.
    pub altitude_m: f32,
    /// Tallest cloud column, cells (at most
    /// [`crate::clouds::MAX_HEIGHT_CELLS`]; denser clouds stand taller,
    /// and each cloud reaches three-eighths to all of it).
    pub height_cells: u32,
    /// Share of the sky the field fills, 0 (clear) to 1 (overcast).
    pub coverage: f32,
    /// Lattice periods of the field's two noise octaves, cells: the
    /// cloud banks (and the per-cloud height) and their ragged edges.
    pub scale_cells: [u32; 2],
    /// How strongly the 3D noise eats the clouds' sides and tops, 0
    /// (smooth domes) to 1.
    pub erosion: f32,
    /// Lattice periods of the two 3D erosion octaves, cells: the lumps
    /// and the fine steps.
    pub erosion_cells: [u32; 2],
    /// Most cells a cloud's base is lifted: its thin edges by up to all
    /// of them, its dense core by a third at most, by a noise, so the
    /// underside is a lumpy lens rather than a flat plate (0: flat
    /// bases).
    pub base_lift_cells: u32,
    /// Extinction per metre inside a cell: 2 and up read as bright,
    /// solid-looking voxel clouds; 0.08 lets sky and sun through a
    /// cloud's thin edges while keeping its cores opaque
    /// (`--cloud-density 0.08`).
    pub density: f32,
    /// Extinction per metre the key light sees on its way through the
    /// cloud to a lit point: less than `density`, since most of a cloud's
    /// light is scattered forward through it (soft shading from sunlit
    /// tops to grey bases rather than a hard edge).
    pub light_density: f32,
    /// Albedo of the cloud faces.
    pub albedo: f32,
    /// Share of the cloud's light turned to a neutral grey of the same
    /// luminance, 0 to 1: keeps clouds crisp white under a warm sun and
    /// above green ground instead of turning cream or beige.
    pub white: f32,
    /// Cloud speed as a multiple of the world's prevailing wind (the
    /// wind aloft is stronger).
    pub wind_factor: f32,
    /// Scale of the sky light on the clouds.
    pub ambient: f32,
    /// Optical depth per metre of cloud the ground shadow uses (0: the
    /// clouds cast no shadow).
    pub shadow: f32,
    /// Seed of the field.
    pub seed: u32,
    /// How far the clouds reach as a multiple of the terrain's reach (1:
    /// whole over the loaded world, fading out in the sky past it). More
    /// draws coarser cloud levels farther out, at most
    /// `MAX_CLOUD_LEVELS` (renderer), for more GPU time and memory.
    pub reach: f32,
}

impl Default for CloudSettings {
    fn default() -> Self {
        Self {
            cell_m: 2.0,
            altitude_m: 120.0,
            height_cells: 128,
            coverage: 0.45,
            scale_cells: [128, 24],
            erosion: 0.6,
            erosion_cells: [8, 2],
            base_lift_cells: 8,
            density: 2.0,
            light_density: 0.1,
            albedo: 1.0,
            white: 0.6,
            wind_factor: 1.0,
            ambient: 1.5,
            shadow: 0.06,
            seed: 1,
            reach: 1.0,
        }
    }
}

impl CloudSettings {
    /// The integer field these settings describe.
    pub fn field(&self) -> crate::clouds::CloudField {
        crate::clouds::CloudField::new(
            self.seed,
            self.coverage,
            self.scale_cells,
            self.height_cells,
            self.erosion,
            self.erosion_cells,
        )
        .with_base_lift(self.base_lift_cells)
    }

    /// The lowest height a cloud cell can fill, metres (`altitude_m`:
    /// base lift only raises bases), or `None` when the coverage leaves
    /// the field clear. A view below it is under the clouds; the spawn
    /// search keeps eyes below it.
    pub fn base_m(&self) -> Option<f32> {
        (self.field().coverage > 0).then_some(self.altitude_m)
    }

    /// How the field drifts under `wind`.
    pub fn drift(&self, wind: crate::wind::PrevailingWind) -> crate::clouds::CloudDrift {
        let factor = (self.wind_factor.clamp(0.0, 100.0) * 1000.0).round() as u32;
        crate::clouds::CloudDrift::new(wind, factor, self.cell_m)
    }
}

/// Auto-exposure limits at night (`sky.toml` `[exposure]`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExposureSettings {
    /// The darkest scene auto exposure still adapts to, in stops
    /// relative to the reference daylight view: darker scenes (night,
    /// caves) are shown darker instead of brightened further, so night
    /// is dark but readable.
    pub floor_ev: f32,
}

impl Default for ExposureSettings {
    fn default() -> Self {
        Self { floor_ev: -6.0 }
    }
}

/// A content pack's `sky.toml`: the day, the sun's path, the moon, the
/// stars, the clouds and the night exposure. The `[time]` table is world
/// state's starting point; the rest is presentation.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkySettings {
    /// The day.
    pub time: DaySettings,
    /// The sun's path.
    pub sun: SunPath,
    /// The moon.
    pub moon: MoonSettings,
    /// The stars.
    pub stars: StarSettings,
    /// The clouds.
    pub clouds: CloudSettings,
    /// Night exposure.
    pub exposure: ExposureSettings,
}

/// Why a `sky.toml` was refused.
#[derive(Debug, Error)]
pub enum SkyFileError {
    /// Not valid TOML for [`SkySettings`].
    #[error("sky.toml: {0}")]
    Parse(#[from] toml::de::Error),
    /// A value out of range.
    #[error("sky.toml: {0}")]
    Invalid(String),
}

impl SkySettings {
    /// Parse and check a `sky.toml`.
    pub fn from_toml(text: &str) -> Result<Self, SkyFileError> {
        let s: Self = toml::from_str(text)?;
        s.check().map_err(SkyFileError::Invalid)?;
        Ok(s)
    }

    /// Every value in range (the message names the first that is not).
    pub fn check(&self) -> Result<(), String> {
        let range = |name: &str, v: f32, lo: f32, hi: f32| {
            if v.is_finite() && (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(format!("{name} must be in {lo}..={hi}, not {v}"))
            }
        };
        let t = &self.time;
        if !(t.start_hour.is_finite() && (0.0..=24.0).contains(&t.start_hour)) {
            return Err(format!(
                "time.start_hour must be in 0..=24, not {}",
                t.start_hour
            ));
        }
        range("sun.latitude_deg", self.sun.latitude_deg, -90.0, 90.0)?;
        range("sun.declination_deg", self.sun.declination_deg, -90.0, 90.0)?;
        let m = &self.moon;
        range("moon.intensity", m.intensity, 0.0, 100.0)?;
        range("moon.radius_deg", m.radius_deg, 0.0, 10.0)?;
        for c in m.color {
            range("moon.color", c, 0.0, 16.0)?;
        }
        range("stars.intensity", self.stars.intensity, 0.0, 100.0)?;
        range("stars.density", self.stars.density, 0.0, 1.0)?;
        let c = &self.clouds;
        range("clouds.cell_m", c.cell_m, 0.5, 64.0)?;
        range("clouds.altitude_m", c.altitude_m, 10.0, 20000.0)?;
        range(
            "clouds.height_cells",
            c.height_cells as f32,
            1.0,
            crate::clouds::MAX_HEIGHT_CELLS as f32,
        )?;
        range("clouds.erosion", c.erosion, 0.0, 1.0)?;
        range(
            "clouds.base_lift_cells",
            c.base_lift_cells as f32,
            0.0,
            crate::clouds::MAX_HEIGHT_CELLS as f32,
        )?;
        for p in c.erosion_cells {
            range(
                "clouds.erosion_cells",
                p as f32,
                1.0,
                crate::clouds::MAX_EROSION_PERIOD_CELLS as f32,
            )?;
        }
        range("clouds.coverage", c.coverage, 0.0, 1.0)?;
        range("clouds.reach", c.reach, 0.25, 8.0)?;
        for p in c.scale_cells {
            range(
                "clouds.scale_cells",
                p as f32,
                1.0,
                crate::clouds::MAX_PERIOD_CELLS as f32,
            )?;
        }
        range("clouds.density", c.density, 0.0, 16.0)?;
        range("clouds.light_density", c.light_density, 0.0, 16.0)?;
        range("clouds.albedo", c.albedo, 0.0, 1.0)?;
        range("clouds.white", c.white, 0.0, 1.0)?;
        range("clouds.wind_factor", c.wind_factor, 0.0, 100.0)?;
        range("clouds.ambient", c.ambient, 0.0, 16.0)?;
        range("clouds.shadow", c.shadow, 0.0, 16.0)?;
        range("exposure.floor_ev", self.exposure.floor_ev, -24.0, 0.0)?;
        Ok(())
    }

    /// The settings as TOML.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// The example pack's `sky.toml`: the defaults with a header.
    pub fn default_toml() -> String {
        format!(
            "# The sky and the time of day (docs/systems/lighting.md \"Sun and\n\
             # sky\", docs/systems/simulation.md \"Time of day\"). [time] starts a\n\
             # new world's clock (world state: the hour then changes only through\n\
             # the SetTime and SetDayLength commands); the rest is how the sky is\n\
             # drawn. +X is east, +Z south, +Y up; heights in metres above the\n\
             # world's y = 0.\n\n{}",
            Self::default().to_toml()
        )
    }
}

#[cfg(test)]
// reason: test expectations for presentation directions.
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    #[test]
    fn equinox_path() {
        let p = SunPath::default();
        let noon = p.sun_dir(12.0);
        assert!((noon.y - 35f32.to_radians().cos()).abs() < 1e-5 && noon.z > 0.0);
        let morning = p.sun_dir(6.0);
        assert!(morning.y.abs() < 1e-5 && morning.x > 0.99);
        assert!(p.sun_dir(18.0).x < -0.99);
        assert!(p.sun_dir(0.0).y < 0.0);
        // The sky turns with the sun: the sun's direction is fixed on the
        // star sphere.
        for h in [3.0, 9.5, 12.0, 20.25] {
            let s = p.sky_rotation(h) * p.sun_dir(h);
            let s0 = p.sky_rotation(12.0) * p.sun_dir(12.0);
            assert!((s - s0).length() < 1e-5, "{h}: {s} vs {s0}");
        }
        // The pole stays put.
        let pole = p.sky_rotation(7.0) * p.pole();
        assert!((pole - Vec3::Z).length() < 1e-5);
    }

    #[test]
    fn settings_round_trip_and_refuse_bad_values() {
        let d = SkySettings::default();
        assert_eq!(
            SkySettings::from_toml(&SkySettings::default_toml()).unwrap(),
            d
        );
        assert_eq!(SkySettings::from_toml("").unwrap(), d);
        let s = SkySettings::from_toml("[time]\nday_length_s = 0\nstart_hour = 21.5\n").unwrap();
        assert!((s.time.cycle(7).phase_at(1_000_000).hours() - 21.5).abs() < 1e-6);
        assert!(!s.time.cycle(7).is_running());
        assert_eq!(d.time.cycle(0), DayCycle::DEFAULT);
        for bad in [
            "[clouds]\ncoverage = 1.5\n",
            "[time]\nstart_hour = 25.0\n",
            "[moon]\nintensity = -1.0\n",
            "[stars]\nbrightness = 1.0\n",
        ] {
            assert!(SkySettings::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn summer_days_are_longer() {
        let summer = SunPath {
            declination_deg: 23.44,
            ..SunPath::default()
        };
        // At 6 and 18 the summer sun is already (still) up, higher at noon.
        assert!(summer.sun_dir(6.0).y > 0.1 && summer.sun_dir(18.0).y > 0.1);
        assert!(summer.sun_dir(12.0).y > SunPath::default().sun_dir(12.0).y);
        let elev = summer.sun_dir(12.0).y.asin().to_degrees();
        assert!((elev - (90.0 - 35.0 + 23.44)).abs() < 1e-3, "{elev}");
    }
}
