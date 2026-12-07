//! Exact contacts between two solid boxes (masonry bricks, planks:
//! objects whose voxels fill their bounds with one material): the
//! separating axis test over the 15 axes of two boxes, then the reference
//! face clipped against the incident face (at most four points kept) or
//! one point for crossing edges. Replaces up to 2 x 256 surface samples
//! per pair with a handful of contacts on the true surfaces.
//!
//! Everything is computed relative to box `a`'s centre in `f32`, so far
//! positions lose nothing.

use glam::{Mat3, Vec3};

use super::body::Body;
use crate::consts::VOXELS_PER_METER;

const VPM: f32 = VOXELS_PER_METER as f32;
/// Most points kept from a face contact.
const MAX_POINTS: usize = 4;
/// An edge axis is chosen only when its penetration is this much smaller
/// than the best face axis's (faces give stable multi-point contacts).
const EDGE_BIAS: f32 = 0.95;
/// Edge pairs closer to parallel than this (|cross|) are skipped.
const PARALLEL: f32 = 1e-4;

/// A solid box in a step: its centre, axes and half extents (metres).
#[derive(Debug, Clone, Copy)]
pub(super) struct BoxShape {
    /// Centre relative to `a`'s centre (zero for `a` itself).
    pub(super) centre: Vec3,
    /// Columns are the box's local x, y, z in world axes.
    pub(super) axes: Mat3,
    pub(super) half: Vec3,
}

impl BoxShape {
    /// Body `b`'s solid voxels as a box, its centre relative to world
    /// point `origin` (which is `a`'s box centre). Returns the shape and
    /// the box centre's offset from `b`'s centre of mass (world axes).
    pub(super) fn of(b: &Body, origin: glam::DVec3) -> (Self, Vec3) {
        let centre_vox = (b.local_min + b.local_max).as_vec3() * 0.5;
        let off = b.rot * ((centre_vox - b.com) / VPM);
        let centre = (b.position - origin).as_vec3() + off;
        let half = (b.local_max - b.local_min).as_vec3() * (0.5 / VPM);
        (
            Self {
                centre,
                axes: b.rot,
                half,
            },
            off,
        )
    }

    /// World centre of body `b`'s box.
    pub(super) fn world_centre(b: &Body) -> glam::DVec3 {
        let centre_vox = (b.local_min + b.local_max).as_vec3() * 0.5;
        b.position + (b.rot * ((centre_vox - b.com) / VPM)).as_dvec3()
    }
}

/// One contact point between boxes `a` and `b`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct BoxPoint {
    /// Midway between the two surfaces, relative to `a`'s centre.
    pub(super) at: Vec3,
    /// Penetration (metres, along the normal).
    pub(super) depth: f32,
}

/// A contact manifold: unit normal pointing out of `b` towards `a`, and
/// up to [`MAX_POINTS`] points.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Manifold {
    pub(super) normal: Vec3,
    pub(super) points: [Option<BoxPoint>; MAX_POINTS],
}

impl Manifold {
    pub(super) fn iter(&self) -> impl Iterator<Item = BoxPoint> + '_ {
        self.points.iter().flatten().copied()
    }
}

/// Which axis separates least.
#[derive(Debug, Clone, Copy)]
enum Axis {
    FaceA(usize),
    FaceB(usize),
    Edge(usize, usize),
}

