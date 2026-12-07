//! A CPU ray through moving water as the primary pass draws it (water.md
//! "Drawing columns and streams", water-math §29): what the pick
//! (placing, breaking, tools) stops at, since the world holds air where
//! the columns and the fall streams are. One CPU implementation: the
//! renderer's twin tests check these same functions against the shaders'
//! steps.
//!
//! [`MovingWater::raycast`] walks the grid's chunks and bricks along the
//! ray inside [`MovingWater::bounds`] (`water_moving.wgsl`
//! `water_moving`); in a brick with pages it walks each chained height
//! page's cells ([`HeightPage::walk`]) and meets each fall piece of the
//! brick's fall pages before that surface ([`FallSegment::meet`]), and
//! takes the nearest, as the shader does. The water's side counts: a
//! ray entering a cell under its patch and over its floor has met it.
//!
//! Left out against the shader, all of it look rather than shape: the
//! sheet over the ground's bumps (`MOVING_DRAPE`: ground standing a little
//! over a thin film is drawn as water; the pick stops at the ground
//! there), foam and the falls' streaks, and the blend between a page's
//! two snapshots (the pick takes the heights now; the frame is up to a
//! tick behind). The steps that only hide cracks (the epsilon past a
//! cell's side, the falls' lap and slack) are kept, as they change where
//! a ray meets the water by under a hundredth of a voxel. Still water's
//! waves are not here: the pick meets still water at its voxels.

use glam::{IVec3, Vec3};

use crate::consts::{BRICK_VOXELS, VOXELS_PER_METER};
use crate::raycast::{Hit, Ray, safe_dir};
use crate::sway::SwayParams;
use crate::water::{
    FALL_PAGE_WORDS, FALL_SEGMENTS, FallPage, HEIGHT_PAGE_WORDS, HeightPage, MovingWater,
};
use crate::world::World;

mod fall;
mod inside;
mod surface;
#[cfg(test)]
mod tests;

pub use fall::{FALL_EPS, FALL_LAP, FallFrame};
pub use inside::{Left, PageLeft};
pub use surface::{SURFACE_CELL, SURFACE_ON, SurfaceMet, first_root, patch};

/// Most grid cells (chunks without bricks, or bricks) a walk steps
/// through (WGSL `WATER_MAX_CELLS`): past them the water is not drawn,
/// so the pick does not stop at it either.
pub const WALK_MAX_CELLS: u32 = 128;
/// Most height pages of one brick a walk looks at (WGSL `MOVING_CHAIN`).
const MOVING_CHAIN: usize = 4;
/// Most fall pages of one brick a walk looks at (WGSL `FALL_CHAIN`).
const FALL_CHAIN: usize = 12;

/// Where a ray first meets moving water.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovingHit {
    /// Ray parameter of the meeting (the ray's units: metres for a unit
    /// direction).
    pub t: f32,
    /// The surface's unit normal there: the patch's own on a surface met
    /// from above, the cell's face on the water's side, the arc's bent
    /// normal on a fall's sheet.
    pub normal: Vec3,
    /// The axis face a voxel hit there reports (the normal's largest
    /// axis; up on a surface met from above), as the shader's hit.
    pub face: IVec3,
    /// The global level 0 voxel of the meeting, a thousandth of a voxel
    /// back along the ray, within the brick met (the shader's hit voxel).
    pub voxel: IVec3,
    /// A fall's piece (else a column's surface or side).
    pub fall: bool,
    /// Grid cells the walk stepped through.
    pub steps: u32,
}

impl MovingHit {
    /// The meeting as a world hit on liquid `material` at level 0, after
    /// `iterations` steps of the world's trace.
    pub fn hit(&self, material: u8, iterations: u32) -> Hit {
        Hit {
            t: self.t,
            normal: self.face,
            material,
            level: 0,
            voxel: self.voxel,
            iterations: iterations + self.steps,
            object: None,
        }
    }
}

/// What the walk of one brick met.
enum Met {
    /// A fall's piece at `t` with its normal.
    Fall(f32, Vec3),
    /// A surface of the page.
    Surface(SurfaceMet, HeightPage),
}

impl Met {
    fn t(&self) -> f32 {
        match self {
            Met::Fall(t, _) => *t,
            Met::Surface(m, _) => m.t(),
        }
    }
}

impl MovingWater {
    /// Whether there is no moving water (nothing to walk; what the
    /// renderer checks before binding its walk).
    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    /// The first meeting of `ray` with the moving water within `[0,
    /// t_max]` (see the module docs). Allocation free; without moving
    /// water one check.
    pub fn raycast(&self, ray: Ray, t_max: f32) -> Option<MovingHit> {
        if self.is_empty() {
            return None;
        }
        let vpm = VOXELS_PER_METER as f32;
        let a = (ray.anchor - self.origin * 64).as_vec3() + ray.origin * vpm;
        self.walk(a, ray.dir * vpm, t_max)
    }

