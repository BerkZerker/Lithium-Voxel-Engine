//! Applying a plan to the world (`destruction.md` step 7 and "Undo"):
//! its brick writes, the heals of its damage, its debris objects.

use glam::IVec3;

use super::post::global_remnants;
use super::{
    BrickWrites, DestroyCommand, DestroyPlan, DestroyReport, DestroyScratch, MAX_DEBRIS_OBJECTS,
};
use crate::command::{CommandError, CommandOutcome, fixed};
use crate::consts::brick_index_v;
use crate::pool::PoolFull;
use crate::refs::{BrickRefKind, ChunkRef, ChunkRefKind};
use crate::world::{World, WorldError};

/// Voxels of debris pieces the world had no room for.
type Refused = Vec<(IVec3, u8)>;

/// A plan's remnants plus the voxels of its refused pieces (past the
/// world's object cap the rest of an event's debris falls as remnants),
/// ascending, each once, at most [`super::MAX_PLAN_REMNANTS`].
pub(super) fn with_refused(remnants: &[(IVec3, u8)], mut refused: Refused) -> Vec<(IVec3, u8)> {
    if refused.is_empty() {
        return remnants.to_vec();
    }
    refused.extend_from_slice(remnants);
    global_remnants(&mut refused, IVec3::ZERO)
}

impl World {
    /// Compute `cmd` against the world now (no copy kept): the sync path
    /// of `CommandKind::Destroy` (replays, `World::issue`).
    pub fn plan_destroy(&self, cmd: &DestroyCommand) -> Result<DestroyPlan, CommandError> {
        let job = self.destroy_job(cmd)?;
        let mut plan = job.run(&mut DestroyScratch::default());
        self.fell_tall(&mut plan);
        Ok(plan)
    }

    /// Apply `cmd` (the inner operation of `CommandKind::Destroy`): with
    /// `plan` if it was computed for this command and still matches the
    /// world, otherwise recomputed now. Writes the bricks, propagates
    /// them to the coarse levels and sets the wear of the voxels it wore.
    /// Refused whole (nothing written) for an unloaded region, a full
    /// edited-chunk store or too little pool room.
    pub(crate) fn apply_destroy(
        &mut self,
        cmd: &DestroyCommand,
        plan: Option<DestroyPlan>,
    ) -> Result<(CommandOutcome, DestroyReport), CommandError> {
        let mut plan = match plan {
            Some(p) if p.command == *cmd && (p.verified || self.destroy_plan_current(&p)) => p,
            _ => self.plan_destroy(cmd)?,
        };
        // A plan from a worker: tall grown wood is followed here.
        self.fell_tall(&mut plan);
        let struck = self.get_voxel(0, cmd.origin);
        let (objects, refused) = self.write_destroy(&plan)?;
        // The event's wear, on the voxels that still hold their material
        // (`wear.rs`; wear writes no brick): each fades a stage after the
        // tool's fade steps.
        let step = self.clock.step;
        let fade = cmd.tool.fade_steps();
        for &(v, m, w) in &plan.wear {
            if self.get_voxel(0, v) == m {
                self.wear.set(v, w, step, fade);
            }
        }
        if self.blasts.len() == super::MAX_PENDING_BLASTS {
            self.blasts.remove(0);
        }
        self.blasts.push(super::Blast {
            origin: cmd.origin,
            force: cmd.force,
            step: self.clock.step,
        });
        if self.observe.particles_enabled() {
            self.observe.record_remnants(crate::observe::RemnantBatch {
                origin: cmd.origin,
                force: cmd.force,
                throw: cmd.tool.throw,
                step: self.clock.step,
                voxels: with_refused(&plan.remnants, refused),
            });
            self.observe.record_chips(crate::observe::ChipBatch {
                origin: cmd.origin,
                dir: cmd.dir,
                force: cmd.force,
                step: self.clock.step,
                voxels: plan.chips.clone(),
                struck,
            });
        }
        let outcome = CommandOutcome::Destroyed {
            broken: plan.report.broken,
            damaged: plan.report.damaged,
            objects,
        };
        Ok((outcome, plan.report))
    }

    /// Move the force events applied since the last call into `out` (in
    /// the order they applied; the water simulation's blasts).
    pub fn take_blasts(&mut self, out: &mut Vec<super::Blast>) {
        out.append(&mut self.blasts);
    }

    /// Reserve `n` consecutive fresh object serials and return the first:
    /// what the authority puts in [`DestroyCommand::serial`] (with
    /// [`MAX_DEBRIS_OBJECTS`]).
    pub fn allocate_object_serials(&mut self, n: usize) -> u64 {
        let first = self.objects.next_serial();
        self.objects.reserve_serials(first + n.max(1) as u64);
        first
    }

