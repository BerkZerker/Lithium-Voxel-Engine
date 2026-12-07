use glam::{DVec3, IVec3, UVec3, Vec2, Vec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::packed::PackedChunk;
use crate::testutil::mat::{STONE, WATER};
use crate::water::{FallSegment, HEIGHT_FIX};

/// Gravity of the tests, voxels a second squared (9.81 m/s²).
const G: f32 = 157.0;
/// Voxels a metre.
const VPM: f32 = VOXELS_PER_METER as f32;

/// xorshift64*: a fixed stream without a dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next()
    }

    fn point(&mut self, lo: Vec3, hi: Vec3) -> Vec3 {
        Vec3::new(
            self.range(lo.x, hi.x),
            self.range(lo.y, hi.y),
            self.range(lo.z, hi.z),
        )
    }
}

/// Moving water laid out as the simulation lays it: a grid of chunks,
/// tables of bricks, chained height and fall pages.
struct Build(MovingWater);

impl Build {
    fn new(origin: IVec3, dims: UVec3) -> Self {
        let mut m = MovingWater {
            origin,
            dims,
            fall_gravity: G,
            ..Default::default()
        };
        m.grid = vec![0; m.cells()];
        Self(m)
    }

    /// The grid slot of brick `gb`'s first height page (its chunk's
    /// table made on first use).
    fn slot(&mut self, gb: IVec3) -> usize {
        let m = &mut self.0;
        let c = (gb >> 3i32) - m.origin;
        let d = m.dims.as_ivec3();
        assert!(
            c.cmpge(IVec3::ZERO).all() && c.cmplt(d).all(),
            "{gb} in the grid"
        );
        let ci = (c.x + d.x * (c.y + d.y * c.z)) as usize;
        if m.grid[ci] == 0 {
            m.grid[ci] = ((m.grid.len() - m.cells()) / BRICK_VOXELS) as u32 + 1;
            m.grid.extend([0; BRICK_VOXELS]);
        }
        let b = gb & 7;
        m.cells() + (m.grid[ci] as usize - 1) * BRICK_VOXELS + (b.x + 8 * b.y + 64 * b.z) as usize
    }

    /// Chain `page` onto brick `gb`'s height pages.
    fn surface(&mut self, gb: IVec3, page: HeightPage) {
        let slot = self.slot(gb);
        let m = &mut self.0;
        m.heights.extend(page.0);
        let id = m.height_count() as u32;
        let mut last = m.grid[slot];
        if last == 0 {
            m.grid[slot] = id;
            return;
        }
        while m.height(last).next() != 0 {
            last = m.height(last).next();
        }
        m.heights[(last as usize - 1) * HEIGHT_PAGE_WORDS + 16] = id;
    }

    /// Add `s` (voxels from brick `gb`'s low corner) to the brick's
    /// falling water.
    fn fall(&mut self, gb: IVec3, s: &FallSegment) {
        let slot = self.slot(gb);
        if self.0.grid[slot] == 0 {
            self.surface(gb, HeightPage::default());
        }
        let m = &mut self.0;
        let first = m.grid[slot] as usize - 1;
        let new_page = |m: &mut MovingWater| {
            let mut p = FallPage::default();
            p.set_segment(0, s);
            m.falls.extend(p.0);
            m.fall_count() as u32
        };
        let mut fp = m.heights[first * HEIGHT_PAGE_WORDS + 17];
        if fp == 0 {
            m.heights[first * HEIGHT_PAGE_WORDS + 17] = new_page(m);
            return;
        }
        loop {
            let mut page = m.fall_page(fp);
            let o = (fp as usize - 1) * FALL_PAGE_WORDS;
            if page.len() < FALL_SEGMENTS {
                page.set_segment(page.len(), s);
                m.falls[o..o + FALL_PAGE_WORDS].copy_from_slice(&page.0);
                return;
            }
            if page.next() == 0 {
                m.falls[o + FALL_PAGE_WORDS - 1] = new_page(m);
                return;
            }
            fp = page.next();
        }
    }

