//! The sea's height and velocity fields at a clock step, and their
//! sampling (water-math "The sea").

use glam::Vec3;

use super::fft::Fft;
use super::modes::{self, Mode};
use super::settings::SeaSettings;
use super::spectrum::{self, SeaParams};
use super::{SEA_CASCADES, SEA_PERIOD_S, tile_m};
use crate::clock::STEPS_PER_SECOND;
use crate::wind::WindField;

/// Bins a side of the grids the simulation's cascades are transformed
/// on: the shortest wave of a band is at least 3.8 texels long (the
/// renderer's grids are finer; the modes are the same).
const SIZE: usize = 128;
/// The first cascade the simulation evaluates (waves of 2 m and more).
const FIRST: usize = 1;
/// Clock steps in the wave clock's period.
const PERIOD_STEPS: u64 = SEA_PERIOD_S as u64 * STEPS_PER_SECOND as u64;
/// Clock steps one transform serves (a simulation tick's worth): the
/// fields are those of the hold's middle step, and a height read at
/// another step of the hold is carried there by the height's rate. The
/// shortest wave evaluated (2 m, 1.1 s) turns 0.14 rad in the three
/// steps that reaches, which leaves 1 % of its height unaccounted for.
pub const SEA_HOLD_STEPS: u64 = 6;

/// The sea at a point.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SeaSample {
    /// The surface's height over the rest level, metres.
    pub height: f32,
    /// The water's velocity at the surface, metres per second: the
    /// waves' orbital motion (`y` is the surface's own rise).
    pub velocity: Vec3,
    /// The surface's slope, rise over run along `x` and `z`.
    pub slope: [f32; 2],
}

/// One cascade's fields on its grid.
#[derive(Debug, Clone, Default)]
struct Cascade {
    modes: Vec<Mode>,
    /// Height (re) and the velocity along x (im).
    height_x: Vec<[f32; 2]>,
    /// The velocity along z (re) and the height's rate (im).
    z_rate: Vec<[f32; 2]>,
    /// The horizontal displacement along x (re) and z (im), before the
    /// choppiness (empty when that is 0).
    disp: Vec<[f32; 2]>,
}

/// The sea of one world: its parameters, modes and, once
/// [`Sea::prepare`]d for a step, its fields (module docs).
#[derive(Debug, Clone)]
pub struct Sea {
    params: SeaParams,
    cascades: [Cascade; SEA_CASCADES - FIRST],
    fft: Fft,
    /// The clock step the fields hold, the middle of a hold (`None`:
    /// stale).
    at: Option<u64>,
    /// The step asked for after `at`, seconds (negative before it).
    ahead: f32,
    /// The wavenumber of the longest part's peak, radians per metre (0:
    /// a flat sea): how fast the waves' motion dies with depth.
    k_peak: f32,
}

impl Default for Sea {
    fn default() -> Self {
        Self {
            params: SeaParams::default(),
            cascades: Default::default(),
            fft: Fft::new(SIZE),
            at: None,
            ahead: 0.0,
            k_peak: 0.0,
        }
    }
}

impl Sea {
    /// The sea's parameters.
    pub fn params(&self) -> &SeaParams {
        &self.params
    }

