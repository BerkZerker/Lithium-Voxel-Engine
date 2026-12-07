//! The decay pipeline (generation.md §16, generation-math §13): how a
//! structure is aged, broken, fallen and grown over. Every step is a pure
//! function of the position in metres and the structure's decay
//! parameters, with noise wavelengths of a metre or more, so every level
//! of detail shows the same ruin.
//!
//! 1. **Age** `a` in `[0, 1]`: the set's range, a hash, times the decay
//!    field at the start ([`DecayField`]: harder near the Scar's craters,
//!    whose blast also sets the way things fell), times each member's own
//!    factor.
//! 2. **Skyline**: each member's walls stand to a broken height
//!    `h0 + (h1 - h0) s(x, z)`, `s` falling with age and a two-octave
//!    noise, in 25 cm courses. A column test, so nothing is left floating.
//! 3. **Fracture planes**: whole sides (or slabs: a bridge's spans) fall
//!    to a stump behind a jagged vertical plane.
//! 4. **Erosion**: edges and corners chip in a hashed pattern; roofs stay
//!    only over walls at full height; floors hole in patches; thin parts
//!    fail first.
//! 5. **Material ageing**: each role is a chain of materials (new to
//!    ruined); 50 cm blocks step along it with age.
//! 6. **Rubble**: what fell is heaped in mounds at the walls' feet,
//!    leaning one way, about half the lost volume.
//! 7. **Overgrowth**: moss on wall tops, vines down the faces, grass on
//!    the floors (the flora stage's, thinned).

use glam::{Vec2, Vec3};

use super::shape::{Class, Prim, Shape, Xf};
use crate::hash::{hash2, hash3, next, unit, value2};
use crate::math::noise::gradient2;
use crate::math::{cos, sin};
use crate::terrain::field::Fields;

/// Height of a masonry course the skyline steps in, metres.
pub const COURSE: f32 = 0.25;
/// Edge of an ageing block, metres (a level 0 brick: blocks inside a
/// thick wall pack into uniform bricks).
pub const BLOCK: f32 = 0.5;

/// How strongly the world has decayed at a place: a factor on a
/// structure's age, `base (1 + scar s)` with `s` the Scar's influence
/// there (1 at a crater's centre, 0 outside every crater), so ruins
/// nearer a blast are more broken.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecayField {
    /// The factor everywhere (1.0 is the sets' own ages).
    pub base: f32,
    /// How much more a crater's centre ages things (1.0: twice).
    pub scar: f32,
}

/// What the decay field says at a place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Exposure {
    /// The factor on age.
    pub factor: f32,
    /// Inside a crater's reach, the blast's direction there (unit, x and
    /// z): the way walls fell.
    pub blast: Option<Vec2>,
}

impl DecayField {
    /// The field at `(x, z)` metres.
    pub fn at(&self, fields: &Fields, x: f32, z: f32) -> Exposure {
        match fields.scar_at(x, z) {
            Some(s) if s.influence > 0.0 => {
                let (ox, oz) = s.outward(x, z);
                Exposure {
                    factor: self.base * (1.0 + self.scar * s.influence),
                    blast: Some(Vec2::new(ox, oz)),
                }
            }
            _ => Exposure {
                factor: self.base,
                blast: None,
            },
        }
    }
}

/// A fracture: past a jagged vertical plane (or inside a slab) walls
/// fall to a stump.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut {
    /// A point on the plane (x, z).
    pub at: Vec2,
    /// Its normal: the fallen side is where `(p - at) . n > 0`.
    pub n: Vec2,
    /// Half width of a slab cut (`None`: a half space).
    pub half: Option<f32>,
    /// What share of the height the stump keeps.
    pub low: f32,
}

/// A structure's decay parameters (pure function of its start).
#[derive(Debug, Clone, PartialEq)]
pub struct Decay {
    /// Age in `[0, 1]`.
    pub age: f32,
    /// The noises' seed.
    pub seed: u32,
    /// The way things fell (unit, x and z).
    pub lean: Vec2,
    /// Fracture planes.
    pub cuts: Vec<Cut>,
    /// Moss on wall tops, share of the top at full age.
    pub moss: f32,
    /// Vine strands, share of a face at full age.
    pub vines: f32,
}

