//! Karst towers (mogotes): round steep-sided limestone towers on a
//! levelled wet plain. One candidate per cell of the landform's
//! `wavelength_m`, present by its `share_permille`, standing only where
//! its centre lies in the landform's biome (like a volcano's cone, so a
//! tower is never cut by a biome border).

use super::{Landform, Landforms, Shape};
use crate::hash::{hash2, next, unit, value2};
use crate::math::noise::gradient2;

/// How far a tower's outline strays from a circle, a share of its
/// radius.
const WOBBLE: f32 = 0.18;
/// Depth of the grooves down a tower's flank, metres.
const FLUTE: f32 = 0.7;

impl Landforms {
    /// The tower of the cell holding `(x, z)`, if its centre lies in
    /// biome `b` and reaches `(x, z)`: `H (1 - q^4)^0.375` of the
    /// distance `q` over the wobbled radius, near vertical at its foot,
    /// a rounded top. Radius `size` metres times 0.45-1, height
    /// `amplitude` times 0.45-1.
    pub(super) fn tower(&self, l: &Landform, b: u8, x: f32, z: f32) -> Shape {
        let cell = l.wavelength;
        let r_max = l.size.max(4.0);
        let (cx, cz) = ((x / cell).floor() as i32, (z / cell).floor() as i32);
        let hh = hash2(self.seed ^ 0xA1, cx, cz);
        if unit(hh) >= l.share {
            return Shape::default();
        }
        let (h1, h2) = (next(hh), next(next(hh)));
        let (h3, h4) = (next(h2), next(next(h2)));
        let r = r_max * (0.45 + 0.55 * unit(h1));
        let height = l.amplitude * (0.45 + 0.55 * unit(h4));
        let m = r * (1.0 + WOBBLE) + FLUTE;
        let span = (cell - 2.0 * m).max(0.0);
        let c = (
            cx as f32 * cell + m + span * unit(h2),
            cz as f32 * cell + m + span * unit(h3),
        );
        let (dx, dz) = (x - c.0, z - c.1);
        let d2 = dx * dx + dz * dz;
        if d2 >= m * m {
            return Shape::default();
        }
        // The site's biome at the land's smoothed level there (memoised
        // lattice heights: a pure function of the cell).
        let (level, _) = self.level(&self.relief, c.0, c.1);
        if self
            .table
            .mix(&self.table.climate(c.0, c.1, level, self.sea))
            .a
            != b
        {
            return Shape::default();
        }
        let d = d2.sqrt();
        let (ux, uz) = if d > 1e-4 {
            (dx / d, dz / d)
        } else {
            (1.0, 0.0)
        };
        let w = 2.0 * value2(hh, 1.3 * ux + 5.0, 1.3 * uz + 5.0) - 1.0;
        let flute = FLUTE * gradient2(self.seed ^ 0xA2, x * 0.3, z * 0.3);
        let q = (d + flute) / (r * (1.0 + WOBBLE * w));
        if q >= 1.0 {
            return Shape::default();
        }
        // t^0.375 by square roots (exact in IEEE); q^4 keeps the flanks
        // steep and the top round.
        let q2 = q * q;
        let t = 1.0 - q2 * q2;
        let t4 = t.sqrt().sqrt();
        Shape {
            offset: height * t4 * t4.sqrt(),
            lava: false,
            level: 0.0,
            rough: 0.0,
            calm: 0.0,
            fill: (0.0, 0.0),
        }
    }
}
