//! A glacier's crevasses: long narrow cracks with sheer walls and a flat
//! floor, roughly parallel; on an ice sheet the hollows filled with ice
//! up to the land's smoothed level plus `reach_cm` (`flatten_permille`:
//! how far), the crevasses cut into it.

use super::{Landform, Landforms, Shape, smoothstep};
use crate::math::noise::gradient2;

impl Landforms {
    /// The crevasse field at `(x, z)` with the biome weighing `weight`:
    /// cracks `amplitude` deep along the zero lines of a noise stretched
    /// along x (`wavelength` apart, `share` wide), well inside the biome;
    /// the ice fill `flatten` times the weight, `reach` over the level.
    pub(super) fn crevasses(&self, l: &Landform, x: f32, z: f32, weight: f32) -> Shape {
        let k = l.inv_wavelength;
        let n = gradient2(self.seed ^ 0xC1, x * k * 0.3, z * k).abs();
        let w = 0.03 + 0.06 * l.share;
        let inside = smoothstep(0.6, 0.9, weight);
        let offset = if n < w && inside > 0.0 {
            -l.amplitude * inside * smoothstep(0.0, 0.25, 1.0 - n / w)
        } else {
            0.0
        };
        Shape {
            offset,
            lava: false,
            level: 0.0,
            rough: 0.0,
            calm: 0.0,
            fill: (weight * l.flatten, l.reach),
        }
    }
}
