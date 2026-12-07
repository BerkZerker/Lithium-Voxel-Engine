//! The analytic primitives structures are made of (generation-math
//! §13): boxes, arcades, cylinders, vaults, gables, stairs, rubble mounds
//! and leaning stones, each a pure inside test at a point in metres, so a
//! structure has the same shape at every level of detail (a voxel is
//! inside when its centre is).
//!
//! Primitives live in a local frame placed by quarter turns about +y and
//! a translation ([`Xf`]): walls stay axis-aligned in the world, which
//! packs them into far fewer bricks than walls at an angle.

use glam::{Vec2, Vec3};

use crate::hash::{hash3, unit};

/// A quarter-turn rotation about +y followed by a translation, mapping
/// a local frame into its parent's. Turn 1 maps +x to +z.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xf {
    /// Quarter turns, 0-3.
    pub rot: u8,
    /// Translation, metres.
    pub t: Vec3,
}

impl Xf {
    /// No turn, no translation.
    pub const ID: Self = Self {
        rot: 0,
        t: Vec3::ZERO,
    };

    /// A turn of `rot` quarters, then a move by `t`.
    pub fn new(rot: u8, t: Vec3) -> Self {
        Self { rot: rot & 3, t }
    }

    /// `v` turned by `rot` quarter turns.
    #[inline]
    pub fn turn(rot: u8, v: Vec3) -> Vec3 {
        match rot & 3 {
            0 => v,
            1 => Vec3::new(-v.z, v.y, v.x),
            2 => Vec3::new(-v.x, v.y, -v.z),
            _ => Vec3::new(v.z, v.y, -v.x),
        }
    }

    /// Local point `p` in the parent frame.
    #[inline]
    pub fn apply(&self, p: Vec3) -> Vec3 {
        Self::turn(self.rot, p) + self.t
    }

    /// Parent point `p` in the local frame.
    #[inline]
    pub fn inverse(&self, p: Vec3) -> Vec3 {
        Self::turn(4 - self.rot, p - self.t)
    }

    /// This frame placed inside `parent` (local -> parent -> grandparent).
    pub fn then(&self, parent: &Xf) -> Xf {
        Xf {
            rot: (self.rot + parent.rot) & 3,
            t: parent.apply(self.t),
        }
    }

    /// The parent-frame bounds of the local box `lo..hi`.
    pub fn bounds(&self, lo: Vec3, hi: Vec3) -> (Vec3, Vec3) {
        let a = self.apply(lo);
        let b = self.apply(hi);
        (a.min(b), a.max(b))
    }
}

/// A horizontal direction: 0 = +x, 1 = +z, 2 = -x, 3 = -z (a quarter
/// turn adds one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dir(pub u8);

impl Dir {
    /// The direction turned by `rot` quarter turns.
    pub fn turned(self, rot: u8) -> Dir {
        Dir((self.0 + rot) & 3)
    }

    /// The opposite direction.
    pub fn back(self) -> Dir {
        Dir((self.0 + 2) & 3)
    }

    /// Unit vector on the ground plane (x, z).
    pub fn vec(self) -> Vec2 {
        match self.0 & 3 {
            0 => Vec2::X,
            1 => Vec2::Y,
            2 => -Vec2::X,
            _ => -Vec2::Y,
        }
    }
}

/// The form of a primitive inside its local box `lo..hi`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// The whole box.
    Box,
    /// The box with round-headed openings through its depth (z),
    /// repeated along x every `pitch` metres from `lo.x`: each `width`
    /// wide, open from `sill` to `spring` (local heights over `lo.y`) and
    /// arched `rise` higher. Windows, arcades and bridge spans.
    Arcade {
        /// Distance between opening centres.
        pitch: f32,
        /// Opening width.
        width: f32,
        /// Bottom of the openings over the box's floor.
        sill: f32,
        /// Where the arch springs, over the box's floor.
        spring: f32,
        /// Height of the arch over the spring line.
        rise: f32,
    },
    /// An upright cylinder filling the box's xz square (radius half its
    /// x size), hollow inside `inner` metres: towers, wells, columns.
    Cylinder {
        /// Inner radius (0: solid).
        inner: f32,
    },
    /// A barrel vault along x: a half cylinder over the box's floor of
    /// radius half its z size, hollow inside `inner`.
    Vault {
        /// Inner radius (0: solid).
        inner: f32,
    },
    /// A pitched roof along x: a prism with its ridge at the top centre,
    /// a shell `thick` metres thick (0: solid).
    Gable {
        /// Shell thickness, measured across.
        thick: f32,
    },
    /// `steps` steps rising along +x, solid under them.
    Stairs {
        /// Number of steps.
        steps: u8,
    },
    /// A heap of rubble: a half ellipsoid on the box's floor whose
    /// surface is blocky (0.35 m lumps).
    Mound {
        /// The lumps' hash.
        seed: u32,
    },
    /// A box of half size (`hx`, `hz`) centred in the local box, turned
    /// by any angle about +y (`cos`, `sin`) and leaning `lean` metres
    /// along its own x per metre of height: standing stones.
    Leaning {
        /// Cosine of the turn.
        cos: f32,
        /// Sine of the turn.
        sin: f32,
        /// Half length.
        hx: f32,
        /// Half depth.
        hz: f32,
        /// Lean per metre of height.
        lean: f32,
    },
}

