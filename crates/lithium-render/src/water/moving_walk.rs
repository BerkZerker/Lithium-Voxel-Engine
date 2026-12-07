//! The tests of the CPU twin of the primary ray's walk through one brick of
//! moving water's surface (`water_moving.wgsl` `moving_brick`;
//! water-math §29). The walk itself is core's (`lithium_core::water::walk`,
//! [`HeightPage::walk`]): the one CPU implementation, which the pick uses
//! too. Here it is checked against a ray marched in small steps through the
//! same water.
//!
//! A brick's page ([`HeightPage`]) holds the surface's height at its
//! 3 x 3 cell corners, now and a tick before. Over a cell (4 voxels a
//! side) the surface is the bilinear patch between its four corners,
//! each blended between its two heights; the cell's water lies from its
//! floor up to the patch. The ray crosses at most three of the brick's
//! four cells: in each it either meets the patch from above (the first
//! root of a quadratic, as still water's walk) or, entering the cell
//! under the patch and over the floor, has met the water's side.

use glam::{Vec2, Vec3};
use lithium_core::water::walk::{SURFACE_CELL as CELL, SURFACE_ON as ON, SurfaceMet as Met, patch};
use lithium_core::water::{HEIGHT_FIX, HeightPage};

/// The step past a cell's side, in `t` (WGSL: a thousandth of a voxel
/// along the ray; the tests' rays are a voxel long).
const EPS: f32 = 1e-3;

/// Cell `q`'s four corner heights `blend` of the way from the heights a
/// tick before to the heights now.
fn corners(page: &HeightPage, q: usize, blend: f32) -> [f32; 4] {
    page.cell_corners(q, blend)
}

fn safe(d: f32) -> f32 {
    if d.abs() < 1e-8 {
        1e-8f32.copysign(d)
    } else {
        d
    }
}

