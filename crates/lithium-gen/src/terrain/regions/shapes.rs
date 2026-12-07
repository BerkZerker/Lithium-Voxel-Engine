//! The region landforms' shapes (generation-math §3c): each a height
//! from 0 to its amplitude on the layer's shared two-level warp.

use super::{RegionInput, Regions};
use crate::hash::{next, unit};
use crate::math::noise::{Octaves, fbm2, gradient2, ridged2, worley_point};
use crate::terrain::field::smoothstep;
use crate::terrain::landforms::{Landform, LandformKind, mesa_steps};

/// How hard the fBm landforms' noise (scaled to unit spread) is clipped:
/// one spread is 60 % of the way from the middle to the crest, two 75 %.
const CONTRAST: f32 = 1.5;

/// A rational soft clip of `n` to `(-1, 1)`: about `k n` near 0, exact
/// IEEE arithmetic (no transcendental), so every platform agrees.
#[inline]
pub(super) fn soft(n: f32, k: f32) -> f32 {
    let v = n * k;
    v / (1.0 + v.abs())
}

/// Eight unit directions (axes and diagonals) for a hashed elongation.
const DIRS: [(f32, f32); 8] = [
    (1.0, 0.0),
    (0.707_106_77, 0.707_106_77),
    (0.0, 1.0),
    (-0.707_106_77, 0.707_106_77),
    (-1.0, 0.0),
    (-0.707_106_77, -0.707_106_77),
    (0.0, -1.0),
    (0.707_106_77, -0.707_106_77),
];

impl Regions {
    /// The shared shape warp at `(x, z)`: a displacement of unit scale
    /// (spread about 0.2, as a two-octave fBm's), the second level a
    /// third of the first at a quarter of its wavelength; each landform
    /// scales it by its `warp_cm`.
    fn shape_warp(&self, x: f32, z: f32) -> (f32, f32) {
        let s = self.seed;
        let (ux, uz) = (x * self.inv_shape_warp, z * self.inv_shape_warp);
        let (vx, vz) = (ux * 3.7, uz * 3.7);
        (
            0.6 * gradient2(s ^ 0x21, ux, uz) + 0.2 * gradient2(s ^ 0x23, vx, vz),
            0.6 * gradient2(s ^ 0x22, ux, uz) + 0.2 * gradient2(s ^ 0x24, vx, vz),
        )
    }

    /// Landform `i`'s height at `(x, z)`: 0 to its amplitude. `warp`
    /// holds the shared warp once a landform needed it.
    pub(super) fn shape(
        &self,
        i: u32,
        l: &Landform,
        input: RegionInput,
        warp: &mut Option<(f32, f32)>,
        x: f32,
        z: f32,
    ) -> f32 {
        let s = self.seed ^ (i + 1).wrapping_mul(0x9E37_79B9);
        let k = l.inv_wavelength;
        if l.kind == LandformKind::Mesas {
            return l.amplitude * mesa_steps(s, l, x * k, z * k);
        }
        let (dx, dz) = *warp.get_or_insert_with(|| self.shape_warp(x, z));
        let (rx, rz) = (x + l.warp * dx, z + l.warp * dz);
        // The amplitude swings between its bounds over four wavelengths
        // (the foothills' by the mountains instead).
        let swing = if l.kind == LandformKind::Foothills {
            smoothstep(0.0, 0.5, input.foothill)
        } else {
            smoothstep(-0.25, 0.25, gradient2(s ^ 0x25, x * k * 0.25, z * k * 0.25))
        };
        let a = l.amplitude_min + (l.amplitude - l.amplitude_min) * swing;
        let (px, pz) = (rx * k, rz * k);
        match l.kind {
            LandformKind::Plains | LandformKind::Rolling => {
                let n = fbm2(s, px, pz, l.octaves) * l.inv_spread;
                a * 0.5 * (1.0 + soft(n, CONTRAST))
            }
            LandformKind::Downs => {
                // A ridge sheared along a hashed direction: one gentle
                // back, one steeper scarp.
                let (ex, ez) = DIRS[(s >> 5) as usize & 7];
                let r0 = ridged2(s ^ 0x26, px, pz, Octaves::new(2));
                let r = ridged2(s, px + 0.35 * ex * r0, pz + 0.35 * ez * r0, l.octaves);
                a * (r / 0.75).min(1.2)
            }
            LandformKind::Foothills => {
                let r = ridged2(s, px, pz, l.octaves);
                a * (r / 0.75).min(1.2)
            }
            LandformKind::Knolls => a * knolls(s, l, px, pz),
            _ => 0.0,
        }
    }
}

/// Knolls at cell coordinates `(px, pz)` (one cell per wavelength): a
/// hashed share of the cells holds a dome, elongated along a hashed
/// direction, on a faint swell with a rough skin. 0 to about 1.
fn knolls(s: u32, l: &Landform, px: f32, pz: f32) -> f32 {
    let (cx, cz) = (px.floor() as i32, pz.floor() as i32);
    let mut dome = 0.0f32;
    for k in -1..=1 {
        for i in -1..=1 {
            let (sx, sz, h) = worley_point(s ^ 0x31, cx + i, cz + k, 0.6);
            if unit(h) >= l.share {
                continue;
            }
            let h2 = next(h);
            let (dx, dz) = DIRS[h2 as usize & 7];
            let r = (l.size / l.wavelength).max(0.05) * (0.6 + 0.4 * unit(next(h2)));
            let (ox, oz) = (px - sx, pz - sz);
            let along = (ox * dx + oz * dz) / 1.6;
            let across = -ox * dz + oz * dx;
            let d2 = (along * along + across * across) / (r * r);
            if d2 < 1.0 {
                let t = 1.0 - d2;
                dome = dome.max(t * t * (0.6 + 0.4 * unit(h2 >> 8)));
            }
        }
    }
    let swell = 0.5 * (1.0 + soft(fbm2(s ^ 0x32, px * 0.3, pz * 0.3, Octaves::new(3)), 2.5));
    let skin = fbm2(s ^ 0x33, px * 3.0, pz * 3.0, Octaves::new(3));
    dome * (1.0 + 0.15 * skin) + 0.12 * swell
}
