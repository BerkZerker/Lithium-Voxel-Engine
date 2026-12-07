//! Cenotes: a lake site of a biome with `cenotes_permille` may be a round
//! shaft with sheer walls and still water well below its rim instead of a
//! lake in a hollow. The water is a lake's (one level, contained): every
//! wall column stands at least the drop over it. The shaft stays shallow
//! enough (rim to bed at most 12 m in the default pack) to keep clear of the
//! channel floors and the deep floors, which are not capped under water.

use glam::Vec2;
use serde::{Deserialize, Serialize};

use super::{Lake, RIM_SAMPLES, VOXEL0, WOBBLE, WaterConfig};
use crate::terrain::collapse::{CollapseConfig, sites_in_box};
use crate::terrain::field::Fields;

/// Most the rim's ground may vary around a cenote, metres.
const RIM_RANGE: f32 = 6.0;
/// The outer rim ring, as a multiple of the shore radius.
const RIM: f32 = 1.3;

/// The cenotes' sizes (`[stage.cenotes]` of the `water` stage); which
/// lake sites are cenotes is the biomes' `cenotes_permille`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CenoteConfig {
    /// Smallest shaft radius, centimetres.
    pub radius_min_cm: u32,
    /// Largest shaft radius, centimetres.
    pub radius_max_cm: u32,
    /// Least drop from the rim to the water, centimetres.
    pub drop_min_cm: u32,
    /// Most drop from the rim to the water, centimetres.
    pub drop_max_cm: u32,
    /// Shallowest water at the centre, centimetres.
    pub depth_min_cm: u32,
    /// Deepest water at the centre, centimetres.
    pub depth_max_cm: u32,
}

impl CenoteConfig {
    /// Shafts 15-30 m across, the water 4-7 m down and 3-5 m deep.
    pub const DEFAULT: Self = Self {
        radius_min_cm: 750,
        radius_max_cm: 1500,
        drop_min_cm: 400,
        drop_max_cm: 700,
        depth_min_cm: 300,
        depth_max_cm: 500,
    };

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        for v in [
            self.radius_min_cm,
            self.radius_max_cm,
            self.drop_min_cm,
            self.drop_max_cm,
            self.depth_min_cm,
            self.depth_max_cm,
        ] {
            h.write_u32(v);
        }
    }
}

impl Default for CenoteConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Lake {
    /// The cenote of cell `cell` centred at `centre`, drawing its sizes
    /// from `rnd`, if the site suits one: level ground on its rim at least
    /// the least drop over the sea, no sinkhole near. The water stands at
    /// the drop under the lowest rim, or at the sea level if that is
    /// higher.
    #[allow(clippy::too_many_arguments)] // reason: the lake site's own inputs, one call site
    pub(super) fn cenote(
        fields: &Fields,
        cfg: &WaterConfig,
        collapse: &CollapseConfig,
        seed: u32,
        h0: u32,
        cell: (i32, i32),
        centre: Vec2,
        rnd: &mut impl FnMut() -> f32,
    ) -> Option<Lake> {
        let c = &cfg.cenotes;
        let lerp = |a: u32, b: u32, t: f32| (a as f32 + (b as f32 - a as f32) * t) / 100.0;
        let radius = lerp(c.radius_min_cm, c.radius_max_cm, rnd())
            .min(cfg.radius_cap())
            .max(1.0);
        let drop = lerp(c.drop_min_cm, c.drop_max_cm, rnd()).max(VOXEL0);
        let depth = lerp(c.depth_min_cm, c.depth_max_cm, rnd()).max(VOXEL0);
        // Rounder than a lake.
        let mut lobe = || {
            let a = rnd() * std::f32::consts::TAU;
            let axis = Vec2::new(crate::math::cos(a), crate::math::sin(a));
            (axis, 0.3 * cfg.lobe() * (2.0 * rnd() - 1.0))
        };
        let lobes = [lobe(), lobe()];
        let mut lake = Lake {
            cell,
            centre,
            radius,
            level: 0.0,
            depth,
            reach: radius * (1.0 + 0.6 * cfg.lobe()) * RIM + WOBBLE,
            outlet: None,
            cenote: true,
            ice: (0, 0.0),
            lobes,
            seed: crate::hash::next(h0 ^ super::LAKE_SALT),
        };
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for i in 0..RIM_SAMPLES {
            let a = i as f32 * (std::f32::consts::TAU / RIM_SAMPLES as f32);
            let dir = Vec2::new(crate::math::cos(a), crate::math::sin(a));
            for k in [1.0, RIM] {
                let p = centre + dir * (lake.shore_of(dir, Vec2::ZERO, false) * k + WOBBLE);
                let y = fields.height(p.x, p.y);
                lo = lo.min(y);
                hi = hi.max(y);
            }
        }
        // Never under the sea level: a low shaft holds the sea's level
        // (the water table), the rim at least the least drop over it.
        let sea = (fields.sea_level / VOXEL0).ceil() * VOXEL0;
        let least = c.drop_min_cm as f32 / 100.0;
        lake.level = (((lo - drop) / VOXEL0).floor() * VOXEL0).max(sea);
        if hi - lo > RIM_RANGE || lo < sea + least {
            return None;
        }
        let mut sites = Vec::new();
        let r = Vec2::splat(lake.reach);
        sites_in_box(fields, collapse, seed, centre - r, centre + r, &mut sites);
        sites.is_empty().then_some(lake)
    }

    /// What a cenote does to column `p` (offset `d` from its centre) with
    /// ground `h`: the shaft's bed under its water inside the shore, a
    /// sheer wall (the ground as it is) outside.
    pub(super) fn cenote_column(&self, p: Vec2, d: Vec2, h: f32) -> Option<(f32, Option<f32>)> {
        let rho2 = d.length_squared();
        if rho2 >= self.reach * self.reach {
            return None;
        }
        let rho = rho2.sqrt();
        let dir = if rho > 1e-6 { d / rho } else { Vec2::X };
        let shore = self.shore_of(dir, p, true).max(0.5);
        if rho >= shore {
            return Some((h, None));
        }
        // A flat bed falling steeply under the walls.
        let t2 = (rho / shore) * (rho / shore);
        let bed = self.level - self.depth * (1.0 - t2 * t2 * t2);
        let g = h.min(bed);
        Some((g, (g < self.level).then_some(self.level)))
    }
}
