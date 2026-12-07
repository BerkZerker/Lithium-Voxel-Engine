//! Finding contacts: an object's surface samples against the level 0
//! voxels and against the other objects' grids (ARCHITECTURE §4.8).
//!
//! A sample inside a collider voxel is a contact whose normal is the axis
//! direction (of the world, or of the grid it is inside) with the
//! shortest way out of the solid, and whose depth is that distance. Its
//! friction and restitution come from the two materials touching
//! ([`Surfaces`]).

use glam::{DVec3, IVec3, Mat3, Vec3};

use super::body::{Body, WORLD};
use super::box_box::{self, BoxShape};
use super::broad::BroadPhase;
use super::reduce::reduce_axis_contacts;
use super::voxels::Level0;
use crate::consts::VOXELS_PER_METER;
use crate::materials::FLAG_FOLIAGE;
use crate::object::{MAX_OBJECT_VOXELS, ObjectId};
use crate::world::World;

/// Voxels searched along each axis for the way out of a solid.
const EXIT_SEARCH: i32 = 3;
const VPM: f32 = VOXELS_PER_METER as f32;
/// Serial standing for the world in a [`ContactKey`].
pub(super) const WORLD_SERIAL: u64 = u64::MAX;

/// Which materials objects collide with (not air, not foliage, not
/// flowing: objects pass into water, which buoys them instead), in the
/// world and in other objects.
pub(super) struct Colliders([bool; 256]);

impl Colliders {
    pub(super) fn of(world: &World) -> Self {
        let mut t = [false; 256];
        for (m, c) in t.iter_mut().enumerate().skip(1) {
            *c = world.materials.get(m as u8).flags & FLAG_FOLIAGE == 0
                && world.materials.solid(m as u8);
        }
        Self(t)
    }

