//! Placements as undoable steps: the authority's path for `Place` and
//! `RemovePiece`.

use super::EditHistory;
use crate::command::{CommandError, CommandKind, CommandOutcome};
use crate::place::{PlaceCommand, RemovePiece};
use crate::sweep::Aabb;
use crate::world::World;

impl EditHistory {
    /// Place a pattern as an undoable step (part of the open stroke, if
    /// any): the authority's path. [`World::place_preview`] first (so a
    /// placement overlapping an object or a box in `movers`, the player
    /// or mobs, is refused), then the bricks it writes and the records
    /// covering them are snapshotted and [`CommandKind::Place`] issued.
    /// Undo restores the voxels and deletes the record; redo brings both
    /// back. Pieces past their load limits fall in the same step
    /// ([`CommandKind::CheckLoad`]). Returns the outcome
    /// (`CommandOutcome::Placed`, with the material report).
    pub fn place(
        &mut self,
        world: &mut World,
        place: &PlaceCommand,
        movers: &[Aabb],
    ) -> Result<CommandOutcome, CommandError> {
        self.with_load_check(world, |h, world| {
            let bricks = world.place_bricks(place, movers)?;
            let keys = bricks.clone();
            h.apply_keys(world, bricks, place.serial..place.serial + 1, |w| {
                w.issue(CommandKind::Place(*place))
            })
            .map(|o| (o, keys))
        })
    }

    /// Remove a placed piece as an undoable step
    /// ([`CommandKind::RemovePiece`]); undo puts it back, with its record
    /// if the removal deleted it. Pieces it leaves past their load limits
    /// fall in the same step.
    pub fn remove_piece(
        &mut self,
        world: &mut World,
        remove: &RemovePiece,
    ) -> Result<CommandOutcome, CommandError> {
        self.with_load_check(world, |h, world| {
            let preview = world.remove_piece_preview(remove)?;
            let keys = preview.bricks.clone();
            h.apply_keys(world, preview.bricks, 0..0, |w| {
                w.issue(CommandKind::RemovePiece(*remove))
            })
            .map(|o| (o, keys))
        })
    }
}
