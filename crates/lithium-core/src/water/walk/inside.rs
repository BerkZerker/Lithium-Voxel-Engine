//! A ray from inside moving water to where it leaves it
//! (`water_moving.wgsl` `moving_leave` and `water_leave`;
//! water.md "From under water"): the same steps in the same order. The
//! under-water view's walk: the camera in a river or a woken pond sees
//! its surface from below where this walk says the view leaves the water.
//!
//! A span of water has pages in the bricks its surface can be seen in
//! from outside: the rows of its surface, and at a side without a
//! neighbour every row down to its floor (`lithium-sim`
//! `heights/pages.rs`). So a point is in the water when, in its cell's
//! column, the first span at or over it reaches down to it
//! ([`MovingWater::held`]: a walk up the column's bricks), and deep in a
//! lake most bricks have no page at all.
//!
//! The walk follows the ray brick by brick. In a brick with a page that
//! holds the ray it walks the page's cells: the ray leaves by the
//! surface where it rises through a cell's patch (a root of the same
//! quadratic as the walk from above). Through bricks without a page it
//! goes on as it was, in the water: it cannot leave a body sideways
//! without passing a brick of the body's edge, which has pages to the
//! floor. Where a brick's pages stop holding it (past an edge, under a
//! ledge), the column says whether it is out: by a side, into still
//! water beside it, the air past a lip, or the ground. A brick the one
//! above reaches down through whole is passed without reading its page.

use glam::{DVec3, Vec2, Vec3};

use super::surface::{SURFACE_CELL, SURFACE_ON, first_root, patch};
use super::{MOVING_CHAIN, WALK_MAX_CELLS};
use crate::consts::VOXELS_PER_METER;
use crate::raycast::{Ray, safe_dir};
use crate::water::{HeightPage, MovingWater};

/// How the walk from inside one page's water ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageLeft {
    /// The ray is not in the page's water where the walk starts.
    NotIn,
    /// It rises through the surface at `t`, in cell `q` at `f` across it.
    Surface {
        /// Where along the ray.
        t: f32,
        /// The cell (`qx + 2 qz`).
        q: usize,
        /// The place across the cell, 0 to 1.
        f: Vec2,
    },
    /// It comes into a cell that does not hold it at `t`.
    Side {
        /// Where along the ray.
        t: f32,
    },
    /// It is in the water to the walk's end.
    Within,
}

/// Where a ray from inside the moving water leaves it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Left {
    /// The ray does not start in moving water.
    NotIn,
    /// Through the surface from below at `t`; the surface's unit normal
    /// there (upward).
    Surface {
        /// Ray parameter (the ray's units).
        t: f32,
        /// The patch's normal.
        normal: Vec3,
    },
    /// By a side at `t`: into a cell or brick without this water.
    Side {
        /// Ray parameter.
        t: f32,
    },
    /// In the water up to the walk's end.
    Within,
}

impl HeightPage {
    /// The page's span over point `p`'s cell (voxels from the brick's low
    /// corner; under the brick too: a span reaches down from the bricks
    /// of its pages), at `blend` between its snapshots: whether it
    /// reaches down to the point, and how far the point is under its
    /// surface (voxels; negative over it). `None` over a dry cell.
    pub fn span_at(&self, p: Vec3, blend: f32) -> Option<(bool, f32)> {
        let c = (Vec2::new(p.x, p.z) / SURFACE_CELL)
            .floor()
            .clamp(Vec2::ZERO, Vec2::ONE);
        let q = c.x as usize + 2 * c.y as usize;
        let floor = self.cell(q)?;
        let f =
            ((Vec2::new(p.x, p.z) - c * SURFACE_CELL) / SURFACE_CELL).clamp(Vec2::ZERO, Vec2::ONE);
        let under = patch(self.cell_corners(q, blend), f) - p.y;
        // The lowest floor a page holds stands for any below it.
        Some((p.y >= floor as f32 || floor == i32::from(i8::MIN), under))
    }

    /// How far under the page's surface point `p` is, voxels, when it is
    /// in the page's water ([`HeightPage::span_at`]).
    pub fn depth(&self, p: Vec3, blend: f32) -> Option<f32> {
        self.span_at(p, blend)
            .and_then(|(reaches, under)| (reaches && under > 0.0).then_some(under))
    }

