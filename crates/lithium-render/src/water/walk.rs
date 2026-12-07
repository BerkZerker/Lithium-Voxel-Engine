//! The CPU twin of the primary pass's walk over still water's surface
//! (`water_waves.wgsl` `wave_hit`; water-math §14), for tests:
//! the same steps in the same order over a small map, checked against a
//! ray marched in small steps over the same surface.
//!
//! The surface over a wet column is the bilinear patch between the
//! heights at its four corners (a corner's height is the mean of the
//! wet columns' tops around it, so patches meet). A pyramid of squares
//! holds the highest corner of the wet columns in each, the lowest of
//! their corners and flat surfaces, and whether any of its columns is
//! dry; the walk passes a square the ray stays over or under (under a
//! lake on a floating island, say), and looks at the columns of the
//! others.

use glam::{IVec2, IVec3, Vec2, Vec3};
// The patch's maths is the moving water's too (one implementation, core's).
use lithium_core::water::walk::{SURFACE_ON as ON, first_root, patch};

/// Most steps a walk takes (WGSL `WAVE_STEPS`).
pub(super) const STEPS: u32 = 160;
/// The step past a column's or square's side (WGSL `WAVE_EPS`).
const EPS: f32 = 1e-3;
/// The pyramid's bounds are kept to this share of a voxel (WGSL
/// `WAVE_KEY_FIX`).
const KEY_FIX: f32 = 8.0;

/// What a walk found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Found {
    /// The ray met the surface at `t` from above.
    Top(f32),
    /// It entered the water's side at `t` (a crest beside a dry column,
    /// or the body's side).
    Side(f32),
    /// Past the flat surface, in a trough, it left the water into a dry
    /// column's solid voxel at `t`.
    Bed(f32),
}

/// A small map: a square of columns, the water over them and the world
/// around.
#[derive(Debug, Clone)]
pub(super) struct Field {
    /// Columns a side (a power of two).
    pub(super) size: i32,
    /// Per column: whether it holds open water.
    pub(super) wet: Vec<bool>,
    /// Per column: the first air layer over its water (the flat world's
    /// surface) or, dry, over its ground.
    pub(super) surface: Vec<i32>,
    /// Per column: its water's drawn top (the rest level and the waves).
    pub(super) top: Vec<f32>,
    /// Per corner, `(size + 1)²`: the surface's height.
    pub(super) corner: Vec<f32>,
    /// Per level, per square of `2^(level + 1)` columns: the highest
    /// corner of its wet columns and the lowest of their corners and
    /// flat surfaces, in eighths of a voxel ([`KEY_FIX`]), and whether a
    /// column of it is dry (`None`: none wet).
    pub(super) pyramid: Vec<Vec<Option<(f32, f32, bool)>>>,
}