    /// The walk of the ray `a + b t` (voxels from the grid's corner,
    /// `origin * 64`) up to `t_max`.
    fn walk(&self, a: Vec3, b: Vec3, t_max: f32) -> Option<MovingHit> {
        let corner = self.origin * 64;
        let inv = 1.0 / safe_dir(b);
        let (lo, hi) = match self.bounds {
            Some((lo, hi)) => (lo - corner, hi - corner),
            None => (IVec3::ZERO, self.dims.as_ivec3() * 64),
        };
        let (box_lo, box_hi) = ((lo.as_vec3() - a) * inv, (hi.as_vec3() - a) * inv);
        let t_out = box_lo.max(box_hi).min_element().min(t_max);
        let mut t = box_lo.min(box_hi).max_element().max(0.0);
        // A thousandth of a voxel along the ray.
        let eps = 1e-3 / b.length();
        for k in 0..WALK_MAX_CELLS {
            if t.is_nan() || t >= t_out {
                break;
            }
            let p = a + b * t;
            let bc = p.floor().as_ivec3() >> 3i32;
            let chunk = bc >> 3i32;
            let page = self.brick_page(chunk, bc & 7);
            let (lo, size) = match self.table(chunk) {
                0 => ((chunk * 64).as_vec3(), 64.0),
                _ => ((bc * 8).as_vec3(), 8.0),
            };
            let exit = ((lo - p) * inv).max((lo + size - p) * inv).min_element();
            let tx = t + exit.max(0.0);
            if page != 0
                && let Some(met) = self.brick(page, a - lo, b, (t, tx.min(t_out)), eps)
            {
                let tm = met.t();
                let ph = a + b * tm;
                let voxel = corner + (ph - b * eps).floor().as_ivec3().clamp(bc * 8, bc * 8 + 7);
                let (normal, face, fall) = match met {
                    Met::Fall(_, n) => (n, major_face(n), true),
                    Met::Surface(SurfaceMet::Top { q, f, .. }, pg) => {
                        (pg.surface_normal(q, f), IVec3::Y, false)
                    }
                    Met::Surface(SurfaceMet::Side { q, .. }, _) => {
                        // By the cell's side, or the brick's where the ray
                        // came into it under the surface.
                        let c = Vec3::new((q & 1) as f32, 0.0, (q >> 1) as f32) * SURFACE_CELL;
                        let size = Vec3::new(SURFACE_CELL, 8.0, SURFACE_CELL);
                        let face = surface::entry_face(ph, b, lo + c, size);
                        (face.as_vec3(), face, false)
                    }
                };
                return Some(MovingHit {
                    t: tm,
                    normal,
                    face,
                    voxel,
                    fall,
                    steps: k + 1,
                });
            }
            t = tx + eps;
        }
        None
    }

    /// The nearest moving water of the brick whose first height page is
    /// `page` (+ 1) on the ray `a + b t` (voxels from the brick's low
    /// corner) from `t0` to `t1`, both inside the brick: its surfaces,
    /// then its falling water before them.
    fn brick(&self, page: u32, a: Vec3, b: Vec3, (t0, t1): (f32, f32), eps: f32) -> Option<Met> {
        let first = self.height_at(page)?;
        let mut met: Option<(SurfaceMet, HeightPage)> = None;
        let mut pg = Some(first);
        for _ in 0..MOVING_CHAIN {
            let Some(p) = pg else { break };
            if let Some(m) = p.walk(a, b, (t0, t1), 1.0, eps)
                && met.is_none_or(|(o, _)| m.t() < o.t())
            {
                met = Some((m, p));
            }
            pg = self.height_at(p.next());
        }
        let end = met.map_or(t1, |(m, _)| m.t());
        let mut fall: Option<(f32, Vec3)> = None;
        let mut fp = self.fall_at(first.fall());
        for _ in 0..FALL_CHAIN {
            let Some(p) = fp else { break };
            for i in 0..FALL_SEGMENTS {
                if let Some(s) = p.segment(i)
                    && let Some((tm, n, _)) = s.meet(a, b, (t0, end), self.fall_gravity)
                    && fall.is_none_or(|(o, _)| tm < o)
                {
                    fall = Some((tm, n));
                }
            }
            fp = self.fall_at(p.next());
        }
        match (fall, met) {
            (Some((t, n)), _) => Some(Met::Fall(t, n)),
            (None, Some((m, p))) => Some(Met::Surface(m, p)),
            (None, None) => None,
        }
    }

