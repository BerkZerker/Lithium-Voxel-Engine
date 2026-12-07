//! Stray water drying out of the bodies (`body/dry.rs`): the voxels due go
//! to air through the simulation's change source before the tick books its
//! writes, so the bodies' intake takes them out of their bodies this tick
//! as it does a rule's. Their water leaves the world into the ledger's
//! `evaporated`, or, over porous ground, into the ground (with the columns'
//! soak, [`WaterCore::soaked`]).

use glam::IVec3;
use lithium_core::World;
use lithium_core::journal::ChangeSource;
use lithium_core::materials::AIR;

use super::WaterCore;
use crate::water::FILL;

const F: i64 = FILL as i64;

impl WaterCore {
    /// Dry the stray bodies' voxels due in tick `t` of `steps_per_tick`
    /// clock steps, under what the fluid's budget leaves after the
    /// columns' share; the bricks written go to `changed`.
    pub(super) fn dry_stray(
        &mut self,
        world: &mut World,
        t: u64,
        steps_per_tick: u64,
        changed: &mut Vec<IVec3>,
    ) {
        self.dry_soaked = 0;
        let Some(p) = self.fluids.of(self.liquid).map(|f| f.params) else {
            return;
        };
        let budget = match p.dry_budget {
            0 => u64::MAX,
            n => (n as u64).saturating_sub((self.columns.dried as u64).div_ceil(F as u64)),
        };
        let mut gone = Vec::new();
        self.bodies
            .dry(world, &p, steps_per_tick, t, budget, &mut gone);
        if gone.is_empty() {
            return;
        }
        let prev = world.changes.set_source(ChangeSource::Simulation);
        for v in gone {
            let gb: IVec3 = v >> 3;
            let bi = lithium_core::consts::brick_index_v((gb & 7).as_uvec3());
            let l = v & 7;
            let i = (l.x + l.y * 8 + l.z * 64) as usize;
            let water = self.liquid;
            let r = world.edit_brick(0, gb >> 3, bi, |b| {
                if b.voxels[i] == water {
                    b.set_index(i, AIR);
                }
            });
            if !matches!(r, Ok(true)) {
                continue;
            }
            changed.push(gb);
            let under = world.level0_voxel(v - IVec3::Y) as usize;
            if self.columns.porous.get(under).is_some_and(|&r| r > 0) {
                self.dry_soaked += F;
            } else {
                self.ledger.evaporated += F;
            }
        }
        world.changes.set_source(prev);
    }
}