/// The walk of the ray `a + d t` (voxels from the brick's low corner)
/// from `t0` to `t1`, both inside the brick, over `page`'s surface at
/// `blend` between its two snapshots.
fn walk(page: &HeightPage, a: Vec3, d: Vec3, seg: (f32, f32), blend: f32) -> Option<Met> {
    page.walk(a, d, seg, blend, EPS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.next()
        }
    }

    /// A page with a surface around `mid` voxels that leans and moves by
    /// up to `rough`, over the cells of `mask`, water to the brick's
    /// floor and under.
    fn page(rng: &mut Rng, mid: f32, rough: f32, mask: u32) -> HeightPage {
        let mut p = HeightPage::default();
        for k in 0..9 {
            let now = mid + rng.range(-rough, rough);
            let before = now + rng.range(-0.5, 0.5) * rough;
            let fix = |v: f32| (v * HEIGHT_FIX as f32).round() as i32;
            p.set_corner(k, fix(now), fix(before));
        }
        for q in 0..4 {
            if (mask >> q) & 1 == 1 {
                p.set_cell(q, -8);
            }
        }
        p
    }

    /// Whether point `p` of the brick is in `page`'s water.
    fn wet(page: &HeightPage, p: Vec3, blend: f32) -> bool {
        let c = (Vec2::new(p.x, p.z) / CELL)
            .floor()
            .clamp(Vec2::ZERO, Vec2::ONE);
        let q = c.x as usize + 2 * c.y as usize;
        page.cell(q).is_some_and(|floor| {
            let f = (Vec2::new(p.x, p.z) - c * CELL) / CELL;
            p.y >= floor as f32 && p.y < patch(corners(page, q, blend), f)
        })
    }

    /// The same ray by small steps: where it is first in the water.
    fn marched(
        page: &HeightPage,
        a: Vec3,
        d: Vec3,
        (t0, t1): (f32, f32),
        blend: f32,
    ) -> Option<f32> {
        let dt = 1e-3;
        let mut t = t0;
        while t < t1 {
            if wet(page, a + d * t, blend) {
                return Some(t);
            }
            t += dt;
        }
        None
    }

    /// The part of the ray inside the brick `[0, 8]³`.
    fn clip(a: Vec3, d: Vec3) -> Option<(f32, f32)> {
        let (mut t0, mut t1) = (0.0f32, f32::MAX);
        for i in 0..3 {
            let inv = 1.0 / safe(d[i]);
            let (x, y) = ((0.0 - a[i]) * inv, (8.0 - a[i]) * inv);
            t0 = t0.max(x.min(y));
            t1 = t1.min(x.max(y));
        }
        (t0 < t1).then_some((t0, t1))
    }

    #[test]
    fn the_walk_finds_what_a_marched_ray_finds() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let (mut tops, mut sides, mut none) = (0, 0, 0);
        for round in 0..300 {
            let rough = [0.0, 0.4, 1.5, 3.5][round % 4];
            // Every cell, or some: water beside dry cells shows sides.
            let mask = if round % 3 == 0 {
                0xF
            } else {
                1 + (rng.next() * 15.0) as u32
            };
            let mid = rng.range(1.5, 6.5);
            let pg = page(&mut rng, mid, rough, mask);
            let blend = [0.0, 0.3, 1.0][round % 3];
            for _ in 0..60 {
                // From outside the brick, over or beside it, through it.
                let a = Vec3::new(
                    rng.range(-6.0, 14.0),
                    rng.range(-2.0, 16.0),
                    rng.range(-6.0, 14.0),
                );
                let to = Vec3::new(
                    rng.range(0.5, 7.5),
                    rng.range(0.0, 8.0),
                    rng.range(0.5, 7.5),
                );
                let d = (to - a).normalize();
                let Some(seg) = clip(a, d) else { continue };
                let want = marched(&pg, a, d, seg, blend);
                let got = walk(&pg, a, d, seg, blend);
                // A grazing ray moves far for a small change of height,
                // and the walk counts a ray within ON of a patch as on it.
                let slack = 0.01 + 0.06 / d.y.abs().max(0.03);
                let same = match (got, want) {
                    (None, None) => true,
                    (Some(g), Some(w)) => (g.t() - w).abs() <= slack,
                    // Within ON of the surface for a stretch too short to
                    // matter: the march may see a sliver the walk passes.
                    (None, Some(w)) => !wet(&pg, a + d * (w + 0.05), blend),
                    (Some(g), None) => {
                        let p = a + d * g.t();
                        (0..4).any(|q| {
                            pg.cell(q).is_some() && {
                                let c = Vec2::new((q % 2) as f32, (q / 2) as f32) * CELL;
                                let f =
                                    ((Vec2::new(p.x, p.z) - c) / CELL).clamp(Vec2::ZERO, Vec2::ONE);
                                (p.y - patch(corners(&pg, q, blend), f)).abs() <= 2.0 * ON
                            }
                        })
                    }
                };
                assert!(
                    same,
                    "round {round}: a {a:?} d {d:?} seg {seg:?}: walk {got:?}, marched {want:?}"
                );
                match got {
                    Some(Met::Top { .. }) => tops += 1,
                    Some(Met::Side { .. }) => sides += 1,
                    None => none += 1,
                }
            }
        }
        assert!(
            tops > 3000 && sides > 800 && none > 800,
            "{tops} {sides} {none}"
        );
    }

    #[test]
    fn under_a_cells_floor_is_not_its_water() {
        let mut p = HeightPage::default();
        for k in 0..9 {
            p.set_corner(k, 7 * HEIGHT_FIX, 7 * HEIGHT_FIX);
        }
        // Water from layer 5 up to 7: a stream on a ledge.
        for q in 0..4 {
            p.set_cell(q, 5);
        }
        // Under the ledge, level: nothing.
        let a = Vec3::new(-1.0, 2.5, 3.0);
        assert_eq!(walk(&p, a, Vec3::X, (1.0, 9.0), 1.0), None);
        // Into the stream's side.
        let a = Vec3::new(-1.0, 6.0, 3.0);
        assert_eq!(
            walk(&p, a, Vec3::X, (1.0, 9.0), 1.0),
            Some(Met::Side { t: 1.0, q: 0 })
        );
        // Down onto it.
        let a = Vec3::new(2.0, 9.0, 6.0);
        let got = walk(&p, a, Vec3::NEG_Y, (1.0, 9.0), 1.0);
        assert!(
            matches!(got, Some(Met::Top { t, q: 2, .. }) if (t - 2.0).abs() < 1e-4),
            "{got:?}"
        );
    }

    #[test]
    fn the_surface_moves_between_its_two_heights() {
        let mut p = HeightPage::default();
        for k in 0..9 {
            p.set_corner(k, 6 * HEIGHT_FIX, 2 * HEIGHT_FIX);
        }
        for q in 0..4 {
            p.set_cell(q, 0);
        }
        let a = Vec3::new(3.0, 8.0, 3.0);
        for (blend, y) in [(0.0, 2.0), (0.5, 4.0), (1.0, 6.0)] {
            let got = walk(&p, a, Vec3::NEG_Y, (0.0, 8.0), blend).map(|m| m.t());
            assert!(
                got.is_some_and(|t| (t - (8.0 - y)).abs() < 1e-4),
                "{blend}: {got:?}"
            );
        }
    }
}
