//! The wind's global term on the GPU (`docs/systems/wind.md` §9,
//! `wind-math.md` §6-§7): [`WindUniform`], a field of
//! [`crate::settings::FrameUniform`], built each frame from the world's
//! [`WindField`] and a presentation time.

use bytemuck::{Pod, Zeroable};
use lithium_core::wind::{DEFAULT_GUST, WindField};

/// Presentation time wraps after this many seconds in
/// [`WindUniform::time`] (the noise itself uses the exact cell split).
pub const WIND_TIME_WRAP_S: f64 = 3600.0;

/// The wind's global term for the shaders: the prevailing direction and
/// speeds, and each noise octave's scroll offset split into whole lattice
/// cells and a fraction, so the GPU adds integers exactly and only a
/// small fraction is `f32` (precise after hours of play).
/// `shading == 0` turns the shading wind off: the frame is then
/// byte-identical to a frame without wind.
///
/// WGSL twin: `WindUniform` in `common.wgsl` (80 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct WindUniform {
    /// Unit prevailing direction (x, z).
    pub dir: [f32; 2],
    /// Gust octave scroll offset: whole lattice cells.
    pub gust_cell: [i32; 2],
    /// Gust octave scroll offset: fraction of a cell.
    pub gust_frac: [f32; 2],
    /// Turbulence octave scroll offset: whole lattice cells.
    pub turb_cell: [i32; 2],
    /// Turbulence octave scroll offset: fraction of a cell.
    pub turb_frac: [f32; 2],
    /// Gust lattice cell edge, level 0 voxels.
    pub gust_scale: u32,
    /// Turbulence lattice cell edge, level 0 voxels.
    pub turb_scale: u32,
    /// Prevailing speed, m/s.
    pub speed: f32,
    /// Gust amplitude, m/s.
    pub gust: f32,
    /// Turbulence amplitude, m/s.
    pub turbulence: f32,
    /// Foliage albedo modulation strength (0 = wind off).
    pub shading: f32,
    /// The slow cycle's strength multiplier now (1 with it off): the
    /// ripples' amplitude follows it, while `speed` (the settings', so
    /// the scroll never jumps) moves them.
    pub strength: f32,
    /// Presentation time in seconds, wrapped every [`WIND_TIME_WRAP_S`].
    pub time: f32,
    /// Seed of the gust noise.
    pub gust_seed: u32,
    /// Seed of the (first) turbulence noise.
    pub turb_seed: u32,
}

const _: () = assert!(size_of::<WindUniform>() == 80);

impl WindUniform {
    /// No wind: every shader term is skipped.
    pub const OFF: Self = Self {
        dir: [1.0, 0.0],
        gust_cell: [0; 2],
        gust_frac: [0.0; 2],
        turb_cell: [0; 2],
        turb_frac: [0.0; 2],
        gust_scale: 1,
        turb_scale: 2,
        speed: 0.0,
        gust: 0.0,
        turbulence: 0.0,
        shading: 0.0,
        strength: 1.0,
        time: 0.0,
        gust_seed: 0,
        turb_seed: 0,
    };

    /// The global term of `field` at presentation time `time_s`
    /// (seconds: the world clock plus the frame's fraction of a step),
    /// with shading strength `shading` (1 = the designed amount), scaled
    /// with the gusts of the moment (the slow cycle's): calm air
    /// (`gust == 0`) draws no waves.
    pub fn new(field: &WindField, time_s: f64, shading: f32) -> Self {
        let s = &field.settings;
        let [g, t] = field.octave_offsets(time_s);
        let seeds = s.noise_seeds();
        let now = field.now(time_s);
        let amount = (now.gust / DEFAULT_GUST).clamp(0.0, 1.5);
        Self {
            dir: s.direction().to_array(),
            gust_cell: g.cell,
            gust_frac: g.frac,
            turb_cell: t.cell,
            turb_frac: t.frac,
            gust_scale: s.gust_cell_voxels(),
            turb_scale: s.turbulence_cell_voxels(),
            speed: s.speed,
            gust: s.gust,
            turbulence: s.turbulence,
            shading: shading.max(0.0) * amount,
            strength: now.strength,
            time: time_s.rem_euclid(WIND_TIME_WRAP_S) as f32,
            gust_seed: seeds[0],
            turb_seed: seeds[1],
        }
    }
}

#[cfg(test)]
mod tests {
    use lithium_core::WindSettings;

    use super::*;

    #[test]
    fn uniform_carries_the_split_offsets() {
        let f = WindField::new(WindSettings {
            seed: 4,
            direction_deg: 90.0,
            ..Default::default()
        });
        let u = WindUniform::new(&f, 10.0, 1.0);
        let [g, _] = f.octave_offsets(10.0);
        assert_eq!((u.gust_cell, u.gust_frac), (g.cell, g.frac));
        assert_eq!((u.gust_scale, u.turb_scale), (320, 32));
        assert!((u.dir[1] - 1.0).abs() < 1e-6 && u.dir[0].abs() < 1e-6);
        assert_eq!(u.shading, 1.0);
        let calm = WindField::new(WindSettings::default().calm());
        assert_eq!(WindUniform::new(&calm, 10.0, 1.0).shading, 0.0);
        assert_eq!(WindUniform::OFF.shading, 0.0);
    }
}