/// How a primitive weathers (generation.md §16, the decay pipeline).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Masonry and timber: cut to the member's broken skyline, chipped
    /// at edges, aged, mossed on top and grown over with vines.
    Wall,
    /// Roofs and vault shells: stay only where the walls under them
    /// still stand to their full height.
    Roof,
    /// Floors and paving: holed in patches where the ground shows.
    Floor,
    /// Glass, bars, rails, fences: fail first, in small pieces.
    Thin,
    /// Fallen material: no further decay.
    Rubble,
    /// Foundations and anything that must stay whole.
    Solid,
    /// Empty space cut into the terrain: rooms underground, a doorway
    /// through a hill. Writes air.
    Carve,
}

/// One primitive of a structure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prim {
    /// Its form.
    pub shape: Shape,
    /// Local box, metres.
    pub lo: Vec3,
    /// Local box, metres.
    pub hi: Vec3,
    /// Local frame to the structure's (or, once built, the world's).
    pub xf: Xf,
    /// Palette role (index of the set's resolved roles).
    pub role: u8,
    /// How it weathers.
    pub class: Class,
    /// The member (a building, a pier) whose skyline cuts it.
    pub member: u16,
    /// The footprint whose floor its local heights stand on.
    pub anchor: u16,
    /// Leaves a natural cave's air alone (a buried wall a cave breaks
    /// through).
    pub breach: bool,
}

