//! Growing one tree's skeleton and canopy from its species and a hash: a
//! trunk that forks into limbs, branches and one-voxel twigs with leaf
//! clusters at their ends (broadleaf), a straight trunk with whorls of
//! drooping branches carrying needle sprays (conifer), or a few stems
//! from the ground (shrub); in the `bush` style the leaves give way to
//! the eroded ellipsoids (and a conifer's tiered cone) of the earlier
//! canopies, on the same skeleton.

use std::f32::consts::TAU;

use glam::Vec3;

use super::Tree;
use super::leaves::Leaf;
use super::species::{LeafShape, LeafStyle, Species, TreeKind};
use crate::hash::{next, unit};
use crate::math::{cos, sin};
use crate::terrain::raster::{Blob, Cone, Limb};

/// A stream of uniform numbers from a placement hash.
pub(super) struct Rng(pub(super) u32);

impl Rng {
    pub(super) fn u(&mut self) -> f32 {
        self.0 = next(self.0);
        unit(self.0)
    }

    fn lerp(&mut self, r: (f32, f32)) -> f32 {
        r.0 + (r.1 - r.0) * self.u()
    }

    fn count(&mut self, r: (u32, u32)) -> u32 {
        r.0 + ((r.1 - r.0 + 1) as f32 * self.u()) as u32 % (r.1 - r.0 + 1)
    }
}

/// Unit direction at azimuth `az` and elevation `el` (radians).
fn dir(az: f32, el: f32) -> Vec3 {
    let (ca, sa, ce) = (cos(az), sin(az), cos(el));
    Vec3::new(ca * ce, sin(el), sa * ce)
}

/// A unit vector perpendicular to unit `d`.
fn perpendicular(d: Vec3) -> Vec3 {
    let o = if d.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    d.cross(o).normalize()
}

/// `v` rotated by `angle` about unit `axis` (Rodrigues).
fn rotate(v: Vec3, axis: Vec3, angle: f32) -> Vec3 {
    let (c, s) = (cos(angle), sin(angle));
    v * c + axis.cross(v) * s + axis * axis.dot(v) * (1.0 - c)
}

impl Tree {
    /// Grow the skeleton and canopy of species `sp` from `rng`.
    pub(super) fn grow(&mut self, sp: &Species, rng: &mut Rng) {
        match sp.kind {
            TreeKind::Broadleaf => self.broadleaf(sp, rng),
            TreeKind::Conifer => self.conifer(sp, rng),
            TreeKind::Shrub => self.shrub(sp, rng),
            TreeKind::Palm => self.palm(sp, rng),
            TreeKind::Cactus => self.cactus(sp, rng),
            TreeKind::Mushroom => self.mushroom(sp, rng),
        }
    }

    fn push_limb(&mut self, a: Vec3, b: Vec3, ra: f32, rb: f32) {
        self.limbs.push(Limb { a, b, ra, rb });
    }

    /// Trunk radius at height `h` above the base.
    fn radius_at(&self, h: f32) -> f32 {
        let t = (h / self.trunk_height.max(1e-3)).clamp(0.0, 1.0);
        self.trunk_radius + (self.top_radius - self.trunk_radius) * t
    }

