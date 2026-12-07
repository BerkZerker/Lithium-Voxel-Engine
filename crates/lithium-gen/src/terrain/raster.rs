//! Rasterising analytic shapes (tapered trunks, branches, noise-eroded
//! leaf ellipsoids, tiered cones, rocks) into one chunk's builder.
//!
//! Every test is made at voxel centres in world metres, so a shape gives
//! the same voxels whichever chunk rasterises it (ARCHITECTURE §8). Loops
//! cover only the voxels inside the chunk.

use std::ops::RangeInclusive;

use glam::{IVec3, Vec3, Vec4};

use crate::builder::ChunkBuilder;
use crate::hash::{hash3, unit, value2};

pub(crate) const LEAF_SALT: u32 = 0xA54F_F53A;
pub(crate) const CLUMP_SALT: u32 = 0x510E_527F;

/// Frequency (per metre) of the canopy edge erosion noise.
const EROSION_FREQ: f32 = 1.0 / 0.45;

/// A leaf ellipsoid: centre and radii (metres).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Blob {
    /// Centre.
    pub c: Vec3,
    /// Radii along x, y, z.
    pub r: Vec3,
}

/// A branch segment: a truncated cone from `a` (radius `ra`) to `b`
/// (radius `rb`), metres.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Limb {
    /// Start.
    pub a: Vec3,
    /// End.
    pub b: Vec3,
    /// Radius at `a`.
    pub ra: f32,
    /// Radius at `b`.
    pub rb: f32,
}

/// A conifer canopy: tiers of needles around a vertical axis, widest at
/// the bottom of each tier, narrowing to a point at the top.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Cone {
    /// Lowest needles (metres).
    pub y0: f32,
    /// Tip (metres).
    pub y1: f32,
    /// Radius of the lowest tier (metres).
    pub radius: f32,
    /// Number of tiers.
    pub tiers: f32,
}

impl Cone {
    /// Canopy radius at height `y` (before erosion), 0 outside.
    #[inline]
    pub fn radius_at(&self, y: f32) -> f32 {
        let t = (y - self.y0) / (self.y1 - self.y0);
        if !(0.0..=1.0).contains(&t) {
            return 0.0;
        }
        let saw = (t * self.tiers).fract();
        self.radius * (1.0 - t) * (1.0 - 0.42 * saw)
    }
}

/// How leaves are eroded at one LOD.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanopyErosion {
    /// Probability that a voxel in the outer shell is a hole.
    pub hole_p: f32,
    /// Probability that a 2x2x2 block of the shell is a hole (bigger gaps
    /// that still read at a distance).
    pub clump_p: f32,
    /// Thickness of the outer shell that gets holes (metres). Interiors
    /// stay solid so they pack into uniform bricks.
    pub shell: f32,
    /// Relative amplitude of the edge erosion (radius scaled by
    /// `1 +- erosion / 2` per column).
    pub erosion: f32,
    /// Added to every radius (metres): coarse levels inflate thin shapes
    /// so they stay visible (any-rule in spirit).
    pub inflate: f32,
}

impl CanopyErosion {
    /// The style for level `lod` with voxel size `vs` (metres).
    pub fn for_lod(lod: u8, vs: f32) -> Self {
        match lod {
            0 => Self {
                hole_p: 0.20,
                clump_p: 0.12,
                shell: 0.35,
                erosion: 0.30,
                inflate: 0.0,
            },
            1 => Self {
                hole_p: 0.08,
                clump_p: 0.06,
                shell: 0.35,
                erosion: 0.30,
                inflate: 0.25 * vs,
            },
            _ => Self {
                hole_p: 0.0,
                clump_p: 0.0,
                shell: 0.0,
                erosion: 0.30,
                inflate: 0.25 * vs,
            },
        }
    }

    /// Largest radius scale the erosion produces.
    #[inline]
    pub fn max_scale(&self) -> f32 {
        1.0 + 0.5 * self.erosion
    }
}

/// Largest erosion amplitude any [`CanopyErosion`] uses (for bounds).
pub const MAX_LEAF_SCALE: f32 = 1.15;

