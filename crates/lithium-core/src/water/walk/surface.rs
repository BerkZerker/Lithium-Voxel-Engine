//! A ray through one brick of moving water's surface
//! (`water_moving.wgsl` `moving_brick`; water-math §29): the same
//! steps in the same order.
//!
//! A brick's page ([`HeightPage`]) holds the surface's height at its
//! 3 x 3 cell corners, now and a tick before. Over a cell (4 voxels a
//! side) the surface is the bilinear patch between its four corners,
//! each blended between its two heights; the cell's water lies from its
//! floor up to the patch. The ray crosses at most three of the brick's
//! four cells: in each it either meets the patch from above (the first
//! root of a quadratic, as still water's walk) or, entering the cell
//! under the patch and over the floor, has met the water's side.

use glam::{IVec3, Vec2, Vec3};

use crate::raycast::safe_dir;
use crate::water::{HEIGHT_FIX, HeightPage, SLOPE_FIX};

/// Voxels a side of a cell (WGSL `MOVING_CELL`).
pub const SURFACE_CELL: f32 = 4.0;
/// How far under a patch a ray entering its cell still counts as on it,
/// voxels (WGSL `WAVE_ON`): the step past a cell's side lands a little
/// inside the next.
pub const SURFACE_ON: f32 = 0.02;

/// What the walk of a brick met.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SurfaceMet {
    /// The surface from above at `t`, in cell `q` at `f` across it.
    Top {
        /// Where along the ray.
        t: f32,
        /// The cell (`qx + 2 qz`).
        q: usize,
        /// The place across the cell, 0 to 1.
        f: Vec2,
    },
    /// The water's side at `t`, entering cell `q`.
    Side {
        /// Where along the ray.
        t: f32,
        /// The cell (`qx + 2 qz`).
        q: usize,
    },
}

impl SurfaceMet {
    /// Where along the ray.
    pub fn t(&self) -> f32 {
        match *self {
            SurfaceMet::Top { t, .. } | SurfaceMet::Side { t, .. } => t,
        }
    }
}

/// The bilinear patch of corner values `h` (`(0,0)`, `(1,0)`, `(0,1)`,
/// `(1,1)`) at `f` (0 to 1 across; WGSL `wave_patch`).
pub fn patch(h: [f32; 4], f: Vec2) -> f32 {
    let a = h[0] + (h[1] - h[0]) * f.x;
    let b = h[2] + (h[3] - h[2]) * f.x;
    a + (b - a) * f.y
}

/// The first root in `[0, 1]` of the quadratic through `(0, g0)`,
/// `(0.5, gm)` and `(1, g1)`, `g0 > 0` (WGSL `wave_first_root`): along a
/// ray the height over a bilinear patch is a quadratic.
pub fn first_root(g0: f32, gm: f32, g1: f32) -> Option<f32> {
    let qa = 2.0 * (g0 + g1 - 2.0 * gm);
    let qb = 4.0 * gm - 3.0 * g0 - g1;
    if qa.abs() < 1e-6 * (g0.abs() + g1.abs() + gm.abs()) {
        return (g1 < 0.0).then(|| g0 / (g0 - g1));
    }
    let disc = qb * qb - 4.0 * qa * g0;
    if disc < 0.0 {
        return None;
    }
    // The stable pair of roots; their product is g0 / qa.
    let q = -0.5 * (qb + disc.sqrt().copysign(qb));
    let (r0, r1) = (q / qa, if q == 0.0 { f32::MAX } else { g0 / q });
    let (lo, hi) = (r0.min(r1), r0.max(r1));
    if (0.0..=1.0).contains(&lo) {
        Some(lo)
    } else if (0.0..=1.0).contains(&hi) && lo < 0.0 {
        Some(hi)
    } else {
        None
    }
}

/// `d` with no component under 1e-8 (keeps its sign).
fn safe(d: f32) -> f32 {
    if d.abs() < 1e-8 {
        1e-8f32.copysign(d)
    } else {
        d
    }
}

impl HeightPage {
    /// Cell `q`'s four corner heights (voxels from the brick's lowest
    /// layer) `blend` of the way from the heights a tick before to the
    /// heights now (1: now): corners `(0,0)`, `(1,0)`, `(0,1)`, `(1,1)`.
    pub fn cell_corners(&self, q: usize, blend: f32) -> [f32; 4] {
        let (qx, qz) = (q % 2, q / 2);
        [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(sx, sz)| {
            let (now, before) = self.corner(qx + sx + 3 * (qz + sz));
            (before as f32 + (now - before) as f32 * blend) / HEIGHT_FIX as f32
        })
    }