/// The contact manifold of boxes `a` (centre at the origin) and `b`, or
/// `None` when they are apart.
pub(super) fn collide(a: &BoxShape, b: &BoxShape) -> Option<Manifold> {
    let (ra, rb) = (a.axes, b.axes);
    let d = b.centre - a.centre;
    // c[i][j] = ra_i . rb_j
    let c = ra.transpose() * rb;
    let cols = [c.x_axis, c.y_axis, c.z_axis];
    let cij = |i: usize, j: usize| cols[j][i];
    let abs = |i: usize, j: usize| cij(i, j).abs() + 1e-6;
    let da = ra.transpose() * d;
    let db = rb.transpose() * d;

    let mut best_face = (f32::INFINITY, Axis::FaceA(0));
    for i in 0..3 {
        let rb_proj = b.half.x * abs(i, 0) + b.half.y * abs(i, 1) + b.half.z * abs(i, 2);
        let pen = a.half[i] + rb_proj - da[i].abs();
        if pen < 0.0 {
            return None;
        }
        if pen < best_face.0 {
            best_face = (pen, Axis::FaceA(i));
        }
    }
    for j in 0..3 {
        let ra_proj = a.half.x * abs(0, j) + a.half.y * abs(1, j) + a.half.z * abs(2, j);
        let pen = b.half[j] + ra_proj - db[j].abs();
        if pen < 0.0 {
            return None;
        }
        if pen < best_face.0 {
            best_face = (pen, Axis::FaceB(j));
        }
    }
    let mut best_edge = (f32::INFINITY, Axis::Edge(0, 0));
    for i in 0..3 {
        let (i1, i2) = ((i + 1) % 3, (i + 2) % 3);
        for j in 0..3 {
            let (j1, j2) = ((j + 1) % 3, (j + 2) % 3);
            let len = (1.0 - cij(i, j) * cij(i, j)).max(0.0).sqrt();
            if len < PARALLEL {
                continue;
            }
            let dist = (da[i2] * cij(i1, j) - da[i1] * cij(i2, j)).abs();
            let ra_proj = a.half[i1] * abs(i2, j) + a.half[i2] * abs(i1, j);
            let rb_proj = b.half[j1] * abs(i, j2) + b.half[j2] * abs(i, j1);
            let pen = (ra_proj + rb_proj - dist) / len;
            if pen < 0.0 {
                return None;
            }
            if pen < best_edge.0 {
                best_edge = (pen, Axis::Edge(i, j));
            }
        }
    }
    let (depth, axis) = if best_edge.0 < EDGE_BIAS * best_face.0 {
        best_edge
    } else {
        best_face
    };
    let dir = match axis {
        Axis::FaceA(i) => ra.col(i),
        Axis::FaceB(j) => rb.col(j),
        Axis::Edge(i, j) => ra.col(i).cross(rb.col(j)).normalize(),
    };
    // Out of `b` towards `a`: against the centre offset.
    let normal = if dir.dot(d) > 0.0 { -dir } else { dir };
    let mut m = Manifold {
        normal,
        ..Default::default()
    };
    match axis {
        Axis::FaceA(i) => face_contact(a, b, i, -normal, depth, &mut m),
        Axis::FaceB(j) => face_contact(b, a, j, normal, depth, &mut m),
        Axis::Edge(i, j) => {
            // Support edges: `a`'s towards `b` (along -normal), `b`'s
            // towards `a` (along normal).
            let edge = |s: &BoxShape, k: usize, towards: Vec3| {
                let mut p = s.centre;
                for o in 0..3 {
                    if o != k {
                        let axis = s.axes.col(o);
                        p += axis * s.half[o] * axis.dot(towards).signum();
                    }
                }
                p
            };
            let (pa, ua) = (edge(a, i, -normal), ra.col(i));
            let (pb, ub) = (edge(b, j, normal), rb.col(j));
            let (qa, qb) = closest_on_lines(pa, ua, pb, ub);
            m.points[0] = Some(BoxPoint {
                at: (qa + qb) * 0.5,
                depth,
            });
        }
    }
    Some(m)
}

