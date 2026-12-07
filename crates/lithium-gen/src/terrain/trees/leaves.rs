//! Leaves as voxels: flat leaf plates one
//! voxel thick with a species' outline, round clumps of single voxels
//! with dithered edges, and one-voxel twigs.
//!
//! A plate is a rectangle in its own axes (`a` along the leaf from the
//! stem, `b` across, normal `a x b`); a voxel belongs to it when its
//! centre lies within half a voxel of the plane, measured along the
//! normal's dominant axis (so the plate has no holes seen from any side),
//! and inside the outline, a 32 x 32 bitmap per shape ([`LeafMask`]) made
//! once per stage. Every test is at voxel centres in metres, so chunks
//! agree at their borders.

use glam::{IVec3, Vec3};

use super::species::LeafShape;
use crate::hash::{hash3, unit};
use crate::terrain::field::smoothstep;
use crate::terrain::raster::Raster;

/// Bitmap side of a [`LeafMask`].
const MASK: usize = 32;

/// Salt of the clumps' dithered edges.
pub(crate) const CLUMP_DITHER_SALT: u32 = 0x8F1B_BCDC;

/// A leaf outline: row `i` is the stretch `u` from the stem (-1) to the
/// tip (1), bit `j` the stretch `v` across (-1 to 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeafMask {
    rows: [u32; MASK],
}

impl LeafMask {
    /// The outline of `shape` (a clump's is a disc).
    pub fn of(shape: LeafShape) -> Self {
        let mut rows = [0u32; MASK];
        for (i, row) in rows.iter_mut().enumerate() {
            for j in 0..MASK {
                let u = (i as f32 + 0.5) / MASK as f32 * 2.0 - 1.0;
                let v = (j as f32 + 0.5) / MASK as f32 * 2.0 - 1.0;
                if inside(shape, u, v) {
                    *row |= 1 << j;
                }
            }
        }
        Self { rows }
    }

    /// Whether `(u, v)` (each in `[-1, 1]`) is inside the outline.
    #[inline]
    pub fn test(&self, u: f32, v: f32) -> bool {
        let i = (((u + 1.0) * 0.5 * MASK as f32) as i32).clamp(0, MASK as i32 - 1);
        let j = (((v + 1.0) * 0.5 * MASK as f32) as i32).clamp(0, MASK as i32 - 1);
        self.rows[i as usize] >> j & 1 != 0
    }

    /// The share of the bitmap inside the outline.
    pub fn coverage(&self) -> f32 {
        self.rows.iter().map(|r| r.count_ones()).sum::<u32>() as f32 / (MASK * MASK) as f32
    }
}

/// The outline test behind [`LeafMask::of`] (`u` along from the stem,
/// `v` across).
fn inside(shape: LeafShape, u: f32, v: f32) -> bool {
    let lens = |w: f32| v.abs() < w;
    let ellipse = (1.0 - u * u).max(0.0).sqrt();
    match shape {
        LeafShape::Round => lens(ellipse * (1.0 - 0.3 * u.max(0.0) * u.max(0.0))),
        LeafShape::Long => lens(0.34 * ellipse),
        LeafShape::Oak => {
            // Three rounded lobes a side, narrowing to the stem.
            let lobes = 0.7 + 0.3 * crate::math::cos(3.0 * std::f32::consts::PI * (u + 1.0));
            lens(0.8 * ellipse * lobes * (0.35 + 0.65 * smoothstep(-1.0, -0.4, u)))
        }
        LeafShape::Maple5 => {
            // Five pointed lobes fanning from the stem's end.
            let (du, dv) = (u + 0.55, v);
            let r = (du * du + dv * dv).sqrt();
            let a = crate::math::atan2(dv, du);
            if a.abs() > 1.75 {
                return r < 0.25;
            }
            let lobe = [0.0f32, 0.78, -0.78, 1.45, -1.45]
                .iter()
                .zip([1.5f32, 1.2, 1.2, 0.8, 0.8])
                .map(|(c, len)| len * (1.0 - (a - c).abs() / 0.36).max(0.0))
                .fold(0.0f32, f32::max);
            r < 0.35 + lobe
        }
        LeafShape::Needles => {
            // A rib with rows of needles, shorter towards the tip.
            let row = ((u + 1.0) * 4.0).fract();
            lens(0.08) || (row < 0.4 && lens(0.95 - 0.45 * (u + 1.0) * 0.5))
        }
        LeafShape::Clump => u * u + v * v < 1.0,
        LeafShape::Frond => {
            // A rib with paired leaflets slanting to the tip, shorter
            // towards both ends.
            let along = (u + 1.0) * 0.5;
            let row = (along * 9.0 + 0.6 * v.abs()).fract();
            let reach = 0.95
                * (1.0 - (2.0 * along - 1.0) * (2.0 * along - 1.0))
                    .max(0.0)
                    .sqrt();
            lens(0.07) || (row < 0.45 && lens(0.15 + 0.85 * reach))
        }
    }
}

