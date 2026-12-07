//! Sweeping an axis-aligned box through the world and its objects: the
//! collision a walking player, an NPC or a camera needs (ARCHITECTURE
//! §4.8, §10).
//!
//! [`sweep_aabb`] moves a box one axis at a time, x, then z, then y. On
//! each axis the voxel layers the box's leading face crosses are tested
//! nearest first and the box stops a hair ([`SKIN`]) before the first
//! layer holding a solid cell. A cell is solid if its level 0 voxel is
//! neither air nor foliage (`FLAG_FOLIAGE`: grass blades, flowers, leaves
//! and mushrooms are walked through, as objects already fall through them)
//! nor a flowing material (water, `MaterialPhysics::flows`; glass and ice
//! are solid),
//! or, with [`SweepOptions::objects`], if an object's voxel covers its
//! centre (the nearest-voxel rule stamping uses). A blocked horizontal
//! move may climb up to [`SweepOptions::step_height`]: the raised box must
//! be free and the move from there is swept like any other, so a low frame
//! rate cannot step through a thin wall. Objects that block the box are
//! reported as [`SweepContact`]s so the caller can push them
//! ([`World::apply_impulse`]).
//!
//! The sweep refuses to move ([`SweepError::Unloaded`]) while a level 0
//! chunk it could touch is not loaded, because unloaded voxels read as air.
//!
//! Like the walking sweep it replaces, it assumes the box starts free:
//! cells already inside the box are never tested, so a box that something
//! moved into can always move out.
//!
//! The box is anchored: its corners are `f32` metres from a level 0 voxel
//! [`Aabb::anchor`], so [`SKIN`] and the per-frame steps keep their
//! meaning at any distance from the origin. A box built with
//! [`Aabb::standing_at`] is anchored at its chunk, and
//! [`Aabb::reanchored`] moves the anchor along as it walks; the shift is
//! a whole number of chunks, so it is exact.

use glam::{DVec3, IVec3, Vec3};
use thiserror::Error;

use crate::consts::{CHUNK_SIZE, VOXELS_PER_METER};
use crate::coords::{chunk_min_voxel, voxel_to_chunk, world_to_chunk_d};
use crate::materials::FLAG_FOLIAGE;
use crate::object::ObjectId;
use crate::world::World;

/// Gap kept between a swept box and a solid face (metres).
pub const SKIN: f32 = 1e-4;
const VPM: f32 = VOXELS_PER_METER as f32;

/// An axis-aligned box: `f32` metres from the min corner of level 0
/// voxel [`Aabb::anchor`] (world metres when the anchor is zero).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Aabb {
    /// The level 0 voxel the corners are measured from.
    pub anchor: IVec3,
    /// Min corner, metres from the anchor.
    pub min: Vec3,
    /// Max corner, metres from the anchor.
    pub max: Vec3,
}

impl Aabb {
    /// The box of `width` x `height` x `width` standing on `feet` (the
    /// centre of its bottom face), anchored at the world origin: for
    /// boxes near it (tests); [`Aabb::standing_at`] works anywhere.
    pub fn standing(feet: Vec3, width: f32, height: f32) -> Self {
        let half = Vec3::new(width * 0.5, 0.0, width * 0.5);
        Self {
            anchor: IVec3::ZERO,
            min: feet - half,
            max: feet + Vec3::new(width * 0.5, height, width * 0.5),
        }
    }

    /// [`Aabb::standing`] on world point `feet`, anchored at the level 0
    /// chunk holding it.
    pub fn standing_at(feet: DVec3, width: f32, height: f32) -> Self {
        let anchor = chunk_min_voxel(world_to_chunk_d(feet, 0));
        let rel = (feet - anchor.as_dvec3() / VOXELS_PER_METER as f64).as_vec3();
        Self {
            anchor,
            ..Self::standing(rel, width, height)
        }
    }

    /// The anchor's min corner in world metres.
    pub fn anchor_m(&self) -> DVec3 {
        self.anchor.as_dvec3() / VOXELS_PER_METER as f64
    }

    /// Centre of the bottom face in world metres.
    pub fn feet_world(&self) -> DVec3 {
        self.anchor_m() + self.feet().as_dvec3()
    }