/// One chunk being rasterised.
pub struct Raster<'a> {
    /// The chunk's voxels.
    pub out: &'a mut ChunkBuilder,
    /// Global voxel of the chunk's min corner.
    pub base: IVec3,
    /// Voxel size (metres).
    pub vs: f32,
    /// The world seed.
    pub seed: u32,
}

impl Raster<'_> {
    /// Global voxel indices along `axis` whose centres lie in `[lo, hi]`
    /// metres, clipped to the chunk.
    #[inline]
    pub fn range(&self, lo: f32, hi: f32, axis: usize) -> RangeInclusive<i32> {
        let a = ((lo / self.vs - 0.5).ceil() as i32).max(self.base[axis]);
        let b = ((hi / self.vs - 0.5).floor() as i32).min(self.base[axis] + 63);
        a..=b
    }

    /// Centre (metres) of global voxel index `v`.
    #[inline]
    pub fn centre(&self, v: i32) -> f32 {
        (v as f32 + 0.5) * self.vs
    }

    /// Set global voxel `v` to `m` if it is air (and inside the chunk).
    #[inline]
    pub fn leaf(&mut self, v: IVec3, m: u8) {
        self.out.set_if_air(v - self.base, m);
    }

    /// Set global voxel `v` to `m` (if inside the chunk).
    #[inline]
    pub fn solid(&mut self, v: IVec3, m: u8) {
        self.out.set_clipped(v - self.base, m);
    }

    /// Whether a shell voxel is a hole under `style`.
    #[inline]
    fn is_hole(&self, v: IVec3, style: &CanopyErosion) -> bool {
        unit(hash3(self.seed ^ LEAF_SALT, v.x, v.y, v.z)) < style.hole_p
            || unit(hash3(self.seed ^ CLUMP_SALT, v.x >> 1, v.y >> 1, v.z >> 1)) < style.clump_p
    }

    /// A leaf ellipsoid with a noise-eroded edge (`noise` seeds the
    /// erosion), shell holes and spherical `voids` (xyz centre, w radius)
    /// cut out of its interior. Fills air only.
    pub fn blob(&mut self, blob: &Blob, m: u8, noise: u32, style: &CanopyErosion, voids: &[Vec4]) {
        let r = blob.r + Vec3::splat(style.inflate);
        let c = blob.c;
        let kmax = style.max_scale();
        let rmin = r.min_element();
        let mut gaps = [(0.0f32, 0.0f32); 4];
        for vz in self.range(c.z - r.z * kmax, c.z + r.z * kmax, 2) {
            let z = self.centre(vz);
            let dz = (z - c.z) / r.z;
            for vx in self.range(c.x - r.x * kmax, c.x + r.x * kmax, 0) {
                let x = self.centre(vx);
                let dx = (x - c.x) / r.x;
                let d2 = dx * dx + dz * dz;
                if d2 >= kmax * kmax {
                    continue;
                }
                let k =
                    1.0 + style.erosion * (0.5 - value2(noise, x * EROSION_FREQ, z * EROSION_FREQ));
                let rem = k * k - d2;
                if rem <= 0.0 {
                    continue;
                }
                let half = r.y * rem.sqrt();
                let mut n_gaps = 0;
                for v in voids.iter().take(gaps.len()) {
                    let q = v.w * v.w - (x - v.x) * (x - v.x) - (z - v.z) * (z - v.z);
                    if q > 0.0 {
                        let s = q.sqrt();
                        gaps[n_gaps] = (v.y - s, v.y + s);
                        n_gaps += 1;
                    }
                }
                for vy in self.range(c.y - half, c.y + half, 1) {
                    let y = self.centre(vy);
                    if gaps[..n_gaps].iter().any(|g| y > g.0 && y < g.1) {
                        continue;
                    }
                    let v = IVec3::new(vx, vy, vz);
                    if style.shell > 0.0 {
                        let dy = (y - c.y) / r.y;
                        let depth = (k - (d2 + dy * dy).sqrt()) * rmin;
                        if depth < style.shell && self.is_hole(v, style) {
                            continue;
                        }
                    }
                    self.leaf(v, m);
                }
            }
        }
    }

    /// A tiered conifer canopy around the vertical axis through `(ax, az)`.
    pub fn cone(
        &mut self,
        ax: f32,
        az: f32,
        cone: &Cone,
        m: u8,
        noise: u32,
        style: &CanopyErosion,
    ) {
        let kmax = style.max_scale();
        let rmax = cone.radius * kmax + style.inflate;
        let h = cone.y1 - cone.y0;
        for vz in self.range(az - rmax, az + rmax, 2) {
            let z = self.centre(vz);
            for vx in self.range(ax - rmax, ax + rmax, 0) {
                let x = self.centre(vx);
                let d = ((x - ax) * (x - ax) + (z - az) * (z - az)).sqrt();
                if d >= rmax {
                    continue;
                }
                let k =
                    1.0 + style.erosion * (0.5 - value2(noise, x * EROSION_FREQ, z * EROSION_FREQ));
                // The envelope radius * (1 - t) bounds every tier.
                let t_hi = 1.0 - (d - style.inflate) / (cone.radius * k);
                if t_hi <= 0.0 {
                    continue;
                }
                for vy in self.range(cone.y0, cone.y0 + h * t_hi, 1) {
                    let y = self.centre(vy);
                    let depth = cone.radius_at(y) * k + style.inflate - d;
                    if depth < 0.0 {
                        continue;
                    }
                    let v = IVec3::new(vx, vy, vz);
                    if depth < style.shell && self.is_hole(v, style) {
                        continue;
                    }
                    self.leaf(v, m);
                }
            }
        }
    }

    /// A branch (truncated cone between two points), overwriting.
    pub fn limb(&mut self, limb: &Limb, m: u8, inflate: f32) {
        let (a, b) = (limb.a, limb.b);
        let seg = b - a;
        let len2 = seg.length_squared().max(1e-8);
        let (ra, rb) = (limb.ra + inflate, limb.rb + inflate);
        let rmax = ra.max(rb);
        // March along the dominant axis; the cross-section in the other
        // two is within rmax * sqrt(3) of the axis point.
        let s = seg.abs();
        let ax = if s.x >= s.y && s.x >= s.z {
            0
        } else if s.y >= s.z {
            1
        } else {
            2
        };
        let (o1, o2) = ((ax + 1) % 3, (ax + 2) % 3);
        let lo = a.min(b) - rmax;
        let hi = a.max(b) + rmax;
        let spread = rmax * 1.75 + self.vs;
        for va in self.range(lo[ax], hi[ax], ax) {
            let ca = self.centre(va);
            let t = if s[ax] > 1e-6 {
                ((ca - a[ax]) / seg[ax]).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let p = a + seg * t;
            for v1 in self.range(p[o1] - spread, p[o1] + spread, o1) {
                for v2 in self.range(p[o2] - spread, p[o2] + spread, o2) {
                    let mut v = IVec3::ZERO;
                    v[ax] = va;
                    v[o1] = v1;
                    v[o2] = v2;
                    let q = (v.as_vec3() + 0.5) * self.vs;
                    let tq = ((q - a).dot(seg) / len2).clamp(0.0, 1.0);
                    let r = ra + (rb - ra) * tq;
                    if q.distance_squared(a + seg * tq) <= r * r {
                        self.solid(v, m);
                    }
                }
            }
        }
    }

    /// A vertical trunk from `base` up `height` metres, radius `r0` at the
    /// bottom tapering linearly to `r1` at the top, with a root flare.
    /// Overwrites leaves and grass.
    pub fn trunk(&mut self, base: Vec3, height: f32, r0: f32, r1: f32, m: u8, inflate: f32) {
        let flare = |y: f32| (0.7 - (y - base.y)).max(0.0) * 0.35;
        let rmax = r0 + flare(base.y - 0.6) + inflate;
        for vz in self.range(base.z - rmax, base.z + rmax, 2) {
            let dz = self.centre(vz) - base.z;
            for vy in self.range(base.y - 0.6, base.y + height, 1) {
                let y = self.centre(vy);
                let t = ((y - base.y) / height).clamp(0.0, 1.0);
                let r = r0 + (r1 - r0) * t + flare(y) + inflate;
                for vx in self.range(base.x - rmax, base.x + rmax, 0) {
                    let dx = self.centre(vx) - base.x;
                    if dx * dx + dz * dz <= r * r {
                        self.solid(IVec3::new(vx, vy, vz), m);
                    }
                }
            }
        }
    }
}
