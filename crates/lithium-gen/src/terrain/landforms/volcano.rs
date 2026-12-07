//! Volcano cones (`kind = "volcano"`): one per hashed cell whose centre
//! lies in the biome, with a lava crater.

use super::{Landform, Landforms, Shape, smoothstep};
use crate::hash::{hash2, next, unit};
use crate::math::{cos, sin};

impl Landforms {
    /// The volcano of the cell holding `(x, z)`, if its centre lies in
    /// biome `b` and reaches `(x, z)`: a cone with a lava crater.
    pub(super) fn cone(&self, l: &Landform, b: u8, x: f32, z: f32) -> Shape {
        let cell = l.wavelength;
        let r = l.size.max(20.0);
        let (cx, cz) = ((x / cell).floor() as i32, (z / cell).floor() as i32);
        let hh = hash2(self.seed ^ 0x91, cx, cz);
        if unit(hh) >= l.share {
            return Shape::default();
        }
        let span = (cell - 2.0 * r).max(0.0);
        let c = (
            cx as f32 * cell + r + span * unit(next(hh)),
            cz as f32 * cell + r + span * unit(next(next(hh))),
        );
        let d = ((x - c.0) * (x - c.0) + (z - c.1) * (z - c.1)).sqrt();
        if d >= r {
            return Shape::default();
        }
        // The cone stands only where its centre is in the biome.
        let hc = 0.0;
        let mix = self.table.mix(&self.table.climate(c.0, c.1, hc, self.sea));
        if mix.a != b {
            return Shape::default();
        }
        // Rough flanks: ridges down the cone.
        let a = crate::math::atan2(z - c.1, x - c.0);
        let gully = 0.08 * sin(7.0 * a + 2.0 * cos(3.0 * a));
        let q = d / r;
        let rim = 0.16;
        let u = q / rim;
        let profile = if u < 1.0 {
            // The crater: a flat floor of lava under a steep rim.
            0.74 + 0.26 * smoothstep(0.7, 1.0, u)
        } else {
            let e = (1.0 - q) / (1.0 - rim);
            e * e.sqrt() * (1.0 + gully * (1.0 - e))
        };
        Shape {
            offset: l.amplitude * profile,
            lava: u < 0.7,
            level: 0.0,
            rough: 0.0,
            // The pool and the crater floor take no detail (no lava
            // spilling onto bumps), the rim it all again.
            calm: 1.0 - smoothstep(0.75, 1.0, u),
            fill: (0.0, 0.0),
        }
    }
}