    /// A cluster of leaves on the tip of a twig pointing along `d` (a
    /// bare species grows none), and sometimes a strand hanging from it.
    fn cluster(&mut self, sp: &Species, tip: Vec3, d: Vec3, rng: &mut Rng) {
        if sp.vines > 0.0 && rng.u() < sp.vines {
            let len = rng
                .lerp(sp.vine_length)
                .min((tip.y - self.base.y - 0.3).max(0.0));
            if len > 0.2 {
                self.vines.push(super::Vine {
                    top: tip,
                    len,
                    material: sp.vine,
                });
            }
        }
        if sp.bare {
            return;
        }
        let n = rng.count(sp.cluster);
        if sp.shape == LeafShape::Clump {
            for k in 0..n {
                let size = rng.lerp(sp.leaf_size);
                let off = if k == 0 {
                    Vec3::ZERO
                } else {
                    dir(rng.u() * TAU, rng.u() - 0.3) * (0.5 * size)
                };
                let m = sp.leaf_material(rng.0);
                self.leaves.push(Leaf {
                    c: tip + d * (0.3 * size) + off,
                    a: Vec3::Y,
                    b: Vec3::X,
                    half: 0.5 * size,
                    half_width: 0.5 * size,
                    material: m,
                });
            }
            return;
        }
        let side0 = perpendicular(d);
        let spin = rng.u() * TAU;
        for k in 0..n {
            let size = rng.lerp(sp.leaf_size);
            let around = spin + k as f32 * TAU / n as f32 + 0.6 * (rng.u() - 0.5);
            let side = rotate(side0, d, around);
            // Leaves fan out from the tip, a little forward, drooping.
            let a = (d * 0.55 + side * 0.85 + Vec3::Y * (0.5 * rng.u() - 0.35)).normalize();
            // The plate faces up, tilted about its own axis by a hash.
            let flat = Vec3::Y.cross(a).normalize_or(perpendicular(a));
            let b = rotate(flat, a, 1.1 * (rng.u() - 0.5));
            let aspect = match sp.shape {
                LeafShape::Long => 0.45,
                LeafShape::Frond => 0.4,
                LeafShape::Needles => 0.6,
                LeafShape::Maple5 => 0.95,
                _ => 0.75,
            };
            self.leaves.push(Leaf {
                c: tip + a * (0.5 * size),
                a,
                b,
                half: 0.5 * size,
                half_width: 0.5 * size * aspect,
                material: sp.leaf_material(rng.0),
            });
        }
    }

    /// Needle sprays along a conifer branch from `a` to `b`.
    fn sprays(&mut self, sp: &Species, a: Vec3, b: Vec3, rng: &mut Rng) {
        let len = (b - a).length();
        let d = (b - a) / len.max(1e-3);
        let flat = Vec3::Y.cross(d).normalize_or(perpendicular(d));
        let mut s = 0.25 + 0.1 * rng.u();
        while s < len {
            let size = rng.lerp(sp.leaf_size);
            let side = if rng.u() < 0.5 { flat } else { -flat };
            let ax = (d * 0.6 + side * 0.8 + Vec3::Y * (0.2 * rng.u() - 0.15)).normalize();
            let bx = Vec3::Y.cross(ax).normalize_or(perpendicular(ax));
            self.leaves.push(Leaf {
                c: a + d * s + ax * (0.5 * size),
                a: ax,
                b: rotate(bx, ax, 0.6 * (rng.u() - 0.5)),
                half: 0.5 * size,
                half_width: 0.3 * size,
                material: sp.leaf_material(rng.0),
            });
            s += 0.22 + 0.12 * rng.u();
        }
    }

