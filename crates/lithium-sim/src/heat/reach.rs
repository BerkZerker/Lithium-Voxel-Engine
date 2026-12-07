//! Spherical heat reach: the field keeps one temperature per brick, while
//! rules sample per voxel. Every brick that holds a heat source radiates
//! from the centroid of its source voxels over a sphere of its hottest
//! source's `reach_voxels`, with a smooth integer falloff. Outside every
//! sphere a voxel is at the ambient temperature, whatever its brick's cell
//! holds.
//!
//! Lengths are in sixteenths of a voxel (Q4) so a centroid needs no
//! rounding to a voxel; squared lengths are `i64`, the falloff `i128`.
//! Everything is integer and the radiants are a list in key order, so
//! the result is identical across platforms and thread counts.

use glam::IVec3;
use lithium_core::World;
use rayon::prelude::*;

use super::{HeatField, NO_WAKE, pack, unpack};
use crate::exec::may_hold;
use crate::state::loaded;

/// Sixteenths per voxel.
pub(crate) const Q: i32 = 16;

/// One brick holding a heat source, as the rules feel it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Radiant {
    /// The brick's key.
    pub(crate) key: u64,
    /// The centroid of its source voxels, global voxel coordinates in
    /// sixteenths.
    pub(crate) c: IVec3,
    /// Its cell's temperature minus the ambient, m°C (negative: a cold
    /// source).
    pub(crate) delta: i32,
    /// Its reach squared, sixteenths squared.
    pub(crate) r2: i64,
}

/// The heat a voxel feels: the falloff `delta (1 - d^2/R^2)^2` of one
/// radiant at squared distance `d2` (0 at and past the reach), m°C,
/// rounded towards zero (heat-math §4).
#[inline]
pub(crate) fn falloff(delta: i32, r2: i64, d2: i64) -> i32 {
    if d2 >= r2 {
        return 0;
    }
    let q = (r2 - d2) as i128;
    let mag = (delta.unsigned_abs() as i128 * q * q / (r2 as i128 * r2 as i128)) as i32;
    if delta < 0 { -mag } else { mag }
}

/// The centre of voxel `v` in sixteenths.
#[inline]
pub(crate) fn centre(v: IVec3) -> IVec3 {
    v * Q + Q / 2
}

/// Squared distance from `c` to the nearest voxel centre of brick `b`,
/// sixteenths squared (a lower bound on any of its voxels' distance).
#[inline]
pub(crate) fn nearest2(c: IVec3, b: IVec3) -> i64 {
    let lo = b * 8 * Q + Q / 2;
    let hi = lo + 7 * Q;
    let d = c.clamp(lo, hi) - c;
    d.as_i64vec3().length_squared()
}

/// What a voxel feels from the radiants: (temperature, whether any
/// sphere holds it). The hottest positive and the coldest negative
/// contribution add to the ambient, so the order of the radiants never
/// matters.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Felt {
    hot: i32,
    cold: i32,
    reached: bool,
}

impl Felt {
    /// Fold in one radiant's contribution at squared distance `d2`.
    #[inline]
    pub(crate) fn add(&mut self, r: &Radiant, d2: i64) {
        if d2 >= r.r2 {
            return;
        }
        self.reached = true;
        let f = falloff(r.delta, r.r2, d2);
        self.hot = self.hot.max(f);
        self.cold = self.cold.min(f);
    }

    /// The temperature over `ambient` and whether any sphere held it.
    pub(crate) fn finish(self, ambient: i32) -> (i32, bool) {
        (ambient + self.hot + self.cold, self.reached)
    }
}

/// Most key ranges a brick's neighbourhood spans (`(2k + 1)^2` with `k`
/// at most 3 bricks: [`super::settings::MAX_REACH`] is 24 voxels).
const MAX_RANGES: usize = 49;

/// The radiants that can reach one brick: up to [`MAX_RANGES`] ranges of
/// the field's radiant list (one per row of bricks along x), found once
/// per brick and read for each of its voxels.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Near {
    ranges: [(u32, u32); MAX_RANGES],
    n: u8,
}