    /// Add the global piece `s` (voxels) to every brick it may reach.
    fn piece(&mut self, s: &FallSegment) {
        let reach = s.half_width + s.thick[0].max(s.thick[1]) + 1.0;
        let lo = (s.p0.min(s.p1) - reach).floor().as_ivec3() >> 3i32;
        let hi = (s.p0.max(s.p1) + reach).floor().as_ivec3() >> 3i32;
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let gb = IVec3::new(x, y, z);
                    let shift = (gb * 8).as_vec3();
                    let local = FallSegment {
                        p0: s.p0 - shift,
                        p1: s.p1 - shift,
                        ..*s
                    };
                    self.fall(gb, &local);
                }
            }
        }
    }
}

/// A page whose surface lies around `mid` voxels, leaning and moving by
/// up to `rough`, over the cells of `mask`, its water down to `floor`.
fn page(rng: &mut Rng, mid: f32, rough: f32, mask: u32, floor: i32) -> HeightPage {
    let mut p = HeightPage::default();
    let fix = |v: f32| (v * HEIGHT_FIX as f32).round() as i32;
    for k in 0..9 {
        let now = mid + rng.range(-rough, rough);
        p.set_corner(k, fix(now), fix(now + rng.range(-1.0, 1.0)));
        p.set_slope(
            k,
            (rng.range(-20.0, 20.0)) as i32,
            (rng.range(-20.0, 20.0)) as i32,
        );
    }
    for q in 0..4 {
        if (mask >> q) & 1 == 1 {
            p.set_cell(q, floor);
        }
    }
    p
}

/// Whether global point `p` (voxels) is in the drawn water now: under
/// a surface of its brick over that cell's floor, or in one of its
/// brick's fall pieces.
fn wet(m: &MovingWater, p: Vec3) -> bool {
    let gb = p.floor().as_ivec3() >> 3i32;
    let l = p - (gb * 8).as_vec3();
    let c = (Vec2::new(l.x, l.z) / SURFACE_CELL)
        .floor()
        .clamp(Vec2::ZERO, Vec2::ONE);
    let q = c.x as usize + 2 * c.y as usize;
    let f = (Vec2::new(l.x, l.z) - c * SURFACE_CELL) / SURFACE_CELL;
    let under = m.surfaces(gb).take(MOVING_CHAIN).any(|pg| {
        pg.cell(q)
            .is_some_and(|floor| l.y >= floor as f32 && l.y < patch(pg.cell_corners(q, 1.0), f))
    });
    under
        || m.fall_pages(gb)
            .take(FALL_CHAIN)
            .any(|pg| (0..FALL_SEGMENTS).any(|i| pg.segment(i).is_some_and(|s| s.contains(l, G))))
}

/// The part of the ray `a + d t` inside the box `[lo, hi)`.
fn clip(a: Vec3, d: Vec3, lo: Vec3, hi: Vec3) -> Option<(f32, f32)> {
    let inv = 1.0 / safe_dir(d);
    let (t0, t1) = ((lo - a) * inv, (hi - a) * inv);
    let (near, far) = (t0.min(t1).max_element().max(0.0), t0.max(t1).min_element());
    (near < far).then_some((near, far))
}

/// Whether global point `p` (voxels) is in the voxel layer under a
/// cell's floor: water rests on ground, so a ray from under it meets the
/// ground (the world's hit, which ends the pick's walk) first.
fn ground(m: &MovingWater, p: Vec3) -> bool {
    let gb = p.floor().as_ivec3() >> 3i32;
    let l = p - (gb * 8).as_vec3();
    let c = (Vec2::new(l.x, l.z) / SURFACE_CELL)
        .floor()
        .clamp(Vec2::ZERO, Vec2::ONE);
    let q = c.x as usize + 2 * c.y as usize;
    m.surfaces(gb).take(MOVING_CHAIN).any(|pg| {
        pg.cell(q)
            .is_some_and(|floor| l.y < floor as f32 && l.y >= floor as f32 - 1.0)
    })
}

/// The same ray by small steps: where it is first in the water, and
/// where it ends (in the ground, or `t1`).
fn marched(m: &MovingWater, a: Vec3, d: Vec3, (t0, t1): (f32, f32), dt: f32) -> (Option<f32>, f32) {
    let mut t = t0;
    while t <= t1 {
        if wet(m, a + d * t) {
            return (Some(t), f32::MAX);
        }
        if ground(m, a + d * t) {
            return (None, t);
        }
        t += dt;
    }
    (None, f32::MAX)
}

