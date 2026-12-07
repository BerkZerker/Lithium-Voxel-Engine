//! The ring walk: the requested chunks of one level whose [`priority`]
//! ring is `r`, found by visiting only the window chunks near that
//! ring's shell.
//!
//! In chunk units, with the camera at `q`, a chunk `c` is `g(c) =
//! max(c - q, q - c - 1, 0)` from the camera along one axis and its ring is
//! `floor(|g|)`. The walk visits the `(y, z)` rows with `g_y² + g_z² <
//! (r + 1)²` and, in each, the `x` with `r² - h² ≤ g_x² < (r + 1)² - h²`,
//! all widened by [`SLACK`]; every requested chunk visited is keyed with
//! [`priority`] and kept only if its ring is exactly `r`, so the walk is a
//! superset of each shell and the keys alone decide.

use glam::{DVec3, IVec3, Vec3};
use lithium_core::coords::chunk_size_m;

use super::{LevelBits, Request, priority, ring_of};

/// Widening of every shell bound, in chunks: far above the f32 rounding
/// of the keys (about 1e-6 relative).
const SLACK: f64 = 1e-3;

/// Distance along one axis from the camera at `q` to chunk `c`, in chunks.
fn gap(c: i32, q: f64) -> f64 {
    (c as f64 - q).max(q - c as f64 - 1.0).max(0.0)
}

/// The chunks `c` with `gap(c, q) <= b`, clipped to `[lo, hi]`.
fn within(q: f64, b: f64, lo: i32, hi: i32) -> (i32, i32) {
    let a = ((q - 1.0 - b).ceil() as i32).max(lo);
    let z = ((q + b).floor() as i32).min(hi);
    (a, z)
}

/// The camera in chunk units of `b`'s level.
fn chunk_space(camera: Vec3, b: &LevelBits) -> DVec3 {
    camera.as_dvec3() / chunk_size_m(b.lod) as f64
}

/// A ring no chunk of `b`'s window exceeds for a camera at `camera`.
pub(super) fn max_ring(camera: Vec3, b: &LevelBits) -> u32 {
    let q = chunk_space(camera, b);
    let (lo, hi) = (b.origin, b.origin + b.dims - IVec3::ONE);
    let far = |l: i32, h: i32, q: f64| gap(l, q).max(gap(h, q));
    let g = DVec3::new(
        far(lo.x, hi.x, q.x),
        far(lo.y, hi.y, q.y),
        far(lo.z, hi.z, q.z),
    );
    (g.length() + SLACK) as u32 + 1
}

/// Append to `out` the requested chunks of level `li` (bits `b`) in ring
/// `r` for a camera at `camera`, keyed.
pub(super) fn collect(camera: Vec3, li: usize, b: &LevelBits, r: u32, out: &mut Vec<Request>) {
    let q = chunk_space(camera, b);
    let (lo, hi) = (b.origin, b.origin + b.dims - IVec3::ONE);
    let d = b.dims;
    let r = r as f64;
    let outer = r + 1.0 + SLACK;
    let inner = (r - SLACK).max(0.0);
    let (z0, z1) = within(q.z, outer, lo.z, hi.z);
    for z in z0..=z1 {
        let gz = gap(z, q.z);
        let (y0, y1) = within(q.y, (outer * outer - gz * gz).max(0.0).sqrt(), lo.y, hi.y);
        let wz = z.rem_euclid(d.z);
        for y in y0..=y1 {
            let row = (y.rem_euclid(d.y) + wz * d.y) as usize;
            if b.rows[row] == 0 {
                continue;
            }
            let gy = gap(y, q.y);
            let h2 = gy * gy + gz * gz;
            let out2 = outer * outer - h2;
            if out2 < 0.0 {
                continue;
            }
            let (x0, x1) = within(q.x, out2.sqrt(), lo.x, hi.x);
            // Chunks nearer than the shell along x: g_x < sqrt(r² - h²).
            let in2 = inner * inner - h2;
            let (n0, n1) = if in2 > 0.0 {
                let a = in2.sqrt();
                (
                    (q.x - 1.0 - a).floor() as i32 + 1,
                    (q.x + a).ceil() as i32 - 1,
                )
            } else {
                (1, 0)
            };
            let base = row * d.x as usize;
            let mut visit = |xa: i32, xb: i32| {
                for x in xa..=xb {
                    let slot = base + x.rem_euclid(d.x) as usize;
                    if b.is_set(slot) {
                        let c = IVec3::new(x, y, z);
                        let key = priority(camera, b.lod, c);
                        if ring_of(key) == r as u64 {
                            out.push(Request {
                                key,
                                level: li,
                                coord: c,
                            });
                        }
                    }
                }
            };
            if n0 > n1 {
                visit(x0, x1);
            } else {
                visit(x0, x1.min(n0 - 1));
                visit(x0.max(n1 + 1), x1);
            }
        }
    }
}
