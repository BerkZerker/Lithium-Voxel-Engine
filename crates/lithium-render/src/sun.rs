//! The lights of the sky at the world's hour, and the atmosphere the sky is made
//! of (ARCHITECTURE §7 "Sun and sky"; lighting).
//!
//! The sky uses Hillaire's 2020 model: Rayleigh and Mie
//! scattering and ozone absorption in a spherical shell around the planet,
//! rendered on the GPU through small lookup tables (`passes::sky`,
//! `sky_luts.wgsl`). [`Atmosphere`] holds its parameters (Earth by
//! default; a game may describe another planet). The CPU integrates the
//! same optical depth once per frame for the sun's colour after its path
//! through the air ([`sun_transmittance`]), so direct light, the drawn
//! sun disc and the sky agree.
//!
//! The sun stands where the world's hour puts it
//! (`lithium_core::sky::SunPath`, read every frame by
//! `Renderer::render_frame`), and [`SkyLights`] picks the key light: the
//! sun by day, the moon by night.

use glam::{Mat3, Vec3};
use lithium_core::sky::SkySettings;

/// Elevation (radians) below which the body opposite the key light no
/// longer lights the sky tables: about 20 degrees, past astronomical
/// twilight, when the planet's shadow covers the air a view sees. Above
/// it the second body is integrated too (the sun's twilight under a
/// rising moon, a rising moon over a low sun).
pub const COUNTER_LIGHT_MIN_ELEVATION: f32 = -20.0 * std::f32::consts::PI / 180.0;

/// The sun's depression (radians below the horizon) at which stars start
/// to show, and where they reach full brightness (civil and astronomical
/// twilight).
pub const STARS_FADE: (f32, f32) = (
    6.0 * std::f32::consts::PI / 180.0,
    18.0 * std::f32::consts::PI / 180.0,
);

/// The lights of one frame's sky, from the world's hour and the sky
/// settings: the **key light** (the sun while it gives more light than
/// the moon, else the moon on the opposite path) that every shadow ray,
/// the fog's shafts and the drawn disc use, the other body's light for
/// the sky tables, and the stars. One shadow ray per pixel either way: the
/// moon replaces the sun at night instead of adding a second ray.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkyLights {
    /// Direction towards the key light (not necessarily unit length:
    /// `--sun X,Y,Z` keeps the vector it was given).
    pub key_dir: Vec3,
    /// Whether the key light is the moon.
    pub key_is_moon: bool,
    /// Key light colour above the atmosphere.
    pub key_top: Vec3,
    /// Key light intensity scale.
    pub key_intensity: f32,
    /// Key light colour after the atmosphere at the ground (zero below
    /// the horizon): `FrameUniform::sun_color`.
    pub key_color: Vec3,
    /// Angular radius of the key light's disc, degrees (shadow
    /// penumbrae, the drawn disc).
    pub key_radius_deg: f32,
    /// The other body's colour times intensity above the atmosphere, for
    /// the sky tables (zero below [`COUNTER_LIGHT_MIN_ELEVATION`]).
    pub counter_top: Vec3,
    /// The sun's elevation, radians.
    pub sun_elevation: f32,
    /// Star brightness this frame (0 by day).
    pub star_intensity: f32,
    /// World to star sphere rotation at this hour.
    pub star_rotation: Mat3,
}