/// A river across a chunk boundary (bricks of x 4 to 11, chunks 0 and
/// 1), some bricks with a ledge's second surface, and fall streams
/// pouring over it; and the middles of the falls' pieces.
fn river(rng: &mut Rng, bounds: bool) -> (Build, Vec<Vec3>) {
    let mut b = Build::new(IVec3::new(-1, -1, -1), UVec3::new(3, 2, 3));
    for x in 4..12 {
        for z in -2..3 {
            let gb = IVec3::new(x, 0, z);
            let rough = [0.0, 0.4, 1.5, 3.5][rng.range(0.0, 3.99) as usize];
            let mask = match rng.next() < 0.4 {
                true => 0xF,
                false => 1 + rng.range(0.0, 14.99) as u32,
            };
            if rng.next() < 0.25 {
                // Over and under a ledge.
                b.surface(gb, page(rng, 7.0, 0.5, mask, 5));
                b.surface(gb, page(rng, 2.0, 0.5, mask, -8));
            } else {
                let floor = [-8, 0, 2][rng.range(0.0, 2.99) as usize];
                let mid = rng.range(floor.max(0) as f32 + 1.5, 6.5);
                b.surface(gb, page(rng, mid, rough, mask, floor));
            }
        }
    }
    // Two sheets and a rod, cut into pieces as the simulation cuts them.
    let mut aims = Vec::new();
    for k in 0..3 {
        let from = rng.point(Vec3::new(40.0, 20.0, -10.0), Vec3::new(80.0, 30.0, 10.0));
        let v = match k {
            2 => Vec3::ZERO,
            _ => Vec3::new(rng.range(-30.0, 30.0), 0.0, rng.range(-30.0, 30.0)),
        };
        let at = |t: f32| from + v * t - Vec3::Y * (G * t * t / 2.0);
        let (half_width, n) = (rng.range(0.5, 3.0), 6);
        for i in 0..n {
            let (t0, t1) = (0.06 * i as f32, 0.06 * (i + 1) as f32);
            aims.push((at(t0) + at(t1)) / 2.0);
            b.piece(&FallSegment {
                p0: at(t0),
                p1: at(t1),
                half_width,
                thick: [rng.range(0.5, 4.0), rng.range(0.5, 4.0)],
                round: k == 2,
                foam: 255,
                stream: 0,
                t0,
                t1,
            });
        }
    }
    if bounds {
        b.0.bounds = Some((IVec3::new(0, -8, -24), IVec3::new(104, 40, 32)));
    }
    (b, aims)
}

#[test]
fn the_walk_finds_what_a_marched_ray_finds() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut tops, mut sides, mut falls, mut none, mut phantom) = (0, 0, 0, 0, 0);
    let dt = 2e-3;
    for scene in 0..4 {
        let (b, aims) = river(&mut rng, scene % 2 == 0);
        let m = &b.0;
        let corner = (m.origin * 64).as_vec3();
        // Where water may be: the river's bricks and the falls over them.
        let (lo, hi) = (Vec3::new(24.0, -8.0, -24.0), Vec3::new(104.0, 40.0, 32.0));
        for i in 0..250 {
            // Half from inside the grid's box, half from far outside it
            // and over the river.
            let a = match i % 2 {
                0 => rng.point(lo, hi),
                _ => rng.point(
                    Vec3::new(-100.0, 70.0, -100.0),
                    Vec3::new(-70.0, 100.0, -70.0),
                ),
            };
            if wet(m, a) || ground(m, a) {
                continue;
            }
            // A third toward the falls, the rest anywhere over the river.
            let to = match i % 3 {
                2 => aims[i / 3 % aims.len()] + rng.point(Vec3::splat(-2.0), Vec3::splat(2.0)),
                _ => rng.point(Vec3::new(32.0, 0.0, -16.0), Vec3::new(96.0, 24.0, 24.0)),
            };
            let d = (to - a).normalize();
            let Some(seg) = clip(a, d, lo, hi) else {
                continue;
            };
            let (want, end) = marched(m, a, d, seg, dt);
            let got = m.walk(a - corner, d, end);
            let slack = 4.0 * dt + 0.01 + 0.06 / d.y.abs().max(0.03);
            match (got, want) {
                (None, None) => none += 1,
                (Some(g), Some(w)) => {
                    assert!(
                        (g.t - w).abs() <= slack,
                        "scene {scene} ray {i}: a {a} d {d}: walk {g:?}, marched {w}"
                    );
                    assert!((g.normal.length() - 1.0).abs() < 1e-3, "{g:?}");
                    let v = (a + d * g.t - d * 1e-3).floor().as_ivec3();
                    assert!((g.voxel - v).abs().max_element() <= 1, "{g:?} {v}");
                    match (g.fall, g.face == IVec3::Y && g.normal.y > 0.0) {
                        (true, _) => falls += 1,
                        (false, true) => tops += 1,
                        (false, false) => sides += 1,
                    }
                }
                // A sliver the march caught by a hair.
                (None, Some(w)) => assert!(
                    !wet(m, a + d * (w + 0.05)),
                    "scene {scene} ray {i}: a {a} d {d}: marched {w}, walk nothing"
                ),
                // A graze within the walk's tolerance the march stepped over.
                (Some(_), None) => phantom += 1,
            }
        }
    }
    assert!(
        tops > 120 && sides > 100 && falls > 150 && none > 150,
        "{tops} {sides} {falls} {none}"
    );
    assert!(phantom * 50 <= tops + sides + falls, "{phantom}");
}