/// Clip the face of `inc` most facing the reference face against the
/// reference face of `refb` along its axis `k` (outward normal `out`,
/// pointing at `inc`). Points midway between the incident point and the
/// reference surface. If clipping keeps nothing (a grazing touch), the
/// incident box's deepest corner, at the separating axis's `depth`.
fn face_contact(
    refb: &BoxShape,
    inc: &BoxShape,
    k: usize,
    out: Vec3,
    depth: f32,
    m: &mut Manifold,
) {
    // Incident face: the one whose outward normal is most against `out`.
    let mut best = (0, f32::NEG_INFINITY);
    for o in 0..3 {
        let v = inc.axes.col(o).dot(out).abs();
        if v > best.1 {
            best = (o, v);
        }
    }
    let f = best.0;
    let n_inc = inc.axes.col(f) * -inc.axes.col(f).dot(out).signum();
    let fc = inc.centre + n_inc * inc.half[f];
    let (u, v) = ((f + 1) % 3, (f + 2) % 3);
    let (eu, ev) = (inc.axes.col(u) * inc.half[u], inc.axes.col(v) * inc.half[v]);
    let mut poly = [Vec3::ZERO; 8];
    let mut tmp = [Vec3::ZERO; 8];
    poly[..4].copy_from_slice(&[fc + eu + ev, fc - eu + ev, fc - eu - ev, fc + eu - ev]);
    let mut n = 4;
    // The reference face's four side planes.
    for o in 0..3 {
        if o == k {
            continue;
        }
        let axis = refb.axes.col(o);
        for sign in [1.0f32, -1.0] {
            let plane_n = axis * sign;
            let plane_d = plane_n.dot(refb.centre) + refb.half[o];
            n = clip(&poly[..n], plane_n, plane_d, &mut tmp);
            poly[..n].copy_from_slice(&tmp[..n]);
            if n == 0 {
                break;
            }
        }
    }
    let face_d = out.dot(refb.centre) + refb.half[k];
    let mut found = [BoxPoint {
        at: Vec3::ZERO,
        depth: 0.0,
    }; 8];
    let mut count = 0;
    for &p in &poly[..n] {
        let depth = face_d - out.dot(p);
        if depth >= 0.0 {
            // `p` is on the incident surface; the reference surface is
            // `depth` along `out` from it.
            let at = p + out * (depth * 0.5);
            found[count] = BoxPoint { at, depth };
            count += 1;
        }
    }
    if count == 0 {
        let mut corner = inc.centre;
        for o in 0..3 {
            let axis = inc.axes.col(o);
            corner -= axis * inc.half[o] * axis.dot(out).signum();
        }
        found[0] = BoxPoint {
            at: corner + out * (depth * 0.5),
            depth,
        };
        count = 1;
    }
    reduce(&found[..count], m);
}

/// Sutherland-Hodgman: the part of polygon `poly` with `n . p <= d`.
fn clip(poly: &[Vec3], n: Vec3, d: f32, out: &mut [Vec3; 8]) -> usize {
    let mut count = 0;
    for i in 0..poly.len() {
        let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
        let (dp, dq) = (n.dot(p) - d, n.dot(q) - d);
        if dp <= 0.0 && count < 8 {
            out[count] = p;
            count += 1;
        }
        if (dp < 0.0) != (dq < 0.0) && count < 8 {
            let t = dp / (dp - dq);
            out[count] = p + (q - p) * t;
            count += 1;
        }
    }
    count
}

/// Keep at most [`MAX_POINTS`] of `found`: the deepest, the farthest from
/// it, the farthest from that line, and the one adding the most area.
fn reduce(found: &[BoxPoint], m: &mut Manifold) {
    if found.len() <= MAX_POINTS {
        for (slot, &p) in m.points.iter_mut().zip(found) {
            *slot = Some(p);
        }
        return;
    }
    let pick = |score: &dyn Fn(&BoxPoint) -> f32| {
        let mut best = (0, f32::NEG_INFINITY);
        for (i, p) in found.iter().enumerate() {
            let s = score(p);
            if s > best.1 {
                best = (i, s);
            }
        }
        best.0
    };
    let i0 = pick(&|p| p.depth);
    let p0 = found[i0].at;
    let i1 = pick(&|p| (p.at - p0).length_squared());
    let p1 = found[i1].at;
    let n = m.normal;
    let i2 = pick(&|p| (p1 - p0).cross(p.at - p0).dot(n).abs());
    let p2 = found[i2].at;
    // The fourth on the far side of the triangle from its centroid.
    let mid = (p0 + p1 + p2) / 3.0;
    let i3 = pick(&|p| {
        if [i0, i1, i2].iter().any(|&k| found[k].at == p.at) {
            f32::NEG_INFINITY
        } else {
            (p.at - mid).length_squared()
        }
    });
    let mut k = 0;
    for i in [i0, i1, i2, i3] {
        if !m.points[..k].iter().flatten().any(|q| q.at == found[i].at) {
            m.points[k] = Some(found[i]);
            k += 1;
        }
    }
}

/// The closest points of lines `pa + s ua` and `pb + t ub` (unit
/// directions, not parallel).
fn closest_on_lines(pa: Vec3, ua: Vec3, pb: Vec3, ub: Vec3) -> (Vec3, Vec3) {
    let r = pa - pb;
    let b = ua.dot(ub);
    let (c, f) = (ua.dot(r), ub.dot(r));
    let denom = 1.0 - b * b;
    if denom.abs() < 1e-8 {
        return (pa, pb);
    }
    let s = (b * f - c) / denom;
    let t = (f - b * c) / denom;
    (pa + ua * s, pb + ub * t)
}
