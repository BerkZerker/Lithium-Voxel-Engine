//! The world's edge for commands: a command whose position lies past
//! [`WORLD_LIMIT_M`] is refused with [`CommandError::OutsideWorld`]
//! instead of saturating somewhere in the integer arithmetic downstream.

use glam::{DVec3, I64Vec3, IVec3};

use super::fixed::FIXED_PER_METRE;
use super::{CommandError, CommandKind, FixedEdit, FixedShape};
use crate::consts::{VOXELS_PER_METER, WORLD_LIMIT_M};
use crate::coords::inside_world;

fn fixed_m(v: I64Vec3) -> DVec3 {
    v.as_dvec3() / FIXED_PER_METRE as f64
}

fn voxel_m(v: IVec3) -> DVec3 {
    (v.as_dvec3() + 0.5) / VOXELS_PER_METER as f64
}

fn edit_inside(e: &FixedEdit) -> bool {
    match e.shape {
        FixedShape::Sphere { center, .. } | FixedShape::Cylinder { center, .. } => {
            inside_world(fixed_m(center))
        }
        FixedShape::Box { min, max } => inside_world(fixed_m(min)) && inside_world(fixed_m(max)),
    }
}

impl CommandKind {
    /// Whether every position this command carries lies within the
    /// world's edge ([`WORLD_LIMIT_M`]); commands without a position
    /// (time, despawn, restore, custom) always do.
    pub fn inside_world(&self) -> bool {
        match self {
            CommandKind::Edit(e) => edit_inside(e),
            CommandKind::Cut(c) => edit_inside(&c.region),
            CommandKind::Spawn(s) => inside_world(s.state.pose.position_m()),
            CommandKind::Stamp { pose, .. } => inside_world(pose.position_m()),
            CommandKind::Destroy(d) => inside_world(voxel_m(d.origin)),
            CommandKind::Gust(g) => inside_world(fixed_m(g.centre)),
            CommandKind::Deposit(d) => d.voxels.iter().all(|(v, _)| inside_world(voxel_m(*v))),
            CommandKind::Settle(s) => s.seeds.iter().all(|v| inside_world(voxel_m(*v))),
            CommandKind::Place(p) => inside_world(fixed_m(p.anchor)),
            CommandKind::RemovePiece(r) => inside_world(voxel_m(r.voxel)),
            CommandKind::CheckLoad(c) => {
                inside_world(voxel_m(c.min * 8)) && inside_world(voxel_m(c.max * 8 + 7))
            }
            CommandKind::CheckFoliage(c) => {
                inside_world(voxel_m(c.min * 8)) && inside_world(voxel_m(c.max * 8 + 7))
            }
            CommandKind::Despawn { .. }
            | CommandKind::Shed { .. }
            | CommandKind::Restore(_)
            | CommandKind::Custom(_)
            | CommandKind::SetTime { .. }
            | CommandKind::SetDayLength { .. }
            | CommandKind::SetWeather(_)
            | CommandKind::SetSea(_) => true,
        }
    }

    /// [`CommandKind::inside_world`] as a refusal, logged with its reason.
    pub(super) fn check_inside_world(&self) -> Result<(), CommandError> {
        if self.inside_world() {
            return Ok(());
        }
        log::warn!(
            "command refused: it lies past the world's edge (±{WORLD_LIMIT_M} m on every axis)"
        );
        Err(CommandError::OutsideWorld)
    }
}