/// A level river 6 voxels deep over bricks x 4 to 7, z 0, its floor at
/// the brick's lowest layer.
fn level_river() -> MovingWater {
    let mut b = Build::new(IVec3::new(-1, -1, -1), UVec3::new(3, 2, 3));
    let mut p = HeightPage::default();
    for k in 0..9 {
        p.set_corner(k, 6 * HEIGHT_FIX, 6 * HEIGHT_FIX);
    }
    for q in 0..4 {
        p.set_cell(q, 0);
    }
    for x in 4..8 {
        b.surface(IVec3::new(x, 0, 0), p);
    }
    b.0.bounds = Some((IVec3::new(32, 0, 0), IVec3::new(64, 8, 8)));
    b.0
}

/// A ray from global voxel point `a` along `d`, its `t` in metres.
fn ray(a: Vec3, d: Vec3) -> Ray {
    Ray::new(a / VOXELS_PER_METER as f32, d)
}

#[test]
fn a_ray_from_the_side_of_a_river_stops_at_its_side() {
    let m = level_river();
    let got = m.raycast(ray(Vec3::new(-10.0, 3.0, 4.5), Vec3::X), 10.0);
    let h = got.expect("the river's side");
    assert!((h.t * VPM - 42.0).abs() < 1e-3, "{h:?}");
    assert_eq!(
        (h.face, h.normal, h.fall),
        (IVec3::NEG_X, Vec3::NEG_X, false)
    );
    assert_eq!(h.voxel, IVec3::new(32, 3, 4), "within the brick met");
    // Over the water, level: nothing; under its floor: nothing.
    assert_eq!(
        m.raycast(ray(Vec3::new(-10.0, 6.5, 4.5), Vec3::X), 10.0),
        None
    );
    assert_eq!(
        m.raycast(ray(Vec3::new(-10.0, -0.5, 4.5), Vec3::X), 10.0),
        None
    );
    // From above: its surface, up.
    let h = m
        .raycast(ray(Vec3::new(40.5, 20.0, 4.5), Vec3::NEG_Y), 10.0)
        .expect("its surface");
    assert!((h.t * VPM - 14.0).abs() < 1e-3, "{h:?}");
    assert_eq!((h.face, h.voxel), (IVec3::Y, IVec3::new(40, 6, 4)));
    assert!((h.normal - Vec3::Y).length() < 1e-5, "{h:?}");
    // Not within reach.
    assert_eq!(
        m.raycast(ray(Vec3::new(40.5, 20.0, 4.5), Vec3::NEG_Y), 13.0 / VPM),
        None
    );
}

