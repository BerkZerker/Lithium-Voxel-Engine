//! The light list's draw weights: about half of each draw by power, half by
//! power over the squared distance from the camera. Drawn by power alone, a
//! torch beside the camera was a few voxels among tens of thousands of lava
//! voxels in the rock round it: few pixels' ReSTIR candidates and few bake
//! samples found it, and the light it gave a freshly dug face stayed a
//! speckle until temporal reuse or the bake caught up. The power half keeps
//! the draw of lights far from the camera (the bake of a far face) within
//! about twice what it was.
//!
//! The staged build (`stage`) weighs each light as it copies it, so the
//! two halves' totals are estimated before it starts from the chunks'
//! sums (each chunk's lights at its centre); the shaders divide by the
//! exact total the build ends with, so the estimate only moves the share
//! between the halves, never the draw's correctness.

use glam::IVec3;

/// Metres the camera moves before the list is weighed again.
pub(super) const REWEIGH_M: f64 = 2.0;
/// Distance (level 0 voxels) under which every light counts as this near:
/// the lights round the camera share the near half by power.
const NEAR_FLOOR_VOXELS: f64 = 32.0;
/// The near half's share of each draw.
const NEAR_SHARE: f64 = 0.5;
/// Level 0 voxels per chunk edge.
const CHUNK_VOXELS: i32 = 64;

/// A light's draw weight: `a` per unit power plus `b` per unit power over
/// its squared distance from `centre`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Mix {
    a: f64,
    b: f64,
    centre: IVec3,
}

impl Mix {
    /// The weights for the camera at level 0 voxel `centre` (none: by
    /// power alone), from each chunk's (key `(z, y, x)`, summed power).
    pub(super) fn new(
        centre: Option<IVec3>,
        chunks: impl Iterator<Item = ((i32, i32, i32), f64)>,
    ) -> Self {
        let (mut own, mut near) = (0.0f64, 0.0f64);
        for ((z, y, x), p) in chunks {
            own += p;
            if let Some(c) = centre {
                let mid = IVec3::new(x, y, z) * CHUNK_VOXELS + CHUNK_VOXELS / 2;
                near += p / falloff(mid - c);
            }
        }
        if own <= 0.0 {
            return Self {
                a: 1.0,
                ..Self::default()
            };
        }
        match centre {
            Some(c) if near > 0.0 => Self {
                a: (1.0 - NEAR_SHARE) / own,
                b: NEAR_SHARE / near,
                centre: c,
            },
            _ => Self {
                a: 1.0 / own,
                ..Self::default()
            },
        }
    }

    /// The draw weight of a light of power `own` at level 0 voxel `voxel`.
    pub(super) fn weight(&self, own: f64, voxel: [i32; 3]) -> f64 {
        let mut w = self.a;
        if self.b > 0.0 {
            w += self.b / falloff(IVec3::from_array(voxel) - self.centre);
        }
        own * w
    }
}

/// The squared distance of offset `d` (voxels), clamped below.
fn falloff(d: IVec3) -> f64 {
    d.as_dvec3()
        .length_squared()
        .max(NEAR_FLOOR_VOXELS * NEAR_FLOOR_VOXELS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One near light among a thousand far ones of the same power is drawn
    /// hundreds of times as often as by power alone (0.001).
    #[test]
    fn a_near_light_among_far_ones_takes_the_near_half() {
        let mut lights = vec![[0, 0, 0]];
        lights.extend((0..999).map(|i| [16 * 100 + i, 0, 0]));
        // Every light in its own chunk's sum, as the build sees them.
        let chunks = lights
            .iter()
            .map(|v| ((v[2] / 64, v[1] / 64, v[0] / 64), 1.0));
        let mix = Mix::new(Some(IVec3::ZERO), chunks);
        let w: Vec<f64> = lights.iter().map(|&v| mix.weight(1.0, v)).collect();
        let total: f64 = w.iter().sum();
        let p0 = w[0] / total;
        assert!(p0 > 0.3 && p0 < 0.6, "{p0}");
        // By power alone every light is equally likely.
        let flat = Mix::new(None, std::iter::once(((0, 0, 0), 1000.0)));
        assert_eq!(flat.weight(1.0, [0, 0, 0]), flat.weight(1.0, [5000, 0, 0]));
    }
}