    /// Table index + 1 of grid chunk `c` (relative to the grid), 0
    /// without.
    fn table(&self, c: IVec3) -> u32 {
        let d = self.dims.as_ivec3();
        if c.cmplt(IVec3::ZERO).any() || c.cmpge(d).any() {
            return 0;
        }
        let i = (c.x + d.x * (c.y + d.y * c.z)) as usize;
        self.grid.get(i).copied().unwrap_or(0)
    }

    /// Index + 1 of the first height page of brick `b` of grid chunk `c`,
    /// 0 without.
    fn brick_page(&self, c: IVec3, b: IVec3) -> u32 {
        match self.table(c) {
            0 => 0,
            table => {
                let i = self.cells()
                    + (table as usize - 1) * BRICK_VOXELS
                    + (b.x + 8 * b.y + 64 * b.z) as usize;
                self.grid.get(i).copied().unwrap_or(0)
            }
        }
    }

    /// Height page `page` (index + 1), when held.
    fn height_at(&self, page: u32) -> Option<HeightPage> {
        let o = (page as usize).checked_sub(1)? * HEIGHT_PAGE_WORDS;
        let words = self.heights.get(o..o + HEIGHT_PAGE_WORDS)?;
        let mut out = HeightPage::default();
        out.0.copy_from_slice(words);
        Some(out)
    }

    /// Fall page `page` (index + 1), when held.
    fn fall_at(&self, page: u32) -> Option<FallPage> {
        let o = (page as usize).checked_sub(1)? * FALL_PAGE_WORDS;
        let words = self.falls.get(o..o + FALL_PAGE_WORDS)?;
        let mut out = FallPage::default();
        out.0.copy_from_slice(words);
        Some(out)
    }
}

/// The axis face normal `n` leans to most (ties: x, then y).
fn major_face(n: Vec3) -> IVec3 {
    let m = n.abs();
    let mut face = IVec3::ZERO;
    let axis = if m.x >= m.y && m.x >= m.z {
        0
    } else if m.y >= m.z {
        1
    } else {
        2
    };
    face[axis] = if n[axis] < 0.0 { -1 } else { 1 };
    face
}

impl World {
    /// `hit` on still water's top face moved along `ray` to the surface
    /// the sea's waves give that water ([`crate::sea::waves_over`]): a
    /// few steps of the ray's height against the surface under it. (A
    /// crest standing in the ray's way before it reaches the water at
    /// rest is not met: the pick lands on the wave behind it.)
    fn on_waves(&self, ray: Ray, hit: Hit) -> Hit {
        let top = hit.level == 0 && hit.object.is_none() && hit.normal == IVec3::Y;
        if !top || ray.dir.y > -1e-3 || !self.materials.flows(hit.material) {
            return hit;
        }
        let vpm = crate::consts::VOXELS_PER_METER as f32;
        let mut t = hit.t;
        for _ in 0..4 {
            let p = ray.at_world(t);
            let Some((s, _)) = crate::sea::waves_over(self, p, 8) else {
                break;
            };
            t = (t - (p.y as f32 - s.y / vpm) / ray.dir.y).max(0.0);
        }
        Hit { t, ..hit }
    }

    /// [`World::raycast_shown`] that also stops at moving water
    /// ([`MovingWater::raycast`]), the nearer of the two, and meets still
    /// water at its surface under the sea's waves: what the pick sees, as
    /// the primary pass draws it (stages 6 and 7). A moving-water hit is
    /// a level 0 hit on the liquid the water simulation moves
    /// ([`crate::MaterialRegistry::first_liquid`], the renderer's choice
    /// too) at [`MovingHit::voxel`] with the axis face
    /// [`MovingHit::face`]. Without moving water and under a flat sea,
    /// exactly [`World::raycast_shown`].
    pub fn raycast_drawn(
        &self,
        ray: Ray,
        t_max: f32,
        distances: &[f32],
        sway: Option<&SwayParams>,
        moving: &MovingWater,
    ) -> Option<Hit> {
        let hit = self
            .raycast_shown(ray, t_max, distances, sway)
            .map(|h| self.on_waves(ray, h));
        if moving.is_empty() {
            return hit;
        }
        let Some(liquid) = self.materials.first_liquid() else {
            return hit;
        };
        let reach = hit.map_or(t_max, |h| h.t);
        match moving.raycast(ray, reach) {
            Some(m) => Some(m.hit(liquid, hit.map_or(0, |h| h.iterations))),
            None => hit,
        }
    }
}