#[test]
fn a_fall_is_met_before_the_surface_behind_it() {
    let mut b = Build(level_river());
    // A rod falling straight down into the river at x 48.
    b.piece(&FallSegment {
        p0: Vec3::new(48.0, 20.0, 4.0),
        p1: Vec3::new(48.0, 2.0, 4.0),
        half_width: 1.0,
        thick: [0.0; 2],
        round: true,
        foam: 255,
        stream: 0,
        t0: 0.0,
        t1: 0.4,
    });
    b.0.bounds = Some((IVec3::new(32, 0, 0), IVec3::new(64, 24, 8)));
    let m = &b.0;
    let h = m
        .raycast(ray(Vec3::new(40.0, 12.0, 4.0), Vec3::X), 10.0)
        .expect("the rod's side, over the river");
    assert!(h.fall && (h.t * VPM - 7.0).abs() < 1e-3, "{h:?}");
    assert_eq!(h.face, IVec3::NEG_X);
    // Over the river, the rod; past it, the river's own surface again.
    let h = m
        .raycast(ray(Vec3::new(48.0, 30.0, 4.0), Vec3::NEG_Y), 10.0)
        .expect("the rod's top");
    assert!(h.fall && h.face == IVec3::Y, "{h:?}");
    let h = m
        .raycast(ray(Vec3::new(52.5, 30.0, 4.0), Vec3::NEG_Y), 10.0)
        .expect("the river beside it");
    assert!(!h.fall && (h.t * VPM - 24.0).abs() < 1e-3, "{h:?}");
}

/// Stone under y 0, air over it, in a world of four chunks a side.
fn stone_world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = match c.y < 0 {
            true => PackedChunk::uniform(STONE),
            false => PackedChunk::empty(),
        };
        w.insert_packed(0, c, &p).expect("insert");
    }
    w
}

#[test]
fn a_pick_through_a_river_stops_at_its_surface() {
    let w = stone_world();
    // A river 4 voxels deep on the ground, bricks x and z -4 to 3.
    let mut b = Build::new(IVec3::new(-1, 0, -1), UVec3::new(2, 1, 2));
    let mut p = HeightPage::default();
    for k in 0..9 {
        p.set_corner(k, 4 * HEIGHT_FIX, 4 * HEIGHT_FIX);
    }
    for q in 0..4 {
        p.set_cell(q, 0);
    }
    for x in -4..4 {
        for z in -4..4 {
            b.surface(IVec3::new(x, 0, z), p);
        }
    }
    b.0.bounds = Some((IVec3::new(-32, 0, -32), IVec3::new(32, 8, 32)));
    let r = Ray::from_world(DVec3::new(0.3, 2.0, 0.2), Vec3::new(0.3, -1.0, 0.1));
    let bed = w.raycast_shown(r, 64.0, &[], None).expect("the bed");
    let hit = w
        .raycast_drawn(r, 64.0, &[], None, &b.0)
        .expect("the river");
    assert!(hit.t < bed.t, "{hit:?} before {bed:?}");
    assert_eq!(w.materials.first_liquid(), Some(WATER));
    assert_eq!((hit.material, hit.normal, hit.level), (WATER, IVec3::Y, 0));
    assert_eq!(hit.object, None);
    assert!(
        (r.at_world(hit.t).y - 4.0 / VPM as f64).abs() < 1e-4,
        "{hit:?}"
    );
    assert_eq!(hit.voxel.y, 4, "the voxel the surface lies in");
    // Beyond reach of the river, the world's hit.
    assert_eq!(w.raycast_drawn(r, 0.5, &[], None, &b.0), None);
}

#[test]
fn without_moving_water_the_pick_is_the_worlds() {
    let w = stone_world();
    let none = MovingWater::default();
    for (o, d) in [
        (DVec3::new(0.3, 2.0, 0.2), Vec3::new(0.3, -1.0, 0.1)),
        (DVec3::new(-1.0, 0.5, 1.0), Vec3::new(1.0, -0.05, -0.2)),
        (DVec3::new(0.0, 1.0, 0.0), Vec3::Y),
    ] {
        let r = Ray::from_world(o, d);
        assert_eq!(
            w.raycast_drawn(r, 64.0, &[], None, &none),
            w.raycast_shown(r, 64.0, &[], None)
        );
        assert_eq!(none.raycast(r, 64.0), None);
    }
}

mod inside;
mod waves;
