//! Contact reduction: a body lying on the voxel ground touches it with
//! dozens of samples (a masonry brick flat on the ground, 32), all with
//! the same axis normal. Per normal, the patch's four extreme points
//! carry the same support at a fraction of the solver's cost.

use glam::{Mat3, Vec3};

use super::contacts::Contact;

/// Contacts sharing a normal kept as they are up to this many.
const KEEP: usize = 4;

/// The six axis normals' slot (`None` for any other normal).
fn axis_slot(n: Vec3) -> Option<usize> {
    let a = [
        Vec3::X,
        Vec3::NEG_X,
        Vec3::Y,
        Vec3::NEG_Y,
        Vec3::Z,
        Vec3::NEG_Z,
    ];
    a.iter().position(|&d| d == n)
}

/// The body axis (signed, in object axes) closest to world direction `d`
/// seen through `inv_rot`.
fn nearest_body_axis(inv_rot: Mat3, d: Vec3) -> Vec3 {
    let l = inv_rot * d;
    let a = l.abs();
    if a.x >= a.y && a.x >= a.z {
        Vec3::X * l.x.signum()
    } else if a.y >= a.z {
        Vec3::Y * l.y.signum()
    } else {
        Vec3::Z * l.z.signum()
    }
}

/// Reduce the world contacts `out[start..]` of one body (axis normals,
/// sample order; `inv_rot` its world-to-object rotation): per normal with
/// more than [`KEEP`] contacts, keep the extreme point in each of the four
/// diagonal directions of the tangent plane. The directions are the body's
/// own axes nearest the world tangents, so a body turning a little keeps
/// the same samples (first in sample order on ties) and warm starting
/// holds. Kept contacts stay in order.
pub(super) fn reduce_axis_contacts(out: &mut Vec<Contact>, start: usize, inv_rot: Mat3) {
    if out.len() - start <= KEEP {
        return;
    }
    #[derive(Clone, Copy)]
    struct Group {
        count: usize,
        /// Best index and score per diagonal direction.
        best: [(usize, f32); 4],
    }
    let empty = Group {
        count: 0,
        best: [(usize::MAX, f32::NEG_INFINITY); 4],
    };
    // Per axis: the body axes nearest the world tangents.
    let world = [Vec3::X, Vec3::Y, Vec3::Z];
    let tangents: [(Vec3, Vec3); 3] = std::array::from_fn(|axis| {
        (
            nearest_body_axis(inv_rot, world[(axis + 1) % 3]),
            nearest_body_axis(inv_rot, world[(axis + 2) % 3]),
        )
    });
    let mut groups = [empty; 6];
    for (k, c) in out[start..].iter().enumerate() {
        let Some(g) = axis_slot(c.n) else {
            continue;
        };
        let (tu, tv) = tangents[g / 2];
        let local = inv_rot * c.ra;
        let (u, v) = (local.dot(tu), local.dot(tv));
        let group = &mut groups[g];
        group.count += 1;
        for (d, score) in [u + v, u - v, -u + v, -u - v].into_iter().enumerate() {
            if score > group.best[d].1 {
                group.best[d] = (k, score);
            }
        }
    }
    if groups.iter().all(|g| g.count <= KEEP) {
        return;
    }
    let keep = |k: usize, c: &Contact| {
        let Some(g) = axis_slot(c.n) else {
            return true;
        };
        let group = &groups[g];
        group.count <= KEEP || group.best.iter().any(|b| b.0 == k)
    };
    let mut w = start;
    for k in 0..out.len() - start {
        let c = out[start + k];
        if keep(k, &c) {
            out[w] = c;
            w += 1;
        }
    }
    out.truncate(w);
}