    /// Broadleaf: a tapering trunk forking into limbs, each into branches
    /// and twigs with leaf clusters (`leaves`), or into leaf ellipsoids
    /// around a crown with voids (`bush`).
    fn broadleaf(&mut self, sp: &Species, rng: &mut Rng) {
        let height = rng.lerp(sp.height);
        let crown_r = rng.lerp(sp.crown);
        self.trunk_radius = rng.lerp(sp.trunk);
        let fork = height * (0.24 + 0.1 * rng.u());
        let crown = self.base + Vec3::Y * (height - crown_r).max(fork + 0.6 * crown_r);
        self.trunk_height = (crown.y - self.base.y).max(fork + 0.5);
        self.top_radius = self.trunk_radius * 0.45;
        let n = rng.count(sp.branches);
        let az0 = rng.u() * TAU;
        let bush = sp.style == LeafStyle::Bush;
        if bush {
            self.blobs.push(Blob {
                c: crown,
                r: Vec3::new(crown_r * 0.62, crown_r * 0.48, crown_r * 0.6),
            });
        }
        for i in 0..n {
            let az = az0 + i as f32 * 2.39996 + 0.5 * (rng.u() - 0.5);
            let h = fork + (self.trunk_height - fork) * (i as f32 / n as f32) * 0.85;
            let start = self.base + Vec3::Y * h;
            // Limb ends spread over the crown, low ones reaching sideways.
            let el = -0.15 + 0.9 * (i as f32 + rng.u()) / n as f32;
            let reach = crown_r * (0.45 + 0.2 * rng.u());
            let target = crown + dir(az, el) * reach * Vec3::new(1.0, 0.75 * sp.squash, 1.0);
            let mid = start + (target - start) * 0.5 + Vec3::Y * (0.25 * crown_r * rng.u());
            let r0 = (self.radius_at(h) * 0.6).max(0.06);
            self.push_limb(start, mid, r0, r0 * 0.7);
            self.push_limb(mid, target, r0 * 0.7, 0.05);
            let ld = (target - mid).normalize_or(Vec3::Y);
            if bush {
                let cr = crown_r * (0.3 + 0.12 * rng.u());
                self.blobs.push(Blob {
                    c: target + Vec3::Y * 0.2,
                    r: Vec3::new(cr, cr * 0.72, cr * (0.85 + 0.3 * rng.u())),
                });
                continue;
            }
            // Branches along the limb's outer half, twigs along them,
            // a leaf cluster on every twig: the crown fills its volume.
            let sub = 4;
            for k in 0..sub {
                let f = 0.3 + 0.7 * (k as f32 + 0.5 * rng.u()) / sub as f32;
                let from = mid + (target - mid) * f;
                let side = if k % 2 == 0 { 1.0 } else { -1.0 };
                let turn = side * (0.5 + 0.7 * rng.u());
                let bd = (rotate(ld, Vec3::Y, turn) + Vec3::Y * (0.6 * rng.u() - 0.1)).normalize();
                let blen = crown_r * (0.28 + 0.14 * rng.u());
                let bend = from + bd * blen;
                self.push_limb(from, bend, 0.045, 0.03);
                let twigs = rng.count(sp.twigs).max(1);
                for j in 0..twigs {
                    let at = from + (bend - from) * (0.4 + 0.6 * (j as f32 + 1.0) / twigs as f32);
                    let td = (rotate(bd, perpendicular(bd), 1.4 * (rng.u() - 0.5))
                        + Vec3::Y * (0.5 * rng.u() - 0.15))
                        .normalize();
                    let tip = at + td * (0.25 + 0.35 * rng.u());
                    self.twigs.push((at, tip));
                    self.cluster(sp, tip, td, rng);
                }
            }
        }
        if bush {
            let tr = crown_r * (0.35 + 0.1 * rng.u());
            self.blobs.push(Blob {
                c: crown + Vec3::new(0.3 * (rng.u() - 0.5), crown_r * 0.4, 0.3 * (rng.u() - 0.5)),
                r: Vec3::new(tr, tr * 0.8, tr),
            });
            for _ in 0..2 + (rng.u() < 0.5) as usize {
                let a = rng.u() * TAU;
                let d = crown_r * (0.15 + 0.2 * rng.u());
                let c = crown + Vec3::new(cos(a) * d, (rng.u() - 0.4) * crown_r * 0.4, sin(a) * d);
                self.voids.push(c.extend(0.4 + 0.3 * rng.u()));
            }
        }
    }