impl Near {
    /// No radiant.
    pub(crate) const NONE: Near = Near {
        ranges: [(0, 0); MAX_RANGES],
        n: 0,
    };

    /// The radiants of `list` (in key order) that may reach brick `b`
    /// from up to `k` bricks away.
    pub(crate) fn of(list: &[Radiant], b: IVec3, k: i32) -> Near {
        let mut near = Near::NONE;
        if list.is_empty() || k == 0 {
            return near;
        }
        for dz in -k..=k {
            for dy in -k..=k {
                let row = b + IVec3::new(0, dy, dz);
                let (Some(lo), Some(hi)) = (pack(row - IVec3::X * k), pack(row + IVec3::X * k))
                else {
                    continue;
                };
                let start = list.partition_point(|r| r.key < lo);
                let end = start + list[start..].partition_point(|r| r.key <= hi);
                if start < end {
                    near.ranges[near.n as usize] = (start as u32, end as u32);
                    near.n += 1;
                }
            }
        }
        near
    }

    /// Every radiant in the ranges.
    pub(crate) fn iter<'a>(&'a self, list: &'a [Radiant]) -> impl Iterator<Item = &'a Radiant> {
        self.ranges[..self.n as usize]
            .iter()
            .flat_map(move |&(s, e)| &list[s as usize..e as usize])
    }

    /// What voxel `v` feels.
    pub(crate) fn felt(&self, list: &[Radiant], v: IVec3) -> Felt {
        let p = centre(v);
        let mut f = Felt::default();
        for r in self.iter(list) {
            f.add(r, (p - r.c).as_i64vec3().length_squared());
        }
        f
    }

    /// Bounds on what brick `b`'s voxels feel over `ambient`: (lowest,
    /// highest) temperature, `None` when no sphere touches the brick.
    pub(crate) fn bounds(&self, list: &[Radiant], b: IVec3, ambient: i32) -> Option<(i32, i32)> {
        let (mut hot, mut cold, mut reached) = (0, 0, false);
        for r in self.iter(list) {
            let d2 = nearest2(r.c, b);
            if d2 >= r.r2 {
                continue;
            }
            reached = true;
            let f = falloff(r.delta, r.r2, d2);
            hot = hot.max(f);
            cold = cold.min(f);
        }
        reached.then_some((ambient + cold, ambient + hot))
    }
}

/// Sum of source voxel positions in brick-local sixteenths and their
/// count, as [`super::HeatField::count`] gathers them.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Centroid {
    pub(crate) sum: IVec3,
    pub(crate) n: i32,
}

impl Centroid {
    /// Add `n` source voxels at local `(x, y, z)` (x the sum of their x).
    #[inline]
    pub(crate) fn add(&mut self, sx: i32, y: i32, z: i32, n: i32) {
        self.sum += IVec3::new(sx, y * n, z * n);
        self.n += n;
    }

    /// The global centroid of brick `b`'s sources in sixteenths (its
    /// centre without any).
    pub(crate) fn global(&self, b: IVec3) -> IVec3 {
        let base = b * 8 * Q;
        if self.n == 0 {
            return base + 4 * Q;
        }
        // Voxel centres: (16 sum + 8 n) / n, all non-negative.
        base + (self.sum * Q + IVec3::splat(Q / 2 * self.n)) / self.n
    }
}

/// What the field gives the rules of one tick: their brick's cell, the
/// ambient and the heat each voxel feels (`SimView::temperature_at`).
#[derive(Clone, Copy)]
pub(crate) struct HeatRead<'a> {
    pub(crate) field: &'a HeatField,
}