    /// The same box anchored at the level 0 chunk holding its feet (a
    /// whole-chunk shift, exact): call after a move so the corners stay
    /// small.
    pub fn reanchored(&self) -> Self {
        let feet = (self.feet() * VPM).floor().as_ivec3() + self.anchor;
        let anchor = chunk_min_voxel(voxel_to_chunk(feet));
        let shift = (anchor - self.anchor).as_vec3() / VPM;
        Self {
            anchor,
            min: self.min - shift,
            max: self.max - shift,
        }
    }

    /// Centre of the bottom face, metres from the anchor.
    pub fn feet(&self) -> Vec3 {
        Vec3::new(
            (self.min.x + self.max.x) * 0.5,
            self.min.y,
            (self.min.z + self.max.z) * 0.5,
        )
    }

    /// The box moved by `d`.
    pub fn offset(&self, d: Vec3) -> Self {
        Self {
            min: self.min + d,
            max: self.max + d,
            ..*self
        }
    }

    /// Inclusive range of level 0 voxels the box overlaps (world voxels).
    pub fn voxels(&self) -> (IVec3, IVec3) {
        (
            self.anchor + (self.min * VPM).floor().as_ivec3(),
            self.anchor + (self.max * VPM).ceil().as_ivec3() - 1,
        )
    }
}

/// How a sweep collides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepOptions {
    /// Highest step (metres) a blocked horizontal move may climb; 0 never
    /// climbs. A walker passes its step height only while on the ground.
    pub step_height: f32,
    /// Whether objects block the box (and are reported as contacts).
    pub objects: bool,
}

impl Default for SweepOptions {
    fn default() -> Self {
        Self {
            step_height: 0.0,
            objects: true,
        }
    }
}

/// An object that stopped the box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepContact {
    /// The object's serial.
    pub serial: u64,
    /// Unit axis pointing from the object towards the box (against the
    /// blocked motion).
    pub normal: Vec3,
    /// Mean centre of the object's cells in the blocking layer (world
    /// metres): where to push it.
    pub point: DVec3,
}

/// Why a sweep did not move the box.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum SweepError {
    /// A level 0 chunk the move could touch is outside the window or not
    /// loaded yet (it would read as air). Hold still and retry later.
    #[error("the sweep touches level 0 terrain that is not loaded")]
    Unloaded,
}

/// Per material id, whether a voxel of it stops a swept box: everything
/// but air, foliage and flowing materials.
type SolidTable = [bool; 256];

fn solid_table(world: &World, out: &mut SolidTable) {
    out[0] = false;
    for (m, s) in out.iter_mut().enumerate().skip(1) {
        *s = world.materials.get(m as u8).flags & FLAG_FOLIAGE == 0
            && world.materials.solid(m as u8);
    }
}

/// The result of [`sweep_aabb`]. Keep one and pass it to every sweep:
/// its buffers are reused, so sweeping allocates nothing once warm.
#[derive(Debug, Clone)]
pub struct Sweep {
    /// Where the box ended.
    pub aabb: Aabb,
    /// Per axis, whether the move along it was stopped.
    pub blocked: [bool; 3],
    /// Whether a horizontal move climbed a step.
    pub stepped: bool,
    /// Objects that stopped the box, in the order met (one per object
    /// and axis).
    pub contacts: Vec<SweepContact>,
    near: Vec<Near>,
    solid: SolidTable,
}

impl Default for Sweep {
    fn default() -> Self {
        Self {
            aabb: Aabb::default(),
            blocked: [false; 3],
            stepped: false,
            contacts: Vec::new(),
            near: Vec::new(),
            solid: [false; 256],
        }
    }
}

/// An object near the swept region, with what the cell test needs.
#[derive(Debug, Clone, Copy)]
struct Near {
    id: ObjectId,
    serial: u64,
    lo: Vec3,
    hi: Vec3,
    /// Cells of it in the last blocking layer, and the sum of their
    /// centres.
    cells: u32,
    sum: DVec3,
}

impl Sweep {
    /// The box ended on something below it.
    pub fn landed(&self, motion: Vec3) -> bool {
        self.blocked[1] && motion.y < 0.0
    }
}