impl Prim {
    /// World bounds (`xf` must be the world frame), conservative for
    /// turned and leaning stones.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        match self.shape {
            Shape::Leaning { hx, hz, lean, .. } => {
                let c = 0.5 * (self.lo + self.hi);
                let r = (hx * hx + hz * hz).sqrt() + lean.abs() * (self.hi.y - self.lo.y);
                let lo = Vec3::new(c.x - r, self.lo.y, c.z - r);
                let hi = Vec3::new(c.x + r, self.hi.y, c.z + r);
                self.xf.bounds(lo, hi)
            }
            _ => self.xf.bounds(self.lo, self.hi),
        }
    }

    /// Whether world point `p` is inside.
    #[inline]
    pub fn contains(&self, p: Vec3) -> bool {
        self.contains_local(self.xf.inverse(p), p)
    }

    /// Whether local point `q` (world point `p`) is inside.
    pub fn contains_local(&self, q: Vec3, p: Vec3) -> bool {
        let (lo, hi) = (self.lo, self.hi);
        if q.y < lo.y || q.y >= hi.y {
            return false;
        }
        let in_box = q.x >= lo.x && q.x < hi.x && q.z >= lo.z && q.z < hi.z;
        match self.shape {
            Shape::Box => in_box,
            Shape::Arcade {
                pitch,
                width,
                sill,
                spring,
                rise,
            } => {
                if !in_box {
                    return false;
                }
                let u = (q.x - lo.x).rem_euclid(pitch) - 0.5 * pitch;
                let hw = 0.5 * width;
                if u.abs() >= hw {
                    return true;
                }
                let y = q.y - lo.y;
                let r = u / hw;
                let top = spring + rise * (1.0 - r * r).max(0.0).sqrt();
                !(y >= sill && y < top)
            }
            Shape::Cylinder { inner } => {
                let r = 0.5 * (hi.x - lo.x);
                let c = Vec2::new(0.5 * (lo.x + hi.x), 0.5 * (lo.z + hi.z));
                let d2 = (Vec2::new(q.x, q.z) - c).length_squared();
                d2 < r * r && d2 >= inner * inner
            }
            Shape::Vault { inner } => {
                if q.x < lo.x || q.x >= hi.x {
                    return false;
                }
                let r = 0.5 * (hi.z - lo.z);
                let dz = q.z - 0.5 * (lo.z + hi.z);
                let dy = q.y - lo.y;
                let d2 = dz * dz + dy * dy;
                d2 < r * r && d2 >= inner * inner
            }
            Shape::Gable { thick } => {
                if !in_box {
                    return false;
                }
                let hw = 0.5 * (hi.z - lo.z);
                let t = (q.y - lo.y) / (hi.y - lo.y);
                let half = hw * (1.0 - t);
                let dz = (q.z - 0.5 * (lo.z + hi.z)).abs();
                dz < half && (thick <= 0.0 || dz >= half - thick)
            }
            Shape::Stairs { steps } => {
                if !in_box {
                    return false;
                }
                let n = steps.max(1) as f32;
                let k = ((q.x - lo.x) / (hi.x - lo.x) * n).floor().min(n - 1.0);
                q.y < lo.y + (k + 1.0) * (hi.y - lo.y) / n
            }
            Shape::Mound { seed } => {
                if !in_box {
                    return false;
                }
                let rx = 0.5 * (hi.x - lo.x);
                let rz = 0.5 * (hi.z - lo.z);
                let ry = hi.y - lo.y;
                let dx = (q.x - 0.5 * (lo.x + hi.x)) / rx;
                let dz = (q.z - 0.5 * (lo.z + hi.z)) / rz;
                let dy = (q.y - lo.y) / ry;
                let e = dx * dx + dy * dy + dz * dz;
                let cell = (p / LUMP).floor().as_ivec3();
                e < 0.55 + 0.6 * unit(hash3(seed, cell.x, cell.y, cell.z))
            }
            Shape::Leaning {
                cos,
                sin,
                hx,
                hz,
                lean,
            } => {
                let c = 0.5 * (lo + hi);
                let (dx, dz) = (q.x - c.x, q.z - c.z);
                let u = dx * cos + dz * sin - lean * (q.y - lo.y);
                let v = -dx * sin + dz * cos;
                u.abs() < hx && v.abs() < hz
            }
        }
    }

    /// Distances from local point `q` to the box's x, z and top faces
    /// (for chipping edges), metres.
    #[inline]
    pub fn face_distances(&self, q: Vec3) -> (f32, f32) {
        let dx = (q.x - self.lo.x).min(self.hi.x - q.x);
        let dz = (q.z - self.lo.z).min(self.hi.z - q.z);
        (dx, dz)
    }
}

/// Size of a rubble lump, metres.
pub const LUMP: f32 = 0.5;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_turns_compose_and_invert() {
        let a = Xf::new(1, Vec3::new(3.0, 1.0, -2.0));
        let b = Xf::new(3, Vec3::new(-5.0, 0.0, 7.0));
        let p = Vec3::new(1.5, 2.0, -0.25);
        assert_eq!(a.then(&b).apply(p), b.apply(a.apply(p)));
        for r in 0..4 {
            let x = Xf::new(r, Vec3::new(0.5, -1.0, 2.0));
            assert!((x.inverse(x.apply(p)) - p).length() < 1e-5);
            assert_eq!(Dir(0).turned(r).vec().extend(0.0).x, {
                let v = Xf::turn(r, Vec3::X);
                v.x
            });
        }
    }

    #[test]
    fn arcade_openings_repeat_along_the_wall() {
        let p = Prim {
            shape: Shape::Arcade {
                pitch: 4.0,
                width: 2.0,
                sill: 1.0,
                spring: 2.0,
                rise: 1.0,
            },
            lo: Vec3::ZERO,
            hi: Vec3::new(12.0, 5.0, 1.0),
            xf: Xf::ID,
            role: 0,
            class: Class::Wall,
            member: 0,
            anchor: 0,
            breach: false,
        };
        for k in 0..3 {
            let c = 2.0 + 4.0 * k as f32;
            assert!(!p.contains(Vec3::new(c, 1.5, 0.5)), "opening {k}");
            assert!(!p.contains(Vec3::new(c, 2.9, 0.5)), "arch {k}");
            assert!(p.contains(Vec3::new(c, 0.5, 0.5)), "sill {k}");
            assert!(p.contains(Vec3::new(c + 1.5, 1.5, 0.5)), "pier {k}");
            assert!(p.contains(Vec3::new(c + 0.9, 2.9, 0.5)), "spandrel {k}");
        }
    }
}