impl SkyLights {
    /// The lights at `hours` with settings `s` (a sun override pins the
    /// sun and puts the moon opposite it).
    pub fn new(s: &crate::RenderSettings, hours: f64) -> Self {
        let sky: &SkySettings = &s.sky;
        let h = hours as f32;
        let sun_dir = s.sun_override.unwrap_or_else(|| sky.sun.sun_dir(h));
        let sun_n = sun_dir.normalize_or(Vec3::Y);
        let sun_elevation = sun_n.y.clamp(-1.0, 1.0).asin();
        let alt = s.atmosphere.world_altitude_m;
        let sun_color = sun_color_at(
            &s.atmosphere,
            alt,
            s.sun_color,
            sun_dir,
            s.sun_radius_deg.to_radians(),
        );
        let moon = &sky.moon;
        let moon_dir = -sun_n;
        let moon_top = Vec3::from_array(moon.color).max(Vec3::ZERO);
        let moon_color = sun_color_at(
            &s.atmosphere,
            alt,
            moon_top,
            moon_dir,
            moon.radius_deg.to_radians(),
        );
        let lum = |c: Vec3, i: f32| c.dot(Vec3::new(0.2126, 0.7152, 0.0722)) * i.max(0.0);
        let key_is_moon = lum(moon_color, moon.intensity) > lum(sun_color, s.sun_intensity);
        let (stars_start, stars_full) = STARS_FADE;
        let depression = -sun_elevation;
        let t = ((depression - stars_start) / (stars_full - stars_start)).clamp(0.0, 1.0);
        let star_intensity = sky.stars.intensity.max(0.0) * t * t * (3.0 - 2.0 * t);
        let star_rotation = sky.sun.sky_rotation(h);
        if key_is_moon {
            Self {
                key_dir: moon_dir,
                key_is_moon,
                key_top: moon_top,
                key_intensity: moon.intensity,
                key_color: moon_color,
                key_radius_deg: moon.radius_deg,
                counter_top: if sun_elevation > COUNTER_LIGHT_MIN_ELEVATION {
                    s.sun_color.max(Vec3::ZERO) * s.sun_intensity.max(0.0)
                } else {
                    Vec3::ZERO
                },
                sun_elevation,
                star_intensity,
                star_rotation,
            }
        } else {
            Self {
                key_dir: sun_dir,
                key_is_moon,
                key_top: s.sun_color,
                key_intensity: s.sun_intensity,
                key_color: sun_color,
                key_radius_deg: s.sun_radius_deg,
                counter_top: if -sun_elevation > COUNTER_LIGHT_MIN_ELEVATION {
                    moon_top * moon.intensity.max(0.0)
                } else {
                    Vec3::ZERO
                },
                sun_elevation,
                star_intensity,
                star_rotation,
            }
        }
    }
}

/// The atmosphere of the planet the world stands on (Hillaire 2020;
/// lengths in kilometres, coefficients per kilometre). Defaults are
/// Earth's, from Hillaire's reference implementation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Atmosphere {
    /// Planet radius (km).
    pub bottom_radius_km: f32,
    /// Radius of the top of the atmosphere (km).
    pub top_radius_km: f32,
    /// Rayleigh scattering at the surface (1/km, per channel): the blue
    /// sky and the red sunset.
    pub rayleigh_scattering: Vec3,
    /// Rayleigh density scale height (km).
    pub rayleigh_scale_height_km: f32,
    /// Mie scattering at the surface (1/km): aerosols, the white glow
    /// around the sun and haze.
    pub mie_scattering: Vec3,
    /// Mie absorption at the surface (1/km).
    pub mie_absorption: Vec3,
    /// Mie density scale height (km).
    pub mie_scale_height_km: f32,
    /// Mie phase asymmetry (Henyey-Greenstein g; 0.8 scatters strongly
    /// forward).
    pub mie_g: f32,
    /// Ozone absorption at the peak of its layer (1/km, per channel).
    pub ozone_absorption: Vec3,
    /// Altitude of the ozone layer's peak (km); its density falls
    /// linearly to zero `ozone_half_width_km` above and below.
    pub ozone_center_km: f32,
    /// See `ozone_center_km`.
    pub ozone_half_width_km: f32,
    /// Altitude of the world's y = 0 above the planet surface (metres).
    pub world_altitude_m: f32,
    /// Aerial perspective exaggeration: distances in the world count this
    /// many times when haze is applied to surfaces (1 is physical; the
    /// view ends after a few kilometres, where Earth's air is still
    /// almost clear; haze also hides the clipmap level rings). 0 turns
    /// aerial perspective off.
    pub aerial_distance_scale: f32,
    /// Radiance added to the whole sky (linear): moon and starlight, so
    /// night is dim rather than black.
    pub night_sky: Vec3,
}

impl Default for Atmosphere {
    fn default() -> Self {
        Self::earth()
    }
}