    /// Each evaluated cascade's tile side (metres) and modes.
    #[cfg(test)]
    pub(super) fn cascades(&self) -> impl Iterator<Item = (f32, &[Mode])> + '_ {
        let side = |i| tile_m(FIRST + i);
        (self.cascades.iter().enumerate()).map(move |(i, c)| (side(i), c.modes.as_slice()))
    }

    /// The share of the waves' motion at the surface that is left
    /// `depth_m` metres under it (`e^(-k d)` of the sea's longest peak:
    /// a diver under a storm is rocked less the deeper they go).
    pub fn depth_fade(&self, depth_m: f32) -> f32 {
        libm::expf(-self.k_peak * depth_m.max(0.0))
    }

    /// Whether the sea has any waves the simulation evaluates.
    pub fn is_flat(&self) -> bool {
        self.cascades.iter().all(|c| c.modes.is_empty())
    }

    /// The middle step of the hold `step` lies in: the step a hold's
    /// parameters and fields are taken at.
    pub fn hold_of(step: u64) -> u64 {
        step - step % SEA_HOLD_STEPS + SEA_HOLD_STEPS / 2
    }

    /// The sea at clock step `step` under the wind and its storms
    /// ([`SeaSettings::params`] at the hold's middle step): what
    /// [`Sea::sample`] reads until the next call. A pure function of
    /// its arguments, whatever was prepared before; it costs a
    /// transform when the hold changes and the modes when the
    /// parameters do, and nothing otherwise.
    pub fn prepare(&mut self, settings: &SeaSettings, wind: &WindField, step: u64) {
        self.prepare_for(&settings.params(wind, Self::hold_of(step)), step);
    }

    /// [`Sea::prepare`] for a sea of the caller's own making. `params`
    /// must be the same for every step of a hold (take them at
    /// [`Sea::hold_of`]) for the sea to be the same on every machine.
    pub fn prepare_for(&mut self, params: &SeaParams, step: u64) {
        let mid = Self::hold_of(step);
        self.ahead = (step as i64 - mid as i64) as f32 / STEPS_PER_SECOND as f32;
        if *params != self.params {
            self.params = *params;
            let parts = spectrum::parts(params);
            self.k_peak = parts
                .iter()
                .filter(|p| p.alpha > 0.0)
                .map(|p| p.peak * p.peak / super::SEA_GRAVITY)
                .fold(f32::INFINITY, f32::min);
            if !self.k_peak.is_finite() {
                self.k_peak = 0.0;
            }
            for (i, c) in self.cascades.iter_mut().enumerate() {
                modes::fill(&mut c.modes, &parts, params.wind, FIRST + i, SIZE);
            }
            self.at = None;
        }
        if self.at == Some(mid) {
            return;
        }
        self.at = Some(mid);
        let in_period = mid % PERIOD_STEPS;
        for c in &mut self.cascades {
            c.height_x.clear();
            c.z_rate.clear();
            c.disp.clear();
            if c.modes.is_empty() {
                continue;
            }
            c.height_x.resize(SIZE * SIZE, [0.0; 2]);
            c.z_rate.resize(SIZE * SIZE, [0.0; 2]);
            let choppy = params.choppiness > 0.0;
            if choppy {
                c.disp.resize(SIZE * SIZE, [0.0; 2]);
            }
            for m in &c.modes {
                // The phase in whole steps of the period: exact.
                let turn = (m.cycles as u64 * in_period) % PERIOD_STEPS;
                let a = std::f64::consts::TAU * turn as f64 / PERIOD_STEPS as f64;
                let (cs, sn) = (libm::cos(a) as f32, libm::sin(a) as f32);
                // `along` turns by e^(-iωt) (it travels along `dir`),
                // `against` by e^(+iωt).
                let p = [
                    m.along[0] * cs + m.along[1] * sn,
                    m.along[1] * cs - m.along[0] * sn,
                ];
                let q = [
                    m.against[0] * cs - m.against[1] * sn,
                    m.against[1] * cs + m.against[0] * sn,
                ];
                let h = [p[0] + q[0], p[1] + q[1]];
                let d = [p[0] - q[0], p[1] - q[1]];
                // Velocity along the wave: ω d; the height's rate: -iω d.
                let (ux, uz) = (m.omega * m.dir[0], m.omega * m.dir[1]);
                let rate = [m.omega * d[1], -m.omega * d[0]];
                let i = m.bin.1 as usize * SIZE + m.bin.0 as usize;
                // a + i b for real fields a and b.
                c.height_x[i] = [h[0] - ux * d[1], h[1] + ux * d[0]];
                c.z_rate[i] = [uz * d[0] - rate[1], uz * d[1] + rate[0]];
                if choppy {
                    // D = i k^ h (the renderer's: crests lean in).
                    let ih = [-h[1], h[0]];
                    let (kx, kz) = (m.dir[0], m.dir[1]);
                    c.disp[i] = [kx * ih[0] - kz * ih[1], kx * ih[1] + kz * ih[0]];
                }
            }
            self.fft.inverse(&mut c.height_x);
            self.fft.inverse(&mut c.z_rate);
            if choppy {
                self.fft.inverse(&mut c.disp);
            }
        }
    }

    /// The sea's fields at `(x, z)` metres, at the step [`Sea::prepare`]
    /// was last called for (flat before any), without the displacement
    /// that leans its crests in. The height is that step's; the velocity
    /// and slope are the hold's (its middle step's).
    pub fn sample(&self, x: f64, z: f64) -> SeaSample {
        self.read(x, z, [1.0; SEA_CASCADES - FIRST]).0
    }

    /// The sea's surface over `(x, z)` metres with each evaluated
    /// cascade (2 to 16 m waves, then the longer) weighted by `weights`
    /// (how open and deep the water is there, [`super::SeaPlace`]): the
    /// fields at the point the choppiness displaces onto `(x, z)`, by
    /// one fixed-point step as the renderer's wave map takes.
    pub fn displaced(&self, x: f64, z: f64, weights: [f32; SEA_CASCADES - FIRST]) -> SeaSample {
        let l = self.params.choppiness;
        if l <= 0.0 {
            return self.read(x, z, weights).0;
        }
        let (_, d) = self.read(x, z, weights);
        (self.read(x - (l * d[0]) as f64, z - (l * d[1]) as f64, weights)).0
    }

    /// The weighted fields at `(x, z)` and their displacement there
    /// (metres along x and z, before the choppiness).
    pub(super) fn read(
        &self,
        x: f64,
        z: f64,
        weights: [f32; SEA_CASCADES - FIRST],
    ) -> (SeaSample, [f32; 2]) {
        let mut out = SeaSample::default();
        let mut disp = [0.0f32; 2];
        if self.at.is_none() {
            return (out, disp);
        }
        for (i, c) in self.cascades.iter().enumerate() {
            let weight = weights[i];
            if c.height_x.is_empty() || weight <= 0.0 {
                continue;
            }
            let texel = tile_m(FIRST + i) as f64 / SIZE as f64;
            // The point in texels, wrapped into the tile.
            let (gx, gz) = (
                (x / texel).rem_euclid(SIZE as f64),
                (z / texel).rem_euclid(SIZE as f64),
            );
            let (x1, z1) = (gx as usize % SIZE, gz as usize % SIZE);
            let (wx, dx) = cubic((gx - gx.floor()) as f32);
            let (wz, dz) = cubic((gz - gz.floor()) as f32);
            // The four texels a side around the point's.
            let (mut hx, mut zr, mut dd) = ([0.0f32; 2], [0.0f32; 2], [0.0f32; 2]);
            let (mut sx, mut sz) = (0.0f32, 0.0f32);
            for (j, (wz, dz)) in wz.into_iter().zip(dz).enumerate() {
                let row = ((z1 + SIZE - 1 + j) % SIZE) * SIZE;
                for (k, (wx, dx)) in wx.into_iter().zip(dx).enumerate() {
                    let t = row + (x1 + SIZE - 1 + k) % SIZE;
                    let (a, b, w) = (c.height_x[t], c.z_rate[t], wx * wz);
                    hx = [hx[0] + a[0] * w, hx[1] + a[1] * w];
                    zr = [zr[0] + b[0] * w, zr[1] + b[1] * w];
                    sx += a[0] * (dx * wz);
                    sz += a[0] * (wx * dz);
                    if let Some(d) = c.disp.get(t) {
                        dd = [dd[0] + d[0] * w, dd[1] + d[1] * w];
                    }
                }
            }
            out.height += weight * (hx[0] + zr[1] * self.ahead);
            out.velocity += weight * Vec3::new(hx[1], zr[1], zr[0]);
            out.slope[0] += weight * sx / texel as f32;
            out.slope[1] += weight * sz / texel as f32;
            disp = [disp[0] + weight * dd[0], disp[1] + weight * dd[1]];
        }
        (out, disp)
    }
}

/// The Catmull-Rom weights of the four texels around a point `f` of the
/// way from the second to the third, and the weights' derivatives in
/// `f`: the curve passes through the texels with a continuous slope,
/// and holds a wave four texels long to within a few percent (a
/// straight line between texels loses a third of it).
fn cubic(f: f32) -> ([f32; 4], [f32; 4]) {
    let (f2, f3) = (f * f, f * f * f);
    (
        [
            -0.5 * f3 + f2 - 0.5 * f,
            1.5 * f3 - 2.5 * f2 + 1.0,
            -1.5 * f3 + 2.0 * f2 + 0.5 * f,
            0.5 * f3 - 0.5 * f2,
        ],
        [
            -1.5 * f2 + 2.0 * f - 0.5,
            4.5 * f2 - 5.0 * f,
            -4.5 * f2 + 4.0 * f + 0.5,
            1.5 * f2 - f,
        ],
    )
}
