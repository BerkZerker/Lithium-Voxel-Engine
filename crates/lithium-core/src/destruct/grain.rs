//! Grain for wood (`destruction-math.md` §3, "Grain"): a voxel whose
//! structure byte stores a grain axis (placed planks, grown wood) uses
//! it; every other grained voxel takes its brick's inferred axis, the
//! principal axis of the unstored grained voxels around the brick,
//! snapped to one of 13 axes and estimated per event from the voxels
//! themselves (trunks come out vertical, limbs and logs along their
//! length). Phase.

use glam::{DVec3, IVec3};

use super::region::Region;
use crate::attr::StructureByte;
use crate::consts::{BRICK_VOXELS, brick_coord};

/// The 13 grain axes (unnormalised), in tie-break order.
pub(crate) const AXES: [IVec3; 13] = [
    IVec3::new(1, 0, 0),
    IVec3::new(0, 1, 0),
    IVec3::new(0, 0, 1),
    IVec3::new(1, 1, 0),
    IVec3::new(1, -1, 0),
    IVec3::new(1, 0, 1),
    IVec3::new(1, 0, -1),
    IVec3::new(0, 1, 1),
    IVec3::new(0, 1, -1),
    IVec3::new(1, 1, 1),
    IVec3::new(1, 1, -1),
    IVec3::new(1, -1, 1),
    IVec3::new(1, -1, -1),
];
/// Index of the vertical axis (the fallback when no axis dominates).
pub(super) const VERTICAL: u8 = 1;
/// Not computed yet.
const UNKNOWN: u8 = u8::MAX;

/// Position moments of the grained voxels of one brick (local voxel
/// coordinates, exact integers).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Moments {
    n: i64,
    s: [i64; 3],
    /// xx, yy, zz, xy, xz, yz.
    ss: [i64; 6],
}

impl Moments {
    fn add(&mut self, o: &Moments) {
        self.n += o.n;
        for i in 0..3 {
            self.s[i] += o.s[i];
        }
        for i in 0..6 {
            self.ss[i] += o.ss[i];
        }
    }
}

/// Per-event cache of brick moments and axes.
#[derive(Debug, Default)]
pub(crate) struct GrainCache {
    moments: Vec<Option<Moments>>,
    axis: Vec<u8>,
}

impl GrainCache {
    /// Forget everything and size for `slots` bricks.
    pub(crate) fn reset(&mut self, slots: usize) {
        self.moments.clear();
        self.moments.resize(slots, None);
        self.axis.clear();
        self.axis.resize(slots, UNKNOWN);
    }

    fn moments(&mut self, region: &Region, slot: usize, grained: &[bool; 256]) -> Moments {
        if let Some(m) = self.moments[slot] {
            return m;
        }
        let mut m = Moments::default();
        let base = region.slot_coord(slot) * 8;
        let stored = region.structure_page(slot);
        for i in 0..BRICK_VOXELS {
            if inferred(grained, region.material_at(slot, i), stored, i) {
                let p = (base + brick_coord(i).as_ivec3()).as_i64vec3();
                m.n += 1;
                m.s[0] += p.x;
                m.s[1] += p.y;
                m.s[2] += p.z;
                m.ss[0] += p.x * p.x;
                m.ss[1] += p.y * p.y;
                m.ss[2] += p.z * p.z;
                m.ss[3] += p.x * p.y;
                m.ss[4] += p.x * p.z;
                m.ss[5] += p.y * p.z;
            }
        }
        self.moments[slot] = Some(m);
        m
    }

    /// The inferred grain axis index (into [`AXES`]) of `slot`, from the
    /// unstored grained voxels of its 3x3x3 brick neighbourhood (clipped
    /// to the region).
    pub(crate) fn axis(&mut self, region: &Region, slot: usize, grained: &[bool; 256]) -> u8 {
        if self.axis[slot] != UNKNOWN {
            return self.axis[slot];
        }
        let c = region.slot_coord(slot);
        let mut total = Moments::default();
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let b = c + IVec3::new(dx, dy, dz);
                    if b.cmpge(IVec3::ZERO).all() && b.cmplt(region.dims).all() {
                        let m = self.moments(region, region.slot_of(b), grained);
                        total.add(&m);
                    }
                }
            }
        }
        let a = principal_axis(&total);
        self.axis[slot] = a;
        a
    }
}

/// Whether voxel `i` of material `material` (structure page `stored`)
/// takes the inferred axis: a grained material without a stored axis.
/// Voxels with a stored axis stay out of the inference, so placed planks
/// do not bend the axis of a trunk beside them.
#[inline]
pub(crate) fn inferred(
    grained: &[bool; 256],
    material: u8,
    stored: Option<&[u8; BRICK_VOXELS]>,
    i: usize,
) -> bool {
    grained[material as usize] && stored.is_none_or(|p| stored_axis(p[i]).is_none())
}

/// The axis index (into [`AXES`]) a structure byte stores, if any.
#[inline]
pub(crate) fn stored_axis(byte: u8) -> Option<u8> {
    let g = StructureByte(byte).grain();
    (1..=StructureByte::GRAIN_AXES).contains(&g).then(|| g - 1)
}