impl Field {
    /// The map of `size` columns a side with the given water.
    pub(super) fn new(size: i32, wet: Vec<bool>, surface: Vec<i32>, top: Vec<f32>) -> Self {
        let n = size as usize;
        let at = |x: i32, z: i32| (0..size).contains(&x) && (0..size).contains(&z);
        let mut corner = vec![0.0; (n + 1) * (n + 1)];
        for z in 0..=size {
            for x in 0..=size {
                let (mut sum, mut count) = (0.0, 0);
                for (dx, dz) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
                    let (cx, cz) = (x + dx, z + dz);
                    if at(cx, cz) && wet[(cz * size + cx) as usize] {
                        sum += top[(cz * size + cx) as usize];
                        count += 1;
                    }
                }
                if count > 0 {
                    corner[z as usize * (n + 1) + x as usize] = sum / count as f32;
                }
            }
        }
        let mut field = Self {
            size,
            wet,
            surface,
            top,
            corner,
            pyramid: Vec::new(),
        };
        // A column's bound, then squares of four.
        let mut level: Vec<Option<(f32, f32, bool)>> = (0..size * size)
            .map(|i| {
                let c = IVec2::new(i % size, i / size);
                field.wet[i as usize].then(|| {
                    let h = field.corners(c);
                    let hi = h.iter().copied().fold(f32::MIN, f32::max);
                    let lo = h.iter().copied().fold(f32::MAX, f32::min);
                    let lo =
                        ((lo * KEY_FIX).floor() / KEY_FIX).min(field.surface[i as usize] as f32);
                    ((hi * KEY_FIX).ceil() / KEY_FIX, lo, false)
                })
            })
            .collect();
        let mut side = size;
        while side > 1 {
            let half = side / 2;
            let next = (0..half * half)
                .map(|i| {
                    let (x, z) = (i % half * 2, i / half * 2);
                    let mut out = None;
                    let mut dry = false;
                    for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let k = level[((z + dz) * side + x + dx) as usize];
                        out = match (out, k) {
                            (None, k) => k,
                            (o, None) => o,
                            (Some((a, b, e)), Some((c, d, f))) => {
                                Some((a.max(c), b.min(d), e || f))
                            }
                        };
                        dry |= k.is_none();
                    }
                    out.map(|(a, b, e)| (a, b, e || dry))
                })
                .collect::<Vec<_>>();
            field.pyramid.push(next.clone());
            level = next;
            side = half;
        }
        field
    }

    fn index(&self, c: IVec2) -> Option<usize> {
        ((0..self.size).contains(&c.x) && (0..self.size).contains(&c.y))
            .then(|| (c.y * self.size + c.x) as usize)
    }

    /// Whether column `c` holds open water.
    pub(super) fn is_wet(&self, c: IVec2) -> bool {
        self.index(c).is_some_and(|i| self.wet[i])
    }

    /// The heights at column `c`'s corners: `(0,0)`, `(1,0)`, `(0,1)`,
    /// `(1,1)`.
    pub(super) fn corners(&self, c: IVec2) -> [f32; 4] {
        let n = self.size as usize + 1;
        let i = c.y as usize * n + c.x as usize;
        [
            self.corner[i],
            self.corner[i + 1],
            self.corner[i + n],
            self.corner[i + n + 1],
        ]
    }

    /// Whether the world's voxel `v` is water (under a wet column's flat
    /// surface: the twin's water has no bed).
    pub(super) fn liquid(&self, v: IVec3) -> bool {
        let c = IVec2::new(v.x, v.z);
        self.index(c)
            .is_some_and(|i| self.wet[i] && v.y < self.surface[i])
    }

    /// Whether the world's voxel `v` is solid (under a dry column's
    /// ground).
    pub(super) fn solid(&self, v: IVec3) -> bool {
        let c = IVec2::new(v.x, v.z);
        self.index(c)
            .is_some_and(|i| !self.wet[i] && v.y < self.surface[i])
    }
}

fn safe(d: f32) -> f32 {
    if d.abs() < 1e-8 {
        1e-8f32.copysign(d)
    } else {
        d
    }
}