/// One leaf plate or clump.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Leaf {
    /// Centre, metres.
    pub c: Vec3,
    /// Unit axis along the leaf, stem to tip.
    pub a: Vec3,
    /// Unit axis across.
    pub b: Vec3,
    /// Half its length, metres (a clump's radius).
    pub half: f32,
    /// Half its width, metres.
    pub half_width: f32,
    /// Material.
    pub material: u8,
}

impl Leaf {
    /// Bounds (metres), padded by `pad`.
    pub fn aabb(&self, pad: f32) -> (Vec3, Vec3) {
        let e = self.a.abs() * self.half + self.b.abs() * self.half_width + Vec3::splat(pad);
        (self.c - e, self.c + e)
    }
}

impl Raster<'_> {
    /// A leaf plate with outline `mask`, one voxel (of this level) thick,
    /// grown by `inflate` metres all round. Fills air only.
    pub fn plate(&mut self, leaf: &Leaf, mask: &LeafMask, inflate: f32) {
        let (a, b) = (leaf.a, leaf.b);
        let n = a.cross(b);
        let (la, lb) = (leaf.half + inflate, leaf.half_width + inflate);
        let an = n.abs();
        let k = if an.x >= an.y && an.x >= an.z {
            0
        } else if an.y >= an.z {
            1
        } else {
            2
        };
        let (i, j) = ((k + 1) % 3, (k + 2) % 3);
        // Half the plate's extent along the dominant axis: half a voxel
        // measured along it.
        let t = 0.5 * self.vs / an[k].max(1e-3);
        let e = a.abs() * la + b.abs() * lb;
        let (lo, hi) = (leaf.c - e, leaf.c + e);
        for vi in self.range(lo[i], hi[i], i) {
            let pi = self.centre(vi);
            for vj in self.range(lo[j], hi[j], j) {
                let pj = self.centre(vj);
                let pk = leaf.c[k] - (n[i] * (pi - leaf.c[i]) + n[j] * (pj - leaf.c[j])) / n[k];
                for vk in self.range(pk - t, pk + t, k) {
                    let mut v = IVec3::ZERO;
                    v[i] = vi;
                    v[j] = vj;
                    v[k] = vk;
                    let d = (v.as_vec3() + 0.5) * self.vs - leaf.c;
                    let (u, w) = (d.dot(a) / la, d.dot(b) / lb);
                    if u.abs() <= 1.0 && w.abs() <= 1.0 && mask.test(u, w) {
                        self.leaf(v, leaf.material);
                    }
                }
            }
        }
    }

    /// A round clump of single voxels around the leaf's centre, radius
    /// `leaf.half + inflate`: solid in its core, its edge dithered (each
    /// voxel kept by a hash with a chance falling to a quarter at the
    /// rim) so sky shows through. Fills air only.
    pub fn clump(&mut self, leaf: &Leaf, inflate: f32, dither: bool) {
        let r = leaf.half + inflate;
        let c = leaf.c;
        for vz in self.range(c.z - r, c.z + r, 2) {
            let dz = self.centre(vz) - c.z;
            for vy in self.range(c.y - r, c.y + r, 1) {
                let dy = self.centre(vy) - c.y;
                for vx in self.range(c.x - r, c.x + r, 0) {
                    let dx = self.centre(vx) - c.x;
                    let d = (dx * dx + dy * dy + dz * dz).sqrt() / r;
                    if d >= 1.0 {
                        continue;
                    }
                    if dither {
                        let keep = 1.0 - 0.75 * smoothstep(0.55, 1.0, d);
                        if unit(hash3(self.seed ^ CLUMP_DITHER_SALT, vx, vy, vz)) >= keep {
                            continue;
                        }
                    }
                    self.leaf(IVec3::new(vx, vy, vz), leaf.material);
                }
            }
        }
    }

    /// A strand of single voxels hanging `len` metres from `top`, swaying
    /// a voxel aside by a hash every few voxels. Fills air only.
    pub fn strand(&mut self, top: Vec3, len: f32, m: u8) {
        let v0 = (top / self.vs).floor().as_ivec3();
        let n = (len / self.vs).ceil() as i32;
        let h = hash3(self.seed ^ CLUMP_DITHER_SALT, v0.x, v0.y, v0.z);
        let mut x = v0.x;
        for k in 0..n {
            if k % 5 == 4 {
                x += ((h >> (k as u32 % 24)) & 1) as i32 * 2 - 1;
                x = x.clamp(v0.x - 1, v0.x + 1);
            }
            self.leaf(IVec3::new(x, v0.y - k, v0.z), m);
        }
    }

    /// A mushroom cap: half an ellipsoid, white spots dithered over its
    /// top shell, gills on its flat underside. Overwrites.
    pub fn dome(&mut self, d: &super::Dome) {
        let (r, h) = (d.r, d.h);
        for vz in self.range(d.c.z - r, d.c.z + r, 2) {
            let dz = (self.centre(vz) - d.c.z) / r;
            for vx in self.range(d.c.x - r, d.c.x + r, 0) {
                let dx = (self.centre(vx) - d.c.x) / r;
                let q = dx * dx + dz * dz;
                if q >= 1.0 {
                    continue;
                }
                // The underside rises from the rim towards the stem.
                let under = d.c.y + 0.25 * h * (1.0 - q);
                let top = d.c.y + h * (1.0 - q).sqrt();
                for vy in self.range(under - self.vs, top, 1) {
                    let y = self.centre(vy);
                    let v = IVec3::new(vx, vy, vz);
                    let m = if y < under + self.vs {
                        d.gills
                    } else if y > top - 1.5 * self.vs
                        && unit(hash3(
                            self.seed ^ CLUMP_DITHER_SALT,
                            (self.centre(vx) * 2.5).floor() as i32,
                            (y * 2.5).floor() as i32,
                            (self.centre(vz) * 2.5).floor() as i32,
                        )) < 0.18
                    {
                        d.spots
                    } else {
                        d.cap
                    };
                    self.solid(v, m);
                }
            }
        }
    }

    /// A line of single voxels from `a` to `b` (a twig), one per step
    /// along the dominant axis (26-connected). Overwrites.
    pub fn line(&mut self, a: Vec3, b: Vec3, m: u8) {
        let d = b - a;
        let steps = (d.abs().max_element() / self.vs).ceil().max(1.0) as i32;
        for s in 0..=steps {
            let p = a + d * (s as f32 / steps as f32);
            let v = (p / self.vs).floor().as_ivec3();
            self.solid(v, m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_cover_sensible_shares() {
        for (shape, lo, hi) in [
            (LeafShape::Round, 0.55, 0.8),
            (LeafShape::Oak, 0.3, 0.6),
            (LeafShape::Maple5, 0.25, 0.6),
            (LeafShape::Long, 0.15, 0.35),
            (LeafShape::Needles, 0.15, 0.45),
            (LeafShape::Clump, 0.7, 0.85),
            (LeafShape::Frond, 0.25, 0.55),
        ] {
            let c = LeafMask::of(shape).coverage();
            assert!((lo..hi).contains(&c), "{shape:?}: {c}");
        }
        // The maple's tip lobe reaches the tip, its stem end is narrow.
        let m = LeafMask::of(LeafShape::Maple5);
        assert!(m.test(0.9, 0.0));
        assert!(!m.test(-0.95, 0.9));
    }
}
