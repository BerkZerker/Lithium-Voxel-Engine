//! The props of the Scar ([`super::scars`]): fallen trunks that lie
//! radially away from a crater's centre, their root plates torn up on the
//! side facing it (the trees the blast threw down), and boulders thrown
//! over the ejecta ring and the blast field. Parameters are the `props`
//! stage's `scar_*` keys; a cell's prop is still a pure function of its
//! cell (the crater mask is a field).

use glam::{IVec3, Vec2, Vec3};

use super::field::smoothstep;
use super::props::{PropKind, PropsConfig};
use super::raster::Raster;
use super::scars::ScarSample;
use crate::hash::value2;

/// A root plate's radius over its trunk's.
pub const ROOT_PLATE: f32 = 2.6;
/// A root plate's thickness along the trunk, metres.
const ROOT_THICKNESS: f32 = 0.35;

/// The `props` stage's crater props in metres and fractions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScarPropsParams {
    trunk: f32,
    trunk_band: (f32, f32),
    pub(super) trunk_half: (f32, f32),
    burnt: f32,
    boulder: f32,
    boulder_band: (f32, f32),
}

/// A band of the scar influence with soft edges over a fifth of it.
fn band(s: f32, (lo, hi): (f32, f32)) -> f32 {
    let e = 0.2 * (hi - lo);
    smoothstep(lo, lo + e, s) * (1.0 - smoothstep(hi - e, hi, s))
}

impl ScarPropsParams {
    /// `c`'s `scar_*` keys resolved.
    pub fn of(c: &PropsConfig, range_m: fn([u32; 2]) -> (f32, f32)) -> Self {
        let pm = |v: u32| v as f32 / 1000.0;
        let b = |v: [u32; 2]| (pm(v[0]), pm(v[1].max(v[0] + 1)));
        Self {
            trunk: pm(c.scar_trunk_permille),
            trunk_band: b(c.scar_trunk_band_permille),
            trunk_half: range_m(c.scar_trunk_half_length_cm),
            burnt: pm(c.scar_burnt_permille),
            boulder: pm(c.scar_boulder_permille),
            boulder_band: b(c.scar_boulder_band_permille),
        }
    }

    /// Upper bound of a cell's crater prop chance.
    pub fn any(&self) -> f32 {
        self.trunk + self.boulder
    }

    /// The chance of a thrown boulder and of a fallen trunk at a point of
    /// crater `s`.
    pub fn chances(&self, s: &ScarSample) -> (f32, f32) {
        (
            self.boulder * band(s.influence, self.boulder_band),
            self.trunk * band(s.influence, self.trunk_band),
        )
    }

    /// A fallen trunk at `(x, z)` in crater `s`: lying away from the
    /// centre (within `jitter` radians, `jitter` in `[-1, 1]` of 0.2),
    /// its length from `u`, burnt nearer the centre.
    pub fn trunk(
        &self,
        s: &ScarSample,
        x: f32,
        z: f32,
        u: f32,
        jitter: f32,
        radius: f32,
    ) -> PropKind {
        let (ox, oz) = s.outward(x, z);
        // A small turn without trigonometry: rotate by ~0.2 rad.
        let a = 0.2 * jitter;
        let dir = Vec2::new(ox - a * oz, oz + a * ox).normalize_or_zero();
        PropKind::Trunk {
            dir,
            half: self.trunk_half.0 + self.trunk_half.1 * u,
            radius,
            burnt: s.influence > self.burnt,
        }
    }
}

/// Rasterise a root plate: a ragged disc across the trunk's axis at its
/// foot `foot` (the end facing the crater; `foot.y` the ground there),
/// in `roots`.
pub fn root_plate(rs: &mut Raster<'_>, foot: Vec3, dir: Vec2, radius: f32, noise: u32, roots: u8) {
    let r = radius * ROOT_PLATE;
    let axis = Vec3::new(dir.x, 0.0, dir.y);
    // Half buried: the plate's centre stands under its radius.
    let c = Vec3::new(foot.x, foot.y + 0.7 * r, foot.z);
    let ext = r + ROOT_THICKNESS;
    for vz in rs.range(c.z - ext, c.z + ext, 2) {
        for vx in rs.range(c.x - ext, c.x + ext, 0) {
            for vy in rs.range(c.y - r, c.y + r, 1) {
                let p = Vec3::new(rs.centre(vx), rs.centre(vy), rs.centre(vz)) - c;
                let along = p.dot(axis);
                if along.abs() > 0.5 * ROOT_THICKNESS + 0.5 * rs.vs {
                    continue;
                }
                let across = (p - axis * along).length();
                // Ragged: torn roots, not a disc.
                let u = p.z * dir.x - p.x * dir.y;
                let rag = 0.55 + 0.6 * value2(noise, u * 2.2, p.y * 2.2);
                if across < r * rag {
                    rs.solid(IVec3::new(vx, vy, vz), roots);
                }
            }
        }
    }
}