impl HeatRead<'_> {
    /// Brick `b`'s cell temperature, if it is in the field.
    pub(crate) fn cell(&self, b: IVec3) -> Option<i32> {
        self.field.cells.get(&pack(b)?).map(|c| c.t)
    }

    /// The ambient, m°C (`[heat] ambient_c`).
    pub(crate) fn ambient(&self) -> i32 {
        self.field.k.ambient
    }

    /// The radiants that may reach brick `b`.
    pub(crate) fn near(&self, b: IVec3) -> Near {
        self.field.near_of(b)
    }

    /// Voxel `v`'s temperature and whether a source's sphere holds it,
    /// with `near` the radiants of its brick.
    pub(crate) fn felt(&self, near: &Near, v: IVec3) -> (i32, bool) {
        near.felt(&self.field.radiants, v).finish(self.ambient())
    }

    /// Bounds on brick `b`'s voxels' temperatures, `None` when no
    /// source's sphere touches it.
    pub(crate) fn bounds(&self, near: &Near, b: IVec3) -> Option<(i32, i32)> {
        near.bounds(&self.field.radiants, b, self.ambient())
    }
}

impl HeatField {
    /// Rebuild the radiants from the source cells after the step, and
    /// wake the bricks that the spheres of the sources stepped this tick
    /// reach where a near-heat row could act (heat-math §4).
    pub(super) fn radiate(&mut self, world: &World, t: u64) {
        let a = self.k.ambient;
        let t32 = t as u32;
        let mut radiants = std::mem::take(&mut self.radiants);
        radiants.clear();
        for (&key, c) in self.cells.iter() {
            if c.weight == 0 || c.src == 0 {
                continue;
            }
            // A cell restored from a save has no centroid yet: the
            // world's voxels give the one it had (every write since its
            // last count would have recounted it).
            let centroid = match self.centroids.get(&key) {
                Some(&p) => p,
                None => self.count(world, unpack(key)).3,
            };
            radiants.push(Radiant {
                key,
                c: centroid,
                delta: c.t - a,
                r2: self.table.reach2[c.src as usize],
            });
        }
        for r in &radiants {
            self.centroids.entry(r.key).or_insert(r.c);
        }
        if self.any_wake {
            // Each stepped radiant's sphere in parallel (pure reads; the
            // wakes are sorted after, so their order is not the result's).
            let mut wakes = std::mem::take(&mut self.wakes);
            let field = &*self;
            wakes.par_extend(
                radiants
                    .par_iter()
                    .filter(|r| field.cells.get(&r.key).is_some_and(|c| c.last == t32))
                    .flat_map_iter(|r| {
                        let mut out = Vec::new();
                        field.wake_reach(world, r, &mut out);
                        out
                    }),
            );
            wakes.sort_unstable_by_key(|b| (b.z, b.y, b.x));
            wakes.dedup();
            self.wakes = wakes;
        }
        self.radiants = radiants;
        self.stats.woken = self.wakes.len() as u32;
    }

