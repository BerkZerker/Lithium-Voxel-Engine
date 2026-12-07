//! Shedding: an object holding generated foliage fractures and bursts
//! its leaves on impact
//! where it strikes something. Physics proposes it
//! ([`crate::object::physics::Proposal::Shed`]) and the authority issues
//! [`crate::CommandKind::Shed`], so every peer and a replay take the same
//! voxels. The object keeps the rest (a felled trunk) at the same place
//! and speed; an object of foliage alone is gone. Placed foliage (the
//! structure byte's built bit) stays.

use glam::IVec3;

use super::Tables;
use crate::attr::{StructureByte, StructurePage};
use crate::command::{CommandError, CommandOutcome};
use crate::consts::{BRICK_VOXELS, VOXELS_PER_METER, brick_coord};
use crate::object::cut::pack_voxels;
use crate::object::grid::packed_chunks;
use crate::object::structure::page_byte;
use crate::object::{OBJECT_GRID, ObjectState, measure};
use crate::packed::PackedChunk;
use crate::refs::BrickRefKind;
use crate::world::{World, WorldError};

/// Call `f` with every solid voxel of `packed` (object grid coordinates,
/// material) chunk by chunk, brick by brick, until it returns false.
fn each_voxel(packed: &PackedChunk, mut f: impl FnMut(IVec3, u8) -> bool) {
    for (offset, data, mixed) in packed_chunks(packed) {
        for (bi, r) in data.bricks.iter().enumerate() {
            let base = offset * OBJECT_GRID + (brick_coord(bi) * 8).as_ivec3();
            let brick = match r.kind() {
                BrickRefKind::Empty => continue,
                BrickRefKind::Uniform(m) => Err(m),
                BrickRefKind::Pool(l) => Ok(&mixed[l as usize]),
            };
            for i in 0..BRICK_VOXELS {
                let m = match brick {
                    Err(m) => m,
                    Ok(b) => b.get_index(i),
                };
                if m != 0 && !f(base + brick_coord(i).as_ivec3(), m) {
                    return;
                }
            }
        }
    }
}

/// Whether object voxel `v` of material `m` is generated foliage: a
/// material with a foliage reach, without the built bit.
fn sheds(t: &Tables, pages: &[StructurePage], v: IVec3, m: u8) -> bool {
    t.reach[m as usize] > 0 && !StructureByte(page_byte(pages, v)).is_built()
}

/// Whether an object of `packed` with structure pages `pages` holds
/// generated foliage ([`crate::object::VoxelObject::leaves`]).
pub(crate) fn holds_leaves(world: &World, packed: &PackedChunk, pages: &[StructurePage]) -> bool {
    let t = Tables::new(&world.materials);
    if t.max == 0 {
        return false;
    }
    let mut found = false;
    each_voxel(packed, |v, m| {
        found = sheds(&t, pages, v, m);
        !found
    });
    found
}

impl World {
    /// Apply [`crate::CommandKind::Shed`]: take the generated foliage out
    /// of the object with `serial` and hand it to the particles as
    /// fallen leaves. Nothing changes when the world has no room for the
    /// object that is left.
    pub(crate) fn apply_shed(&mut self, serial: u64) -> Result<CommandOutcome, CommandError> {
        if self.far_objects.contains(serial) {
            return Err(CommandError::Unloaded);
        }
        let id = self
            .objects
            .find(serial)
            .ok_or(CommandError::NoSuchObject(serial))?;
        let o = self
            .objects
            .get(id)
            .ok_or(CommandError::NoSuchObject(serial))?;
        if !o.leaves {
            return Ok(CommandOutcome::Shed { leaves: 0 });
        }
        let (packed, state) = self
            .pack_object(id)
            .ok_or(CommandError::NoSuchObject(serial))?;
        let t = Tables::new(&self.materials);
        let vpm = VOXELS_PER_METER as f64;
        let (mut kept, mut bytes, mut leaves) = (Vec::new(), Vec::new(), Vec::new());
        each_voxel(&packed, |v, m| {
            if sheds(&t, &o.structure, v, m) {
                let w = o.local_to_world(v.as_vec3() + 0.5);
                leaves.push(((w * vpm).floor().as_ivec3(), m));
            } else {
                kept.push((v, m));
                bytes.push(StructureByte(page_byte(&o.structure, v)));
            }
            true
        });
        if leaves.is_empty() {
            return Ok(CommandOutcome::Shed { leaves: 0 });
        }
        let materials = &self.materials;
        let rest = match pack_voxels(&kept, &bytes, |m| materials.solid(m))? {
            Some((p, lo)) => {
                let shape = measure(&p, materials).ok_or(WorldError::EmptyObject)?;
                // The rest keeps its pose and the velocity of its new
                // centre of mass.
                let position = o.local_to_world(lo.as_vec3() + shape.com);
                let arm = (position - state.position).as_vec3();
                let s = ObjectState {
                    position,
                    velocity: state.velocity + state.angular_velocity.cross(arm),
                    voxel_origin: state.voxel_origin + lo,
                    ..state
                };
                Some((p, shape, s))
            }
            None => None,
        };
        let (shape, sleeping, still, resting) =
            (o.shape.clone(), o.sleeping, o.still_steps, o.rest_steps);
        self.remove_object(id);
        if let Some((p, new_shape, s)) = rest {
            let added = match self.add_object_measured(&p, new_shape, s, serial) {
                Ok(id) => Ok(id),
                Err(e) => {
                    // Back as it was, in the room it just freed.
                    if let Ok(id) = self.add_object_measured(&packed, shape, state, serial)
                        && let Some(back) = self.objects.get_mut(id)
                    {
                        (back.sleeping, back.still_steps, back.rest_steps) =
                            (sleeping, still, resting);
                    }
                    Err(e)
                }
            }?;
            if let Some(n) = self.objects.get_mut(added) {
                (n.sleeping, n.still_steps, n.rest_steps) = (sleeping, still, resting);
            }
        }
        self.observe.record_leaves(&leaves);
        Ok(CommandOutcome::Shed {
            leaves: leaves.len() as u32,
        })
    }
}
