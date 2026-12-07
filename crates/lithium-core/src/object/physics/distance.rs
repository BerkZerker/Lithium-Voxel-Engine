//! Where physics runs: in the loaded level 0 window, as the simulation
//! does (never by the coarse levels).
//!
//! - An object's **chunks** are the level 0 chunks of its world box (its
//!   solid bounds at its pose), grown by what a step reads past it (the
//!   contacts' exit search and support probes, [`MARGIN_M`]) and by one
//!   step's travel.
//! - It is **inside** when every one of its chunks is loaded in the level
//!   0 window ([`World::level0_resident`]). Inside, it gets full physics;
//!   asleep it counts rest steps, checks its support and is stamped.
//! - **Outside**, asleep or awake, it is frozen: not stepped, every
//!   counter and its velocity held, until the window loads its chunks
//!   again; then it carries on where it stopped. Nothing makes a chunk
//!   load for it.
//! - **A world without a chunk base** (no generator: the loaded chunks
//!   are the whole world, as in tests and examples) has nothing to
//!   stream, so a chunk of an object's box that is not loaded is space
//!   past the world's edge: it reads as air and does not stop the object.
//!   There the object's centre decides: its chunk loaded.

use glam::{DVec3, IVec3, Mat3, Quat, Vec3};

use super::PHYSICS_DT;
use super::body::Body;
use crate::consts::VOXELS_PER_METER;
use crate::object::VoxelObject;
use crate::world::World;

/// Metres past an object's solid voxels a step reads (the contact exit
/// search is 3 voxels; a support probe one voxel below a sample).
pub(super) const MARGIN_M: f64 = 0.25;

/// An object's level 0 chunks: the box `lo..=hi` and the chunk of its
/// centre (in the box).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Chunks {
    pub(super) lo: IVec3,
    pub(super) hi: IVec3,
    centre: IVec3,
}

/// The level 0 chunks (inclusive) of the world box of solid bounds
/// `lo..hi` (object voxels, centre of mass `com`) at pose `p`, `rot`,
/// grown by [`MARGIN_M`] and a step at `speed` m/s, and the chunk of `p`.
fn chunk_box(p: DVec3, rot: Mat3, (lo, hi, com): Bounds, speed: f32) -> Chunks {
    let vpm = VOXELS_PER_METER as f32;
    let half = (hi - lo).as_vec3() * (0.5 / vpm);
    let mid = ((lo + hi).as_vec3() * 0.5 - com) / vpm;
    let abs = Mat3::from_cols(rot.x_axis.abs(), rot.y_axis.abs(), rot.z_axis.abs());
    let centre = p + (rot * mid).as_dvec3();
    let r = (abs * half).as_dvec3() + MARGIN_M + (speed * PHYSICS_DT) as f64;
    let vpm = vpm as f64;
    let a = ((centre - r) * vpm).floor().as_ivec3() >> 6i32;
    let b = ((centre + r) * vpm).floor().as_ivec3() >> 6i32;
    Chunks {
        lo: a,
        hi: b,
        centre: crate::coords::world_to_chunk(p.as_vec3(), 0),
    }
}

/// An object's solid bounds (object voxels) and centre of mass.
pub(crate) type Bounds = (IVec3, IVec3, Vec3);

/// Object `o`'s chunks (see the module docs).
pub(super) fn object_chunks(o: &VoxelObject) -> Chunks {
    let s = &o.shape;
    chunk_box(
        o.state.position,
        o.rotation_matrix(),
        (s.local_min, s.local_max, s.com),
        o.state.velocity.length(),
    )
}

/// Body `b`'s chunks.
pub(super) fn body_chunks(b: &Body) -> Chunks {
    chunk_box(
        b.position,
        b.rot,
        (b.local_min, b.local_max, b.com),
        b.v.length(),
    )
}

/// Whether `f` holds for every chunk of `lo..=hi`.
#[inline]
pub(super) fn all(lo: IVec3, hi: IVec3, mut f: impl FnMut(IVec3) -> bool) -> bool {
    if lo == hi {
        return f(lo);
    }
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                if !f(IVec3::new(x, y, z)) {
                    return false;
                }
            }
        }
    }
    true
}

/// Whether level 0 chunk `c` is past the world's edge: not resident in
/// a world without a chunk base, where nothing can make it resident
/// (see the module docs). Physics reads it as air.
#[inline]
fn past_edge(world: &World, c: IVec3) -> bool {
    !world.edited.has_chunk_base() && !world.level0_resident(c)
}

/// Whether `ch` passes `f`: its centre's chunk does, and so does every
/// chunk of its box that is not past the world's edge.
#[inline]
fn chunks_pass(world: &World, ch: Chunks, f: impl Fn(IVec3) -> bool) -> bool {
    f(ch.centre) && all(ch.lo, ch.hi, |c| f(c) || past_edge(world, c))
}

/// Whether the chunks `ch` are loaded (see the module docs).
#[inline]
pub(super) fn inside(world: &World, ch: Chunks) -> bool {
    chunks_pass(world, ch, |c| world.level0_resident(c))
}

/// Whether a parked object at pose `p`, `rot` with `bounds`, moving at
/// `speed`, is inside the loaded window.
pub(crate) fn parked_inside(
    world: &World,
    p: DVec3,
    rot: Quat,
    bounds: Bounds,
    speed: f32,
) -> bool {
    inside(world, chunk_box(p, Mat3::from_quat(rot), bounds, speed))
}