/// The decay values of one column (x, z), shared by every member.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnDecay {
    /// Skyline noise in `[0, 1]` (high: lower walls).
    pub n: f32,
    /// Floor noise in `[0, 1]` (low: a hole).
    pub floor: f32,
    /// Cap on the skyline share from the fracture planes (1: none).
    pub cap: f32,
    /// A hash in `[0, 1)` per 25 cm column: the broken top's jag.
    pub fine: f32,
}

impl Decay {
    /// Parameters for a structure of age range `age` (`[lo, hi]`, 0-1),
    /// the decay field `field` at its start, hash `h`, around `centre`
    /// with half size `half` (x, z).
    pub fn new(age: (f32, f32), field: Exposure, h: u32, centre: Vec2, half: Vec2) -> Self {
        let mut r = h;
        let mut rnd = || {
            r = next(r);
            unit(r)
        };
        let a = ((age.0 + (age.1 - age.0) * rnd()) * field.factor).clamp(0.0, 1.0);
        let az = rnd() * std::f32::consts::TAU;
        // Near a crater things fell away from the blast, give or take
        // 20 degrees; elsewhere any way.
        let lean = match field.blast {
            Some(b) => {
                let turn = (az / std::f32::consts::TAU - 0.5) * 0.7;
                Vec2::new(
                    b.x * cos(turn) - b.y * sin(turn),
                    b.x * sin(turn) + b.y * cos(turn),
                )
            }
            None => Vec2::new(cos(az), sin(az)),
        };
        let mut cuts = Vec::new();
        // Older ruins lose whole sides: up to two planes across the
        // structure, the fallen side leaning away.
        for k in 0..2 {
            if rnd() < a - 0.35 - 0.3 * k as f32 {
                let turn = (rnd() - 0.5) * 2.0;
                let n = Vec2::new(
                    lean.x * cos(turn) - lean.y * sin(turn),
                    lean.x * sin(turn) + lean.y * cos(turn),
                );
                let reach = half.dot(n.abs());
                cuts.push(Cut {
                    at: centre + n * reach * (rnd() * 0.8 - 0.2),
                    n,
                    half: None,
                    low: 0.05 + 0.25 * rnd(),
                });
            }
        }
        Self {
            age: a,
            seed: next(r),
            lean,
            cuts,
            moss: 0.55,
            vines: 0.12,
        }
    }

    /// The decay values of column `(x, z)`.
    pub fn column(&self, x: f32, z: f32) -> ColumnDecay {
        let g = gradient2(self.seed, x / 4.5, z / 4.5);
        let v = value2(self.seed ^ 0x51, x / 1.3, z / 1.3);
        let n = (0.5 + 0.55 * g + 0.5 * (v - 0.5)).clamp(0.0, 1.0);
        let floor = value2(self.seed ^ 0xF1, x / 1.7, z / 1.7);
        let mut cap = 1.0f32;
        for (i, c) in self.cuts.iter().enumerate() {
            let p = Vec2::new(x, z) - c.at;
            let along = p.perp_dot(c.n);
            let jag = 1.4 * gradient2(self.seed ^ (0xC0 + i as u32), along / 2.5, 0.5)
                + 0.5 * (value2(self.seed ^ (0xD0 + i as u32), along / 0.7, 3.0) - 0.5);
            let d = p.dot(c.n) + jag;
            let fallen = match c.half {
                None => d > 0.0,
                Some(h) => d.abs() < h,
            };
            if fallen {
                let stump = c.low * (0.6 + 0.8 * v);
                cap = cap.min(stump);
            }
        }
        let fine = unit(hash2(
            self.seed ^ 0xF17E,
            (x / COURSE).floor() as i32,
            (z / COURSE).floor() as i32,
        ));
        ColumnDecay {
            n,
            floor,
            cap,
            fine,
        }
    }

    /// The share of its height a member of age `a` keeps at a column.
    #[inline]
    pub fn skyline(a: f32, col: &ColumnDecay) -> f32 {
        (1.15 - a * (0.55 + 0.9 * col.n))
            .clamp(0.0, 1.0)
            .min(col.cap)
    }