    /// The surface's normal in cell `q` at `f` across it: its slope
    /// between the corners' as the height is (WGSL `moving_look`).
    pub fn surface_normal(&self, q: usize, f: Vec2) -> Vec3 {
        let k = q + (q >> 1);
        let s = |k: usize| {
            let (x, z) = self.slope(k);
            Vec2::new(x as f32, z as f32) / SLOPE_FIX as f32
        };
        let g = s(k)
            .lerp(s(k + 1), f.x)
            .lerp(s(k + 3).lerp(s(k + 4), f.x), f.y);
        Vec3::new(-g.x, 1.0, -g.y).normalize()
    }

    /// The walk of the ray `a + d t` (voxels from the brick's low corner)
    /// from `t0` to `t1`, both inside the brick, over the page's surface
    /// at `blend` between its two snapshots; `eps` is the step past a
    /// cell's side, in `t` (WGSL: a thousandth of a voxel along the ray).
    pub fn walk(
        &self,
        a: Vec3,
        d: Vec3,
        (t0, t1): (f32, f32),
        blend: f32,
        eps: f32,
    ) -> Option<SurfaceMet> {
        let inv = Vec2::new(1.0 / safe(d.x), 1.0 / safe(d.z));
        let pos = [inv.x > 0.0, inv.y > 0.0];
        let mut t = t0;
        // A brick has two cells a side: the ray crosses three at most, and
        // a step that lands on a corner may count one twice.
        for _ in 0..4 {
            if t >= t1 {
                break;
            }
            let p = a + d * t;
            // The cell the ray is in: a point on a side counts in the cell
            // it moves into.
            let cell = |v: f32, pos: bool| {
                let c = v / SURFACE_CELL;
                (if pos { c.floor() } else { c.ceil() - 1.0 }).clamp(0.0, 1.0)
            };
            let c = Vec2::new(cell(p.x, pos[0]), cell(p.z, pos[1]));
            let lo = c * SURFACE_CELL;
            let far = |lo: f32, pos: bool| if pos { lo + SURFACE_CELL } else { lo };
            let te = ((far(lo.x, pos[0]) - a.x) * inv.x)
                .min((far(lo.y, pos[1]) - a.z) * inv.y)
                .min(t1);
            let q = c.x as usize + 2 * c.y as usize;
            if let Some(floor) = self.cell(q) {
                let h = self.cell_corners(q, blend);
                let over = |t: f32| {
                    let p = a + d * t;
                    let f =
                        ((Vec2::new(p.x, p.z) - lo) / SURFACE_CELL).clamp(Vec2::ZERO, Vec2::ONE);
                    (p.y - patch(h, f), f)
                };
                let (g_in, f_in) = over(t);
                if g_in < -SURFACE_ON {
                    // Under the surface: the water's side, unless under its
                    // floor too (the ground there, or air under a ledge).
                    if p.y >= floor as f32 {
                        return Some(SurfaceMet::Side { t, q });
                    }
                } else if g_in <= 0.0 {
                    return Some(SurfaceMet::Top { t, q, f: f_in });
                } else if let Some(s) = first_root(g_in, over(0.5 * (t + te)).0, over(te).0) {
                    let th = t + (te - t) * s;
                    return Some(SurfaceMet::Top {
                        t: th,
                        q,
                        f: over(th).1,
                    });
                }
            }
            t = te + eps;
        }
        None
    }
}

/// The face of the box `lo` to `lo + size` that point `p` on it, of a
/// ray along `b`, came in by: its outward normal (WGSL `moving_face`).
pub(super) fn entry_face(p: Vec3, b: Vec3, lo: Vec3, size: Vec3) -> IVec3 {
    // How far inside each pair of faces, from the one the ray entered by.
    let near = Vec3::select(b.cmpgt(Vec3::ZERO), p - lo, lo + size - p).abs();
    let axis = if near.x <= near.y && near.x <= near.z {
        0
    } else if near.y <= near.z {
        1
    } else {
        2
    };
    let mut n = IVec3::ZERO;
    n[axis] = if safe_dir(b)[axis] > 0.0 { -1 } else { 1 };
    n
}