impl Atmosphere {
    /// Earth (Hillaire's reference values: Rayleigh (5.802, 13.558, 33.1)
    /// e-3 /km over 8 km, Mie 3.996e-3 /km scattering and 4.40e-3 /km
    /// absorption over 1.2 km, ozone (0.650, 1.881, 0.085) e-3 /km peaking
    /// at 25 km, radii 6360 and 6460 km).
    pub fn earth() -> Self {
        Self {
            bottom_radius_km: 6360.0,
            top_radius_km: 6460.0,
            rayleigh_scattering: Vec3::new(5.802, 13.558, 33.1) * 1e-3,
            rayleigh_scale_height_km: 8.0,
            mie_scattering: Vec3::splat(3.996e-3),
            mie_absorption: Vec3::splat(4.40e-3),
            mie_scale_height_km: 1.2,
            mie_g: 0.8,
            ozone_absorption: Vec3::new(0.650, 1.881, 0.085) * 1e-3,
            ozone_center_km: 25.0,
            ozone_half_width_km: 15.0,
            world_altitude_m: 0.0,
            aerial_distance_scale: 16.0,
            night_sky: Vec3::new(0.0012, 0.0018, 0.0035),
        }
    }

    /// Aerosol density relative to [`Atmosphere::earth`] (the Mie
    /// scattering ratio).
    pub fn haze(&self) -> f32 {
        self.mie_scattering.x / Self::earth().mie_scattering.x
    }

    /// Scale the aerosols (Mie scattering and absorption) to `factor`
    /// times Earth's clear day.
    pub fn set_haze(&mut self, factor: f32) {
        let earth = Self::earth();
        let f = factor.max(0.0);
        self.mie_scattering = earth.mie_scattering * f;
        self.mie_absorption = earth.mie_absorption * f;
    }

    /// Extinction (1/km) at `height_km` above the surface: Rayleigh
    /// scattering, Mie scattering and absorption, ozone absorption.
    pub fn extinction(&self, height_km: f32) -> Vec3 {
        let h = height_km.max(0.0);
        let rayleigh = (-h / self.rayleigh_scale_height_km).exp();
        let mie = (-h / self.mie_scale_height_km).exp();
        let ozone =
            (1.0 - (h - self.ozone_center_km).abs() / self.ozone_half_width_km).clamp(0.0, 1.0);
        self.rayleigh_scattering * rayleigh
            + (self.mie_scattering + self.mie_absorption) * mie
            + self.ozone_absorption * ozone
    }
}

/// Transmittance of the atmosphere from `altitude_m` above the surface
/// along `dir` (unit, y up) to space: zero where the ray meets the
/// planet. The same integral as the GPU transmittance table: 40 midpoint
/// samples spaced quadratically (dense near the start, where the air is
/// densest on the upward rays the sun uses).
pub fn sun_transmittance(atmo: &Atmosphere, altitude_m: f32, dir: Vec3) -> Vec3 {
    let r = atmo.bottom_radius_km + (altitude_m / 1000.0).max(0.0);
    let mu = dir.normalize_or(Vec3::Y).y;
    // A ray that starts downwards meets the planet when it gets within
    // the planet radius of the centre.
    let rb = atmo.bottom_radius_km;
    if mu < 0.0 && r * r * (mu * mu - 1.0) + rb * rb >= 0.0 {
        return Vec3::ZERO;
    }
    let rt = atmo.top_radius_km;
    let disc = r * r * (mu * mu - 1.0) + rt * rt;
    if disc < 0.0 {
        return Vec3::ONE;
    }
    let len = -r * mu + disc.sqrt();
    const STEPS: usize = 40;
    let mut depth = Vec3::ZERO;
    for i in 0..STEPS {
        let u0 = i as f32 / STEPS as f32;
        let u1 = (i + 1) as f32 / STEPS as f32;
        let (t0, t1) = (len * u0 * u0, len * u1 * u1);
        let t = 0.5 * (t0 + t1);
        // Height of the sample: |(0, r) + t (sqrt(1 - mu^2), mu)| - R.
        let h = (r * r + t * t + 2.0 * r * mu * t).sqrt() - rb;
        depth += atmo.extinction(h) * (t1 - t0);
    }
    (-depth).exp()
}