    /// The top of a member standing `h0..h1` (world metres) at a column,
    /// stepped in courses.
    #[inline]
    pub fn keep_top(a: f32, h0: f32, h1: f32, col: &ColumnDecay) -> f32 {
        let s = Self::skyline(a, col);
        let jag = if s < 0.999 {
            (col.fine - 0.5) * 1.1 * a
        } else {
            0.0
        };
        let top = h0 + (h1 - h0) * s + jag;
        (top / COURSE).floor() * COURSE
    }

    /// Whether a floor voxel at this column has fallen through.
    #[inline]
    pub fn floor_hole(a: f32, col: &ColumnDecay) -> bool {
        col.floor < a * 0.7 - 0.22
    }

    /// The step along a material chain of `len` entries for the block
    /// holding `p`, at age `a`.
    #[inline]
    pub fn age_step(&self, a: f32, p: Vec3, len: usize) -> usize {
        if len <= 1 {
            return 0;
        }
        let b = (p / BLOCK).floor().as_ivec3();
        let u = unit(hash3(self.seed ^ 0xA6E, b.x, b.y, b.z));
        // Weathering comes in patches (stains, damp corners) a few metres
        // across, with the blocks inside them differing a little.
        let patch = value2(
            self.seed ^ 0x57A1,
            (p.x + 0.7 * p.y) / 3.0,
            (p.z - 0.4 * p.y) / 3.0,
        );
        let f = (a * (0.15 + 0.85 * patch + 0.45 * u)).clamp(0.0, 0.999);
        (f * len as f32) as usize
    }

    /// Whether a thin part (glass, bars) at `p` has failed.
    #[inline]
    pub fn thin_failed(&self, a: f32, p: Vec3) -> bool {
        let b = (p / (0.5 * BLOCK)).floor().as_ivec3();
        unit(hash3(self.seed ^ 0x7417, b.x, b.y, b.z)) < a * 1.15
    }

    /// Whether an edge voxel at `p`, `edge` metres from two faces, has
    /// chipped away.
    #[inline]
    pub fn chipped(&self, a: f32, p: Vec3, edge: f32) -> bool {
        if edge > 0.4 {
            return false;
        }
        let b = (p / LUMP_CHIP).floor().as_ivec3();
        edge < 0.4 * a * unit(hash3(self.seed ^ 0xC419, b.x, b.y, b.z))
    }

    /// Whether the top voxel of a wall at `(x, z)` carries moss.
    #[inline]
    pub fn mossy(&self, a: f32, x: f32, z: f32) -> bool {
        value2(self.seed ^ 0x3055, x / 1.6, z / 1.6) < self.moss * (0.35 + 0.65 * a)
    }

    /// How far down from the top a vine strand at face position `u`
    /// (metres along the face) hangs, as a share of the member's height
    /// (0: no strand).
    #[inline]
    pub fn vine(&self, a: f32, face: u32, u: f32) -> f32 {
        let k = (u / 0.25).floor() as i32;
        let h = hash2(self.seed ^ 0x7111 ^ face, k, 17);
        if unit(h) < self.vines * a {
            0.25 + 0.6 * unit(next(h))
        } else {
            0.0
        }
    }
}

/// Lump size of chipping, metres.
const LUMP_CHIP: f32 = 0.25;

