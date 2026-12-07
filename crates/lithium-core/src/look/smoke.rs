//! Fire's smoke (`[smoke]`): a rising volume of coarse
//! voxels, like the clouds, that drifts with the wind and thins out. The
//! renderer steps it on the GPU from the burning cells (presentation
//! only: nothing enters the world).

/// How the smoke volume looks and moves (`look.toml` `[smoke]`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SmokeLook {
    /// Edge of a near smoke cell, metres (0.25, 0.5 or 1; the far level's
    /// cells are four times as big).
    pub cell_m: f32,
    /// Extinction per metre of smoke at density 1 (0: no smoke).
    pub density: f32,
    /// Density a fully burning 1 m cell feeds a second into the metre of
    /// air over its flames.
    pub emit: f32,
    /// How fast the smoke rises, m/s.
    pub rise_m_s: f32,
    /// Seconds for the density to fall by e: how fast it thins out.
    pub lifetime_s: f32,
    /// How fast a 0.5 m cell mixes with its six neighbours, per second:
    /// how fast a plume widens (the same per metre at any cell size, a
    /// diffusion: a cell twice as big mixes a quarter as fast).
    pub spread: f32,
    /// Share of the wind the smoke drifts with.
    pub wind: f32,
    /// Density under which a cell is drawn empty: hard cube edges above
    /// 0, soft thin edges near it.
    pub cutoff: f32,
    /// Single-scattering albedo (grey: darker than the fog's).
    pub albedo: f32,
    /// The far level (cells four times as big out to four times the
    /// reach, 128 m at 0.5 m cells).
    pub far: bool,
    /// The smoke shades what lies under it from the sun.
    pub shadow: bool,
    /// The sun's light through the smoke blended between the centres of
    /// its blocks of 2x2x2 cells; when off, each block
    /// takes its own and dense smoke shows 1 m bands of light.
    pub smooth_light: bool,
}

impl Default for SmokeLook {
    fn default() -> Self {
        Self {
            cell_m: 0.5,
            density: 1.2,
            emit: 2.0,
            rise_m_s: 1.5,
            lifetime_s: 8.0,
            spread: 0.3,
            wind: 1.0,
            cutoff: 0.03,
            albedo: 0.3,
            far: true,
            shadow: true,
            smooth_light: false,
        }
    }
}

impl SmokeLook {
    /// Every value in range (the message names the first that is not).
    pub fn check(&self) -> Result<(), String> {
        let range = |name: &str, v: f32, lo: f32, hi: f32| {
            if v.is_finite() && (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(format!("smoke.{name} must be in {lo}..={hi}, not {v}"))
            }
        };
        range("cell_m", self.cell_m, 0.25, 1.0)?;
        range("density", self.density, 0.0, 16.0)?;
        range("emit", self.emit, 0.0, 64.0)?;
        range("rise_m_s", self.rise_m_s, 0.0, 16.0)?;
        range("lifetime_s", self.lifetime_s, 0.25, 120.0)?;
        range("spread", self.spread, 0.0, 16.0)?;
        range("wind", self.wind, 0.0, 4.0)?;
        range("cutoff", self.cutoff, 0.0, 1.0)?;
        range("albedo", self.albedo, 0.0, 1.0)
    }
}