/// Move `aabb` by `motion` through the level 0 voxels (and objects, see
/// [`SweepOptions`]): x, then z (each may climb a step), then y; the
/// result is written to `out`. On [`SweepError::Unloaded`] nothing moved
/// and `out.aabb` is `aabb`.
pub fn sweep_aabb(
    world: &World,
    aabb: Aabb,
    motion: Vec3,
    options: SweepOptions,
    out: &mut Sweep,
) -> Result<(), SweepError> {
    out.aabb = aabb;
    out.blocked = [false; 3];
    out.stepped = false;
    out.contacts.clear();
    out.near.clear();
    solid_table(world, &mut out.solid);
    let solid = out.solid;
    let step = Vec3::Y * options.step_height.max(0.0);
    if !region_loaded(world, &aabb, motion) || !region_loaded(world, &aabb, motion + step) {
        return Err(SweepError::Unloaded);
    }
    if options.objects {
        let lo = aabb.min.min(aabb.min + motion) - Vec3::splat(1.0 / VPM);
        let hi = aabb.max.max(aabb.max + motion) + step + Vec3::splat(1.0 / VPM);
        gather_near(world, aabb.anchor_m(), lo, hi, &mut out.near);
    }
    let max_step = (options.step_height.max(0.0) * VPM).floor() as i32;
    for axis in [0, 2] {
        let d = motion[axis];
        let mut probe = out.aabb;
        if !move_axis(world, &solid, &mut out.near, &mut probe, axis, d) {
            out.aabb = probe;
            continue;
        }
        if max_step > 0
            && step_up(
                world,
                &solid,
                &mut out.near,
                &mut out.aabb,
                axis,
                d,
                max_step,
            )
        {
            out.stepped = true;
            continue;
        }
        // Blocked for good: re-run to record the objects in the way.
        let mut probe = out.aabb;
        move_axis(world, &solid, &mut out.near, &mut probe, axis, d);
        record(&mut out.contacts, &out.near, axis, d);
        out.aabb = probe;
        out.blocked[axis] = true;
    }
    let mut probe = out.aabb;
    if move_axis(world, &solid, &mut out.near, &mut probe, 1, motion.y) {
        out.blocked[1] = true;
        record(&mut out.contacts, &out.near, 1, motion.y);
    }
    out.aabb = probe;
    Ok(())
}

/// Whether `aabb` overlaps no solid cell (level 0 voxels, and objects if
/// `objects`). `scratch` is reused for the nearby objects.
pub fn aabb_free(world: &World, aabb: &Aabb, objects: bool, scratch: &mut Sweep) -> bool {
    scratch.near.clear();
    if objects {
        gather_near(
            world,
            aabb.anchor_m(),
            aabb.min,
            aabb.max,
            &mut scratch.near,
        );
    }
    solid_table(world, &mut scratch.solid);
    let solid = scratch.solid;
    let (lo, hi) = aabb.voxels();
    !region_solid(world, &solid, &mut scratch.near, aabb.anchor, lo, hi)
}

/// Objects whose padded box meets `[lo, hi]` (metres from `origin`), in
/// id order; their bounds are kept relative to `origin`.
fn gather_near(world: &World, origin: DVec3, lo: Vec3, hi: Vec3, out: &mut Vec<Near>) {
    for (id, o) in world.objects.iter() {
        let (olo, ohi) = o.world_bounds(origin);
        if olo.cmple(hi).all() && lo.cmple(ohi).all() {
            out.push(Near {
                id,
                serial: o.serial,
                lo: olo,
                hi: ohi,
                cells: 0,
                sum: DVec3::ZERO,
            });
        }
    }
}

/// One [`SweepContact`] per object that had cells in the last blocking
/// layer of a move of `d` along `axis`.
fn record(contacts: &mut Vec<SweepContact>, near: &[Near], axis: usize, d: f32) {
    for n in near.iter().filter(|n| n.cells > 0) {
        let mut normal = Vec3::ZERO;
        normal[axis] = -d.signum();
        contacts.push(SweepContact {
            serial: n.serial,
            normal,
            point: n.sum / n.cells as f64,
        });
    }
}

/// Whether level 0 cell `v` is covered by an object; counts the cell for
/// each object that covers it. `anchor`: the voxel the near objects'
/// bounds are relative to.
fn object_cell(world: &World, near: &mut [Near], anchor: IVec3, v: IVec3) -> bool {
    let centre = (v.as_dvec3() + 0.5) / VOXELS_PER_METER as f64;
    let c = (((v - anchor).as_dvec3() + 0.5) / VOXELS_PER_METER as f64).as_vec3();
    let mut hit = false;
    for n in near.iter_mut() {
        if c.cmplt(n.lo).any() || c.cmpgt(n.hi).any() {
            continue;
        }
        let Some(o) = world.objects.get(n.id) else {
            continue;
        };
        let l = o.world_to_local(centre).floor().as_ivec3();
        if world.object_voxel(n.id, l) != 0 {
            n.cells += 1;
            n.sum += centre;
            hit = true;
        }
    }
    hit
}

