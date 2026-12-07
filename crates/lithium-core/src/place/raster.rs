//! Rotated voxelisation: the
//! world voxels whose centres lie inside a placement's turned local box,
//! each with its centre in the pattern frame. Membership is decided by
//! the integer rotation ([`super::rotate::Yaw`]) alone; floats only
//! narrow the columns visited and are padded by a voxel on every side,
//! so they never change the result.

use glam::{DVec2, I64Vec3, IVec3};

use super::PlacePose;
use super::pattern::LocalBox;
use super::rotate::{Yaw, voxel_centre};

const FX: i64 = 256;

fn floor_div(a: i64, b: i64) -> i64 {
    a.div_euclid(b)
}

fn ceil_div(a: i64, b: i64) -> i64 {
    -(-a).div_euclid(b)
}

/// The local point of world voxel `v` under `pose` if its centre lies
/// inside `b` (fixed point, 1/256 voxel).
pub(crate) fn local_point(pose: PlacePose, yaw: &Yaw, b: &LocalBox, v: IVec3) -> Option<IVec3> {
    let l = yaw.to_local(voxel_centre(v) - pose.anchor);
    let (lo, hi) = (b.min.as_i64vec3() * FX, b.max.as_i64vec3() * FX);
    (l.cmpge(lo).all() && l.cmplt(hi).all()).then(|| l.as_ivec3())
}

/// The z range (world offsets, fixed point) of the convex quad `quad`
/// (x, z) on the line `x`, clamped to the quad's x range.
fn z_range(quad: &[DVec2; 4], x: f64) -> (f64, f64) {
    let (lo, hi) = quad
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(p.x), hi.max(p.x))
        });
    let x = x.clamp(lo, hi);
    let (mut zlo, mut zhi) = (f64::INFINITY, f64::NEG_INFINITY);
    for i in 0..4 {
        let (p, q) = (quad[i], quad[(i + 1) % 4]);
        if (p.x <= x && x <= q.x) || (q.x <= x && x <= p.x) {
            let zs = if p.x == q.x {
                [p.y, q.y]
            } else {
                let z = p.y + (x - p.x) * (q.y - p.y) / (q.x - p.x);
                [z, z]
            };
            for z in zs {
                zlo = zlo.min(z);
                zhi = zhi.max(z);
            }
        }
    }
    (zlo, zhi)
}

/// Call `f(voxel, local point)` for every world voxel whose centre lies
/// inside `b` turned by `pose`, in (x, z, y) order.
pub(crate) fn for_each_voxel(pose: PlacePose, b: LocalBox, mut f: impl FnMut(IVec3, IVec3)) {
    if b.is_empty() {
        return;
    }
    let yaw = Yaw::new(pose.yaw);
    let a = pose.anchor;
    let (lo, hi) = (b.min.as_i64vec3() * FX, b.max.as_i64vec3() * FX);
    // Rows: no rotation in y.
    let y0 = ceil_div(a.y + lo.y - FX / 2, FX);
    let y1 = ceil_div(a.y + hi.y - FX / 2, FX);
    let corners = [(lo.x, lo.z), (hi.x, lo.z), (hi.x, hi.z), (lo.x, hi.z)]
        .map(|(x, z)| yaw.to_world(I64Vec3::new(x, 0, z)));
    let quad = corners.map(|c| DVec2::new(c.x as f64, c.z as f64));
    let xmin = corners.iter().map(|c| c.x).min().unwrap_or(0) + a.x;
    let xmax = corners.iter().map(|c| c.x).max().unwrap_or(0) + a.x;
    let x0 = floor_div(xmin - FX / 2, FX) - 1;
    let x1 = ceil_div(xmax - FX / 2, FX) + 1;
    for x in x0..=x1 {
        let cx = x * FX + FX / 2 - a.x;
        let (zlo, zhi) = z_range(&quad, cx as f64);
        let z0 = ((a.z as f64 + zlo - 128.0) / 256.0).floor() as i64 - 1;
        let z1 = ((a.z as f64 + zhi - 128.0) / 256.0).ceil() as i64 + 1;
        for z in z0..=z1 {
            let cz = z * FX + FX / 2 - a.z;
            let l = yaw.to_local(I64Vec3::new(cx, 0, cz));
            if l.x < lo.x || l.x >= hi.x || l.z < lo.z || l.z >= hi.z {
                continue;
            }
            for y in y0..y1 {
                let ly = y * FX + FX / 2 - a.y;
                f(
                    IVec3::new(x as i32, y as i32, z as i32),
                    IVec3::new(l.x as i32, ly as i32, l.z as i32),
                );
            }
        }
    }
}

/// The level 0 storage bricks holding a voxel of `b` turned by `pose`,
/// sorted (z, y, x) and unique: a placement record's footprint.
pub(crate) fn footprint(pose: PlacePose, b: LocalBox) -> Vec<IVec3> {
    let mut out = Vec::new();
    for_each_voxel(pose, b, |v, _| {
        let k = v >> 3i32;
        if out.last() != Some(&k) {
            out.push(k);
        }
    });
    sort_bricks(&mut out);
    out
}

/// Sort storage-brick keys (z, y, x) and drop duplicates.
pub(crate) fn sort_bricks(keys: &mut Vec<IVec3>) {
    keys.sort_unstable_by_key(|k| (k.z, k.y, k.x));
    keys.dedup();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Brute force over a generous box against the row walk.
    #[test]
    fn rows_find_every_centre_in_the_turned_box() {
        let b = LocalBox::new(IVec3::new(-3, 0, 0), IVec3::new(21, 3, 5));
        for (yaw, anchor) in [
            (0u16, I64Vec3::new(0, 0, 0)),
            (16384, I64Vec3::new(77, -300, 1000)),
            (5461, I64Vec3::new(-1234, 55, 999)),
            (40000, I64Vec3::new(513, 128, -129)),
            (8192, I64Vec3::new(128, 128, 128)),
        ] {
            let pose = PlacePose { anchor, yaw };
            let y = Yaw::new(yaw);
            let mut walked = Vec::new();
            for_each_voxel(pose, b, |v, _| walked.push(v));
            let mut brute = Vec::new();
            for x in -40..40 {
                for z in -40..40 {
                    for yv in -10..10 {
                        let v = IVec3::new(x, yv, z);
                        if local_point(pose, &y, &b, v).is_some() {
                            brute.push(v);
                        }
                    }
                }
            }
            let key = |v: &IVec3| (v.x, v.z, v.y);
            walked.sort_by_key(key);
            brute.sort_by_key(key);
            assert_eq!(walked, brute, "yaw {yaw}");
            assert!(!walked.is_empty());
        }
    }
}