/// Heap the rubble of `prims`' walls (world frame) into mounds: for each
/// wall of a member that lost height, about half the lost volume in one
/// to four mounds at its foot, offset to the lean side. `rubble` is the
/// role the mounds take; `ages` and `spans` give each member's age and
/// world height range.
pub fn plan_rubble(
    prims: &[Prim],
    decay: &Decay,
    ages: &[f32],
    spans: &[(f32, f32)],
    out: &mut Vec<Prim>,
) {
    let mut h = decay.seed ^ 0x2B1;
    let mut rnd = || {
        h = next(h);
        unit(h)
    };
    for p in prims {
        // A buried wall's lost stone is the rock's: no heap in its room.
        if p.class != Class::Wall
            || p.breach
            || !matches!(p.shape, Shape::Box | Shape::Arcade { .. })
        {
            continue;
        }
        let a = ages[p.member as usize];
        let (h0, h1) = spans[p.member as usize];
        let (lo, hi) = p.bounds();
        let size = hi - lo;
        let along_x = size.x >= size.z;
        let (len, thick) = if along_x {
            (size.x, size.z)
        } else {
            (size.z, size.x)
        };
        let height = (hi.y.min(h1) - lo.y.max(h0)).max(0.0);
        let lost = (a * 1.0 - 0.15).clamp(0.0, 0.9);
        let volume = 0.5 * len * thick * height * lost;
        if volume < 0.3 || len < 1.0 {
            continue;
        }
        let count = ((len / 10.0).ceil() as usize).clamp(1, 3);
        let v = volume / count as f32;
        // A half ellipsoid of radii (r, 0.35 r, 0.8 r) holds 0.19 pi r^3.
        let r0 = (v / (0.19 * std::f32::consts::PI)).cbrt().clamp(0.6, 3.5);
        let normal = if along_x { Vec2::Y } else { Vec2::X };
        let side = if normal.dot(decay.lean) >= 0.0 {
            1.0
        } else {
            -1.0
        };
        for _ in 0..count {
            let r = r0 * (0.6 + 0.7 * rnd());
            let u = 0.15 + 0.7 * rnd();
            let s = if rnd() < 0.75 { side } else { -side };
            let off = s * (0.5 * thick + 0.15 * r);
            let c = if along_x {
                Vec2::new(lo.x + u * len, 0.5 * (lo.z + hi.z) + off)
            } else {
                Vec2::new(0.5 * (lo.x + hi.x) + off, lo.z + u * len)
            };
            let (rx, rz) = if along_x { (r, 0.8 * r) } else { (0.8 * r, r) };
            // On the member's ground, whatever height the wall stood at.
            let base = h0 - 0.6;
            out.push(Prim {
                shape: Shape::Mound {
                    seed: (rnd() * 4.0e9) as u32,
                },
                lo: Vec3::new(c.x - rx, base, c.y - rz),
                hi: Vec3::new(c.x + rx, base + 0.6 + 0.28 * r, c.y + rz),
                xf: Xf::ID,
                role: p.role,
                class: Class::Rubble,
                member: p.member,
                anchor: p.anchor,
                breach: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skyline_falls_with_age_and_cuts_cap_it() {
        let col = ColumnDecay {
            n: 0.5,
            floor: 0.5,
            cap: 1.0,
            fine: 0.5,
        };
        let young = Decay::skyline(0.1, &col);
        let old = Decay::skyline(0.9, &col);
        assert!(young > 0.9 && old < 0.3, "{young} {old}");
        let cut = ColumnDecay { cap: 0.1, ..col };
        assert!(Decay::skyline(0.1, &cut) <= 0.1);
        let top = Decay::keep_top(0.5, 10.0, 16.0, &col);
        assert_eq!(top, (top / COURSE).round() * COURSE);
    }

    #[test]
    fn decay_is_a_pure_function_of_its_inputs() {
        let at = |factor, blast| Exposure { factor, blast };
        let a = Decay::new(
            (0.4, 0.9),
            at(1.0, None),
            77,
            Vec2::new(10.0, -4.0),
            Vec2::splat(8.0),
        );
        let b = Decay::new(
            (0.4, 0.9),
            at(1.0, None),
            77,
            Vec2::new(10.0, -4.0),
            Vec2::splat(8.0),
        );
        assert_eq!(a, b);
        assert_eq!(a.column(3.3, 9.1), b.column(3.3, 9.1));
        let c = Decay::new((0.4, 0.9), at(0.0, None), 77, Vec2::ZERO, Vec2::splat(8.0));
        assert_eq!(c.age, 0.0, "the decay field scales age");
        // A blast sets the lean within 20 degrees of its direction.
        let d = Decay::new(
            (0.4, 0.9),
            at(1.0, Some(Vec2::Y)),
            77,
            Vec2::ZERO,
            Vec2::splat(8.0),
        );
        assert!(d.lean.dot(Vec2::Y) > 0.93, "{}", d.lean);
    }
}