/// Whether any cell in the inclusive range is solid. Counts object cells
/// (see [`object_cell`]) after clearing the counts.
fn region_solid(
    world: &World,
    solid_of: &SolidTable,
    near: &mut [Near],
    anchor: IVec3,
    lo: IVec3,
    hi: IVec3,
) -> bool {
    for n in near.iter_mut() {
        n.cells = 0;
        n.sum = DVec3::ZERO;
    }
    let mut solid = false;
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let v = IVec3::new(x, y, z);
                if solid_of[world.get_voxel(0, v) as usize] {
                    solid = true;
                    if near.is_empty() {
                        return true;
                    }
                }
                solid |= !near.is_empty() && object_cell(world, near, anchor, v);
            }
        }
    }
    solid
}

/// Move `b` by `d` metres along `axis`, stopping before the first solid
/// voxel layer. Returns whether it was blocked (the blocking layer's
/// object cells are left counted in `near`).
fn move_axis(
    world: &World,
    solid: &SolidTable,
    near: &mut [Near],
    b: &mut Aabb,
    axis: usize,
    d: f32,
) -> bool {
    if d == 0.0 {
        return false;
    }
    let (lo, hi) = b.voxels();
    let anchor = b.anchor;
    let base = anchor[axis];
    let mut layer_blocked = |layer: i32| {
        let (mut a, mut c) = (lo, hi);
        a[axis] = layer;
        c[axis] = layer;
        region_solid(world, solid, near, anchor, a, c)
    };
    let size = b.max[axis] - b.min[axis];
    if d > 0.0 {
        let target = base + ((b.max[axis] + d) * VPM).ceil() as i32 - 1;
        for layer in hi[axis] + 1..=target {
            if layer_blocked(layer) {
                b.max[axis] = (layer - base) as f32 / VPM - SKIN;
                b.min[axis] = b.max[axis] - size;
                return true;
            }
        }
    } else {
        let target = base + ((b.min[axis] + d) * VPM).floor() as i32;
        for layer in (target..lo[axis]).rev() {
            if layer_blocked(layer) {
                b.min[axis] = (layer - base + 1) as f32 / VPM + SKIN;
                b.max[axis] = b.min[axis] + size;
                return true;
            }
        }
    }
    b.min[axis] += d;
    b.max[axis] += d;
    false
}

/// Try a blocked horizontal move again up to `max_step` voxels higher:
/// the raised box must be free and the move from it must not be blocked
/// (a sweep, not a jump to the destination, which passed thin walls at
/// low frame rates, bug).
fn step_up(
    world: &World,
    solid: &SolidTable,
    near: &mut [Near],
    b: &mut Aabb,
    axis: usize,
    d: f32,
    max_step: i32,
) -> bool {
    let base = (b.min.y * VPM).floor();
    for k in 1..=max_step {
        let lift = (base + k as f32) / VPM + SKIN - b.min.y;
        let raised = b.offset(Vec3::Y * lift);
        let (lo, hi) = raised.voxels();
        if region_solid(world, solid, near, raised.anchor, lo, hi) {
            continue;
        }
        let mut moved = raised;
        if !move_axis(world, solid, near, &mut moved, axis, d) {
            *b = moved;
            return true;
        }
    }
    false
}

/// Whether every level 0 chunk overlapping `b` moved by up to `d` is
/// loaded (bug: checking only the chunk under the feet let a walker pass
/// through neighbouring terrain that had not streamed).
fn region_loaded(world: &World, b: &Aabb, d: Vec3) -> bool {
    let lo = b.anchor + (b.min.min(b.min + d) * VPM).floor().as_ivec3();
    let hi = b.anchor + (b.max.max(b.max + d) * VPM).ceil().as_ivec3() - 1;
    let size = IVec3::splat(CHUNK_SIZE as i32);
    let (clo, chi) = (lo.div_euclid(size), hi.div_euclid(size));
    for z in clo.z..=chi.z {
        for y in clo.y..=chi.y {
            for x in clo.x..=chi.x {
                if !world.level0_resident(IVec3::new(x, y, z)) {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests;