/// The walk of the ray `a + d t` (level voxels) from `t0` to `t1` over
/// `field`. `flat`: where the flat world's water was met (the first
/// trace's hit on a liquid; `None` when it met something else, at
/// `t1`): past it the ray is in a trough, where a dry column's solid
/// voxel ends it, so only squares of wet columns are passed. `under`: the ray starts under the surface (the camera
/// inside a crest): it sees out. Returns what it found and the steps it
/// took ([`STEPS`]: it gave up).
pub(super) fn walk(
    field: &Field,
    a: Vec3,
    d: Vec3,
    (t0, t1): (f32, f32),
    flat: Option<f32>,
    mut under: bool,
) -> (Option<Found>, u32) {
    let inv = Vec3::new(1.0 / safe(d.x), 1.0 / safe(d.y), 1.0 / safe(d.z));
    let pos = [inv.x > 0.0, inv.z > 0.0];
    let top_level = field.pyramid.len() as i32 - 1;
    let Some((hi, lo, _)) = field.pyramid.last().and_then(|l| l[0]) else {
        return (None, 0);
    };
    // The part of the ray between the map's highest and lowest surface.
    let (t_hi, t_lo) = ((hi - a.y) * inv.y, (lo - 1.0 - a.y) * inv.y);
    let (t0, t1) = (t0.max(t_hi.min(t_lo)), t1.min(t_hi.max(t_lo)));
    // From the squares the ray's way from the highest surface to the
    // lowest about spans.
    let run = (t1 - t0).min((hi - lo) * inv.y.abs()) * d.x.abs().max(d.z.abs());
    let mut lvl = (run.max(1.0).log2().ceil() as i32 - 1).clamp(0, top_level);
    let mut t = t0;
    for k in 0..STEPS {
        if t >= t1 {
            return (None, k);
        }
        let q = Vec2::new(a.x + d.x * t, a.z + d.z * t);
        // The column the ray is in: a point on a side counts in the
        // column it moves into.
        let cell = |q: f32, pos: bool| if pos { q.floor() } else { q.ceil() - 1.0 };
        let cl = Vec2::new(cell(q.x, pos[0]), cell(q.y, pos[1]));
        let c = IVec2::new(cl.x as i32, cl.y as i32);
        // Where the ray leaves the square of `side` columns at `lo`.
        let exit = |lo: Vec2, side: f32| {
            let far = |lo: f32, pos: bool| if pos { lo + side } else { lo };
            let tx = (far(lo.x, pos[0]) - a.x) * inv.x;
            let tz = (far(lo.y, pos[1]) - a.z) * inv.z;
            tx.min(tz).min(t1)
        };
        if lvl < 0 {
            let te = exit(cl, 1.0);
            if field.is_wet(c) {
                let h = field.corners(c);
                let g = |t: f32| {
                    let p = a + d * t;
                    let f = (Vec2::new(p.x, p.z) - cl).clamp(Vec2::ZERO, Vec2::ONE);
                    p.y - patch(h, f)
                };
                let (g_in, g_out) = (g(t), g(te));
                if g_in < -ON {
                    if under {
                        under = g_out < 0.0;
                    } else {
                        // Into the water's side: a crest's, over the
                        // flat surface, or the body's.
                        let y = a.y + d.y * t;
                        let i = field.index(c).expect("a wet column is in the map");
                        let v = IVec3::new(c.x, y.floor() as i32, c.y);
                        if y >= field.surface[i] as f32 || field.liquid(v) {
                            return (Some(Found::Side(t)), k);
                        }
                    }
                } else {
                    under = false;
                    if g_in <= 0.0 {
                        return (Some(Found::Top(t)), k);
                    }
                    // Along the ray the height over a bilinear patch is
                    // a quadratic: through its values at the column's
                    // sides and half way, its first root.
                    if let Some(s) = first_root(g_in, g(0.5 * (t + te)), g_out) {
                        return (Some(Found::Top(t + (te - t) * s)), k);
                    }
                }
            } else {
                under = false;
                if flat.is_some_and(|f| t > f) {
                    let y = a.y + d.y * t;
                    if field.solid(IVec3::new(c.x, y.floor() as i32, c.y)) {
                        return (Some(Found::Bed(t)), k);
                    }
                }
            }
            t = te + EPS;
            lvl = 0;
            continue;
        }
        let shift = lvl + 1;
        let s = IVec2::new(c.x >> shift, c.y >> shift);
        let side = (1 << shift) as f32;
        let tx = exit(
            Vec2::new((s.x << shift) as f32, (s.y << shift) as f32),
            side,
        );
        let squares = field.size >> shift;
        let key = ((0..squares).contains(&s.x) && (0..squares).contains(&s.y))
            .then(|| field.pyramid[lvl as usize][(s.y * squares + s.x) as usize])
            .flatten();
        let (y0, y1) = (a.y + d.y * t, a.y + d.y * tx);
        // Past the flat surface before the square's end: in a trough.
        let trough = flat.is_some_and(|f| tx > f);
        let pass = match key {
            None => !trough,
            Some((hi, lo, dry)) => !(trough && dry) && (y0.min(y1) >= hi || y0.max(y1) < lo - ON),
        };
        if pass {
            t = tx + EPS;
            lvl = (lvl + 1).min(top_level);
        } else {
            lvl -= 1;
        }
    }
    (None, STEPS)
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

    const SIZE: i32 = 64;

    /// A pond with a ragged shore and waves of a few lengths, its flat
    /// surface at `rest`; around it ground `bank` voxels over that.
    fn pond(rng: &mut Rng, rest: i32, bank: i32, height: f32) -> Field {
        let waves: Vec<[f32; 4]> = (0..5)
            .map(|_| {
                [
                    rng.range(-0.6, 0.6),
                    rng.range(-0.6, 0.6),
                    rng.range(0.0, std::f32::consts::TAU),
                    rng.range(0.2, 1.0),
                ]
            })
            .collect();
        let centre = Vec2::new(rng.range(24.0, 40.0), rng.range(24.0, 40.0));
        let radius = rng.range(12.0, 26.0);
        let (mut wet, mut surface, mut top) = (Vec::new(), Vec::new(), Vec::new());
        for z in 0..SIZE {
            for x in 0..SIZE {
                let p = Vec2::new(x as f32 + 0.5, z as f32 + 0.5);
                let ragged = radius + 2.0 * (p.x * 0.9).sin() + 1.5 * (p.y * 1.3).cos();
                let w = p.distance(centre) < ragged;
                let wave: f32 = waves
                    .iter()
                    .map(|k| k[3] * (k[0] * p.x + k[1] * p.y + k[2]).sin())
                    .sum();
                wet.push(w);
                surface.push(if w { rest } else { rest + bank });
                top.push(rest as f32 + height * wave / 2.5);
            }
        }
        Field::new(SIZE, wet, surface, top)
    }

    /// The same ray by small steps: the first of the walk's three ends.
    fn marched(field: &Field, a: Vec3, d: Vec3, t1: f32, flat: Option<f32>) -> Option<Found> {
        let dt = 2e-3;
        let column = |p: Vec3| IVec2::new(p.x.floor() as i32, p.z.floor() as i32);
        let over = |p: Vec3| {
            let c = column(p);
            field.is_wet(c).then(|| {
                let f = Vec2::new(p.x, p.z) - c.as_vec2();
                p.y - patch(field.corners(c), f)
            })
        };
        let mut before = over(a);
        let mut t = dt;
        while t < t1 {
            let p = a + d * t;
            let now = over(p);
            match (before, now) {
                (Some(b), Some(n)) if b >= 0.0 && n < 0.0 => return Some(Found::Top(t)),
                (None, Some(n)) if n < 0.0 => {
                    let c = column(p);
                    let i = (c.y * field.size + c.x) as usize;
                    let v = IVec3::new(c.x, p.y.floor() as i32, c.y);
                    if p.y >= field.surface[i] as f32 || field.liquid(v) {
                        return Some(Found::Side(t));
                    }
                }
                (Some(_), None) | (None, None) if flat.is_some_and(|f| t > f) => {
                    let c = column(p);
                    if field.solid(IVec3::new(c.x, p.y.floor() as i32, c.y)) {
                        return Some(Found::Bed(t));
                    }
                }
                _ => {}
            }
            before = now;
            t += dt;
        }
        None
    }

    /// Where the flat world stops the ray: `(t, whether on water)`.
    fn flat_hit(field: &Field, a: Vec3, d: Vec3) -> Option<(f32, bool)> {
        let dt = 2e-3;
        let mut t = 0.0;
        while t < 400.0 {
            let p = a + d * t;
            let v = IVec3::new(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
            if field.liquid(v) {
                return Some((t, true));
            }
            if field.solid(v) {
                return Some((t, false));
            }
            if p.y < -40.0 || p.y > 80.0 {
                return None;
            }
            t += dt;
        }
        None
    }

    fn same(a: Option<Found>, b: Option<Found>, slack: f32) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(Found::Top(x)), Some(Found::Top(y)))
            | (Some(Found::Side(x)), Some(Found::Side(y)))
            | (Some(Found::Bed(x)), Some(Found::Bed(y))) => (x - y).abs() <= slack,
            // A ray that enters a column's side within `ON` of its patch
            // is on the top to the walk and in the side to the march:
            // the same point.
            (Some(Found::Top(x)), Some(Found::Side(y)))
            | (Some(Found::Side(x)), Some(Found::Top(y))) => (x - y).abs() <= 0.01,
            _ => false,
        }
    }

    #[test]
    fn the_walk_finds_what_a_marched_ray_finds() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut tops, mut sides, mut beds, mut none) = (0, 0, 0, 0);
        let mut most = 0;
        for round in 0..40 {
            let height = [0.0, 0.3, 2.0, 6.0][round % 4];
            let bank = [1, 3, 12][round % 3];
            let field = pond(&mut rng, 10, bank, height);
            for _ in 0..400 {
                // From over the highest wave, towards the pond or along
                // it.
                let a = Vec3::new(
                    rng.range(-20.0, 84.0),
                    rng.range(10.0 + height + 0.5, 40.0),
                    rng.range(-20.0, 84.0),
                );
                let to = Vec3::new(
                    rng.range(14.0, 50.0),
                    rng.range(10.0 - height - 3.0, 10.0 + height),
                    rng.range(14.0, 50.0),
                );
                let d = (to - a).normalize();
                let first = flat_hit(&field, a, d);
                let (t1, flat) = match first {
                    Some((t, true)) => (400.0, Some(t)),
                    Some((t, false)) => (t, None),
                    None => (400.0, None),
                };
                let want = marched(&field, a, d, t1, flat);
                let (got, steps) = walk(&field, a, d, (0.0, t1), flat, false);
                assert!(steps < STEPS, "round {round}: a {a:?} d {d:?}: gave up");
                most = most.max(steps);
                // A grazing ray moves far for a small change of height.
                let slack = 0.02 + 0.05 / d.y.abs().max(0.02);
                assert!(
                    same(got, want, slack),
                    "round {round}: a {a:?} d {d:?}: the walk {got:?}, marched {want:?}"
                );
                match got {
                    Some(Found::Top(_)) => tops += 1,
                    Some(Found::Side(_)) => sides += 1,
                    Some(Found::Bed(_)) => beds += 1,
                    None => none += 1,
                }
            }
        }
        // Every end is exercised.
        assert!(
            tops > 4000 && sides > 40 && beds > 60 && none > 500,
            "{tops} {sides} {beds} {none}"
        );
        // 76 on these 64-column maps.
        assert!(most < 120, "{most} steps");
    }

    #[test]
    fn a_camera_inside_a_crest_sees_out() {
        let mut rng = Rng(77);
        let field = pond(&mut rng, 10, 3, 4.0);
        let mut seen = 0;
        for z in 20..44 {
            for x in 20..44 {
                let c = IVec2::new(x, z);
                let i = (z * SIZE + x) as usize;
                let around =
                    (-2..=2).all(|dz| (-2..=2).all(|dx| field.is_wet(c + IVec2::new(dx, dz))));
                if !around || field.top[i] < 11.0 {
                    continue;
                }
                // Just under the crest, over the flat surface.
                let a = Vec3::new(x as f32 + 0.5, 10.2, z as f32 + 0.5);
                if a.y >= patch(field.corners(c), Vec2::splat(0.5)) - 0.1 {
                    continue;
                }
                let d = Vec3::new(0.3, 0.9, 0.2).normalize();
                assert_eq!(walk(&field, a, d, (0.0, 400.0), None, true).0, None);
                seen += 1;
            }
        }
        assert!(seen > 10, "{seen} crests");
    }
}
