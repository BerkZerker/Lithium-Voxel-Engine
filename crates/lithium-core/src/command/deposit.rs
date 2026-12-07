//! [`CommandKind::Deposit`](super::CommandKind::Deposit): falling
//! remnants that landed are stamped into the world. The presentation's
//! particles decide where a remnant came to rest; the authority turns the
//! landings of a frame into one command, so a replay and every peer write
//! the same voxels whatever their particles did.

use glam::IVec3;

use super::restore::loaded;
use super::{CommandError, CommandOutcome};
use crate::consts::brick_index_v;
use crate::world::World;

/// Most voxels one deposit carries.
pub const MAX_DEPOSIT_VOXELS: usize = 4096;

/// Voxels to stamp where remnants landed (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DepositCommand {
    /// Global level 0 voxels and the materials to write, ascending
    /// `(z, y, x)` without repeats.
    pub voxels: Vec<(IVec3, u8)>,
}

impl DepositCommand {
    /// The deposit of `voxels` (sorted; the first of repeated voxels
    /// kept; at most [`MAX_DEPOSIT_VOXELS`]; air entries dropped).
    pub fn new(voxels: impl IntoIterator<Item = (IVec3, u8)>) -> Self {
        let mut voxels: Vec<(IVec3, u8)> = voxels.into_iter().filter(|e| e.1 != 0).collect();
        voxels.sort_by_key(|(v, _)| (v.z, v.y, v.x));
        voxels.dedup_by_key(|e| e.0);
        voxels.truncate(MAX_DEPOSIT_VOXELS);
        Self { voxels }
    }

    /// Whether the fields are in range.
    pub fn is_valid(&self) -> bool {
        !self.voxels.is_empty()
            && self.voxels.len() <= MAX_DEPOSIT_VOXELS
            && self.voxels.iter().all(|e| e.1 != 0)
            && self
                .voxels
                .windows(2)
                .all(|w| (w[0].0.z, w[0].0.y, w[0].0.x) < (w[1].0.z, w[1].0.y, w[1].0.x))
    }
}

impl World {
    /// Apply a deposit: each voxel that is air, in a loaded chunk, and
    /// rests on a supporting voxel (one below it, or one written before
    /// it in this command) takes its material; the others are skipped.
    /// Returns the voxels written.
    pub(crate) fn apply_deposit(
        &mut self,
        cmd: &DepositCommand,
    ) -> Result<CommandOutcome, CommandError> {
        if !cmd.is_valid() {
            return Err(CommandError::Invalid("deposit voxels"));
        }
        // Bottom-up, so a voxel may rest on one written before it.
        let mut order: Vec<(IVec3, u8)> = cmd.voxels.clone();
        order.sort_by_key(|(v, _)| (v.y, v.z, v.x));
        let mut changed: Vec<IVec3> = Vec::new();
        let mut written = 0u32;
        for (v, m) in order {
            if !loaded(self, 0, v >> 6) || !loaded(self, 0, (v - IVec3::Y) >> 6) {
                continue;
            }
            let below = self.get_voxel(0, v - IVec3::Y);
            if self.get_voxel(0, v) != 0 || !self.materials.physics(below).supports || below == 0 {
                continue;
            }
            let gb: IVec3 = v >> 3;
            let bi = brick_index_v((gb & 7).as_uvec3());
            let l = (v & 7).as_uvec3();
            if self.edit_brick(0, gb >> 3, bi, |b| b.set(l.x, l.y, l.z, m))? {
                written += 1;
                if changed.last() != Some(&gb) {
                    changed.push(gb);
                }
            }
        }
        changed.sort_unstable_by_key(|b| (b.z, b.y, b.x));
        changed.dedup();
        self.propagate_changed(changed)?;
        Ok(CommandOutcome::Deposited { voxels: written })
    }
}