    /// Whether some level 0 voxel in the world box `lo..hi` (metres) may
    /// be a collider: false only when every storage brick the box touches
    /// is unloaded, empty or uniform in a material objects pass through,
    /// so a body in open air skips its per-sample world tests. Reads the
    /// level 0 window.
    pub(super) fn region_may_collide(&self, world: &World, lo: Vec3, hi: Vec3) -> bool {
        use crate::consts::CHUNK_BRICKS;
        use crate::refs::{BrickRefKind, ChunkRefKind};
        let (blo, bhi) = (
            ((lo * VPM).floor().as_ivec3() - 1) >> 3i32,
            ((hi * VPM).floor().as_ivec3() + 1) >> 3i32,
        );
        let shift = CHUNK_BRICKS.trailing_zeros() as i32;
        for z in blo.z..=bhi.z {
            for y in blo.y..=bhi.y {
                for x in blo.x..=bhi.x {
                    let b = IVec3::new(x, y, z);
                    let collides = match world.chunk_ref(0, b >> shift).kind() {
                        ChunkRefKind::Empty | ChunkRefKind::Unloaded => false,
                        ChunkRefKind::Uniform(m) => self.0[m as usize],
                        ChunkRefKind::Pool(ci) => {
                            let local = (b & (CHUNK_BRICKS as i32 - 1)).as_uvec3();
                            match world.chunk_data(ci).bricks[crate::consts::brick_index_v(local)]
                                .kind()
                            {
                                BrickRefKind::Empty => false,
                                BrickRefKind::Uniform(m) => self.0[m as usize],
                                BrickRefKind::Pool(_) => true,
                            }
                        }
                    };
                    if collides {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// `body`'s collider material when it is a solid box of one material
    /// that collides: every voxel in its bounds is then a collider.
    #[inline]
    pub(super) fn solid_box(&self, body: &Body) -> Option<u8> {
        body.box_material.filter(|&m| self.0[m as usize])
    }

    /// Whether object voxel `v` of `body` is a collider (air outside its
    /// solid bounds).
    #[inline]
    pub(super) fn solid_in(&self, world: &World, body: &Body, v: IVec3) -> bool {
        self.collider_in(world, body, v).is_some()
    }

    /// The material of object voxel `v` of `body` if it is a collider.
    #[inline]
    fn collider_in(&self, world: &World, body: &Body, v: IVec3) -> Option<u8> {
        if v.cmplt(body.local_min).any() || v.cmpge(body.local_max).any() {
            return None;
        }
        if let Some(m) = body.box_material {
            return self.0[m as usize].then_some(m);
        }
        let m = world.object_voxel(ObjectId(body.slot), v);
        self.0[m as usize].then_some(m)
    }
}

/// Every material's contact coefficients for one step: its own
/// `friction` and `restitution` ([`crate::destruct::MaterialPhysics`]),
/// or the physics settings' where it sets none.
pub(super) struct Surfaces {
    friction: [f32; 256],
    restitution: [f32; 256],
}

impl Surfaces {
    pub(super) fn of(world: &World, friction: f32, restitution: f32) -> Self {
        let mut s = Self {
            friction: [friction; 256],
            restitution: [restitution; 256],
        };
        for m in 0..256 {
            let p = world.materials.physics(m as u8);
            s.friction[m] = p.friction.unwrap_or(friction);
            s.restitution[m] = p.restitution.unwrap_or(restitution);
        }
        s
    }

    /// (friction, restitution) of a contact between materials `a` and
    /// `b`: the geometric mean of the frictions (exactly the shared value
    /// when they are equal) and the larger restitution.
    #[inline]
    pub(super) fn pair(&self, a: u8, b: u8) -> (f32, f32) {
        let (fa, fb) = (self.friction[a as usize], self.friction[b as usize]);
        let friction = if fa == fb { fa } else { (fa * fb).sqrt() };
        let restitution = self.restitution[a as usize].max(self.restitution[b as usize]);
        (friction, restitution)
    }
}

/// The material of `body`'s voxel under surface sample `s` (metres from
/// the centre of mass, object axes; a sample is a voxel centre).
#[inline]
fn sample_material(world: &World, body: &Body, s: Vec3) -> u8 {
    let v = (s * VPM + body.com).floor().as_ivec3();
    world.object_voxel(ObjectId(body.slot), v)
}

/// The stable name of a contact across steps: the object whose surface
/// sample it is, the world or object it touches, and the sample index.
/// The warm-start cache matches contacts by it (sorted; saved and hashed
/// with the cache).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ContactKey {
    /// Serial of the object whose sample this is.
    pub(crate) owner: u64,
    /// Serial of the object it is inside, or [`WORLD_SERIAL`].
    pub(crate) other: u64,
    /// Surface sample index.
    pub(crate) sample: u32,
}

/// One contact of a step between body `a` (whose surface sample is inside
/// a solid) and `b` (the body whose grid it is inside, or [`WORLD`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct Contact {
    /// Sample owner (index into the step's bodies).
    pub(super) a: u32,
    /// Grid owner, or [`WORLD`].
    pub(super) b: u32,
    /// Arm from `a`'s centre of mass (metres, world axes).
    pub(super) ra: Vec3,
    /// Arm from `b`'s centre of mass (zero for the world).
    pub(super) rb: Vec3,
    /// Unit normal pointing out of `b` (towards `a`).
    pub(super) n: Vec3,
    /// Penetration depth (metres).
    pub(super) depth: f32,
    /// Friction and restitution of the two materials touching.
    pub(super) friction: f32,
    pub(super) restitution: f32,
    /// Target normal velocity (restitution).
    pub(super) bias: f32,
    /// Effective mass along the normal (inverse).
    pub(super) kn: f32,
    /// Solver body indices of `a` and `b` (the world's is last).
    pub(super) ia: u32,
    pub(super) ib: u32,
    /// `ra x n`, `rb x n`, and the same through each body's inverse
    /// inertia: the normal row's angular terms, fixed for the step.
    pub(super) ran: Vec3,
    pub(super) rbn: Vec3,
    pub(super) ian: Vec3,
    pub(super) ibn: Vec3,
    /// Accumulated normal impulse.
    pub(super) jn: f32,
    /// Accumulated friction impulse.
    pub(super) jt: Vec3,
    /// Stable name for warm starting.
    pub(super) key: ContactKey,
}

impl Contact {
    fn new(a: u32, b: u32, ra: Vec3, rb: Vec3, n: Vec3, depth: f32, key: ContactKey) -> Self {
        Self {
            a,
            b,
            ra,
            rb,
            n,
            depth,
            friction: 0.0,
            restitution: 0.0,
            bias: 0.0,
            kn: 1.0,
            ia: 0,
            ib: 0,
            ran: Vec3::ZERO,
            rbn: Vec3::ZERO,
            ian: Vec3::ZERO,
            ibn: Vec3::ZERO,
            jn: 0.0,
            jt: Vec3::ZERO,
            key,
        }
    }

    /// The same with the coefficients of materials `a` and `b`.
    fn on(mut self, surfaces: &Surfaces, a: u8, b: u8) -> Self {
        (self.friction, self.restitution) = surfaces.pair(a, b);
        self
    }
}

fn voxel_of(p: DVec3) -> IVec3 {
    (p * VOXELS_PER_METER as f64).floor().as_ivec3()
}

/// World positions of a body's surface samples, `position + R s`
/// (computed once per step and shared by its world and pair tests).
pub(super) fn sample_points(body: &Body, samples: &[Vec3], out: &mut Vec<DVec3>) {
    out.extend(
        samples
            .iter()
            .map(|&s| body.position + (body.rot * s).as_dvec3()),
    );
}

/// Contacts of body `i`'s surface samples (`points`, from
/// [`sample_points`]) with the level 0 voxels, appended to `out` in sample
/// order, then reduced to the extremes of each normal's patch
/// ([`reduce_axis_contacts`]).
#[allow(clippy::too_many_arguments)] // the step's shared buffers, kept separate to borrow
pub(super) fn world_contacts(
    world: &World,
    colliders: &Colliders,
    surfaces: &Surfaces,
    bodies: &[Body],
    i: u32,
    samples: &[Vec3],
    points: &[DVec3],
    out: &mut Vec<Contact>,
) {
    let body = &bodies[i as usize];
    let vpm = VOXELS_PER_METER as f64;
    let l0 = Level0::new(world);
    let start = out.len();
    for (k, (&s, &p)) in samples.iter().zip(points).enumerate() {
        let v = voxel_of(p);
        let m = l0.get(v);
        if !colliders.0[m as usize] {
            continue;
        }
        let r = body.rot * s;
        let f = (p * vpm - v.as_dvec3()).as_vec3();
        let (n, depth) = exit_direction(|d| colliders.0[l0.get(v + d) as usize], f, Vec3::Y);
        let key = ContactKey {
            owner: body.serial,
            other: WORLD_SERIAL,
            sample: k as u32,
        };
        let c = Contact::new(i, WORLD, r, Vec3::ZERO, n, depth / VPM, key);
        out.push(c.on(surfaces, sample_material(world, body, s), m));
    }
    reduce_axis_contacts(out, start, body.inv_rot);
}

/// Contacts of body `a`'s surface samples (`points`, from
/// [`sample_points`]) with the solid voxels of body `b`'s grid, appended
/// to `out` in sample order. The normal is `b`'s local axis with the
/// shortest way out, turned into the world.
#[allow(clippy::too_many_arguments)] // the step's shared buffers, kept separate to borrow
pub(super) fn grid_contacts(
    world: &World,
    colliders: &Colliders,
    surfaces: &Surfaces,
    bodies: &[Body],
    a: u32,
    b: u32,
    samples: &[Vec3],
    points: &[DVec3],
    out: &mut Vec<Contact>,
) {
    let (oa, ob) = (&bodies[a as usize], &bodies[b as usize]);
    for (k, (&s, &x)) in samples.iter().zip(points).enumerate() {
        let xf = x.as_vec3();
        if xf.cmplt(ob.lo).any() || xf.cmpgt(ob.hi).any() {
            continue;
        }
        let ra = oa.rot * s;
        let rb = (x - ob.position).as_vec3();
        let l = ob.inv_rot * (rb * VPM) + ob.com;
        let v = l.floor().as_ivec3();
        let Some(m) = colliders.collider_in(world, ob, v) else {
            continue;
        };
        let f = l - v.as_vec3();
        let fallback = dominant_axis(l - ob.com);
        let (n, depth) = if colliders.solid_box(ob).is_some() {
            box_exit(v, f, ob.local_min, ob.local_max, fallback)
        } else {
            exit_direction(|d| colliders.solid_in(world, ob, v + d), f, fallback)
        };
        let key = ContactKey {
            owner: oa.serial,
            other: ob.serial,
            sample: k as u32,
        };
        let c = Contact::new(a, b, ra, rb, ob.rot * n, depth / VPM, key);
        out.push(c.on(surfaces, sample_material(world, oa, s), m));
    }
}

/// Flag in [`ContactKey::sample`] of a box-box contact; the rest is the
/// voxel corner nearest the point in the owner's grid (`x + y*65 +
/// z*65*65`), which stays put while two boxes rest on each other.
const BOX_KEY: u32 = 1 << 31;

/// Exact contacts between solid boxes `a` and `b` (materials `ma`, `mb`,
/// [`Colliders::solid_box`]), appended to `out`; whether there were any.
pub(super) fn box_pair_contacts(
    surfaces: &Surfaces,
    bodies: &[Body],
    a: u32,
    b: u32,
    (ma, mb): (u8, u8),
    out: &mut Vec<Contact>,
) -> bool {
    let (oa, ob) = (&bodies[a as usize], &bodies[b as usize]);
    let origin = BoxShape::world_centre(oa);
    let (sa, off_a) = BoxShape::of(oa, origin);
    let (sb, _) = BoxShape::of(ob, origin);
    let Some(m) = box_box::collide(&sa, &sb) else {
        return false;
    };
    let to_b = (origin - ob.position).as_vec3();
    for p in m.iter() {
        let ra = off_a + p.at;
        // Rounded to the nearest voxel corner: the points of resting
        // boxes sit on or near corners, where a floor would flicker.
        let l = (oa.inv_rot * (ra * VPM) + oa.com)
            .round()
            .as_ivec3()
            .clamp(IVec3::ZERO, IVec3::splat(MAX_OBJECT_VOXELS));
        let side = MAX_OBJECT_VOXELS + 1;
        let key = ContactKey {
            owner: oa.serial,
            other: ob.serial,
            sample: BOX_KEY | (l.x + l.y * side + l.z * side * side) as u32,
        };
        let c = Contact::new(a, b, ra, to_b + p.at, m.normal, p.depth, key);
        out.push(c.on(surfaces, ma, mb));
    }
    true
}

/// The signed unit axis closest to `d` (+y for a zero vector).
fn dominant_axis(d: Vec3) -> Vec3 {
    let a = d.abs();
    if a.x > a.y && a.x > a.z {
        Vec3::X * d.x.signum()
    } else if a.z > a.y {
        Vec3::Z * d.z.signum()
    } else if d.y < 0.0 {
        Vec3::NEG_Y
    } else {
        Vec3::Y
    }
}

/// The shortest axis-aligned way out of a solid voxel for a point at
/// fraction `f` inside it, where `solid(d)` tests the voxel at offset
/// `d`: (unit normal, distance in voxels). Searches [`EXIT_SEARCH`]
/// voxels per direction; `fallback` (with the distance past the search)
/// if all are solid. Ties keep the first of +x, -x, +y, -y, +z, -z.
pub(super) fn exit_direction(
    solid: impl Fn(IVec3) -> bool,
    f: Vec3,
    fallback: Vec3,
) -> (Vec3, f32) {
    let beyond = |n: Vec3| {
        let along = n.dot(f);
        if n.max_element() > 0.0 {
            EXIT_SEARCH as f32 + 1.0 - along
        } else {
            EXIT_SEARCH as f32 - along
        }
    };
    let mut best = (fallback, beyond(fallback));
    for axis in 0..3 {
        for sign in [1, -1] {
            let mut d = IVec3::ZERO;
            d[axis] = sign;
            for k in 0..EXIT_SEARCH {
                if !solid(d * (k + 1)) {
                    let depth = if sign > 0 {
                        (k + 1) as f32 - f[axis]
                    } else {
                        f[axis] + k as f32
                    };
                    if depth < best.1 {
                        best = (d.as_vec3(), depth);
                    }
                    break;
                }
            }
        }
    }
    best
}

/// One voxel down, metres.
const DOWN: DVec3 = DVec3::new(0.0, -1.0 / VOXELS_PER_METER as f64, 0.0);

/// [`exit_direction`] inside a solid box of voxels `lmin..lmax`, without
/// looking voxels up: the same search, the same ties and the same
/// arithmetic, so the result is bit-identical.
fn box_exit(v: IVec3, f: Vec3, lmin: IVec3, lmax: IVec3, fallback: Vec3) -> (Vec3, f32) {
    let beyond = |n: Vec3| {
        let along = n.dot(f);
        if n.max_element() > 0.0 {
            EXIT_SEARCH as f32 + 1.0 - along
        } else {
            EXIT_SEARCH as f32 - along
        }
    };
    let mut best = (fallback, beyond(fallback));
    for axis in 0..3 {
        for sign in [1, -1] {
            // Solid voxels past `v` before the box ends, this way.
            let k = if sign > 0 {
                lmax[axis] - v[axis] - 1
            } else {
                v[axis] - lmin[axis]
            };
            if k >= EXIT_SEARCH {
                continue;
            }
            let depth = if sign > 0 {
                (k + 1) as f32 - f[axis]
            } else {
                f[axis] + k as f32
            };
            if depth < best.1 {
                let mut d = IVec3::ZERO;
                d[axis] = sign;
                best = (d.as_vec3(), depth);
            }
        }
    }
    best
}

/// Whether some surface sample of `body` would touch level 0 ground one
/// voxel lower.
pub(super) fn supported_by_world(
    world: &World,
    colliders: &Colliders,
    body: &Body,
    samples: &[Vec3],
) -> bool {
    let l0 = Level0::new(world);
    samples.iter().any(|&s| {
        let p = body.position + (body.rot * s).as_dvec3() + DOWN;
        colliders.0[l0.get(voxel_of(p)) as usize]
    })
}

/// Whether body `i` one voxel lower would touch another object: a solid
/// box against another by the exact box test, otherwise some surface
/// sample inside the other's grid. `near` is scratch.
pub(super) fn supported_by_body(
    world: &World,
    colliders: &Colliders,
    bodies: &[Body],
    broad: &BroadPhase,
    i: usize,
    samples: &[Vec3],
    near: &mut Vec<u32>,
) -> bool {
    let body = &bodies[i];
    if colliders.solid_box(body).is_some() {
        let down = DOWN.as_vec3();
        broad.overlapping(body.lo + down, body.hi, i, near);
        let origin = BoxShape::world_centre(body);
        let (mut sa, _) = BoxShape::of(body, origin);
        sa.centre += down;
        let on_box = near.iter().any(|&j| {
            let o = &bodies[j as usize];
            colliders.solid_box(o).is_some()
                && box_box::collide(&sa, &BoxShape::of(o, origin).0).is_some()
        });
        if on_box {
            return true;
        }
    }
    samples.iter().any(|&s| {
        let p = body.position + (body.rot * s).as_dvec3() + DOWN;
        let pf = p.as_vec3();
        broad.near_point(pf).any(|j| {
            let o = &bodies[j as usize];
            j as usize != i && pf.cmpge(o.lo).all() && pf.cmple(o.hi).all() && {
                let l = o.inv_rot * ((p - o.position).as_vec3() * VPM) + o.com;
                colliders.solid_in(world, o, l.floor().as_ivec3())
            }
        })
    })
}

/// Rotation matrix and its inverse (the transpose) of `q`.
pub(super) fn rotations(q: glam::Quat) -> (Mat3, Mat3) {
    let r = Mat3::from_quat(q);
    (r, r.transpose())
}