    /// Conifer: a straight trunk to the tip with whorls of drooping
    /// branches that shorten upwards, needle sprays along them
    /// (`leaves`), or a tiered cone (`bush`).
    fn conifer(&mut self, sp: &Species, rng: &mut Rng) {
        let height = rng.lerp(sp.height);
        let crown_r = rng.lerp(sp.crown);
        self.trunk_radius = rng.lerp(sp.trunk);
        self.trunk_height = height - 0.3;
        self.top_radius = 0.04;
        let y0 = self.base.y + height * (0.15 + 0.12 * rng.u());
        let y1 = self.base.y + height;
        if sp.style == LeafStyle::Bush {
            let cone = Cone {
                y0,
                y1: y1 + 0.3,
                radius: crown_r,
                tiers: (5 + (rng.u() * 3.99) as u32) as f32,
            };
            let az0 = rng.u() * TAU;
            for i in 0..5 {
                let y = cone.y0 + (cone.y1 - cone.y0) * i as f32 / cone.tiers + 0.05;
                let reach = cone.radius_at(y) * 0.85;
                let start = Vec3::new(self.base.x, y, self.base.z);
                let r0 = (self.radius_at(y - self.base.y) * 0.5).max(0.06);
                self.push_limb(
                    start,
                    start + dir(az0 + i as f32 * 2.39996, -0.15) * reach,
                    r0,
                    0.04,
                );
            }
            self.cone = Some(cone);
            return;
        }
        let whorls = rng.count(sp.branches);
        let az0 = rng.u() * TAU;
        let mut k = 0usize;
        for w in 0..whorls {
            let t = w as f32 / whorls as f32;
            let y = y0 + (y1 - 0.6 - y0) * t;
            let reach = crown_r * libm::powf(1.0 - t, 0.85) + 0.25;
            let per = 4 + (rng.u() * 2.99) as usize;
            for _ in 0..per {
                let az = az0 + k as f32 * 2.39996 + 0.3 * (rng.u() - 0.5);
                k += 1;
                let start = Vec3::new(self.base.x, y, self.base.z);
                let d = dir(az, -0.15 - 0.25 * rng.u());
                let end = start + d * reach;
                let r0 = (self.radius_at(y - self.base.y) * 0.35).max(0.04);
                self.push_limb(start, end, r0, 0.03);
                self.sprays(sp, start + d * (reach * 0.25), end, rng);
                // Side twigs with sprays of their own.
                let twigs = rng.count(sp.twigs).min(3);
                for j in 0..twigs {
                    let s = reach * (0.35 + 0.5 * (j as f32 + rng.u()) / twigs.max(1) as f32);
                    let from = start + d * s;
                    let side = if j % 2 == 0 { 1.0 } else { -1.0 };
                    let td = rotate(d, Vec3::Y, side * (0.6 + 0.3 * rng.u()));
                    let to = from + td * (reach * 0.3);
                    self.twigs.push((from, to));
                    self.sprays(sp, from, to, rng);
                }
            }
        }
        // The leader: a spray at the top.
        let top = self.base + Vec3::Y * (height - 0.6);
        self.sprays(sp, top, top + Vec3::Y * 0.7, rng);
    }

    /// Shrub: a few stems from the ground ending in leaf clusters
    /// (`leaves`), or leaf ellipsoids (`bush`), each on a stem from the
    /// ground to its centre, so wood holds every leaf.
    fn shrub(&mut self, sp: &Species, rng: &mut Rng) {
        let size = rng.lerp(sp.crown);
        let height = rng.lerp(sp.height);
        let n = rng.count(sp.branches);
        if sp.style == LeafStyle::Bush {
            let centre = self.base + Vec3::Y * (size * 0.55);
            for i in 0..n.max(2) {
                let off = if i == 0 {
                    Vec3::ZERO
                } else {
                    let a = rng.u() * TAU;
                    let d = size * (0.4 + 0.4 * rng.u());
                    Vec3::new(cos(a) * d, (rng.u() - 0.5) * 0.3 * size, sin(a) * d)
                };
                let r = size * (0.75 + 0.35 * rng.u());
                self.twigs.push((self.base, centre + off));
                self.blobs.push(Blob {
                    c: centre + off,
                    r: Vec3::new(r, r * (0.65 + 0.2 * rng.u()), r * (0.85 + 0.3 * rng.u())),
                });
            }
            return;
        }
        let az0 = rng.u() * TAU;
        for i in 0..n {
            let d = dir(az0 + i as f32 * TAU / n as f32, 0.9 + 0.4 * rng.u());
            let tip = self.base + d * height + Vec3::Y * 0.05;
            self.twigs.push((self.base, tip));
            self.cluster(sp, tip, d, rng);
            let mid = self.base + d * (height * 0.55);
            let side = rotate(d, Vec3::Y, 1.2);
            let tip2 = mid + side * (size * 0.6);
            self.twigs.push((mid, tip2));
            self.cluster(sp, tip2, side, rng);
        }
    }

