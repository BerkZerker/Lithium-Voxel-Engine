//! The foliage check after a step: the authority issues
//! [`CommandKind::CheckFoliage`] after a step that wrote voxels, in the
//! same undo step. The step snapshots the bricks of the leaves it
//! detaches (they fall over the next ticks) and records their job as
//! absent, so undo brings back every leaf, fallen or not, and stops the
//! fall; redo restarts it where undo found it.

use glam::IVec3;

use super::EditHistory;
use crate::command::{Command, CommandError, CommandKind};
use crate::foliage::FoliagePatch;
use crate::world::World;

impl EditHistory {
    /// Run `step` (which applies one command and returns its result and
    /// the level 0 storage bricks it wrote), then the foliage check of
    /// those bricks, as one undo step (inside the open stroke, if any).
    /// A failed check is logged, not returned: the step itself applied.
    pub(super) fn with_foliage_check<T>(
        &mut self,
        world: &mut World,
        step: impl FnOnce(&mut Self, &mut World) -> Result<(T, Vec<IVec3>), CommandError>,
    ) -> Result<T, CommandError> {
        let own = self.open.is_none();
        if own {
            self.begin_stroke();
        }
        world.clear_fixture_marks();
        let result = step(self, world).map(|(value, keys)| {
            if let Err(e) = self.check_foliage(world, keys) {
                log::warn!("foliage check after a step failed: {e}");
            }
            self.pop_fixtures(world);
            value
        });
        if own {
            self.end_stroke();
        }
        result
    }

    /// Snapshot the bricks of the foliage the check of `keys` detaches
    /// and issue it; nothing when none detaches.
    pub(super) fn check_foliage(
        &mut self,
        world: &mut World,
        keys: Vec<IVec3>,
    ) -> Result<(), CommandError> {
        let Some(check) = world.foliage_check_for(keys) else {
            return Ok(());
        };
        let plan = world.plan_foliage(&check);
        if plan.detached.voxels.is_empty() {
            return Ok(());
        }
        let serial = world.foliage.next_serial();
        let keys = plan.keys();
        // The parts that fall become objects (`foliage::drop`): undo
        // deletes them as it puts their leaves back.
        let made = world.objects.applied_serial();
        // Nothing changes the world between the plan and the apply.
        self.apply_keys(world, keys, 0..0, |w| {
            let step = w.clock.step;
            w.apply_foliage_planned(
                &Command::local(CommandKind::CheckFoliage(check)),
                step,
                plan,
            )
        })?;
        let open = self
            .open
            .as_mut()
            .expect("history invariant: a stroke is open");
        open.restore
            .foliage
            .push(FoliagePatch { serial, job: None });
        let objects = made..world.objects.applied_serial();
        let n = size_of::<FoliagePatch>() + objects.clone().count() * size_of::<u64>();
        open.restore.remove.extend(objects);
        open.bytes += n;
        self.bytes += n;
        Ok(())
    }

    /// Remove the fixtures (torches) whose support the step took away,
    /// in the same undo step ([`crate::fixture`]). A failed removal is
    /// logged, not returned: the step itself applied.
    pub(super) fn pop_fixtures(&mut self, world: &mut World) {
        for pop in world.fixture_pops() {
            if let Err(e) = self.apply_fixed(world, &pop) {
                log::warn!("fixture removal after a step failed: {e}");
            }
        }
    }
}
