//! Debris objects made ready on the job's thread: each piece's object grid, structure pages and measured
//! shape are pure functions of the plan and the region copy, so the job
//! computes them and the main thread only allocates and inserts the
//! objects. A plan applies only while its region (structure pages
//! included) matches the world, so the bytes read from the copy are the
//! ones the world holds.

use glam::IVec3;

use super::debris::DebrisPiece;
use super::props::PostTables;
use super::region::Region;
use crate::attr::StructureByte;
use crate::object::cut::pack_voxels;
use crate::object::{ObjectShape, measure_with};
use crate::packed::PackedChunk;

/// A debris object packed and measured, ready to insert
/// ([`crate::World::object_from_prepared`]).
#[derive(Debug, Clone)]
pub struct PreparedObject {
    /// The object grid with its structure pages.
    pub(crate) packed: PackedChunk,
    /// Its measured shape.
    pub(crate) shape: ObjectShape,
    /// Global level 0 voxel of object voxel `(0, 0, 0)`.
    pub(crate) lo: IVec3,
}

/// Prepare every piece of `debris` (global voxels, materials)
/// against `region`'s structure pages; `None` for a piece that cannot be
/// packed (the apply then falls back to the world's own path).
pub(crate) fn prepare_debris(
    region: &Region,
    debris: &[DebrisPiece],
    t: &PostTables,
) -> Vec<Option<PreparedObject>> {
    let base = region.voxel_min();
    debris
        .iter()
        .map(|p| {
            let bytes: Vec<StructureByte> = if region.has_structure() {
                p.voxels
                    .iter()
                    .map(|&(v, _)| {
                        let l = v - base;
                        region.structure_at(
                            region.slot_of(l >> 3),
                            crate::consts::brick_index_v((l & 7).as_uvec3()),
                        )
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let (packed, lo) = pack_voxels(&p.voxels, &bytes, |m| t.solid[m as usize])
                .ok()
                .flatten()?;
            let shape = measure_with(&packed, |m| t.density[m as usize] as f64)?;
            Some(PreparedObject { packed, shape, lo })
        })
        .collect()
}