    /// Palm: a trunk leaning and curving up in segments, a crown of
    /// fronds arching out and drooping from its top.
    fn palm(&mut self, sp: &Species, rng: &mut Rng) {
        let height = rng.lerp(sp.height);
        let frond = rng.lerp(sp.crown);
        let r0 = rng.lerp(sp.trunk);
        self.trunk_radius = r0;
        self.trunk_height = 0.0;
        let lean = dir(rng.u() * TAU, 0.0) * (height * (0.08 + 0.2 * rng.u()));
        let base = self.base;
        let at = |t: f32| base + lean * (t * t) + Vec3::Y * (height * t);
        let n = 6;
        for i in 0..n {
            let (t0, t1) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
            let (a, b) = (at(t0), at(t1));
            self.push_limb(a, b, r0 * (1.0 - 0.3 * t0), r0 * (1.0 - 0.3 * t1));
        }
        let top = at(1.0);
        let fronds = rng.count(sp.branches);
        let az0 = rng.u() * TAU;
        for i in 0..fronds {
            let az = az0 + i as f32 * TAU / fronds as f32 + 0.3 * (rng.u() - 0.5);
            let rise = 0.2 + 0.5 * rng.u();
            let len = frond * (0.8 + 0.2 * rng.u());
            // The frond's arc: out and up, then falling.
            let h = dir(az, 0.0);
            let pt = |s: f32| top + h * (len * s) + Vec3::Y * (len * (rise * s - 0.9 * s * s));
            let segs = 3;
            for k in 0..segs {
                let (s0, s1) = (k as f32 / segs as f32, (k + 1) as f32 / segs as f32);
                let (a, b) = (pt(s0), pt(s1));
                let axis = (b - a).normalize_or(h);
                let side = Vec3::Y.cross(axis).normalize_or(perpendicular(axis));
                let flat = rotate(side, axis, 0.25 * (rng.u() - 0.5));
                let half = 0.5 * (b - a).length() + 0.05;
                self.leaves.push(Leaf {
                    c: (a + b) * 0.5,
                    a: axis,
                    b: flat,
                    half,
                    half_width: (0.38 - 0.12 * s0) * len * 0.5,
                    material: sp.leaf_material(rng.0),
                });
            }
        }
    }

    /// Cactus: an upright column and up to a few arms that step out and
    /// turn up, flowers (the leaf clumps) on some tips.
    fn cactus(&mut self, sp: &Species, rng: &mut Rng) {
        let height = rng.lerp(sp.height);
        let r = rng.lerp(sp.trunk);
        self.trunk_radius = r;
        self.trunk_height = 0.0;
        let top = self.base + Vec3::Y * height;
        self.push_limb(self.base - Vec3::Y * 0.3, top, r, r * 0.92);
        let mut tips = vec![top];
        let arms = rng.count(sp.branches);
        let az0 = rng.u() * TAU;
        for i in 0..arms {
            let az = az0 + i as f32 * TAU / arms.max(1) as f32 + 0.5 * (rng.u() - 0.5);
            let y = height * (0.3 + 0.3 * rng.u());
            let start = self.base + Vec3::Y * y;
            let out = dir(az, 0.0) * (r + 0.25 + 0.4 * rng.u());
            let up = (height - y) * (0.35 + 0.45 * rng.u());
            let ra = r * 0.7;
            self.push_limb(start, start + out, ra, ra);
            self.push_limb(start + out, start + out + Vec3::Y * up, ra, ra * 0.9);
            tips.push(start + out + Vec3::Y * up);
        }
        for t in tips {
            if rng.u() < 0.5 {
                self.cluster(sp, t + Vec3::Y * (0.6 * r), Vec3::Y, rng);
            }
        }
    }

    /// Mushroom: a stem leaning a little under a dome cap with spots and
    /// gills.
    fn mushroom(&mut self, sp: &Species, rng: &mut Rng) {
        let height = rng.lerp(sp.height);
        let cap = rng.lerp(sp.crown);
        let r = rng.lerp(sp.trunk);
        self.trunk_radius = r;
        self.trunk_height = 0.0;
        let bend = dir(rng.u() * TAU, 0.0) * (0.12 * height * rng.u());
        let mid = self.base + Vec3::Y * (0.5 * height) + bend * 0.3;
        let top = self.base + Vec3::Y * height + bend;
        self.push_limb(self.base - Vec3::Y * 0.2, mid, r * 1.25, r);
        self.push_limb(mid, top, r, r * 0.9);
        let spots = if sp.leaf_count > 1 {
            sp.leaves[1]
        } else {
            sp.leaves[0]
        };
        self.domes.push(super::Dome {
            c: top - Vec3::Y * (0.15 * cap),
            r: cap,
            h: cap * (0.45 + 0.2 * rng.u()),
            cap: sp.leaves[0],
            spots,
            gills: sp.wood,
        });
    }
}