    /// The walk of the ray `a + d t` (voxels from the brick's low corner)
    /// from `t0`, in the page's water, to where it leaves it before `t1`
    /// (both inside the brick), at `blend` between the page's snapshots;
    /// `eps` is the step past a cell's side, in `t`.
    pub fn leave(&self, a: Vec3, d: Vec3, (t0, t1): (f32, f32), blend: f32, eps: f32) -> PageLeft {
        let inv = Vec2::new(1.0 / safe_dir(d).x, 1.0 / safe_dir(d).z);
        let pos = [inv.x > 0.0, inv.y > 0.0];
        let mut t = t0;
        for n in 0..4 {
            if t >= t1 {
                break;
            }
            let p = a + d * t;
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
            let h = self.cell_corners(q, blend);
            let over = |t: f32| {
                let p = a + d * t;
                let f = ((Vec2::new(p.x, p.z) - lo) / SURFACE_CELL).clamp(Vec2::ZERO, Vec2::ONE);
                (p.y - patch(h, f), f)
            };
            let g_in = over(t).0;
            let held = self
                .cell(q)
                .is_some_and(|floor| g_in <= SURFACE_ON && p.y >= floor as f32 - SURFACE_ON);
            if !held {
                return match n {
                    0 => PageLeft::NotIn,
                    _ => PageLeft::Side { t },
                };
            }
            // Up through the patch: the first root of the height under it.
            if let Some(s) = first_root((-g_in).max(1e-4), -over(0.5 * (t + te)).0, -over(te).0) {
                let th = t + (te - t) * s;
                return PageLeft::Surface {
                    t: th,
                    q,
                    f: over(th).1,
                };
            }
            t = te + eps;
        }
        PageLeft::Within
    }
}

/// Most bricks up a column [`MovingWater::leave`] looks for the span
/// over a point (32 m; WGSL `MOVING_COLUMN`): past them the point counts
/// as in the water.
const COLUMN: i32 = 64;

impl MovingWater {
    /// How far under its column's surface point `p` (voxels from the
    /// grid's corner) is, voxels, when it is in the moving water: the
    /// first span at or over it in its cell's column, looked for up to
    /// `rows` bricks up, reaches down to it. Past `rows` bricks without
    /// one: infinitely deep (see the module docs). WGSL `moving_held`.
    pub fn held(&self, p: Vec3, rows: i32) -> Option<f32> {
        let bc = p.floor().as_ivec3() >> 3i32;
        let top = match self.bounds {
            Some((_, hi)) => (hi.y - 1 - self.origin.y * 64) >> 3,
            None => self.dims.y as i32 * 8 - 1,
        };
        for up in 0..rows {
            let b = bc + glam::IVec3::Y * up;
            if b.y > top {
                return None;
            }
            let l = p - (b * 8).as_vec3();
            // The spans of this brick's pages over the point: one that
            // reaches down to it holds it; one whose floor stands over it
            // ends the column (the ground, or air under a ledge).
            let mut over = false;
            for pg in self.chain(self.brick_page(b >> 3i32, b & 7)) {
                match pg.span_at(l, 1.0) {
                    Some((true, under)) if under > 0.0 => return Some(under),
                    Some((false, under)) if under > 0.0 => over = true,
                    _ => {}
                }
            }
            if over {
                return None;
            }
        }
        Some(f32::INFINITY)
    }

    /// How far under the moving water's surface the global point
    /// `position` (metres) is, metres; `None` outside it.
    pub fn depth(&self, position: DVec3) -> Option<f32> {
        if self.is_empty() {
            return None;
        }
        let vpm = f64::from(VOXELS_PER_METER);
        let p = (position * vpm - (self.origin * 64).as_dvec3()).as_vec3();
        self.held(p, i32::MAX)
            .filter(|d| d.is_finite())
            .map(|d| d / VOXELS_PER_METER as f32)
    }

