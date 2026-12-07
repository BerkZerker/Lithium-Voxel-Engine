//! The load check after a step: the authority issues
//! [`CommandKind::CheckLoad`] after a place, remove-piece, edit or
//! destroy that wrote near placed pieces, in the same undo step, so undo
//! puts the fallen pieces back and deletes their debris. The foliage
//! check (`super::foliage`) follows it in the same step.

use glam::IVec3;

use super::EditHistory;
use crate::command::{Command, CommandError, CommandKind};
use crate::world::World;

impl EditHistory {
    /// Run `step` (which applies one command and returns its result and
    /// the level 0 storage bricks it wrote), then the load check of the
    /// pieces around those bricks and the foliage check of the bricks, as
    /// one undo step (inside the open stroke, if any). A failed check is
    /// logged, not returned: the step itself applied.
    pub(super) fn with_load_check<T>(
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
            if let Err(e) = self.check_load(world, keys.clone()) {
                log::warn!("load check after a step failed: {e}");
            }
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

    /// Snapshot what the load check of the pieces near `keys` drops and
    /// issue it; nothing when no piece is near or none falls.
    fn check_load(&mut self, world: &mut World, keys: Vec<IVec3>) -> Result<(), CommandError> {
        let Some(check) = world.load_check_for(keys) else {
            return Ok(());
        };
        let plan = world.plan_load(&check);
        if plan.writes.is_empty() {
            return Ok(());
        }
        let first = world.objects.applied_serial();
        let keys = plan.writes.keys().collect();
        // Nothing changes the world between the plan and the apply.
        self.apply_keys(world, keys, 0..0, |w| {
            let step = w.clock.step;
            w.apply_load_planned(&Command::local(CommandKind::CheckLoad(check)), step, plan)
        })?;
        let last = world.objects.applied_serial();
        if last > first {
            let open = self
                .open
                .as_mut()
                .expect("history invariant: a stroke is open");
            let n = (last - first) as usize;
            open.restore.remove.extend(first..last);
            open.bytes += n * size_of::<u64>();
            self.bytes += n * size_of::<u64>();
        }
        Ok(())
    }
}