    /// Write a plan's bricks (checked first, so it never stops half way)
    /// and create its debris objects in plan order (serials
    /// `command.serial + i`; heals are the simulation's on-place rule).
    /// Returns the objects made and the voxels of the pieces the world had
    /// no room for (the object cap, a full pool): those are gone from the
    /// world like a deleted piece's and fall as remnants.
    fn write_destroy(&mut self, plan: &DestroyPlan) -> Result<(u32, Refused), CommandError> {
        let mut refused = Vec::new();
        if plan.writes.is_empty() {
            return Ok((0, refused));
        }
        let serial = plan.command.serial;
        if !plan.debris.is_empty() {
            let Some(first) = serial else {
                return Err(CommandError::Invalid("debris without serials"));
            };
            if plan.debris.len() > MAX_DEBRIS_OBJECTS {
                return Err(CommandError::Invalid("too many debris objects"));
            }
            for i in 0..plan.debris.len() as u64 {
                if self.objects.find(first + i).is_some() {
                    return Err(CommandError::SerialInUse(first + i));
                }
            }
        }
        if let Some(cap) = self.config.edited_store_cap_bytes {
            let bytes = self.edited.stored_bytes();
            if bytes > cap {
                return Err(WorldError::EditedStoreFull { bytes, cap }.into());
            }
        }
        self.destroy_preflight(&plan.writes)?;
        // The debris's structure bytes, before the writes clear them.
        let bytes: Vec<_> = plan
            .debris
            .iter()
            .map(|p| self.structure_of(&p.voxels))
            .collect();
        let mut changed = Vec::with_capacity(plan.writes.len());
        for (gb, b) in &plan.writes.bricks {
            let bi = brick_index_v((*gb & 7).as_uvec3());
            let landed = self.landed_mask(*gb, b);
            if self.edit_brick(0, *gb >> 3, bi, |dst| *dst = *b)? {
                changed.push(*gb);
            }
            self.structure_layer.clear_masked(*gb, &landed);
        }
        self.propagate_changed(changed)?;
        for (piece, bytes) in plan.debris.iter().zip(&bytes) {
            self.drop_taken_structure(&piece.voxels, bytes);
        }

        let mut made = 0;
        if let Some(first) = serial {
            for (i, (piece, bytes)) in plan.debris.iter().zip(&bytes).enumerate() {
                let serial = first + i as u64;
                let object = match plan.prepared.get(i) {
                    Some(Some(p)) => self.object_from_prepared(p, serial).map(Some),
                    _ => self.object_from_structured_voxels(&piece.voxels, bytes, serial),
                };
                match object {
                    Ok(Some(id)) => {
                        if let Some(o) = self.objects.get_mut(id) {
                            o.state.velocity = fixed::velocity(piece.velocity);
                            o.state.angular_velocity = fixed::velocity(piece.angular_velocity);
                        }
                        made += 1;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        log::debug!("destroy: debris object {i} not made: {e}");
                        refused.extend_from_slice(&piece.voxels);
                    }
                }
            }
        }
        Ok((made, refused))
    }

    /// The voxels of level 0 brick `gb` that writing `new` turns into
    /// another solid material: granular material the settle moved there.
    /// Landed material is natural, so their structure bytes go;
    /// empty unless the brick has a structure page.
    fn landed_mask(&self, gb: IVec3, new: &crate::brick::Brick) -> [u64; 8] {
        let mut mask = [0u64; 8];
        if self.structure_layer.page(gb).is_none() {
            return mask;
        }
        let old = self.expand_brick(self.brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3())));
        for (i, (&a, &b)) in old.voxels.iter().zip(new.voxels.iter()).enumerate() {
            if a != b && a != 0 && b != 0 {
                mask[i >> 6] |= 1 << (i & 63);
            }
        }
        mask
    }

    /// Room for the most the writes can allocate at level 0: a pool brick
    /// per new mixed brick, a chunk per uniform or empty chunk touched.
    /// Coarse propagation is not counted (it backs off like edits).
    pub(super) fn destroy_preflight(&self, writes: &BrickWrites) -> Result<(), CommandError> {
        let mut bricks = 0u32;
        let mut chunks: Vec<IVec3> = Vec::new();
        for (gb, b) in &writes.bricks {
            let c = *gb >> 3;
            let mixed = !b.is_empty() && b.is_uniform().is_none();
            let was_pool = matches!(
                self.brick_ref(0, c, brick_index_v((*gb & 7).as_uvec3()))
                    .kind(),
                BrickRefKind::Pool(_)
            );
            bricks += (mixed && !was_pool) as u32;
            if !matches!(self.chunk_ref(0, c).kind(), ChunkRefKind::Pool(_))
                && self.chunk_ref(0, c) != ChunkRef::UNLOADED
                && chunks.last() != Some(&c)
                && !chunks.contains(&c)
            {
                chunks.push(c);
            }
        }
        let free = |used: u32, cap: u32| cap - used.min(cap);
        if bricks > free(self.bricks.used(), self.bricks.capacity()) {
            return Err(WorldError::BrickPoolFull(PoolFull {
                capacity: self.bricks.capacity(),
            })
            .into());
        }
        if chunks.len() as u32 > free(self.chunks.used(), self.chunks.capacity()) {
            return Err(WorldError::ChunkPoolFull(PoolFull {
                capacity: self.chunks.capacity(),
            })
            .into());
        }
        Ok(())
    }
}