    /// Where `ray`, in the moving water at `t0`, leaves it before `t_max`
    /// (see the module docs). `known`: the caller knows it is in the
    /// water at `t0` (else its column is asked). Allocation free.
    pub fn leave(&self, ray: Ray, t0: f32, t_max: f32, known: bool) -> Left {
        if self.is_empty() {
            return Left::NotIn;
        }
        let vpm = VOXELS_PER_METER as f32;
        let corner = self.origin * 64;
        let a = (ray.anchor - corner).as_vec3() + ray.origin * vpm;
        let b = ray.dir * vpm;
        let inv = 1.0 / safe_dir(b);
        let (lo, hi) = match self.bounds {
            Some((lo, hi)) => (lo - corner, hi - corner),
            None => (glam::IVec3::ZERO, self.dims.as_ivec3() * 64),
        };
        let (box_lo, box_hi) = ((lo.as_vec3() - a) * inv, (hi.as_vec3() - a) * inv);
        let t_box = box_lo.max(box_hi).min_element();
        let t_out = t_box.min(t_max);
        if t0 < box_lo.min(box_hi).max_element() {
            return Left::NotIn;
        }
        let eps = 1e-3 / b.length();
        let mut t = t0;
        // Whether the next brick whose pages do not hold the ray is to ask
        // the column (after a brick that held it, the ray may be out).
        let mut ask = !known;
        for _ in 0..WALK_MAX_CELLS {
            if t.is_nan() || t >= t_out {
                break;
            }
            let p = a + b * t;
            // A point on a brick's face counts in the brick the ray moves
            // into (as a cell's does): by its floor alone, a ray along
            // the face would stay in the brick behind it a thousandth of
            // a voxel at a time, to the walk's last step.
            let v = Vec3::select(inv.cmpgt(Vec3::ZERO), p.floor(), p.ceil() - 1.0);
            let bc = v.as_ivec3() >> 3i32;
            let chunk = bc >> 3i32;
            let page = self.brick_page(chunk, bc & 7);
            let (lo, size) = match self.table(chunk) {
                0 => ((chunk * 64).as_vec3(), 64.0),
                _ => ((bc * 8).as_vec3(), 8.0),
            };
            let exit = ((lo - p) * inv).max((lo + size - p) * inv).min_element();
            let tx = t + exit.max(0.0);
            let t1 = tx.min(t_out);
            if self.full(bc) {
                ask = true;
                t = tx + eps;
                continue;
            }
            // The page that holds the ray here, and where the ray leaves it
            // (the heights now: the frame's are up to a tick behind); then
            // the page that holds it there, if one does.
            let mut ts = t;
            let mut within = false;
            for _ in 0..4 {
                let held =
                    self.chain(page)
                        .find_map(|pp| match pp.leave(a - lo, b, (ts, t1), 1.0, eps) {
                            PageLeft::NotIn => None,
                            r => Some((r, pp)),
                        });
                match held {
                    None => break,
                    Some((PageLeft::Surface { t, q, f }, pp)) => {
                        return Left::Surface {
                            t,
                            normal: pp.surface_normal(q, f),
                        };
                    }
                    Some((PageLeft::Side { t: s }, _)) => {
                        ask = true;
                        ts = s;
                    }
                    Some(_) => {
                        within = true;
                        break;
                    }
                }
            }
            if within {
                ask = true;
            } else if ask || page != 0 {
                // No page of the brick holds it here: under them in its
                // column, or out of the water. (A brick without a page
                // is asked only after one that held the ray.)
                if self.held(a + b * (ts + eps), COLUMN).is_none() {
                    return match ts == t0 {
                        true => Left::NotIn,
                        false => Left::Side { t: ts },
                    };
                }
                ask = false;
            }
            t = tx + eps;
        }
        match t_box < t_max {
            true => Left::Side { t: t_box },
            false => Left::Within,
        }
    }
    /// Whether grid brick `bc` is under water through and through: the
    /// brick above it holds the water of all four cells from under this
    /// one up (their floors lie a brick or more below it), so no page of
    /// this brick need be read (WGSL `moving_full`).
    fn full(&self, bc: glam::IVec3) -> bool {
        let ab = bc + glam::IVec3::Y;
        self.height_at(self.brick_page(ab >> 3i32, ab & 7))
            .is_some_and(|p| (0..4).all(|q| p.cell(q).is_some_and(|floor| floor <= -8)))
    }

    /// The height pages chained from page `first` (index + 1), the
    /// first [`MOVING_CHAIN`] as the shader walks them.
    fn chain(&self, first: u32) -> impl Iterator<Item = HeightPage> + '_ {
        let mut page = self.height_at(first);
        std::iter::from_fn(move || {
            let p = page?;
            page = self.height_at(p.next());
            Some(p)
        })
        .take(MOVING_CHAIN)
    }
}
