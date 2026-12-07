//! [`crate::CommandKind::RemovePiece`]: pick a
//! voxel, remove its whole piece and leave the joints. The piece is the
//! voxels of the picked voxel's colour that its placement record's
//! pattern puts in the same piece, inside that piece's local box: a
//! record is needed, so pieces of an unrecorded build (or a record
//! already deleted) are refused. The removed voxels are reported as
//! [`super::MaterialUse::replaced`], the material a survival mode would
//! refund.

use glam::IVec3;

use super::pattern::Cell;
use super::raster::{for_each_voxel, local_point, sort_bricks};
use super::{MaterialUse, PlacePreview, PlaceRefusal, RemovePiece};
use crate::command::restore::loaded;
use crate::command::{CommandError, CommandOutcome};
use crate::consts::brick_index_v;
use crate::world::World;

impl World {
    /// The voxels `r` removes, sorted by storage brick, and the report.
    fn plan_remove(&self, r: &RemovePiece) -> Result<(Vec<IVec3>, MaterialUse), CommandError> {
        if !loaded(self, 0, r.voxel >> 6i32) {
            return Err(CommandError::Unloaded);
        }
        let byte = self.structure(r.voxel);
        if byte.colour() == 0 || !byte.is_built() {
            return Err(PlaceRefusal::NotAPiece.into());
        }
        let serial = self.placement_at(r.voxel).ok_or(PlaceRefusal::NotAPiece)?;
        let (pose, yaw, bounds) = self.record_box(serial).ok_or(PlaceRefusal::NotAPiece)?;
        let record = self.placements.get(serial).ok_or(PlaceRefusal::NotAPiece)?;
        let pattern = self
            .patterns
            .get(record.pattern)
            .ok_or(PlaceRefusal::NotAPiece)?;
        let cmd = record.command();
        let at = local_point(pose, &yaw, &bounds, r.voxel).ok_or(PlaceRefusal::NotAPiece)?;
        let Cell::Piece { piece, .. } = pattern.classify(&cmd, at) else {
            return Err(PlaceRefusal::NotAPiece.into());
        };
        let pbox = pattern
            .piece_box(&cmd, piece)
            .ok_or(PlaceRefusal::NotAPiece)?
            .intersect(&bounds);
        let mut voxels = Vec::new();
        let mut unloaded = false;
        for_each_voxel(pose, pbox, |v, p| {
            if !matches!(pattern.classify(&cmd, p), Cell::Piece { piece: q, .. } if q == piece) {
                return;
            }
            if !loaded(self, 0, v >> 6i32) {
                unloaded = true;
                return;
            }
            let b = self.structure(v);
            if b.colour() == byte.colour() && b.is_built() && self.get_voxel(0, v) != 0 {
                voxels.push(v);
            }
        });
        if unloaded {
            return Err(CommandError::Unloaded);
        }
        voxels.sort_unstable_by_key(|v| {
            let k = *v >> 3i32;
            (k.z, k.y, k.x, brick_index_v((*v & 7).as_uvec3()))
        });
        let mut replaced = [0u32; 256];
        for &v in &voxels {
            replaced[self.get_voxel(0, v) as usize] += 1;
        }
        Ok((
            voxels,
            MaterialUse::from_counts(&[0; 256], &replaced, &[0; 256], &[0; 256]),
        ))
    }

    /// What `r` would remove, without removing it: the material
    /// recovered (in [`MaterialUse::replaced`]) and the storage bricks.
    pub fn remove_piece_preview(&self, r: &RemovePiece) -> Result<PlacePreview, CommandError> {
        let (voxels, report) = self.plan_remove(r)?;
        let mut bricks: Vec<IVec3> = voxels.iter().map(|v| *v >> 3i32).collect();
        sort_bricks(&mut bricks);
        Ok(PlacePreview {
            report,
            pieces: 1,
            bricks,
            falls: None,
        })
    }

    /// Apply a [`RemovePiece`] (the arm of `World::apply_command`).
    pub(crate) fn apply_remove_piece(
        &mut self,
        r: &RemovePiece,
    ) -> Result<CommandOutcome, CommandError> {
        let (voxels, report) = self.plan_remove(r)?;
        let mut bricks: Vec<IVec3> = voxels.iter().map(|v| *v >> 3i32).collect();
        sort_bricks(&mut bricks);
        self.check_room(&bricks)?;
        let mut changed = Vec::new();
        for group in voxels.chunk_by(|a, b| *a >> 3i32 == *b >> 3i32) {
            let k = group[0] >> 3i32;
            let (chunk, bi) = (k >> 3i32, brick_index_v((k & 7).as_uvec3()));
            // Air drops the structure bytes (`attr/structure.rs`).
            if self.edit_brick(0, chunk, bi, |b| {
                for v in group {
                    b.set_index(brick_index_v((*v & 7).as_uvec3()), 0);
                }
            })? {
                changed.push(k);
            }
        }
        self.propagate_changed(changed)?;
        Ok(CommandOutcome::PieceRemoved(Box::new(report)))
    }
}