/// The grain axis of voxel `vi` of `slot`: its stored axis, else
/// `brick_axis` (the brick's inferred one).
#[inline]
pub(crate) fn voxel_axis(region: &Region, slot: usize, vi: usize, brick_axis: u8) -> u8 {
    stored_axis(region.structure_at(slot, vi).0).unwrap_or(brick_axis)
}

/// `C v` for the symmetric matrix `c` = (xx, yy, zz, xy, xz, yz).
fn mul(c: &[f64; 6], v: DVec3) -> DVec3 {
    DVec3::new(
        c[0] * v.x + c[3] * v.y + c[4] * v.z,
        c[3] * v.x + c[1] * v.y + c[5] * v.z,
        c[4] * v.x + c[5] * v.y + c[2] * v.z,
    )
}

/// Eight power iterations from `v` on `c`; `None` if the iterate
/// vanishes.
fn power(c: &[f64; 6], mut v: DVec3) -> Option<DVec3> {
    for _ in 0..8 {
        let w = mul(c, v);
        let l = w.length();
        if l.is_nan() || l <= 1e-12 {
            return None;
        }
        v = w / l;
    }
    Some(v)
}

/// The snapped principal axis of the voxel positions in `m`. Fixed
/// operation order in `f64` (no fused multiply-add), so every platform
/// snaps the same way.
fn principal_axis(m: &Moments) -> u8 {
    if m.n < 2 {
        return VERTICAL;
    }
    let n = m.n as f64;
    let mean = DVec3::new(m.s[0] as f64, m.s[1] as f64, m.s[2] as f64) / n;
    let c = [
        m.ss[0] as f64 / n - mean.x * mean.x,
        m.ss[1] as f64 / n - mean.y * mean.y,
        m.ss[2] as f64 / n - mean.z * mean.z,
        m.ss[3] as f64 / n - mean.x * mean.y,
        m.ss[4] as f64 / n - mean.x * mean.z,
        m.ss[5] as f64 / n - mean.y * mean.z,
    ];
    // Not (0, 1, 0): an axis-aligned log has a diagonal tensor for which
    // (0, 1, 0) is already an eigenvector.
    let Some(v) = power(&c, DVec3::new(0.3, 1.0, 0.2).normalize()) else {
        return VERTICAL;
    };
    let l1 = v.dot(mul(&c, v));
    // Second eigenvalue: deflate and iterate from a vector across `v`.
    let d = [
        c[0] - l1 * v.x * v.x,
        c[1] - l1 * v.y * v.y,
        c[2] - l1 * v.z * v.z,
        c[3] - l1 * v.x * v.y,
        c[4] - l1 * v.x * v.z,
        c[5] - l1 * v.y * v.z,
    ];
    let start = if v.x.abs() < 0.9 { DVec3::X } else { DVec3::Z };
    let u0 = start - v * start.dot(v);
    let l2 = power(&d, u0.normalize()).map_or(0.0, |u| u.dot(mul(&d, u)));
    if l1 < 1.5 * l2 {
        return VERTICAL;
    }
    snap(v)
}

/// The index of the axis in [`AXES`] most parallel to `v` (ties to the
/// lowest index).
pub(super) fn snap(v: DVec3) -> u8 {
    let mut best = (0u8, -1.0f64);
    for (k, a) in AXES.iter().enumerate() {
        let d = v.dot(a.as_dvec3().normalize()).abs();
        if d > best.1 {
            best = (k as u8, d);
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(dir: IVec3, len: i32) -> Moments {
        let mut m = Moments::default();
        for t in 0..len {
            for (ox, oy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = (dir * t + IVec3::new(ox, oy, 0) + IVec3::splat(40)).as_i64vec3();
                m.n += 1;
                m.s[0] += p.x;
                m.s[1] += p.y;
                m.s[2] += p.z;
                m.ss[0] += p.x * p.x;
                m.ss[1] += p.y * p.y;
                m.ss[2] += p.z * p.z;
                m.ss[3] += p.x * p.y;
                m.ss[4] += p.x * p.z;
                m.ss[5] += p.y * p.z;
            }
        }
        m
    }

    #[test]
    fn logs_and_trunks_snap_to_their_axis() {
        assert_eq!(principal_axis(&line(IVec3::X, 30)), 0);
        assert_eq!(principal_axis(&line(IVec3::Y, 30)), 1);
        assert_eq!(principal_axis(&line(IVec3::Z, 30)), 2);
        assert_eq!(principal_axis(&line(IVec3::new(1, 1, 0), 20)), 3);
        assert_eq!(principal_axis(&line(IVec3::new(1, -1, 1), 20)), 11);
        // A blob (no dominant axis) falls back to vertical.
        let mut blob = Moments::default();
        for z in 0..6 {
            for y in 0..6 {
                for x in 0..6 {
                    let p = glam::I64Vec3::new(x, y, z);
                    blob.n += 1;
                    blob.s[0] += p.x;
                    blob.s[1] += p.y;
                    blob.s[2] += p.z;
                    blob.ss[0] += p.x * p.x;
                    blob.ss[1] += p.y * p.y;
                    blob.ss[2] += p.z * p.z;
                    blob.ss[3] += p.x * p.y;
                    blob.ss[4] += p.x * p.z;
                    blob.ss[5] += p.y * p.z;
                }
            }
        }
        assert_eq!(principal_axis(&blob), VERTICAL);
        assert_eq!(principal_axis(&Moments::default()), VERTICAL);
    }
}
