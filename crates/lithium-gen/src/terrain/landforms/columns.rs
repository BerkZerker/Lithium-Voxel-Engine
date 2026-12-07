//! Basalt column fields (the giant's causeway): the ground in patches
//! stands in hexagonal columns of jittered height, flat-topped (each
//! column's height is a function of its cell alone).

use super::{Landform, Landforms, Shape, smoothstep};
use crate::hash::{hash2, unit};
use crate::math::noise::{Octaves, fbm2};

/// `sqrt(3)`.
const SQRT3: f32 = 1.732_050_8;

/// The hexagon of side `size` holding `(x, z)`: its axial coordinates
/// and centre (cube rounding).
fn hex_cell(x: f32, z: f32, size: f32) -> ((i32, i32), (f32, f32)) {
    let q = (SQRT3 / 3.0 * x - z / 3.0) / size;
    let r = (2.0 / 3.0 * z) / size;
    let s = -q - r;
    let (mut rq, mut rr, rs) = (q.round(), r.round(), s.round());
    let (dq, dr, ds) = ((rq - q).abs(), (rr - r).abs(), (rs - s).abs());
    if dq > dr && dq > ds {
        rq = -rr - rs;
    } else if dr > ds {
        rr = -rq - rs;
    }
    let cx = size * SQRT3 * (rq + rr / 2.0);
    let cz = size * 1.5 * rr;
    ((rq as i32, rr as i32), (cx, cz))
}

impl Landforms {
    /// The column field at `(x, z)` with the biome weighing `weight`:
    /// columns of side `size` decimetres, `amplitude` tall at most, in
    /// patches covering `share` of the biome (a fBm of `wavelength`,
    /// read at each column's centre so a top is flat), the ground under
    /// a patch levelled by `flatten`.
    pub(super) fn columns(&self, l: &Landform, x: f32, z: f32, weight: f32) -> Shape {
        let inside = smoothstep(0.7, 0.8, weight);
        if inside <= 0.0 {
            return Shape::default();
        }
        let side = (l.size / 10.0).max(0.5);
        let ((q, r), (cx, cz)) = hex_cell(x, z, side);
        let k = l.inv_wavelength;
        let p = fbm2(self.seed ^ 0xB5, cx * k, cz * k, Octaves::new(2));
        let level = 0.25 - 0.5 * l.share;
        let patch = smoothstep(level, level + 0.08, p);
        if patch <= 0.0 {
            return Shape::default();
        }
        // Taller towards a patch's heart, each column its own jitter, on
        // ground levelled under the patch so the tops are flat.
        let u = unit(hash2(self.seed ^ 0xB6, q, r));
        Shape {
            offset: inside * l.amplitude * patch * (0.35 + 0.65 * u),
            lava: false,
            level: inside * patch * l.flatten,
            rough: 0.0,
            calm: 0.0,
            fill: (0.0, 0.0),
        }
    }
}