    /// Push to `out` the loaded bricks in radiant `r`'s sphere that hold a
    /// material whose near-heat threshold the heat there passes (a cold
    /// source: any near-heat material).
    fn wake_reach(&self, world: &World, r: &Radiant, out: &mut Vec<IVec3>) {
        let a = self.k.ambient;
        let home = unpack(r.key);
        // Its own reach in bricks: ceil(R / 8), R = sqrt(r2) / 16.
        let k = (r.r2.isqrt() as i32 / Q + 7) / 8;
        let cold = r.delta < 0;
        for dz in -k..=k {
            for dy in -k..=k {
                for dx in -k..=k {
                    let b = home + IVec3::new(dx, dy, dz);
                    let d2 = nearest2(r.c, b);
                    if d2 >= r.r2 || !loaded(world, b >> 3) {
                        continue;
                    }
                    let felt = a + falloff(r.delta, r.r2, d2);
                    let passes = |w: i32| w != NO_WAKE && (cold || felt > w);
                    let wake = match pack(b).and_then(|key| self.cells.get(&key)) {
                        Some(c) => passes(c.wake),
                        None => may_hold(world, b, |m| passes(self.wake_table[m as usize])),
                    };
                    if wake {
                        out.push(b);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radiant(v: IVec3, reach: i64) -> Radiant {
        Radiant {
            key: pack(v >> 3).unwrap(),
            c: centre(v),
            delta: 100_000,
            r2: (16 * reach).pow(2),
        }
    }

    #[test]
    fn reach_is_a_sphere_not_a_cube() {
        let r = radiant(IVec3::new(4, 4, 4), 8);
        let list = [r];
        let near = Near::of(&list, IVec3::ZERO, 1);
        let at = |d: IVec3| near.felt(&list, IVec3::new(4, 4, 4) + d).finish(15_000);
        // On an axis: 7 voxels is inside, 8 is outside.
        assert!(at(IVec3::new(7, 0, 0)).1);
        assert!(at(IVec3::new(0, -7, 0)).1);
        assert!(!at(IVec3::new(8, 0, 0)).1);
        assert!(!at(IVec3::new(0, 0, -8)).1);
        // On the diagonal: (4, 4, 4) is 6.9 voxels away, inside; (5, 5, 5)
        // is 8.7 away, outside, though a cube of half-width 7 holds it.
        assert!(at(IVec3::new(4, 4, 4)).1);
        assert!(!at(IVec3::new(5, 5, 5)).1);
        assert!(!at(IVec3::new(-5, 5, -5)).1);
        // Equal distances feel equal heat in every direction.
        let axis = at(IVec3::new(0, 0, 5)).0;
        assert_eq!(axis, at(IVec3::new(-5, 0, 0)).0);
        assert_eq!(at(IVec3::new(3, 4, 0)).0, axis);
        assert_eq!(at(IVec3::new(0, -4, 3)).0, axis);
        // Hottest at the source, falling to the ambient at the edge.
        assert_eq!(at(IVec3::ZERO).0, 115_000);
        assert!(at(IVec3::new(7, 0, 0)).0 > 15_000);
        assert_eq!(at(IVec3::new(8, 0, 0)).0, 15_000);
    }

    #[test]
    fn falloff_is_smooth_and_symmetric_for_cold() {
        let r2 = (16 * 8i64).pow(2);
        assert_eq!(falloff(1000, r2, 0), 1000);
        // Half the radius: (3/4)^2.
        assert_eq!(falloff(1000, r2, r2 / 4), 562);
        assert_eq!(falloff(-1000, r2, r2 / 4), -562);
        assert_eq!(falloff(1000, r2, r2), 0);
        // Monotone.
        let mut last = i32::MAX;
        for d in 0..=128i64 {
            let f = falloff(900_000, r2, d * d);
            assert!(f <= last);
            last = f;
        }
    }

    #[test]
    fn a_cold_source_cools_its_sphere() {
        let mut r = radiant(IVec3::new(4, 4, 4), 6);
        r.delta = -20_000;
        let list = [r];
        let near = Near::of(&list, IVec3::ZERO, 1);
        let (t, reached) = near.felt(&list, IVec3::new(5, 4, 4)).finish(15_000);
        assert!(reached && t < 0, "{t}");
        let (lo, hi) = near.bounds(&list, IVec3::ZERO, 15_000).unwrap();
        assert!(lo == -5_000 && hi == 15_000, "{lo} {hi}");
    }

    #[test]
    fn bounds_cover_every_voxel_of_a_brick() {
        let r = radiant(IVec3::new(9, 3, -2), 12);
        let list = [r];
        for b in [IVec3::ZERO, IVec3::new(2, 0, 0), IVec3::new(1, 1, -1)] {
            let near = Near::of(&list, b, 2);
            let bounds = near.bounds(&list, b, 0);
            for i in 0..512 {
                let v = b * 8 + IVec3::new(i & 7, (i >> 3) & 7, i >> 6);
                let (t, reached) = near.felt(&list, v).finish(0);
                if reached {
                    let (lo, hi) = bounds.expect("a reached voxel's brick is reached");
                    assert!(lo <= t && t <= hi);
                }
            }
        }
    }

    #[test]
    fn centroid_of_voxel_centres() {
        let mut c = Centroid::default();
        // Voxels x = 0 and 1 at y = 2, z = 3: centre (1.0, 2.5, 3.5).
        c.add(1, 2, 3, 2);
        assert_eq!(c.global(IVec3::ZERO), IVec3::new(16, 40, 56));
        assert_eq!(c.global(IVec3::new(-1, 0, 0)), IVec3::new(16 - 128, 40, 56));
        assert_eq!(Centroid::default().global(IVec3::ZERO), IVec3::splat(64));
    }
}