/// The sun's colour after the atmosphere, seen from `altitude_m`: the
/// top-of-atmosphere colour `sun` times the transmittance towards
/// `sun_dir`, faded out as the disc of angular radius `radius` (radians;
/// at least a quarter degree) sinks below the horizon.
pub fn sun_color_at(
    atmo: &Atmosphere,
    altitude_m: f32,
    sun: Vec3,
    sun_dir: Vec3,
    radius: f32,
) -> Vec3 {
    let d = sun_dir.normalize_or(Vec3::Y);
    let elevation = d.y.clamp(-1.0, 1.0).asin();
    // Evaluate just above the horizon so the colour stays defined while
    // the disc sets; the fade does the rest.
    let e = elevation.max(0.002);
    let lifted = Vec3::new(d.x, 0.0, d.z).normalize_or(Vec3::X) * e.cos() + Vec3::Y * e.sin();
    let r = radius.max(0.25f32.to_radians());
    sun * sun_transmittance(atmo, altitude_m, lifted) * smoothstep(-r, r, elevation)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_moon_takes_over_at_night() {
        let s = crate::RenderSettings::default();
        let noon = SkyLights::new(&s, 12.0);
        assert!(!noon.key_is_moon && noon.key_color.x > 0.5);
        assert_eq!(noon.counter_top, Vec3::ZERO);
        assert_eq!(noon.star_intensity, 0.0);
        let night = SkyLights::new(&s, 0.0);
        assert!(night.key_is_moon && night.key_dir.y > 0.5);
        assert!(night.key_color.length() > 0.0 && night.key_intensity < s.sun_intensity);
        assert_eq!(night.counter_top, Vec3::ZERO);
        assert!((night.star_intensity - s.sky.stars.intensity).abs() < 1e-6);
        // Dusk: the sun just down, the moon just up and the key; the sun
        // still lights the sky tables.
        let dusk = SkyLights::new(&s, 18.3);
        assert!(dusk.key_is_moon && dusk.counter_top.length() > 0.0);
        // A pinned sun keeps the vector it was given.
        let pinned = crate::RenderSettings {
            sun_override: Some(Vec3::new(0.45, 0.6, 0.35)),
            ..crate::RenderSettings::default()
        };
        let p = SkyLights::new(&pinned, 0.0);
        assert_eq!(p.key_dir, Vec3::new(0.45, 0.6, 0.35));
        assert!(!p.key_is_moon && p.counter_top == Vec3::ZERO);
    }

    #[test]
    fn zenith_transmittance_matches_the_optical_depth() {
        // Straight up from the surface the optical depth is each
        // exponential layer's coefficient times its scale height (cut at
        // the top) plus the ozone tent's area (peak times half width).
        let a = Atmosphere::earth();
        let t = sun_transmittance(&a, 0.0, Vec3::Y);
        let h_top = a.top_radius_km - a.bottom_radius_km;
        let layer = |hs: f32| hs * (1.0 - (-h_top / hs).exp());
        let expected = a.rayleigh_scattering * layer(a.rayleigh_scale_height_km)
            + (a.mie_scattering + a.mie_absorption) * layer(a.mie_scale_height_km)
            + a.ozone_absorption * a.ozone_half_width_km;
        let got = -t.x.ln();
        assert!(
            (got - expected.x).abs() < 0.01 * expected.x,
            "{got} vs {}",
            expected.x
        );
        assert!(t.z < t.y && t.y < t.x, "blue is scattered most: {t}");
    }

    #[test]
    fn sun_warms_and_fades_towards_the_horizon() {
        let a = Atmosphere::earth();
        let r = 0.5f32.to_radians();
        let at = |deg: f32| {
            let e = deg.to_radians();
            sun_color_at(&a, 0.0, Vec3::ONE, Vec3::new(e.cos(), e.sin(), 0.0), r)
        };
        let high = at(60.0);
        let low = at(4.0);
        assert!(high.x > 0.85 && high.z > 0.6, "{high}");
        assert!(low.x > low.y && low.y > low.z, "{low}");
        assert!(low.length() < high.length());
        assert_eq!(at(-10.0), Vec3::ZERO);
        // The planet blocks rays that start downwards.
        assert_eq!(
            sun_transmittance(&a, 10.0, Vec3::new(1.0, -0.2, 0.0).normalize()),
            Vec3::ZERO
        );
    }
}
